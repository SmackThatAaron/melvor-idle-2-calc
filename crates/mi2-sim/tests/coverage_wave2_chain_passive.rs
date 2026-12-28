#![allow(clippy::field_reassign_with_default)]

//! Wave 2A coverage tests targeting uncovered production spans across:
//! - `chain.rs` (serde defaults, Astrology root, zero targets, Firemaking recipes,
//!   ItemUpgrade surplus + routed currency, MasteryGuildReward claims, non-self-sustain
//!   item/currency cycles + pinned override cycles, wallet-covered currency costs +
//!   DungeonReward currency, SlayerMaster PrayerPoints/food SelfSustain peaks,
//!   combat target-skill fallbacks, MaxFromStock combat/dungeon/passive/preserved refunds)
//! - `passive.rs` (Repeating schedule offline-cap active-wall & multi-cycle fast-forward,
//!   Farming unwatered_fallback + compost/consumable depletion rebuild + auto-replant
//!   rollback + BonusesWhenGrown warning + slot clamping/wave packing + ConsumesOn filters,
//!   Ranching first-pet XP consumable firing + BreedTimer spawning + repair exhaustion halt,
//!   PassiveDemand builders & double_option serde)
//! - `schedule.rs` (Slayer enemy_kits finite shop filter, combat fees, PrayerPoints run_h,
//!   Continuous balanced blocks start_reserve + halting vs optional direct consumables,
//!   t=0 passive arrival, Continuous slow-prep & >=9-block Repeating handoffs, cancellation)
//! - Submodules: `chain/stock.rs`, `chain/access.rs`, `chain/order.rs`, `chain/openables.rs`,
//!   `chain/displacement.rs`, `chain/slots.rs`, `chain/stock/pricing.rs`,
//!   `chain/stock/mix.rs`, `chain/root_access.rs`, `chain/sales.rs`,
//!   `schedule/shop.rs`, `schedule/production.rs`, `schedule/stock.rs`.

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cov_fixtures::{
    GP, SC, add_combat_foundation, combat_area, comp_mod, currency, dungeon, enemy, equip_item,
    item, req_level, set_all_levels, skill,
};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingCrop, FarmingPlotAssignment,
    PlayerProfile, RanchingAnimalSlot, RanchingAnimalSnapshot, RanchingEnclosureAssignment,
    RanchingLandSnapshot, RanchingSnapshot, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AstrologyConstellation, AttackStance, BuryCapability, ChanceItemQty,
    CombatStatsBlock, CompostCapability, CostBundle, CurrencyQty, CurrencyRange,
    DamageExperienceGain, DropPool, FarmingCategory, FarmingPlot, FarmingRecipe, FiremakingRecipe,
    FoodCapability, GameCatalog, GrainMill, GrainMillRecipe, HuntingAnimal, HuntingTrapCapability,
    Imbuement, Item, ItemCapabilities, ItemQty, ItemRange, ItemUpgrade, MagicSpell,
    MasteryGuildBonus, MasteryGuildBonusRewards, ModifierBundle, OpenableCapability, Prayer,
    RanchingAnimal, RanchingAnimalVariant, RanchingEnclosure, RanchingLand, RanchingTreat,
    RanchingVariantRef, ShopProvides, ShopPurchase, ThievingRecipe, ToolbeltCapability,
    ToolbeltSlot, TypedData, WeaponCapability, WeaponType, WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainSimulationReport, ChainTarget, ObjectiveMetric,
};
use mi2_sim::combat::CombatTarget;
use mi2_sim::passive::{
    PassiveDemand, PassiveTarget, partition_passive_slots, simulate_passive_trial,
};
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use mi2_sim::skills::SkillActionTarget;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

const PRAYER_PTS: &str = "MelvorBase:PrayerPoints";
const FARMING: &str = "MelvorBase:Farming";
const RANCHING: &str = "MelvorBase:Ranching";
const SMITHING: &str = "MelvorBase:Smithing";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const FIREMAKING: &str = "MelvorBase:Firemaking";
const ASTROLOGY: &str = "MelvorBase:Astrology";
const THIEVING: &str = "MelvorBase:Thieving";
const HUNTING: &str = "MelvorBase:Hunting";
const COMBAT: &str = "MelvorBase:Combat";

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

fn mod_bundle(component: Vec<mi2_data::ComponentModifier>) -> ModifierBundle {
    ModifierBundle {
        global: vec![],
        component,
        combat_effect: vec![],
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

fn woodcutting_recipe(id: &str, product_id: &str, interval_ms: f64, xp: f64) -> WoodcuttingRecipe {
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

fn base_chain_req(profile: PlayerProfile, target: ChainTarget, mode: CalcMode) -> ChainRequest {
    let mut req = ChainRequest::new(profile, target);
    req.mode = mode;
    req.stage1_trials = 6;
    req.stage2_trials = 12;
    req.seed = 42;
    req
}

fn item_target(id: &str) -> ChainTarget {
    ChainTarget::Item { item_id: id.into() }
}

fn currency_target(id: &str) -> ChainTarget {
    ChainTarget::Currency {
        currency_id: id.into(),
    }
}

fn farming_category(id: &str, can_water: bool, can_compost: bool) -> FarmingCategory {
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
    product_id: &str,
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
            item_id: product_id.into(),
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

fn simple_ranching_catalog() -> (GameCatalog, PlayerProfile) {
    let mut c = GameCatalog::default();
    c.skills
        .insert(RANCHING.into(), skill(RANCHING, "Ranching", false));
    c.currencies.insert(GP.into(), currency(GP));
    c.items
        .insert("feed".into(), item("feed", 1, Default::default()));
    c.items
        .insert("milk".into(), item("milk", 5, Default::default()));
    c.items
        .insert("plank".into(), item("plank", 10, Default::default()));
    c.items
        .insert("treat_a".into(), item("treat_a", 2, Default::default()));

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
    c.ranching_animals.insert(
        "cow".into(),
        RanchingAnimal {
            id: "cow".into(),
            display_name: "Cow".into(),
            display_name_plural: Some("Cows".into()),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 50,
                }],
            },
            base_variant_interval: 3_600_000.0,
            lifespan_interval: 100.0 * 3_600_000.0,
            product_interval: 600_000.0, // 10 min
            base_variant: Some("var_base".into()),
            variants: vec![RanchingVariantRef {
                variant_id: "var_base".into(),
                weight: 1.0,
            }],
            products: vec![ItemQty {
                item_id: "milk".into(),
                quantity: 2,
            }],
            eats: vec![ItemQty {
                item_id: "feed".into(),
                quantity: 1,
            }],
            treats: vec![RanchingTreat {
                item_id: "treat_a".into(),
                quantity: 1,
                satisfaction: 0.25,
            }],
            requires_pets: true,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_lands.insert(
        "land1".into(),
        RanchingLand {
            id: "land1".into(),
            display_name: "Pasture".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "pen1".into(),
        RanchingEnclosure {
            id: "pen1".into(),
            display_name: "Barn".into(),
            icon: String::new(),
            category: None,
            animals: vec!["cow".into()],
            animal_limit: 4,
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "plank".into(),
                    quantity: 20,
                }],
                currencies: vec![],
            },
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    p.ranching.unlocked_lands.insert("land1".into());
    p.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen1".into(),
            active_upgrades: BTreeSet::new(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "cow".into(),
                variant_id: Some("var_base".into()),
                count: 2,
            }],
            auto_buy_animals: BTreeSet::new(),
        },
    );
    p.owned_pool.set_currency(GP, 10_000);
    p.owned_pool.set_bank_quantity("feed", 5_000);
    p.owned_pool.set_bank_quantity("plank", 500);
    (c, p)
}

// ============================================================================
// 1. chain.rs: Serde defaults, Astrology root, zero-duration / zero-XP modes
// ============================================================================

#[test]
fn chain_request_serde_defaults_astrology_root_and_zero_modes() {
    // Exercise chain.rs L61-L75 serde default functions
    let minimal = json!({
        "profile": PlayerProfile::default(),
        "target": { "Item": { "item_id": "log" } },
        "mode": "SteadyState"
    });
    let req: ChainRequest =
        serde_json::from_value(minimal).expect("deserialize minimal ChainRequest");
    assert_eq!(req.stage1_trials, 150);
    assert_eq!(req.stage2_trials, 2_000);
    assert_eq!(req.seed, 0x4D49_325F_4348_4149);
    assert!((req.steady_state_hours - 1.0).abs() < 1e-12);

    // Exercise chain.rs L6036-L6049 (Astrology constellation root) & L10729-L10738 / L11073-L11082
    let mut c = GameCatalog::default();
    c.skills
        .insert(ASTROLOGY.into(), skill(ASTROLOGY, "Astrology", false));
    c.currencies.insert(GP.into(), currency(GP));
    c.astrology_constellations.insert(
        "const_star".into(),
        AstrologyConstellation {
            id: "const_star".into(),
            display_name: "Starlight".into(),
            icon: String::new(),
            category: None,
            base_experience: 40.0,
            base_interval: 3000.0,
            base_knowledge: 5.0,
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

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 10);
    let runner = runner_for(c);

    let target = ChainTarget::SkillAction(SkillActionTarget::Astrology {
        constellation_id: "const_star".into(),
    });
    let rep = run_chain(
        &runner,
        &base_chain_req(p.clone(), target.clone(), CalcMode::TargetDuration(0.25)),
        &SimJobToken::new(),
    )
    .expect("astrology chain");
    assert!(rep.root.source_label.contains("Astrology: Starlight"));
    assert!(rep.xp_by_skill.get(ASTROLOGY).copied().unwrap_or(0.0) > 0.0);

    // Unknown constellation errors cleanly
    let bad = run_chain(
        &runner,
        &base_chain_req(
            p.clone(),
            ChainTarget::SkillAction(SkillActionTarget::Astrology {
                constellation_id: "no_such_const".into(),
            }),
            CalcMode::TargetDuration(1.0),
        ),
        &SimJobToken::new(),
    );
    assert!(matches!(bad, Err(SimError::InvalidTarget(_))));

    // Zero duration (L10729-L10738) and zero XP (L11073-L11082) return 0 output / 0 hours
    let z_dur = run_chain(
        &runner,
        &base_chain_req(p.clone(), target.clone(), CalcMode::TargetDuration(0.0)),
        &SimJobToken::new(),
    )
    .expect("zero duration");
    assert_eq!(z_dur.active_hours, 0.0);
    assert_eq!(z_dur.output_quantity, 0.0);

    let z_xp = run_chain(
        &runner,
        &base_chain_req(
            p,
            target,
            CalcMode::TargetXp {
                skill_id: Some(ASTROLOGY.into()),
                xp_gain: 0.0,
            },
        ),
        &SimJobToken::new(),
    )
    .expect("zero xp");
    assert_eq!(z_xp.active_hours, 0.0);
    assert_eq!(z_xp.output_quantity, 0.0);
}

// ============================================================================
// 2. chain.rs: Firemaking recipe yield/pres (L9218-L9257), ItemUpgrade surplus +
//    routed currency (L8352-L8369), MasteryGuildReward claim (L8437-L8451),
//    and chain/sales.rs L17 missing catalog item
// ============================================================================

#[test]
fn chain_firemaking_item_upgrade_surplus_mastery_guild_reward_and_sales_missing_item() {
    let mut c = GameCatalog::default();
    for (id, name) in [
        (WOODCUTTING, "Woodcutting"),
        (FIREMAKING, "Firemaking"),
        (SMITHING, "Smithing"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.currencies.insert(GP.into(), currency(GP));
    c.currencies.insert(SC.into(), currency(SC));
    c.items
        .insert("log".into(), item("log", 10, Default::default()));
    c.items
        .insert("ash".into(), item("ash", 5, Default::default()));
    c.items
        .insert("ingot".into(), item("ingot", 20, Default::default()));
    c.items.insert(
        "plated_ingot".into(),
        item("plated_ingot", 50, Default::default()),
    );
    c.items
        .insert("relic".into(), item("relic", 100, Default::default()));
    c.items.insert(
        "final_blade".into(),
        item("final_blade", 200, Default::default()),
    );

    let mut wc_log = woodcutting_recipe("wc_log", "log", 2000.0, 15.0);
    wc_log.category = Some("MelvorBase:Trees".into());
    c.woodcutting_recipes.insert("wc_log".into(), wc_log);
    // Dangling woodcutting product not in catalog.items -> hits chain/sales.rs L17
    let mut wc_ghost = woodcutting_recipe("wc_ghost", "ghost_missing_item", 2000.0, 5.0);
    wc_ghost.category = Some("MelvorBase:Trees".into());
    c.woodcutting_recipes.insert("wc_ghost".into(), wc_ghost);

    // Firemaking recipe with category + subcategory producing ash from logs (L9218-L9257)
    c.firemaking_recipes.insert(
        "fm_ash".into(),
        FiremakingRecipe {
            id: "fm_ash".into(),
            display_name: "Burn Log".into(),
            icon: String::new(),
            category: Some("fm_cat".into()),
            subcategory: Some("fm_sub".into()),
            base_experience: 30.0,
            base_interval: 2000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "log".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "ash".into(),
                quantity: 2,
                chance: 1.0,
                is_collectable: false,
            }],
            currency_reward: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // ItemUpgrade producing quantity_per_upgrade=3 with both GP and SC costs (L8352-L8369)
    c.item_upgrades.insert(
        "up_plated".into(),
        ItemUpgrade {
            id: "up_plated".into(),
            upgraded_item: "plated_ingot".into(),
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "ingot".into(),
                    quantity: 1,
                }],
                currencies: vec![
                    CurrencyQty {
                        currency_id: GP.into(),
                        quantity: 25,
                    },
                    CurrencyQty {
                        currency_id: SC.into(),
                        quantity: 5,
                    },
                ],
            },
            quantity_per_upgrade: 3,
            root_items: vec!["ingot".into()],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Final recipe needing 2 plated_ingot (forces 1 upgrade producing 3 => surplus 1)
    c.artisan_recipes.insert(
        "make_blade".into(),
        basic_artisan(
            "make_blade",
            SMITHING,
            "final_blade",
            1,
            vec![("plated_ingot", 2)],
            vec![],
            2000.0,
        ),
    );

    // MasteryGuildBonus rewarding 1 relic (L8437-L8451)
    c.mastery_guild_bonuses.insert(
        "mg_relic_bonus".into(),
        MasteryGuildBonus {
            id: "mg_relic_bonus".into(),
            skill_id: Some(WOODCUTTING.into()),
            display_name: "Guild Relic".into(),
            requirements: vec![],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![ItemQty {
                    item_id: "relic".into(),
                    quantity: 1,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: SC.into(),
                    quantity: 10,
                }],
                bonuses: None,
            },
        },
    );

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    p.owned_pool.set_bank_quantity("ingot", 10);
    p.owned_pool.set_currency(GP, 10); // shortfall -> triggers sales::currency_sources + wc_ghost check
    p.owned_pool.set_currency(SC, 20);

    let runner = runner_for(c);

    // 1) Firemaking chain (TargetQuantity)
    let fm_rep = run_chain(
        &runner,
        &base_chain_req(p.clone(), item_target("ash"), CalcMode::TargetQuantity(10)),
        &SimJobToken::new(),
    )
    .expect("firemaking ash");
    assert!(fm_rep.output_quantity >= 10.0);
    assert!(fm_rep.xp_by_skill.get(FIREMAKING).copied().unwrap_or(0.0) > 0.0);

    // 2) ItemUpgrade as child producing surplus (3 made, 2 demanded) + GP funding
    let mut blade_req = base_chain_req(
        p.clone(),
        item_target("final_blade"),
        CalcMode::TargetQuantity(1),
    );
    blade_req.fund_gp = true;
    let blade_rep =
        run_chain(&runner, &blade_req, &SimJobToken::new()).expect("blade via item upgrade");
    assert!(
        blade_rep.output_quantity >= 1.0,
        "blade_rep qty={} warnings={:?} root={:?}",
        blade_rep.output_quantity,
        blade_rep.warnings,
        blade_rep.root.source_id
    );
    let up_node = blade_rep
        .root
        .children
        .iter()
        .find(|n| n.item_id == "plated_ingot")
        .expect("plated_ingot upgrade child");
    assert!(up_node.qty_produced >= 3.0);
    assert!(up_node.qty_farmed >= 2.0);
    assert!(up_node.direct_gp_cost >= 25.0);

    // 3) MasteryGuildReward claim (L8437-L8451 & L1897-L1901) via explicit pin
    let mut relic_req = base_chain_req(p, item_target("relic"), CalcMode::TargetQuantity(1));
    relic_req.node_overrides.insert(
        "relic".into(),
        ChainNodeOverride {
            source_id: Some("mastery_guild:mg_relic_bonus".into()),
            ..Default::default()
        },
    );
    let relic_rep =
        run_chain(&runner, &relic_req, &SimJobToken::new()).expect("mastery guild reward relic");
    assert!((relic_rep.output_quantity - 1.0).abs() < 1e-6);
    assert_eq!(relic_rep.active_hours, 0.0);
}

// ============================================================================
// 3. chain.rs: Non-SelfSustain item & currency cycle breaking (L6712-L6752) +
//    pinned override cycle detection (L5105-L5115)
// ============================================================================

#[test]
fn chain_cycle_breaking_item_currency_and_pinned_override() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.skills
        .insert(FIREMAKING.into(), skill(FIREMAKING, "Firemaking", false));
    c.currencies.insert(GP.into(), currency(GP));
    c.currencies.insert(SC.into(), currency(SC));
    c.items
        .insert("item_a".into(), item("item_a", 5, Default::default()));
    c.items
        .insert("item_b".into(), item("item_b", 5, Default::default()));

    // Cycle: item_a <- item_b <- item_a (for pinned-override cycle L5105-L5115 & L6224-L6229)
    c.artisan_recipes.insert(
        "a_from_b".into(),
        basic_artisan(
            "a_from_b",
            SMITHING,
            "item_a",
            1,
            vec![("item_b", 1)],
            vec![],
            1000.0,
        ),
    );
    c.artisan_recipes.insert(
        "b_from_a".into(),
        basic_artisan(
            "b_from_a",
            SMITHING,
            "item_b",
            1,
            vec![("item_a", 1)],
            vec![],
            1000.0,
        ),
    );
    // Direct self-consuming recipe for explicit SkillAction root -> hits expand_dag_node L6712-L6752 (is_currency=false)!
    c.artisan_recipes.insert(
        "self_a".into(),
        basic_artisan(
            "self_a",
            SMITHING,
            "item_a",
            2,
            vec![("item_a", 1)],
            vec![],
            1000.0,
        ),
    );
    c.woodcutting_recipes.insert(
        "wc_a".into(),
        woodcutting_recipe("wc_a", "item_a", 2000.0, 10.0),
    );

    // Direct Firemaking recipe with id=SC and currency cost SC -> pushes SC into ancestor_items,
    // then expands currency child SC -> hits expand_dag_node L6712-L6752 (is_currency=true)!
    c.firemaking_recipes.insert(
        SC.into(),
        FiremakingRecipe {
            id: SC.into(),
            display_name: "Burn SC".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: SC.into(),
                    quantity: 5,
                }],
            },
            products: vec![],
            currency_reward: Some(CurrencyQty {
                currency_id: SC.into(),
                quantity: 10,
            }),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Non-recipe shop fallback for SC so L6712-L6752 finds a non-cyclic currency candidate
    c.shop_purchases.insert(
        "buy_sc_gp".into(),
        ShopPurchase {
            id: "buy_sc_gp".into(),
            display_name: "Buy SC".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: SC.into(),
                    quantity: 10,
                }],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    p.owned_pool.set_bank_quantity("item_a", 10);
    p.owned_pool.set_bank_quantity("item_b", 10);
    p.owned_pool.set_currency(SC, 50);
    p.owned_pool.set_currency(GP, 500);
    let runner = runner_for(c);

    // 1) Pinned override cycle detection (hits L5105-L5115 & L6224-L6229)
    let mut pin_req = base_chain_req(
        p.clone(),
        item_target("item_a"),
        CalcMode::TargetQuantity(2),
    );
    pin_req.use_bank_for_submaterials = false;
    pin_req.node_overrides.insert(
        "item_a".into(),
        ChainNodeOverride {
            source_id: Some("recipe:MelvorBase:Smithing:a_from_b".into()),
            ..Default::default()
        },
    );
    pin_req.node_overrides.insert(
        "item_a/item_b".into(),
        ChainNodeOverride {
            source_id: Some("recipe:MelvorBase:Smithing:b_from_a".into()),
            ..Default::default()
        },
    );
    let pin_rep = run_chain(&runner, &pin_req, &SimJobToken::new()).expect("pinned cycle fallback");
    let b_node = pin_rep
        .root
        .children
        .iter()
        .find(|n| n.item_id == "item_b")
        .expect("item_b child");
    assert!(b_node.cycle_detected);

    // 2) Direct SkillAction item cycle -> hits expand_dag_node L6712-L6752 (is_currency=false)
    let mut item_cyc_req = base_chain_req(
        p.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: "self_a".into(),
            alternative_reward_mode_id: None,
        }),
        CalcMode::TargetQuantity(2),
    );
    item_cyc_req.use_bank_for_submaterials = false;
    let item_cyc_rep =
        run_chain(&runner, &item_cyc_req, &SimJobToken::new()).expect("direct item cycle");
    let nested_a = item_cyc_rep
        .root
        .children
        .iter()
        .find(|n| n.item_id == "item_a")
        .expect("nested item_a");
    assert!(nested_a.cycle_detected);
    assert_eq!(nested_a.source_id, "gather:MelvorBase:Woodcutting:wc_a");

    // 3) Direct Firemaking currency cycle -> hits expand_dag_node L6712-L6752 (is_currency=true)
    let mut curr_cyc_req = base_chain_req(
        p,
        ChainTarget::SkillAction(SkillActionTarget::Firemaking {
            recipe_id: SC.into(),
        }),
        CalcMode::TargetQuantity(2),
    );
    curr_cyc_req.use_bank_for_submaterials = false;
    let curr_cyc_rep =
        run_chain(&runner, &curr_cyc_req, &SimJobToken::new()).expect("direct currency cycle");
    let nested_sc = curr_cyc_rep
        .root
        .children
        .iter()
        .find(|n| n.item_id == SC)
        .expect("nested SC");
    assert!(nested_sc.cycle_detected);
    assert_eq!(nested_sc.source_id, "shop:buy_sc_gp");
}

// ============================================================================
// 4. chain.rs: Wallet-covered currency cost with repeatable DungeonReward source
//    (L4540-L4567, L2176-L2188)
// ============================================================================

#[test]
fn chain_wallet_covered_currency_cost_with_dungeon_reward_and_best_afk_objective() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.items.insert(
        "sword1".into(),
        sword(
            "sword1",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            40.0,
            2000.0,
        ),
    );
    c.items
        .insert("badge".into(), item("badge", 10, Default::default()));

    // Weak dungeon enemy giving fixed SC reward (hits L2176-L2188 DungeonReward fixed_currencies)
    c.items
        .insert("heal_food".into(), food_item("heal_food", 50, 1));
    c.enemies
        .insert("gob".into(), enemy("gob", 10, 1, 1, 0.0, 3000.0));
    let mut rew = DropPool::default();
    rew.fixed_currencies.push(CurrencyRange {
        currency_id: SC.into(),
        min_quantity: 500,
        max_quantity: 500,
    });
    c.dungeons
        .insert("dung_sc".into(), dungeon("dung_sc", vec!["gob"], 0, rew));

    // Recipe costing 10 SC (wallet has 500 SC => shortfall_u64 == 0!) + competing slower recipe
    c.artisan_recipes.insert(
        "badge_sc".into(),
        basic_artisan(
            "badge_sc",
            SMITHING,
            "badge",
            1,
            vec![],
            vec![(SC, 10)],
            2000.0,
        ),
    );
    c.artisan_recipes.insert(
        "badge_sc_slow".into(),
        basic_artisan(
            "badge_sc_slow",
            SMITHING,
            "badge",
            1,
            vec![],
            vec![(SC, 50)],
            4000.0,
        ),
    );

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 40);
    p.owned_pool.set_currency(SC, 500);
    let mut combat_lo = SkillLoadout::default();
    combat_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "sword1".into());
    combat_lo.food = Some(ConsumableSlotConfig::new(
        "heal_food",
        DepletionMode::Infinite,
    ));
    p.skill_loadouts.insert(COMBAT.into(), combat_lo);

    let runner = runner_for(c);
    // ObjectiveMetric::BestAfkSchedule + TargetQuantity => price_order == false, shortfall_u64 == 0
    // => hits chain.rs L4540-L4567 & L2176-L2188!
    let mut req = base_chain_req(p.clone(), item_target("badge"), CalcMode::TargetQuantity(3));
    req.objective = ObjectiveMetric::BestAfkSchedule;
    req.use_bank_for_submaterials = true;
    let rep = run_chain(&runner, &req, &SimJobToken::new()).expect("badge afk");
    assert!(rep.output_quantity >= 3.0);
    assert_eq!(rep.root.source_id, "recipe:MelvorBase:Smithing:badge_sc");

    // SteadyState on badge to exercise L4611-L4650 currency time-pruning path
    let mut ss_req = base_chain_req(p, item_target("badge"), CalcMode::SteadyState);
    ss_req.fund_gp = true;
    let ss_rep = run_chain(&runner, &ss_req, &SimJobToken::new()).expect("badge steady state");
    assert!(
        ss_rep.output_quantity > 0.0,
        "ss_rep qty={} warnings={:?} root={:?}",
        ss_rep.output_quantity,
        ss_rep.warnings,
        ss_rep.root.source_id
    );
}

// ============================================================================
// 5. chain.rs: SlayerMaster PrayerPoints + Food SelfSustain (L7114-L7130, L8750-L8786),
//    combat target skill fallbacks (L10972-L11039), and chain/root_access.rs L71-L73
// ============================================================================

#[test]
fn chain_slayer_self_sustain_prayer_food_and_combat_skill_fallbacks_and_root_access_errors() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.currencies.insert(PRAYER_PTS.into(), currency(PRAYER_PTS));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));

    c.items.insert(
        "bone".into(),
        item(
            "bone",
            2,
            ItemCapabilities {
                bury: Some(BuryCapability {
                    currency_gain: CurrencyQty {
                        currency_id: PRAYER_PTS.into(),
                        quantity: 25,
                    },
                }),
                ..Default::default()
            },
        ),
    );
    c.woodcutting_recipes.insert(
        "gather_bone".into(),
        woodcutting_recipe("gather_bone", "bone", 1000.0, 5.0),
    );

    c.items.insert("bread".into(), food_item("bread", 40, 2));
    c.woodcutting_recipes.insert(
        "gather_bread".into(),
        woodcutting_recipe("gather_bread", "bread", 1000.0, 5.0),
    );

    // Active prayer costing 2 PrayerPoints per attack
    c.prayers.insert(
        "pray_might".into(),
        Prayer {
            id: "pray_might".into(),
            display_name: "Might".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:PrayerSlot1".into(),
            bonuses: Some(mod_bundle(vec![comp_mod(
                "MelvorBase:Attack",
                "FlatMeleeStrengthBonus",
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

    // Weapons for fallback testing (non-weapon slot, bow, staff, unknown type)
    c.items.insert(
        "offhand_dagger".into(),
        sword(
            "offhand_dagger",
            "MelvorBase:Offhand",
            "MelvorBase:Melee",
            35.0,
            2000.0,
        ),
    );
    c.items.insert(
        "test_bow".into(),
        sword(
            "test_bow",
            "MelvorBase:Weapon",
            "CustomBowType",
            35.0,
            2000.0,
        ),
    );
    c.items.insert(
        "test_staff".into(),
        sword(
            "test_staff",
            "MelvorBase:Weapon",
            "CustomStaffType",
            35.0,
            2000.0,
        ),
    );
    c.items.insert(
        "test_club".into(),
        sword(
            "test_club",
            "MelvorBase:Weapon",
            "CustomClubType",
            35.0,
            2000.0,
        ),
    );

    // Special stances: HP-only XP, empty-XP Ranged, empty-XP Magic
    c.attack_stances.insert(
        "stance_hp_only".into(),
        AttackStance {
            id: "stance_hp_only".into(),
            display_name: "HP Only".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Hitpoints".into(),
                experience_per_damage: 0.2,
            }],
        },
    );
    c.attack_stances.insert(
        "stance_ranged_noxp".into(),
        AttackStance {
            id: "stance_ranged_noxp".into(),
            display_name: "Ranged NoXP".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Ranged".into(),
            evasion_stat: "MelvorBase:RangedDefenceBonus".into(),
            accuracy_stat: "MelvorBase:RangedAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![],
        },
    );
    c.attack_stances.insert(
        "stance_magic_noxp".into(),
        AttackStance {
            id: "stance_magic_noxp".into(),
            display_name: "Magic NoXP".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Magic".into(),
            evasion_stat: "MelvorBase:MagicDefenceBonus".into(),
            accuracy_stat: "MelvorBase:MagicAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![],
        },
    );
    c.attack_stances.insert(
        "stance_neutral_noxp".into(),
        AttackStance {
            id: "stance_neutral_noxp".into(),
            display_name: "Neutral NoXP".into(),
            icon: String::new(),
            combat_style: "CustomNeutral".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![],
        },
    );
    // Allow custom stances on MelvorBase:Melee so resolve_combat_primary_skill selects them
    c.weapon_types
        .get_mut("MelvorBase:Melee")
        .unwrap()
        .stances
        .extend([
            "stance_hp_only".into(),
            "stance_ranged_noxp".into(),
            "stance_magic_noxp".into(),
        ]);
    c.weapon_types.insert(
        "CustomBowType".into(),
        WeaponType {
            id: "CustomBowType".into(),
            display_name: "CustomBow".into(),
            stances: vec!["stance_neutral_noxp".into()],
        },
    );
    c.weapon_types.insert(
        "CustomStaffType".into(),
        WeaponType {
            id: "CustomStaffType".into(),
            display_name: "CustomStaff".into(),
            stances: vec!["stance_neutral_noxp".into()],
        },
    );
    c.weapon_types.insert(
        "CustomClubType".into(),
        WeaponType {
            id: "CustomClubType".into(),
            display_name: "CustomClub".into(),
            stances: vec!["stance_neutral_noxp".into()],
        },
    );

    // Moderate enemy that hits the player so food_required > 0, and dies fast
    c.enemies.insert(
        "slay_mob".into(),
        enemy("slay_mob", 20, 25, 25, 20.0, 1500.0),
    );
    c.enemies.insert(
        "other_mob".into(),
        enemy("other_mob", 10, 1, 1, 0.0, 3000.0),
    );
    c.combat_areas.insert(
        "area_slay".into(),
        combat_area("area_slay", vec!["slay_mob"], 0),
    );
    c.slayer_masters.insert(
        "master1".into(),
        cov_fixtures::slayer_master("master1", vec!["area_slay"], vec![]),
    );

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 30);
    p.set_skill_level("MelvorBase:Hitpoints", 25);
    p.owned_pool.set_currency(PRAYER_PTS, 0);
    p.owned_pool.set_bank_quantity("bread", 0);

    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Offhand".into(), "offhand_dagger".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "bread",
        DepletionMode::SelfSustain,
    ));
    lo.prayers
        .insert("MelvorBase:PrayerSlot1".into(), "pray_might".into());
    lo.prayer_depletion_mode = DepletionMode::SelfSustain;
    p.skill_loadouts.insert(COMBAT.into(), lo);

    let runner = runner_for(c);

    // 1) SlayerCoins target with PrayerPoints + Food SelfSustain
    // Hits chain.rs L7114-L7130 (ss_currencies) AND L8750-L8786 (SlayerMaster PrayerPoints + food_peak)!
    let mut sc_req = base_chain_req(p.clone(), currency_target(SC), CalcMode::TargetQuantity(30));
    sc_req.use_bank_for_submaterials = false;
    let sc_rep = run_chain(&runner, &sc_req, &SimJobToken::new())
        .expect("slayer coins with self-sustain prayer & food");
    assert!(sc_rep.output_quantity >= 30.0);
    assert!(
        sc_rep.root.children.iter().any(|n| n.item_id == PRAYER_PTS),
        "expected SelfSustain PrayerPoints child node"
    );
    assert!(
        sc_rep.root.children.iter().any(|n| n.item_id == "bread"),
        "expected SelfSustain food child node"
    );

    // 2) Combat target-skill fallback branches (L10972-L11039) via TargetXp on Enemy
    let mut p_base = p.clone();
    p_base.owned_pool.set_currency(PRAYER_PTS, 10_000);
    p_base.owned_pool.set_bank_quantity("bread", 1_000);
    for (slot, wep, stance, expected_skill) in [
        (
            "MelvorBase:Offhand",
            "offhand_dagger",
            Some("stance_hp_only"),
            "MelvorBase:Hitpoints",
        ),
        (
            "MelvorBase:Weapon",
            "offhand_dagger",
            Some("stance_ranged_noxp"),
            "MelvorBase:Ranged",
        ),
        (
            "MelvorBase:Weapon",
            "offhand_dagger",
            Some("stance_magic_noxp"),
            "MelvorBase:Magic",
        ),
        (
            "MelvorBase:Weapon",
            "test_bow",
            Some("stance_neutral_noxp"),
            "MelvorBase:Ranged",
        ),
        (
            "MelvorBase:Weapon",
            "test_staff",
            Some("stance_neutral_noxp"),
            "MelvorBase:Magic",
        ),
        (
            "MelvorBase:Weapon",
            "test_club",
            Some("stance_neutral_noxp"),
            "MelvorBase:Attack",
        ),
    ] {
        let mut prof = p_base.clone();
        let mut kit = SkillLoadout::default();
        kit.equipment.insert(slot.into(), wep.into());
        kit.attack_stance = stance.map(Into::into);
        kit.food = Some(ConsumableSlotConfig::new("bread", DepletionMode::Infinite));
        prof.skill_loadouts.insert(COMBAT.into(), kit);
        let req = base_chain_req(
            prof,
            ChainTarget::Combat(CombatTarget::Enemy("other_mob".into())),
            CalcMode::TargetLevel {
                skill_id: None,
                target_level: 1,
            },
        );
        let rep = run_chain(&runner, &req, &SimJobToken::new()).expect("combat fallback");
        assert_eq!(
            rep.target_skill_id.as_deref(),
            Some(expected_skill),
            "weapon={wep} stance={stance:?}"
        );
    }

    // 3) chain/root_access.rs L71 & L73: unknown area and enemy not in area
    let err_area = run_chain(
        &runner,
        &base_chain_req(
            p_base.clone(),
            ChainTarget::Combat(CombatTarget::EnemyInArea {
                enemy_id: "slay_mob".into(),
                area_id: "missing_area".into(),
            }),
            CalcMode::TargetQuantity(1),
        ),
        &SimJobToken::new(),
    );
    assert!(
        matches!(err_area, Err(SimError::InvalidTarget(ref m)) if m.contains("unknown combat area"))
    );

    let err_not_in = run_chain(
        &runner,
        &base_chain_req(
            p_base,
            ChainTarget::Combat(CombatTarget::EnemyInArea {
                enemy_id: "other_mob".into(),
                area_id: "area_slay".into(),
            }),
            CalcMode::TargetQuantity(1),
        ),
        &SimJobToken::new(),
    );
    assert!(
        matches!(err_not_in, Err(SimError::InvalidTarget(ref m)) if m.contains("is not in area"))
    );
}

// ============================================================================
// 6. chain.rs MaxFromStock: Combat & Dungeon root (L11745-L11777), Passive root
//    with byproduct/compost/deplete consumable (L11693-L11739), preserved currency
//    + item refund (L11305-L11438), and chain/stock.rs + openables + pricing + mix
// ============================================================================

#[test]
fn chain_max_from_stock_combat_dungeon_passive_shortages_and_openables() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(HUNTING.into(), skill(HUNTING, "Hunting", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.currencies.insert(PRAYER_PTS.into(), currency(PRAYER_PTS));

    // Combat setup for MaxFromStock enemy + dungeon
    c.items.insert(
        "iron_sword".into(),
        sword(
            "iron_sword",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            45.0,
            2000.0,
        ),
    );
    c.items.insert("apple".into(), food_item("apple", 30, 1));
    c.items
        .insert("gem".into(), item("gem", 50, Default::default()));
    let mut mob = enemy("mfs_mob", 15, 20, 20, 15.0, 2000.0);
    mob.drops.fixed_items.push(ItemRange {
        item_id: "gem".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert("mfs_mob".into(), mob);
    c.combat_areas.insert(
        "mfs_area".into(),
        combat_area("mfs_area", vec!["mfs_mob"], 0),
    );
    let mut drew = DropPool::default();
    drew.fixed_items.push(ItemRange {
        item_id: "gem".into(),
        min_quantity: 2,
        max_quantity: 2,
    });
    c.dungeons.insert(
        "mfs_dung".into(),
        dungeon("mfs_dung", vec!["mfs_mob"], 0, drew),
    );

    // Farming setup for MaxFromStock passive root (compost + deplete toolbelt consumable)
    c.items
        .insert("seed".into(), item("seed", 1, Default::default()));
    c.items
        .insert("crop".into(), item("crop", 5, Default::default()));
    c.items.insert(
        "compost".into(),
        item(
            "compost",
            2,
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
    c.toolbelt_slots.insert(
        "farm_belt".into(),
        ToolbeltSlot {
            id: "farm_belt".into(),
            display_name: "Farm Belt".into(),
            skill_id: Some(FARMING.into()),
            fits_type: "farm_charm".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "farm_charm".into(),
        item(
            "farm_charm",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "farm_charm".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![comp_mod(
                        "MelvorBase:FarmingAction",
                        "DoublingChance",
                        0.1,
                    )])),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:FarmingRecipeHarvested".into(),
                        data: json!({ "Chance": 1.0 }),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.farming_categories
        .insert("allot".into(), farming_category("allot", true, true));
    c.farming_plots
        .insert("plot1".into(), farming_plot("plot1", "allot"));
    c.farming_recipes.insert(
        "grow_crop".into(),
        farming_recipe("grow_crop", "allot", "seed", "crop", 600_000.0),
    );

    // Hunting setup for trapless animal (chain/stock.rs L85-L94) + missing trap shortage (L881-L884)
    c.items
        .insert("pelt".into(), item("pelt", 10, Default::default()));
    c.items.insert(
        "snare".into(),
        item(
            "snare",
            5,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "snare_type".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.woodcutting_recipes.insert(
        "gather_snare".into(),
        woodcutting_recipe("gather_snare", "snare", 2000.0, 5.0),
    );
    c.hunting_animals.insert(
        "rabbit".into(),
        HuntingAnimal {
            id: "rabbit".into(),
            display_name: "Rabbit".into(),
            icon: String::new(),
            location: "forest".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("snare_type".into()),
            base_experience: 20.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "pelt".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Recipe with high currency cost -> MaxFromStock currency shortage (chain/stock.rs L915-L919)
    // plus openable chest with drop_table (chain/stock.rs L618, L639-L640 & chain/openables.rs)
    c.items
        .insert("dust".into(), item("dust", 2, Default::default()));
    c.items
        .insert("junk".into(), item("junk", 1, Default::default()));
    c.items.insert(
        "chest".into(),
        item(
            "chest",
            10,
            ItemCapabilities {
                openable: Some(OpenableCapability {
                    always_drops: vec![ItemQty {
                        item_id: "dust".into(),
                        quantity: 1,
                    }],
                    drop_table: vec![
                        WeightedItemDrop {
                            item_id: "dust".into(),
                            min_quantity: 1,
                            max_quantity: 3,
                            weight: 50.0,
                        },
                        WeightedItemDrop {
                            item_id: "junk".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: 50.0,
                        },
                        WeightedItemDrop {
                            item_id: "junk".into(),
                            min_quantity: 0,
                            max_quantity: 0,
                            weight: 0.0,
                        },
                    ],
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.items
        .insert("gold_bar".into(), item("gold_bar", 20, Default::default()));
    c.artisan_recipes.insert(
        "smelt_gold".into(),
        basic_artisan(
            "smelt_gold",
            SMITHING,
            "gold_bar",
            1,
            vec![("dust", 2)],
            vec![(GP, 100)],
            1500.0,
        ),
    );
    // Preserved craft with 80% preservation via equipment bonus -> triggers bank_return/crafted_surplus refunds (L11305-L11438)
    c.items.insert(
        "pres_ring".into(),
        equip_item(
            "pres_ring",
            10,
            "MelvorBase:Head",
            None,
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:ArtisanAction",
                "PreservationChance",
                0.80,
            )])),
            None,
        ),
    );

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    p.owned_pool.set_bank_quantity("apple", 10);
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    clo.food = Some(ConsumableSlotConfig::new("apple", DepletionMode::Deplete));
    p.skill_loadouts.insert(COMBAT.into(), clo);

    p.farming.unlocked_plots.insert("plot1".into());
    p.farming.default_compost_item = Some("compost".into());
    p.farming.plot_assignments.insert(
        "plot1".into(),
        FarmingPlotAssignment {
            auto_plant: true,
            auto_harvest: true,
            auto_compost: true,
            auto_water: true,
            selected_compost_item_id: Some("compost".into()),
            ..Default::default()
        },
    );
    let mut flo = SkillLoadout::default();
    flo.toolbelt.insert("farm_belt".into(), "farm_charm".into());
    flo.extra_consumables.insert(
        "farm_belt".into(),
        ConsumableSlotConfig::new("farm_charm", DepletionMode::Deplete),
    );
    p.skill_loadouts.insert(FARMING.into(), flo);
    p.owned_pool.set_bank_quantity("seed", 4);
    p.owned_pool.set_bank_quantity("compost", 4);
    p.owned_pool.set_bank_quantity("farm_charm", 2);

    let runner = runner_for(c);

    // 1) MaxFromStock on Combat Enemy (L11745-L11777)
    let mfs_enemy = run_chain(
        &runner,
        &base_chain_req(
            p.clone(),
            ChainTarget::Combat(CombatTarget::Enemy("mfs_mob".into())),
            CalcMode::MaxFromStock,
        ),
        &SimJobToken::new(),
    )
    .expect("MaxFromStock enemy");
    assert!(mfs_enemy.output_quantity > 0.0);

    // 2) MaxFromStock on Dungeon (L11745-L11777 DungeonClears branch)
    let mfs_dung = run_chain(
        &runner,
        &base_chain_req(
            p.clone(),
            ChainTarget::Combat(CombatTarget::Dungeon("mfs_dung".into())),
            CalcMode::MaxFromStock,
        ),
        &SimJobToken::new(),
    )
    .expect("MaxFromStock dungeon");
    assert!(mfs_dung.output_quantity > 0.0);

    // 3) MaxFromStock on Passive Farming root (L11709-L11739 compost + deplete consumable)
    let mfs_farm = run_chain(
        &runner,
        &base_chain_req(
            p.clone(),
            ChainTarget::Passive(PassiveTarget::Farming {
                recipe_id: "grow_crop".into(),
            }),
            CalcMode::MaxFromStock,
        ),
        &SimJobToken::new(),
    )
    .expect("MaxFromStock farming");
    assert!(mfs_farm.output_quantity >= 8.0);
    assert!(
        mfs_farm
            .root
            .consumables
            .iter()
            .any(|c| c.item_id == "compost" && c.total_consumed > 0.0)
    );
    assert!(
        mfs_farm
            .root
            .consumables
            .iter()
            .any(|c| c.item_id == "farm_charm" && c.total_consumed > 0.0)
    );

    // 4) Trapless Hunting (chain/stock.rs L85-L94)
    let mut p_trapless = p.clone();
    let mut hlo = SkillLoadout::default();
    hlo.trap = Some(ConsumableSlotConfig::new(
        "snare",
        DepletionMode::SelfSustain,
    ));
    hlo.trapless_enabled = true;
    p_trapless.skill_loadouts.insert(HUNTING.into(), hlo);
    let mfs_trapless = run_chain(
        &runner,
        &base_chain_req(
            p_trapless,
            ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: "rabbit".into(),
            }),
            CalcMode::SteadyState,
        ),
        &SimJobToken::new(),
    )
    .expect("trapless hunting");
    assert!(mfs_trapless.output_quantity > 0.0);

    // 5) MaxFromStock on Hunting with SelfSustain trap, 0 snares, non-convertible trap source -> L881-L884
    let mut p_notrap = p.clone();
    let mut hlo2 = SkillLoadout::default();
    hlo2.trap = Some(ConsumableSlotConfig::new(
        "snare",
        DepletionMode::SelfSustain,
    ));
    hlo2.trapless_enabled = false;
    p_notrap.skill_loadouts.insert(HUNTING.into(), hlo2);
    let mfs_notrap = run_chain(
        &runner,
        &base_chain_req(
            p_notrap,
            ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: "rabbit".into(),
            }),
            CalcMode::MaxFromStock,
        ),
        &SimJobToken::new(),
    )
    .expect("MaxFromStock missing trap");
    assert!(
        mfs_notrap
            .warnings
            .iter()
            .any(|w| w.contains("Stock a compatible trap")),
        "warnings: {:?}",
        mfs_notrap.warnings
    );

    // 6) MaxFromStock on recipe with insufficient GP -> chain/stock.rs L915-L919
    let mut p_nogp = p.clone();
    p_nogp.owned_pool.set_bank_quantity("dust", 10);
    p_nogp.owned_pool.set_currency(GP, 10); // < 100
    let mfs_nogp = run_chain(
        &runner,
        &base_chain_req(p_nogp, item_target("gold_bar"), CalcMode::MaxFromStock),
        &SimJobToken::new(),
    )
    .expect("MaxFromStock insufficient GP");
    assert_eq!(mfs_nogp.output_quantity, 0.0);
    assert!(
        mfs_nogp
            .warnings
            .iter()
            .any(|w| w.contains("could not cover")),
        "warnings: {:?}",
        mfs_nogp.warnings
    );

    // 7) MaxFromStock via openable chests + 80% preservation -> exercises openables, pricing, preserved currency/item refunds
    let mut p_pres = p;
    p_pres.owned_pool.set_bank_quantity("chest", 10);
    p_pres.owned_pool.set_bank_quantity("dust", 3);
    p_pres.owned_pool.set_currency(GP, 500);
    let mut slo = SkillLoadout::default();
    slo.equipment
        .insert("MelvorBase:Head".into(), "pres_ring".into());
    p_pres.skill_loadouts.insert(SMITHING.into(), slo);
    let mfs_open = run_chain(
        &runner,
        &base_chain_req(p_pres, item_target("gold_bar"), CalcMode::MaxFromStock),
        &SimJobToken::new(),
    )
    .expect("MaxFromStock openable + preservation");
    assert!(mfs_open.output_quantity >= 5.0);
}

// ============================================================================
// 7. chain/order.rs: Large order projection (> QUOTE_LIMIT=500) on SlayerMaster
//    with Deplete prayer + ammo + food, Dungeon loot, and Skill currency income
// ============================================================================

#[test]
fn chain_order_projection_slayer_dungeon_and_skill_currency_income() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.currencies.insert(PRAYER_PTS.into(), currency(PRAYER_PTS));
    c.skills
        .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));

    c.items.insert(
        "shortbow".into(),
        sword(
            "shortbow",
            "MelvorBase:Weapon",
            "MelvorBase:Bow",
            60.0,
            1500.0,
        ),
    );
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
    c.items.insert("cake".into(), food_item("cake", 50, 1));
    c.items
        .insert("dung_gem".into(), item("dung_gem", 10, Default::default()));
    c.prayers.insert(
        "pray_range".into(),
        Prayer {
            id: "pray_range".into(),
            display_name: "Eagle".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:PrayerSlot1".into(),
            bonuses: None,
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

    let mut mob = enemy("proj_mob", 5, 1, 1, 0.0, 3000.0);
    mob.drops.fixed_items.push(ItemRange {
        item_id: "dung_gem".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert("proj_mob".into(), mob);
    c.combat_areas.insert(
        "proj_area".into(),
        combat_area("proj_area", vec!["proj_mob"], 0),
    );
    c.slayer_masters.insert(
        "proj_master".into(),
        cov_fixtures::slayer_master("proj_master", vec!["proj_area"], vec![]),
    );
    let mut drew = DropPool::default();
    drew.fixed_items.push(ItemRange {
        item_id: "dung_gem".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.dungeons.insert(
        "proj_dung".into(),
        dungeon("proj_dung", vec!["proj_mob"], 0, drew),
    );

    // Thieving currency source with a Deplete toolbelt consumable -> hits chain/order.rs L420-L425
    c.toolbelt_slots.insert(
        "thief_slot".into(),
        ToolbeltSlot {
            id: "thief_slot".into(),
            display_name: "Glove Slot".into(),
            skill_id: Some(THIEVING.into()),
            fits_type: "thief_glove".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "gloves".into(),
        item(
            "gloves",
            2,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "thief_glove".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![comp_mod(
                        "MelvorBase:ThievingAction",
                        "FlatCurrencyReward",
                        1.0,
                    )])),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:ActionComplete".into(),
                        data: json!({ "Chance": 1.0 }),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.thieving_recipes.insert(
        "pick_man".into(),
        ThievingRecipe {
            id: "pick_man".into(),
            display_name: "Man".into(),
            icon: String::new(),
            category: "town".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 2,
                max_quantity: 2,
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

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 60);
    p.owned_pool.set_currency(PRAYER_PTS, 100_000);
    p.owned_pool.set_bank_quantity("arrow", 100_000);
    p.owned_pool.set_bank_quantity("cake", 10_000);
    p.owned_pool.set_bank_quantity("gloves", 100_000);

    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "shortbow".into());
    clo.equipment
        .insert("MelvorBase:Ammo".into(), "arrow".into());
    clo.ammo = Some(ConsumableSlotConfig::new("arrow", DepletionMode::Deplete));
    clo.food = Some(ConsumableSlotConfig::new("cake", DepletionMode::Deplete));
    clo.prayers
        .insert("MelvorBase:PrayerSlot1".into(), "pray_range".into());
    clo.prayer_depletion_mode = DepletionMode::Deplete;
    p.skill_loadouts.insert(COMBAT.into(), clo);

    let mut tlo = SkillLoadout::default();
    tlo.toolbelt.insert("thief_slot".into(), "gloves".into());
    tlo.extra_consumables.insert(
        "thief_slot".into(),
        ConsumableSlotConfig::new("gloves", DepletionMode::Deplete),
    );
    p.skill_loadouts.insert(THIEVING.into(), tlo);

    let runner = runner_for(c);

    // 1) Large SlayerCoins order (> QUOTE_LIMIT=500) -> hits chain/order.rs L156, L192, L226-L228, L258-L260, L266
    let sc_rep = run_chain(
        &runner,
        &base_chain_req(
            p.clone(),
            currency_target(SC),
            CalcMode::TargetQuantity(5_000),
        ),
        &SimJobToken::new(),
    )
    .expect("large slayer coins projection");
    assert!(sc_rep.output_quantity >= 5_000.0);

    // 2) Large Dungeon loot order -> hits chain/order.rs L397 (result.dungeon_clears)
    let mut dung_req = base_chain_req(
        p.clone(),
        item_target("dung_gem"),
        CalcMode::TargetQuantity(1_200),
    );
    dung_req.node_overrides.insert(
        "dung_gem".into(),
        ChainNodeOverride {
            source_id: Some("dungeon:proj_dung".into()),
            ..Default::default()
        },
    );
    let dung_rep =
        run_chain(&runner, &dung_req, &SimJobToken::new()).expect("large dungeon loot projection");
    assert!(dung_rep.output_quantity >= 1_200.0);

    // 3) Large GP currency order via Thieving with Deplete gloves -> hits chain/order.rs L420-L425
    let mut gp_req = base_chain_req(p, currency_target(GP), CalcMode::TargetQuantity(3_000));
    gp_req.use_bank_for_submaterials = false;
    gp_req.node_overrides.insert(
        GP.into(),
        ChainNodeOverride {
            source_id: Some("gather:MelvorBase:Thieving:pick_man".into()),
            ..Default::default()
        },
    );
    let gp_rep =
        run_chain(&runner, &gp_req, &SimJobToken::new()).expect("large thieving GP projection");
    assert!(gp_rep.output_quantity >= 3_000.0);
}

// ============================================================================
// 8. chain/slots.rs (Ranching blocker advice), chain/displacement.rs (ranching +
//    grain mill displacement + lethal_oneshot_warning propagation), chain/access.rs
// ============================================================================

#[test]
fn chain_slots_ranching_blockers_displacement_and_thieving_access() {
    let (mut c, mut p) = simple_ranching_catalog();
    add_combat_foundation(&mut c);
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));

    // Second animal ("sheep") requiring a locked enclosure (for chain/slots.rs L84, L118, L121-L122)
    c.items
        .insert("wool".into(), item("wool", 5, Default::default()));
    c.ranching_animals.insert(
        "sheep".into(),
        RanchingAnimal {
            id: "sheep".into(),
            display_name: "Sheep".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 3_600_000.0,
            lifespan_interval: 100.0 * 3_600_000.0,
            product_interval: 600_000.0,
            base_variant: Some("var_base".into()),
            variants: vec![RanchingVariantRef {
                variant_id: "var_base".into(),
                weight: 1.0,
            }],
            products: vec![ItemQty {
                item_id: "wool".into(),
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
    c.ranching_enclosures.insert(
        "sheep_pen".into(),
        RanchingEnclosure {
            id: "sheep_pen".into(),
            display_name: "Sheep Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["sheep".into()],
            animal_limit: 2,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![req_level(RANCHING, 99)],
            display_requirements: vec![],
        },
    );

    // Give var_buff a global bonus so displacing land1 triggers displacement::replay!
    c.ranching_animal_variants.insert(
        "var_buff".into(),
        RanchingAnimalVariant {
            id: "var_buff".into(),
            display_name: "Buff Cow".into(),
            icon: String::new(),
            requirements: vec![],
            self_bonuses: vec![],
            global_bonuses: Some(mod_bundle(vec![comp_mod(
                "MelvorBase:Hitpoints",
                "FlatMaxHitpoints",
                50.0,
            )])),
        },
    );

    // GrainMill + Ranching + Combat chain to hit chain/displacement.rs L24, L49, L81-L83
    c.items
        .insert("grain".into(), item("grain", 1, Default::default()));
    c.items
        .insert("flour".into(), item("flour", 2, Default::default()));
    c.items
        .insert("cheese_bread".into(), food_item("cheese_bread", 20, 5));
    c.grain_mills.insert(
        "mill1".into(),
        GrainMill {
            id: "mill1".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            storage_items: vec!["grain".into()],
            requirements: vec![],
        },
    );
    c.grain_mill_recipes.insert(
        "mill_flour".into(),
        GrainMillRecipe {
            id: "mill_flour".into(),
            display_name: "Mill Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 5.0,
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 2,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "grain".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "bake_cheese_bread".into(),
        basic_artisan(
            "bake_cheese_bread",
            SMITHING,
            "cheese_bread",
            2,
            vec![("flour", 1), ("milk", 1)],
            vec![],
            1000.0,
        ),
    );
    // Heavy hitter enemy that triggers lethal_oneshot_warning (hits > max_hp)
    c.items.insert(
        "poke_sword".into(),
        sword(
            "poke_sword",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            200.0,
            1000.0,
        ),
    );
    c.items
        .insert("trophy".into(), item("trophy", 10, Default::default()));
    let mut boss = enemy("oneshot_boss", 5, 1, 99, 500.0, 5000.0);
    boss.drops.fixed_items.push(ItemRange {
        item_id: "trophy".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert("oneshot_boss".into(), boss);
    c.combat_areas.insert(
        "boss_area".into(),
        combat_area("boss_area", vec!["oneshot_boss"], 0),
    );

    // Thieving access with non-toolbelt recipe + override_cfg loadout (chain/access.rs L760-L761)
    // and duplicate toolbelt item requirement with higher min_quantity (chain/access.rs L310)
    c.items
        .insert("loot".into(), item("loot", 5, Default::default()));
    c.items.insert(
        "lockpick".into(),
        item(
            "lockpick",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "thief_pick".into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:ActionComplete".into(),
                        data: json!({ "Chance": 1.0 }),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.toolbelt_slots.insert(
        "pick_slot".into(),
        ToolbeltSlot {
            id: "pick_slot".into(),
            display_name: "Pick".into(),
            skill_id: Some(THIEVING.into()),
            fits_type: "thief_pick".into(),
            unlock_requirements: vec![],
        },
    );
    c.thieving_recipes.insert(
        "thief_plain".into(),
        ThievingRecipe {
            id: "thief_plain".into(),
            display_name: "Plain Target".into(),
            icon: String::new(),
            category: "town".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "loot".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 100.0,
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
    c.thieving_recipes.insert(
        "thief_dup_req".into(),
        ThievingRecipe {
            id: "thief_dup_req".into(),
            display_name: "Vault".into(),
            icon: String::new(),
            category: "town".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "loot".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 100.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: THIEVING.into(),
                    item_id: "lockpick".into(),
                    quantity: 1,
                },
            }],
            access_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: THIEVING.into(),
                    item_id: "lockpick".into(),
                    quantity: 3,
                },
            }],
            display_requirements: vec![],
        },
    );

    set_all_levels(&c, &mut p, 50);
    p.set_skill_level("MelvorBase:Hitpoints", 10);
    p.owned_pool.set_bank_quantity("grain", 100);
    p.owned_pool.set_bank_quantity("lockpick", 50);
    p.ranching.enclosures.get_mut("land1").unwrap().animals = vec![RanchingAnimalSlot {
        animal_id: "cow".into(),
        variant_id: Some("var_buff".into()),
        count: 1,
    }];
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "poke_sword".into());
    clo.food = Some(ConsumableSlotConfig::new(
        "cheese_bread",
        DepletionMode::SelfSustain,
    ));
    p.skill_loadouts.insert(COMBAT.into(), clo);

    let runner = runner_for(c);

    // 1) Sheep has no built pen (pen1 houses cow, sheep_pen requires Ranching 99) -> chain/slots.rs L84, L118, L121-L122
    let mut sheep_req = base_chain_req(
        p.clone(),
        ChainTarget::Passive(PassiveTarget::Ranching {
            animal_id: "sheep".into(),
            target_item_id: None,
        }),
        CalcMode::TargetQuantity(5),
    );
    sheep_req.preview_locked = true;
    let sheep_rep = run_chain(&runner, &sheep_req, &SimJobToken::new()).expect("sheep blocker");
    assert!(
        sheep_rep
            .warnings
            .iter()
            .any(|w| w.contains("Build Sheep Pen")),
        "warnings: {:?}",
        sheep_rep.warnings
    );

    // 2) Trophy via boss with SelfSustain cheese_bread (from GrainMill flour + displaced Ranching cow)
    // Hits chain/displacement.rs L24 (GrainMill), L49 (ranching land), L81-L83 (lethal_oneshot_warning)
    let mut disp_req = base_chain_req(
        p.clone(),
        item_target("trophy"),
        CalcMode::TargetQuantity(2),
    );
    disp_req.displace_global_buffs = Some(true);
    disp_req.use_bank_for_submaterials = false;
    let disp_rep = run_chain(&runner, &disp_req, &SimJobToken::new()).expect("displacement replay");
    assert!(disp_rep.lethal_oneshot_warning);

    // 3) Thieving override with loadout on plain recipe (chain/access.rs L760-L761)
    // and dup toolbelt req (chain/access.rs L310)
    let mut t_req = base_chain_req(p.clone(), item_target("loot"), CalcMode::TargetQuantity(2));
    let mut custom_tlo = SkillLoadout::default();
    custom_tlo
        .toolbelt
        .insert("pick_slot".into(), "lockpick".into());
    custom_tlo.extra_consumables.insert(
        "pick_slot".into(),
        ConsumableSlotConfig::new("lockpick", DepletionMode::Deplete),
    );
    t_req.node_overrides.insert(
        "loot".into(),
        ChainNodeOverride {
            source_id: Some("gather:MelvorBase:Thieving:thief_plain".into()),
            loadout: Some(custom_tlo.clone()),
            ..Default::default()
        },
    );
    let t_rep = run_chain(&runner, &t_req, &SimJobToken::new())
        .expect("thieving plain with override loadout");
    assert!(t_rep.output_quantity >= 2.0);

    let mut t_dup_req = base_chain_req(
        p,
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "thief_dup_req".into(),
        }),
        CalcMode::TargetQuantity(2),
    );
    t_dup_req
        .profile
        .skill_loadouts
        .insert(THIEVING.into(), custom_tlo);
    let t_dup_rep =
        run_chain(&runner, &t_dup_req, &SimJobToken::new()).expect("thieving dup toolbelt req");
    assert!(t_dup_rep.output_quantity >= 2.0);
}

// ============================================================================
// 9. passive.rs: Repeating schedule with offline cap (L492-L506, L642-L706) +
//    PassiveDemand builders & double_option serde (L55-L82, L250-L277) +
//    partition warnings & manual slot clamping/wave packing (L2096-L2275)
// ============================================================================

#[test]
fn passive_repeating_schedule_offline_cap_fast_forward_builders_and_partition_warnings() {
    // Exercise double_option::serialize / deserialize + default_true + builders (L55-L82, L250-L277)
    let d_some = PassiveDemand::farming("r1", 10)
        .with_water(true)
        .with_compost(Some("comp1".into()))
        .with_loadout(SkillLoadout::default());
    let j1 = serde_json::to_string(&d_some).expect("serialize Some(Some)");
    let d1: PassiveDemand = serde_json::from_str(&j1).expect("deserialize Some(Some)");
    assert_eq!(d1.compost_override, Some(Some("comp1".into())));
    assert_eq!(d1.water_override, Some(true));
    assert!(d1.loadout_override.is_some());

    let d_null = PassiveDemand::farming("r1", 10).with_compost(None);
    let j2 = serde_json::to_string(&d_null).expect("serialize Some(None)");
    let d2: PassiveDemand = serde_json::from_str(&j2).expect("deserialize Some(None)");
    assert_eq!(d2.compost_override, Some(None));

    // Minimal JSON triggers default_true (L55-L57)
    let d_min: PassiveDemand = serde_json::from_value(json!({
        "demand_id": "d_min",
        "target": { "Farming": { "recipe_id": "r1" } },
        "target_quantity": 5
    }))
    .expect("deserialize minimal PassiveDemand");
    assert!(d_min.use_treats);
    assert!(d_min.assume_infinite_inputs);

    // Repeating schedule with offline cap smaller than blocks + long grow time spanning multiple cycles
    // Hits passive.rs L492-L506 (active_wall_hours_under_schedule) & L642-L706 (advance_passive_timer fast-forward!)
    let mut c = GameCatalog::default();
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.currencies.insert(GP.into(), currency(GP));
    c.items
        .insert("s1".into(), item("s1", 1, Default::default()));
    c.items
        .insert("p1".into(), item("p1", 5, Default::default()));
    c.items
        .insert("p2".into(), item("p2", 5, Default::default()));
    c.farming_categories
        .insert("cat1".into(), farming_category("cat1", true, true));
    c.farming_plots
        .insert("plot1".into(), farming_plot("plot1", "cat1"));
    c.farming_plots
        .insert("plot2".into(), farming_plot("plot2", "cat1"));
    // 10h grow interval with Repeating([4.0, 8.0]) and offline cap 2.0h => only 4h active per 12h cycle!
    c.farming_recipes.insert(
        "long_crop".into(),
        farming_recipe("long_crop", "cat1", "s1", "p1", 10.0 * 3_600_000.0),
    );
    c.farming_recipes.insert(
        "crop2".into(),
        farming_recipe("crop2", "cat1", "s1", "p2", 3_600_000.0),
    );
    c.farming_recipes.insert(
        "distillery_crop".into(),
        farming_recipe(
            "distillery_crop",
            "MelvorBase:Distillery",
            "s1",
            "p1",
            3_600_000.0,
        ),
    );
    let c = finalize(c);

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    p.farming.unlocked_plots.insert("plot1".into());
    p.farming.unlocked_plots.insert("plot2".into());
    p.offline_cap_hours = Some(2.0);
    p.farming.plot_assignments.insert(
        "plot1".into(),
        FarmingPlotAssignment {
            auto_plant: true,
            auto_harvest: true,
            ..Default::default()
        },
    );
    let sched = AfkSchedule::Repeating(vec![4.0, 8.0]);
    let demands = vec![PassiveDemand::farming("long_crop", 4).with_slot_override(1)];
    let plan = partition_passive_slots(&c, &p, &demands, &sched, false);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7);
    let out = simulate_passive_trial(&c, &p, &plan, &mut rng);
    assert!(out.products.get("p1").copied().unwrap_or(0) >= 4);
    assert!(
        out.passive_wall_hours >= 48.0,
        "expected capped repeating wall time >= 48h, got {}",
        out.passive_wall_hours
    );

    // Partition warnings: unknown farming/grain_mill/ranching, Distillery excluded,
    // manual slot_override clamping, and manual overrides consuming all plots (L2096-L2275)
    let warn_demands = vec![
        PassiveDemand::farming("no_such_farm", 5),
        PassiveDemand::farming("distillery_crop", 5),
        PassiveDemand::grain_mill("no_such_mill", 5),
        PassiveDemand::ranching("no_such_animal", None, 5),
        PassiveDemand::farming("long_crop", 2).with_slot_override(5), // clamped to 2
        PassiveDemand::farming("crop2", 2), // auto demand forced into sequential wave 1
    ];
    let wplan = partition_passive_slots(&c, &p, &warn_demands, &AfkSchedule::Continuous, false);
    assert!(
        wplan
            .warnings
            .iter()
            .any(|w| w.contains("not found in catalog") && w.contains("no_such_farm"))
    );
    assert!(
        wplan
            .warnings
            .iter()
            .any(|w| w.contains("unavailable/Tier-1 excluded"))
    );
    assert!(
        wplan
            .warnings
            .iter()
            .any(|w| w.contains("Grain Mill recipe `no_such_mill`"))
    );
    assert!(
        wplan
            .warnings
            .iter()
            .any(|w| w.contains("Ranching animal `no_such_animal`"))
    );
    assert!(wplan.warnings.iter().any(|w| w.contains("clamped to 2")));
    assert_eq!(wplan.allocations[5].sequential_wave, 1);
}

// ============================================================================
// 10. passive.rs: Farming unwatered_fallback (L4892-L4909), replant consumable
//     depletion rebuild (L4203-L4233, L4865-L4872), auto-plant rollback (L5140-L5147),
//     BonusesWhenGrown warning (L4250-L4253), and ConsumesOn filters (L3800-L4010)
// ============================================================================

#[test]
fn passive_farming_unwatered_fallback_compost_depletion_rollback_and_consumes_on_filters() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.currencies.insert(GP.into(), currency(GP));
    c.items
        .insert("seed".into(), item("seed", 1, Default::default()));
    c.items
        .insert("crop".into(), item("crop", 5, Default::default()));
    c.items
        .insert("wine".into(), item("wine", 2, Default::default()));
    c.items.insert(
        "compost".into(),
        item(
            "compost",
            2,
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

    // Toolbelt slots: one unlocked, one locked (hits L3800-L3819)
    c.toolbelt_slots.insert(
        "slot_open".into(),
        ToolbeltSlot {
            id: "slot_open".into(),
            display_name: "Open".into(),
            skill_id: Some(FARMING.into()),
            fits_type: "charm_t".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "slot_locked".into(),
        ToolbeltSlot {
            id: "slot_locked".into(),
            display_name: "Locked".into(),
            skill_id: Some(FARMING.into()),
            fits_type: "charm_t".into(),
            unlock_requirements: vec![req_level(FARMING, 99)],
        },
    );
    // Consumable with non-matching filter branches (L3972-L4010) followed by matching trigger
    c.items.insert(
        "plant_charm".into(),
        item(
            "plant_charm",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "charm_t".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![comp_mod(
                        "MelvorBase:FarmingAction",
                        "FlatProductQuantity",
                        1.0,
                    )])),
                    can_equip_quantity: true,
                    consumes_on: vec![
                        TypedData {
                            kind: "MelvorBase:FarmingRecipePlanted".into(),
                            data: json!({ "Recipe": "wrong_recipe", "Chance": 1.0 }),
                        },
                        TypedData {
                            kind: "MelvorBase:FarmingRecipePlanted".into(),
                            data: json!({ "Category": "wrong_cat", "Chance": 1.0 }),
                        },
                        TypedData {
                            kind: "MelvorBase:FarmingRecipePlanted".into(),
                            data: json!({ "Plot": "wrong_plot", "Chance": 1.0 }),
                        },
                        TypedData {
                            kind: "MelvorBase:FarmingRecipePlanted".into(),
                            data: json!({ "Animal": "wrong_animal", "Chance": 1.0 }),
                        },
                        TypedData {
                            kind: "MelvorBase:FarmingRecipePlanted".into(),
                            data: json!({ "Item": "wrong_item", "Chance": 1.0 }),
                        },
                        TypedData {
                            kind: "MelvorBase:FarmingRecipePlanted".into(),
                            data: json!({ "MinQuantity": 999.0, "Chance": 1.0 }),
                        },
                        TypedData {
                            kind: "MelvorBase:FarmingRecipePlanted".into(),
                            data: json!({ "MaxQuantity": -1.0, "Chance": 1.0 }),
                        },
                        TypedData {
                            kind: "MelvorBase:FarmingRecipePlanted".into(),
                            data: json!({ "Recipe": "auto_crop", "Chance": 1.0 }),
                        },
                    ],
                }),
                ..Default::default()
            },
        ),
    );

    c.farming_categories
        .insert("allot".into(), farming_category("allot", true, true));
    c.farming_plots
        .insert("plot1".into(), farming_plot("plot1", "allot"));

    let mut rec = farming_recipe("auto_crop", "allot", "seed", "crop", 600_000.0);
    rec.automation_costs = CostBundle {
        items: vec![ItemQty {
            item_id: "wine".into(),
            quantity: 1,
        }],
        currencies: vec![CurrencyQty {
            currency_id: GP.into(),
            quantity: 5,
        }],
    };
    rec.free_auto_watering_requirements = vec![req_level(FARMING, 99)];
    c.farming_recipes.insert("auto_crop".into(), rec);

    let mut buff_rec = farming_recipe("buff_tree", "allot", "seed", "crop", 600_000.0);
    buff_rec.bonuses_when_grown = Some(mod_bundle(vec![comp_mod(
        "MelvorBase:FarmingAction",
        "FlatProductQuantity",
        1.0,
    )]));
    c.farming_recipes.insert("buff_tree".into(), buff_rec);

    let c = finalize(c);

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    p.farming.unlocked_plots.insert("plot1".into());
    p.farming.default_compost_item = Some("compost".into());
    p.farming.plot_assignments.insert(
        "plot1".into(),
        FarmingPlotAssignment {
            auto_plant: true,
            auto_harvest: true,
            auto_compost: true,
            auto_water: true,
            selected_compost_item_id: Some("compost".into()),
            ..Default::default()
        },
    );
    let mut flo = SkillLoadout::default();
    flo.toolbelt
        .insert("slot_open".into(), "plant_charm".into());
    flo.toolbelt
        .insert("slot_locked".into(), "plant_charm".into());
    flo.extra_consumables.insert(
        "slot_open".into(),
        ConsumableSlotConfig::new("plant_charm", DepletionMode::Deplete),
    );
    flo.extra_consumables.insert(
        "slot_locked".into(),
        ConsumableSlotConfig::new("plant_charm", DepletionMode::Deplete),
    );
    p.skill_loadouts.insert(FARMING.into(), flo);
    p.owned_pool.set_bank_quantity("seed", 20);
    p.owned_pool.set_bank_quantity("compost", 20);
    p.owned_pool.set_bank_quantity("wine", 4);
    p.owned_pool.set_bank_quantity("plant_charm", 3);
    p.owned_pool.set_currency(GP, 500);

    // 1) Finite inputs run: hits unwatered_fallback (L4892-L4909), replant_depleted rebuild (L4203-L4233, L4865-L4872),
    // and auto-plant wine exhaustion rollback (L5140-L5147)
    let d_fin = vec![PassiveDemand::farming("auto_crop", 25).with_assume_infinite_inputs(false)];
    let plan = partition_passive_slots(&c, &p, &d_fin, &AfkSchedule::Continuous, false);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(11);
    let out = simulate_passive_trial(&c, &p, &plan, &mut rng);
    assert!(out.products.get("crop").copied().unwrap_or(0) >= 25);
    assert_eq!(
        out.consumables_consumed.get("plant_charm").copied(),
        Some(3)
    );
    assert_eq!(out.automation_items_consumed.get("wine").copied(), Some(4));

    // 2) BonusesWhenGrown recipe with target_quantity > 0 and no duration cap -> L4250-L4253 warning
    let d_buff = vec![PassiveDemand::farming("buff_tree", 10)];
    let plan_buff = partition_passive_slots(&c, &p, &d_buff, &AfkSchedule::Continuous, false);
    let out_buff = simulate_passive_trial(&c, &p, &plan_buff, &mut rng);
    assert!(
        out_buff
            .warnings
            .iter()
            .any(|w| w.contains("BonusesWhenGrown")),
        "warnings: {:?}",
        out_buff.warnings
    );
}

// ============================================================================
// 11. passive.rs: Ranching first-pet XP consumable firing (L6740-L6761),
//     BreedTimer baby spawning (L6771-L6822), and repair exhaustion halt (L6942-L6977)
// ============================================================================

#[test]
fn passive_ranching_pet_xp_consumable_breeding_and_repair_exhaustion_halt() {
    let (mut c, mut p) = simple_ranching_catalog();
    c.toolbelt_slots.insert(
        "ranch_slot".into(),
        ToolbeltSlot {
            id: "ranch_slot".into(),
            display_name: "Ranch Charm".into(),
            skill_id: Some(RANCHING.into()),
            fits_type: "ranch_charm".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "xp_charm".into(),
        item(
            "xp_charm",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "ranch_charm".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![comp_mod(
                        "MelvorBase:RanchingAction",
                        "FlatHappiness",
                        0.1,
                    )])),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:GainExperience".into(),
                        data: json!({ "Chance": 1.0 }),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    let c = finalize(c);

    // Continuous schedule with manual_checkin_lag_hours > 0 so pet_t (L6740-L6742) & baby.wants_pets lag fire!
    p.ranching.manual_checkin_lag_hours = 0.25;
    let mut rlo = SkillLoadout::default();
    rlo.toolbelt.insert("ranch_slot".into(), "xp_charm".into());
    rlo.extra_consumables.insert(
        "ranch_slot".into(),
        ConsumableSlotConfig::new("xp_charm", DepletionMode::Deplete),
    );
    p.skill_loadouts.insert(RANCHING.into(), rlo);
    p.owned_pool.set_bank_quantity("xp_charm", 1);
    p.owned_pool.set_bank_quantity("treat_a", 500);

    // 1) Long duration (72h) with 2 happy animals (limit 4) -> petting triggers GainExperience consumable (L6748-L6761)
    // AND BreedTimer spawns baby animals (L6771-L6822)!
    let demands =
        vec![PassiveDemand::ranching("cow", Some("milk".into()), 0).with_duration_hours(72.0)];
    let plan = partition_passive_slots(&c, &p, &demands, &AfkSchedule::Continuous, false);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(123);
    let out = simulate_passive_trial(&c, &p, &plan, &mut rng);
    assert!(out.products.get("milk").copied().unwrap_or(0) > 0);
    assert_eq!(out.consumables_consumed.get("xp_charm").copied(), Some(1));
    assert!(
        out.ranching_pen_peaks.get("cow").copied().unwrap_or(0) >= 3,
        "expected breeding to grow herd from 2 to >= 3, peak={:?}",
        out.ranching_pen_peaks
    );

    // 2) Broken enclosure (maintenance=0.0) with 0 planks and 0 GP, finite inputs -> hits L6942-L6954 & L6973-L6977!
    let mut p_broken = p.clone();
    p_broken.owned_pool.set_bank_quantity("plank", 0);
    p_broken.owned_pool.set_bank_quantity("feed", 0);
    p_broken.owned_pool.set_currency(GP, 0);
    p_broken
        .ranching
        .enclosures
        .get_mut("land1")
        .unwrap()
        .animals[0]
        .count = 1;
    p_broken.ranching.snapshot = Some(RanchingSnapshot {
        maintenance_ticks: Some(1),
        food_ticks: Some(1),
        product_ticks: Some(1),
        treat_ticks: Some(1),
        lands: BTreeMap::from([(
            "land1".into(),
            RanchingLandSnapshot {
                enclosure_id: "pen1".into(),
                maintenance: 0.0,
                custom_ticks: Some(1),
                breed_ticks: None,
                animals: vec![RanchingAnimalSnapshot {
                    animal_id: "cow".into(),
                    variant_id: Some("var_base".into()),
                    active_treats: BTreeSet::new(),
                    is_sick: false,
                    hunger: 0.0,
                    safety: 0.0,
                    satisfaction: 0.0,
                    wants_pets: false,
                    pet_count: 1,
                    lifespan_ticks: 10_000.0,
                    variant_ticks: 10_000.0,
                    pet_ticks: 10_000.0,
                }],
            },
        )]),
    });
    let d_halt = vec![
        PassiveDemand::ranching("cow", Some("milk".into()), 100).with_assume_infinite_inputs(false),
    ];
    let plan_halt =
        partition_passive_slots(&c, &p_broken, &d_halt, &AfkSchedule::Continuous, false);
    let out_halt = simulate_passive_trial(&c, &p_broken, &plan_halt, &mut rng);
    assert!(
        out_halt
            .warnings
            .iter()
            .any(|w| w.contains("finite input/feed/repair stock exhausted")),
        "warnings: {:?}",
        out_halt.warnings
    );
}

// ============================================================================
// 12. schedule.rs & schedule/stock.rs & schedule/shop.rs: Slayer enemy_kits
//     finite shop filter (L1038-L1048, stock.rs L319-L337), combat fees (L1869-L1874,
//     L1428-L1431), PrayerPoints run_h (L2073-L2077, L2149-L2150), extra consumables
//     & ammo/rune labels (L374-L467)
// ============================================================================

#[test]
fn schedule_slayer_enemy_kits_shop_fees_prayer_and_consumable_labels() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.currencies.insert(PRAYER_PTS.into(), currency(PRAYER_PTS));

    // Weapon + Staff + Spell + Imbuement + Food + Consumable equipment
    c.items.insert(
        "s_sword".into(),
        sword(
            "s_sword",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            45.0,
            2000.0,
        ),
    );
    c.items.insert(
        "s_staff".into(),
        sword(
            "s_staff",
            "MelvorBase:Weapon",
            "MelvorBase:Staff",
            45.0,
            2000.0,
        ),
    );
    c.items
        .insert("air_rune".into(), item("air_rune", 1, Default::default()));
    c.items
        .insert("fire_rune".into(), item("fire_rune", 1, Default::default()));
    c.items.insert("fish".into(), food_item("fish", 50, 2));
    // Combat equipment with consumes_on -> hits schedule.rs L395-L398
    let mut ring = equip_item("ring_charge", 5, "MelvorBase:Head", None, None, None);
    ring.capabilities.equipment.as_mut().unwrap().consumes_on = vec![TypedData {
        kind: "MelvorBase:PlayerAttack".into(),
        data: json!({ "Chance": 1.0 }),
    }];
    c.items.insert("ring_charge".into(), ring);

    c.magic_spells.insert(
        "wind_bolt".into(),
        MagicSpell {
            id: "wind_bolt".into(),
            display_name: "Wind Bolt".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "Air".into(),
            stats: CombatStatsBlock::default(),
            rune_costs: vec![ItemQty {
                item_id: "air_rune".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    c.imbuements.insert(
        "fire_imbue".into(),
        Imbuement {
            id: "fire_imbue".into(),
            display_name: "Fire Imbue".into(),
            icon: String::new(),
            element: "Fire".into(),
            rune_costs: vec![ItemQty {
                item_id: "fire_rune".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            bonuses: None,
        },
    );
    c.prayers.insert(
        "pray_atk".into(),
        Prayer {
            id: "pray_atk".into(),
            display_name: "Pray Atk".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:PrayerSlot1".into(),
            bonuses: None,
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

    // Shop sells fish pack and air_rune pack so schedule/shop.rs + schedule.rs L1038-L1048 fire!
    c.shop_purchases.insert(
        "buy_fish".into(),
        ShopPurchase {
            id: "buy_fish".into(),
            display_name: "Fish Pack".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "fish".into(),
                    quantity: 10,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 5,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.shop_purchases.insert(
        "buy_air".into(),
        ShopPurchase {
            id: "buy_air".into(),
            display_name: "Air Rune Pack".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "air_rune".into(),
                    quantity: 50,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 5,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.enemies
        .insert("slay_e1".into(), enemy("slay_e1", 20, 20, 20, 15.0, 2000.0));
    c.enemies
        .insert("slay_e2".into(), enemy("slay_e2", 15, 10, 10, 5.0, 2500.0));
    c.combat_areas.insert(
        "slay_area1".into(),
        combat_area("slay_area1", vec!["slay_e1"], 0),
    );
    c.combat_areas.insert(
        "slay_area2".into(),
        combat_area("slay_area2", vec!["slay_e2"], 0),
    );
    // Slayer master with reroll_cost > 0 so draw.fees fires (schedule.rs L1869-L1874, L1428-L1431)
    let mut sm = cov_fixtures::slayer_master("sm_fee", vec!["slay_area1", "slay_area2"], vec![]);
    sm.reroll_cost = CurrencyQty {
        currency_id: GP.into(),
        quantity: 20,
    };
    c.slayer_masters.insert("sm_fee".into(), sm);

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 40);
    p.owned_pool.set_currency(GP, 50_000);
    p.owned_pool.set_currency(PRAYER_PTS, 100); // finite prayer points -> run_h < cap_h * 1.08 (L2073-L2077)
    p.owned_pool.set_bank_quantity("fish", 5);
    p.owned_pool.set_bank_quantity("air_rune", 50);
    p.owned_pool.set_bank_quantity("fire_rune", 500);
    p.owned_pool.set_bank_quantity("ring_charge", 500);

    let mut default_lo = SkillLoadout::default();
    default_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "s_sword".into());
    default_lo
        .equipment
        .insert("MelvorBase:Head".into(), "ring_charge".into());
    default_lo.food = Some(ConsumableSlotConfig::new(
        "fish",
        DepletionMode::SelfSustain,
    ));
    default_lo
        .prayers
        .insert("MelvorBase:PrayerSlot1".into(), "pray_atk".into());
    default_lo.prayer_depletion_mode = DepletionMode::Deplete;
    p.skill_loadouts.insert(COMBAT.into(), default_lo);

    // Enemy-specific loadout for slay_e2 uses staff + Deplete runes + fire imbuement!
    // Hits schedule.rs L1038-L1048 & schedule/stock.rs L319-L337!
    let mut e2_lo = SkillLoadout::default();
    e2_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "s_staff".into());
    e2_lo.magic_spell = Some("wind_bolt".into());
    e2_lo.magic_imbuement = Some("fire_imbue".into());
    e2_lo.rune_depletion_mode = DepletionMode::Deplete;
    e2_lo.food = Some(ConsumableSlotConfig::new(
        "fish",
        DepletionMode::SelfSustain,
    ));
    p.slayer_preferences
        .enemy_loadouts
        .insert("slay_e2".into(), e2_lo);

    let runner = runner_for(c);
    let mut req = base_chain_req(
        p,
        ChainTarget::Combat(CombatTarget::SlayerMaster("sm_fee".into())),
        CalcMode::AfkSchedule,
    );
    req.objective = ObjectiveMetric::BestAfkSchedule;
    req.afk_schedule = Some(AfkSchedule::Repeating(vec![2.0, 4.0]));
    req.stage2_trials = 6;

    let rep = run_chain(&runner, &req, &SimJobToken::new()).expect("slayer best afk schedule");
    let sched = rep
        .afk_schedule_report
        .as_ref()
        .expect("expected afk schedule report");
    assert_eq!(sched.blocks.len(), 2);
    assert!(sched.total_active_hours > 0.0);
}

// ============================================================================
// 13. schedule.rs & schedule/production.rs & schedule/shop.rs:
//     Continuous balanced blocks (start_reserve + halting & optional deplete),
//     t=0 passive arrival (L2677-L2682), Continuous slow-prep handoff (L3011-L3016),
//     >=9-block Repeating handoff (L3025-L3027), shop partial stock & scaling &
//     order merging, and SimJobToken cancellation
// ============================================================================

#[test]
fn schedule_continuous_balanced_blocks_handoffs_shop_merging_and_cancellation() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.currencies.insert(GP.into(), currency(GP));
    c.currencies.insert(SC.into(), currency(SC));

    c.items
        .insert("grain".into(), item("grain", 1, Default::default()));
    c.items
        .insert("flour".into(), item("flour", 2, Default::default()));
    c.items
        .insert("spice".into(), item("spice", 3, Default::default()));
    c.items
        .insert("salt".into(), item("salt", 3, Default::default()));
    c.items
        .insert("loaf".into(), item("loaf", 10, Default::default()));
    c.items
        .insert("seed".into(), item("seed", 1, Default::default()));
    c.items
        .insert("herb".into(), item("herb", 5, Default::default()));

    // Toolbelt consumable for optional deplete in Continuous balanced blocks (L2298-L2308)
    c.toolbelt_slots.insert(
        "smith_slot".into(),
        ToolbeltSlot {
            id: "smith_slot".into(),
            display_name: "Smith Charm".into(),
            skill_id: Some(SMITHING.into()),
            fits_type: "smith_charm".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "smith_pot".into(),
        item(
            "smith_pot",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "smith_charm".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![comp_mod(
                        "MelvorBase:ArtisanAction",
                        "DoublingChance",
                        0.1,
                    )])),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:ActionComplete".into(),
                        data: json!({ "Chance": 1.0 }),
                    }],
                }),
                ..Default::default()
            },
        ),
    );

    // Slow woodcutting grain gatherer (interval = 14h => 1/up_rate = 14h in 24h cycle -> 12h < 14h < 24h -> hits L3011-L3016!)
    c.woodcutting_recipes.insert(
        "slow_grain".into(),
        woodcutting_recipe("slow_grain", "grain", 14.0 * 3_600_000.0, 50.0),
    );
    // GrainMill with currency cost (hits schedule/production.rs L183-L185, L194)
    c.grain_mills.insert(
        "mill1".into(),
        GrainMill {
            id: "mill1".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            storage_items: vec!["grain".into()],
            requirements: vec![],
        },
    );
    c.grain_mill_recipes.insert(
        "mill_flour".into(),
        GrainMillRecipe {
            id: "mill_flour".into(),
            display_name: "Mill Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 5,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "grain".into(),
                    quantity: 1,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: SC.into(),
                    quantity: 2,
                }],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Dual-output shop pack providing BOTH spice AND salt (so demanding both in one quote merges orders -> schedule/shop.rs L460-L463!)
    c.shop_purchases.insert(
        "seasoning_pack".into(),
        ShopPurchase {
            id: "seasoning_pack".into(),
            display_name: "Seasoning Pack".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![
                    ItemQty {
                        item_id: "spice".into(),
                        quantity: 2,
                    },
                    ItemQty {
                        item_id: "salt".into(),
                        quantity: 2,
                    },
                ],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 20,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Loaf recipe uses flour (from GrainMill <- slow_grain), spice & salt (from shop pack), and smith_pot (optional deplete)
    c.artisan_recipes.insert(
        "bake_loaf".into(),
        basic_artisan(
            "bake_loaf",
            SMITHING,
            "loaf",
            1,
            vec![("flour", 1), ("spice", 3), ("salt", 1)],
            vec![],
            3_600_000.0,
        ),
    );

    // Farming crop already Ready at t=0 -> passive arrival at time <= 1e-8 -> schedule.rs L2677-L2682!
    c.farming_categories
        .insert("herbs".into(), farming_category("herbs", true, true));
    c.farming_plots
        .insert("hplot".into(), farming_plot("hplot", "herbs"));
    c.farming_recipes.insert(
        "grow_herb".into(),
        farming_recipe("grow_herb", "herbs", "seed", "herb", 3_600_000.0),
    );
    c.items
        .insert("tonic".into(), item("tonic", 20, Default::default()));
    c.artisan_recipes.insert(
        "brew_tonic".into(),
        basic_artisan(
            "brew_tonic",
            SMITHING,
            "tonic",
            1,
            vec![("herb", 1)],
            vec![],
            1_800_000.0,
        ),
    );

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    p.owned_pool.set_currency(GP, 100);
    p.owned_pool.set_currency(SC, 100);
    p.owned_pool.set_bank_quantity("spice", 2); // partial held stock -> schedule/shop.rs L84-L91
    p.owned_pool.set_bank_quantity("salt", 0);
    p.owned_pool.set_bank_quantity("smith_pot", 5);
    p.owned_pool.set_bank_quantity("seed", 10);

    let mut slo = SkillLoadout::default();
    slo.toolbelt.insert("smith_slot".into(), "smith_pot".into());
    slo.extra_consumables.insert(
        "smith_slot".into(),
        ConsumableSlotConfig::new("smith_pot", DepletionMode::Deplete),
    );
    p.skill_loadouts.insert(SMITHING.into(), slo);

    p.farming.unlocked_plots.insert("hplot".into());
    p.farming.plot_assignments.insert(
        "hplot".into(),
        FarmingPlotAssignment {
            crop: Some(FarmingCrop::Ready {
                item_id: "herb".into(),
                quantity: 4,
                regrows_remaining: 0,
            }),
            recipe_id: Some("grow_herb".into()),
            is_growing: Some(false),
            auto_plant: true,
            auto_harvest: true,
            ..Default::default()
        },
    );

    let runner = runner_for(c);

    // 1) Continuous mode slow-prep handoff (L3011-L3016) + Continuous balanced blocks (L2283-L2308) +
    //    shop partial stock (schedule/shop.rs L84-L91) + order merging (L460-L463) + passive override (production.rs L257-L260)
    let mut req_cont = base_chain_req(p.clone(), item_target("loaf"), CalcMode::AfkSchedule);
    req_cont.objective = ObjectiveMetric::BestAfkSchedule;
    req_cont.afk_schedule = Some(AfkSchedule::Continuous);
    req_cont.fund_gp = true;
    req_cont.stage2_trials = 6;
    req_cont.node_overrides.insert(
        "loaf/flour".into(),
        ChainNodeOverride {
            passive_slots: Some(1),
            water_override: Some(false),
            automated_override: Some(true),
            ..Default::default()
        },
    );
    let rep_cont =
        run_chain(&runner, &req_cont, &SimJobToken::new()).expect("continuous slow-prep + shop");
    assert!(rep_cont.afk_schedule_report.is_some());

    // 2) Repeating schedule with 9 blocks (> 8) -> hits schedule.rs L3025-L3027!
    let mut req_rep9 = req_cont.clone();
    req_rep9.afk_schedule = Some(AfkSchedule::Repeating(vec![2.0; 9]));
    let rep9 =
        run_chain(&runner, &req_rep9, &SimJobToken::new()).expect("repeating 9-block handoff");
    assert_eq!(rep9.afk_schedule_report.as_ref().unwrap().blocks.len(), 9);

    // 3) Ready-at-t=0 Farming crop feeding brew_tonic -> hits schedule.rs L2677-L2682!
    let mut req_t0 = base_chain_req(p, item_target("tonic"), CalcMode::AfkSchedule);
    req_t0.objective = ObjectiveMetric::BestAfkSchedule;
    req_t0.afk_schedule = Some(AfkSchedule::Repeating(vec![4.0, 4.0]));
    req_t0.stage2_trials = 6;
    let rep_t0 = run_chain(&runner, &req_t0, &SimJobToken::new()).expect("t=0 passive arrival");
    assert!(rep_t0.afk_schedule_report.is_some());

    // 4) Cancelled token returns SimError::Cancelled cleanly
    let cancel_tok = SimJobToken::new();
    cancel_tok.cancel();
    let res_cancel = run_chain(&runner, &req_cont, &cancel_tok);
    assert!(matches!(res_cancel, Err(SimError::Cancelled)));
}

// ============================================================================
// 14. chain.rs: CombatAreaReward currency (L2226-L2231, L2334-L2341), enemy
//     dropping own food (L3275-L3279), Hunting SteadyState bank projection &
//     Deplete/Infinite traps (chain/stock.rs L136, L145, L444; chain.rs L3849-L3886)
// ============================================================================

#[test]
fn chain_combat_area_reward_self_food_drop_and_hunting_bank_projection() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(HUNTING.into(), skill(HUNTING, "Hunting", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));

    c.items.insert(
        "blade".into(),
        sword(
            "blade",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            50.0,
            2000.0,
        ),
    );
    c.items.insert("meat".into(), food_item("meat", 40, 2));
    c.items
        .insert("hide".into(), item("hide", 10, Default::default()));
    c.items
        .insert("wood".into(), item("wood", 2, Default::default()));
    c.items.insert(
        "box_trap".into(),
        item(
            "box_trap",
            5,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "box_type".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    // Enemy drops meat (player's own equipped food!) -> hits chain.rs L3275-L3279
    // Also drop SC on boar because combat/mod.rs:745 does not roll CombatArea::rewards (reported bug).
    let mut boar = enemy("boar", 15, 20, 20, 15.0, 2000.0);
    boar.drops.fixed_items.push(ItemRange {
        item_id: "meat".into(),
        min_quantity: 2,
        max_quantity: 2,
    });
    boar.drops.fixed_currencies.push(CurrencyRange {
        currency_id: SC.into(),
        min_quantity: 15,
        max_quantity: 15,
    });
    c.enemies.insert("boar".into(), boar);

    // CombatArea with fixed_currencies reward -> hits chain.rs L2226-L2231, L2334-L2341
    let mut area = combat_area("boar_woods", vec!["boar"], 0);
    let mut area_rew = DropPool::default();
    area_rew.fixed_currencies.push(CurrencyRange {
        currency_id: SC.into(),
        min_quantity: 15,
        max_quantity: 15,
    });
    area.rewards = Some(area_rew);
    c.combat_areas.insert("boar_woods".into(), area);

    // Hunting animal producing 2 hides per catch (units_per_action > 1 -> batch_scale_for_demand L3878-L3886)
    c.woodcutting_recipes.insert(
        "wc_wood".into(),
        woodcutting_recipe("wc_wood", "wood", 1000.0, 10.0),
    );
    c.artisan_recipes.insert(
        "craft_trap".into(),
        basic_artisan(
            "craft_trap",
            SMITHING,
            "box_trap",
            1,
            vec![("wood", 1)],
            vec![],
            1000.0,
        ),
    );
    c.hunting_animals.insert(
        "fox".into(),
        HuntingAnimal {
            id: "fox".into(),
            display_name: "Fox".into(),
            icon: String::new(),
            location: "woods".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("box_type".into()),
            base_experience: 20.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "hide".into(),
                quantity: 2,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.items
        .insert("cloak".into(), item("cloak", 40, Default::default()));
    c.artisan_recipes.insert(
        "sew_cloak".into(),
        basic_artisan(
            "sew_cloak",
            SMITHING,
            "cloak",
            1,
            vec![("hide", 3)],
            vec![],
            1500.0,
        ),
    );

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 40);
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "blade".into());
    clo.food = Some(ConsumableSlotConfig::new(
        "meat",
        DepletionMode::SelfSustain,
    ));
    p.skill_loadouts.insert(COMBAT.into(), clo);

    let runner = runner_for(c);

    // 1) CombatAreaReward SC (pinned to combat_area:boar_woods to hit L2226-L2231, L2334-L2341)
    //    + enemy dropping own SelfSustain food (L3275-L3279)
    let mut p_boar = p.clone();
    p_boar.owned_pool.set_bank_quantity("meat", 50);
    let mut sc_req = base_chain_req(p_boar, currency_target(SC), CalcMode::TargetQuantity(30));
    sc_req.node_overrides.insert(
        SC.into(),
        ChainNodeOverride {
            source_id: Some("combat_area:boar_woods".into()),
            ..Default::default()
        },
    );
    let sc_rep = run_chain(&runner, &sc_req, &SimJobToken::new()).expect("combat area reward SC");
    assert!(sc_rep.output_quantity >= 30.0);
    assert_eq!(sc_rep.root.source_id, "combat_area:boar_woods");

    // 2) Hunting SteadyState with Deplete trap + large bank stack (chain/stock.rs L136, L145)
    let mut p_dep = p.clone();
    p_dep.owned_pool.set_bank_quantity("box_trap", 2_000);
    let mut hlo_dep = SkillLoadout::default();
    hlo_dep.trap = Some(ConsumableSlotConfig::new(
        "box_trap",
        DepletionMode::Deplete,
    ));
    p_dep.skill_loadouts.insert(HUNTING.into(), hlo_dep);
    let hunt_dep = run_chain(
        &runner,
        &base_chain_req(
            p_dep,
            ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: "fox".into(),
            }),
            CalcMode::SteadyState,
        ),
        &SimJobToken::new(),
    )
    .expect("hunting deplete bank projection");
    assert!(hunt_dep.output_quantity > 0.0);

    // 3) Hunting with Infinite trap in MaxFromStock (chain/stock.rs L444) + node override on hide
    let mut p_inf = p;
    let mut hlo_inf = SkillLoadout::default();
    hlo_inf.trap = Some(ConsumableSlotConfig::new(
        "box_trap",
        DepletionMode::Infinite,
    ));
    p_inf.skill_loadouts.insert(HUNTING.into(), hlo_inf.clone());
    p_inf.owned_pool.set_bank_quantity("wood", 5);
    let mut cloak_req = base_chain_req(p_inf, item_target("cloak"), CalcMode::TargetQuantity(2));
    cloak_req.node_overrides.insert(
        "cloak/hide".into(),
        ChainNodeOverride {
            loadout: Some(hlo_inf),
            ..Default::default()
        },
    );
    let cloak_rep =
        run_chain(&runner, &cloak_req, &SimJobToken::new()).expect("cloak via hunting override");
    assert!(cloak_rep.output_quantity >= 2.0);
}

// ============================================================================
// 15. chain/stock/pricing.rs, chain/stock/mix.rs, chain.rs preserved currency
//     + crafted surplus refunds (L7299-L7304, L11305-L11438), and MaxFromStock
//     passive byproduct (L11693-L11699)
// ============================================================================

#[test]
fn chain_stock_pricing_mix_preserved_refunds_and_passive_max_from_stock_byproduct() {
    let (mut c, mut p) = simple_ranching_catalog();
    add_combat_foundation(&mut c);
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.currencies.insert(SC.into(), currency(SC));

    // Give cow a second product ("manure") so MaxFromStock targeting milk hits byproduct deposit (chain.rs L11693-L11699)
    c.items
        .insert("manure".into(), item("manure", 2, Default::default()));
    c.ranching_animals
        .get_mut("cow")
        .unwrap()
        .products
        .push(ItemQty {
            item_id: "manure".into(),
            quantity: 1,
        });

    // Multi-step chain with:
    // - ore_a & ore_b (banked raw inputs) -> two unlocked recipes for bar (mix.rs!)
    // - flux (GP-shop-buyable -> pricing.rs is_gp_shop_buyable L242!)
    // - SC cost on bar_alt_curr (mix.rs L24 currency check!)
    // - High preservation (80%) on root plate costing bar + flux + SC -> preserved currency & item refunds!
    for id in ["ore_a", "ore_b", "bar", "flux", "plate"] {
        c.items.insert(id.into(), item(id, 10, Default::default()));
    }
    c.woodcutting_recipes.insert(
        "mine_a".into(),
        woodcutting_recipe("mine_a", "ore_a", 5000.0, 5.0),
    );
    c.woodcutting_recipes.insert(
        "mine_b".into(),
        woodcutting_recipe("mine_b", "ore_b", 5000.0, 5.0),
    );
    c.artisan_recipes.insert(
        "smelt_a".into(),
        basic_artisan(
            "smelt_a",
            SMITHING,
            "bar",
            1,
            vec![("ore_a", 1)],
            vec![],
            1500.0,
        ),
    );
    c.artisan_recipes.insert(
        "smelt_b".into(),
        basic_artisan(
            "smelt_b",
            SMITHING,
            "bar",
            1,
            vec![("ore_b", 1)],
            vec![(SC, 2)],
            2000.0,
        ),
    );
    c.shop_purchases.insert(
        "buy_flux".into(),
        ShopPurchase {
            id: "buy_flux".into(),
            display_name: "Buy Flux".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "flux".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Repeatable SC shop purchase so SteadyState can price and fund SC shortfalls too
    c.shop_purchases.insert(
        "buy_sc_for_plate".into(),
        ShopPurchase {
            id: "buy_sc_for_plate".into(),
            display_name: "Buy SC".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: SC.into(),
                    quantity: 10,
                }],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 5,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "forge_plate".into(),
        basic_artisan(
            "forge_plate",
            SMITHING,
            "plate",
            1,
            vec![("bar", 2), ("flux", 1)],
            vec![(SC, 5)],
            1500.0,
        ),
    );
    c.items.insert(
        "pres_hat".into(),
        equip_item(
            "pres_hat",
            10,
            "MelvorBase:Head",
            None,
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:ArtisanAction",
                "PreservationChance",
                0.80,
            )])),
            None,
        ),
    );

    set_all_levels(&c, &mut p, 50);
    p.owned_pool.set_bank_quantity("bar", 3); // partial banked intermediate -> spans_conversion!
    p.owned_pool.set_bank_quantity("ore_a", 6);
    p.owned_pool.set_bank_quantity("ore_b", 6);
    p.owned_pool.set_bank_quantity("flux", 4);
    p.owned_pool.set_currency(GP, 50_000);
    p.owned_pool.set_currency(SC, 40);
    let mut slo = SkillLoadout::default();
    slo.equipment
        .insert("MelvorBase:Head".into(), "pres_hat".into());
    p.skill_loadouts.insert(SMITHING.into(), slo);

    let runner = runner_for(c);

    // 1) SteadyState with use_bank_for_submaterials -> exercises pricing.rs (spans_conversion, is_gp_shop_buyable, needs_projection, exclude_unused)
    let mut ss_req = base_chain_req(p.clone(), item_target("plate"), CalcMode::SteadyState);
    ss_req.use_bank_for_submaterials = true;
    let ss_rep = run_chain(&runner, &ss_req, &SimJobToken::new()).expect("pricing steady state");
    assert!(ss_rep.output_quantity > 0.0);

    // 2) MaxFromStock on plate -> exercises mix.rs (dual smelt_a + smelt_b with SC cost) + preserved SC & item refunds!
    let mfs_plate = run_chain(
        &runner,
        &base_chain_req(p.clone(), item_target("plate"), CalcMode::MaxFromStock),
        &SimJobToken::new(),
    )
    .expect("max from stock plate mix");
    assert!(mfs_plate.output_quantity >= 5.0);

    // 3) MaxFromStock on Ranching cow targeting milk -> manure is deposited as byproduct (L11693-L11699)!
    p.owned_pool.set_bank_quantity("feed", 5);
    let mfs_cow = run_chain(
        &runner,
        &base_chain_req(
            p,
            ChainTarget::Passive(PassiveTarget::Ranching {
                animal_id: "cow".into(),
                target_item_id: Some("milk".into()),
            }),
            CalcMode::MaxFromStock,
        ),
        &SimJobToken::new(),
    )
    .expect("max from stock ranching byproduct");
    assert!(mfs_cow.output_quantity > 0.0);
    assert!(
        mfs_cow
            .root
            .byproducts_produced
            .get("manure")
            .copied()
            .unwrap_or(0.0)
            > 0.0
    );
}

// ============================================================================
// 16. passive.rs: Shared consumable sync depletion across 2 demands (L3869-L3882)
//     and Ranching maintenance decay repair_t check-in lag (L6602-L6603)
// ============================================================================

#[test]
fn passive_shared_consumable_sync_depletion_and_ranching_repair_lag() {
    let (mut c, mut p) = simple_ranching_catalog();
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.items
        .insert("s1".into(), item("s1", 1, Default::default()));
    c.items
        .insert("c1".into(), item("c1", 5, Default::default()));
    c.items
        .insert("c2".into(), item("c2", 5, Default::default()));
    c.toolbelt_slots.insert(
        "shared_slot".into(),
        ToolbeltSlot {
            id: "shared_slot".into(),
            display_name: "Shared".into(),
            skill_id: Some(FARMING.into()),
            fits_type: "shared_t".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "shared_charm".into(),
        item(
            "shared_charm",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "shared_t".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![comp_mod(
                        "MelvorBase:FarmingAction",
                        "FlatProductQuantity",
                        1.0,
                    )])),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:FarmingRecipePlanted".into(),
                        data: json!({ "Chance": 1.0 }),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.farming_categories
        .insert("allot".into(), farming_category("allot", true, true));
    c.farming_plots
        .insert("p1".into(), farming_plot("p1", "allot"));
    c.farming_plots
        .insert("p2".into(), farming_plot("p2", "allot"));
    c.farming_recipes.insert(
        "r1".into(),
        farming_recipe("r1", "allot", "s1", "c1", 600_000.0),
    );
    c.farming_recipes.insert(
        "r2".into(),
        farming_recipe("r2", "allot", "s1", "c2", 600_000.0),
    );
    let c = finalize(c);

    set_all_levels(&c, &mut p, 50);
    p.farming.unlocked_plots.insert("p1".into());
    p.farming.unlocked_plots.insert("p2".into());
    let mut flo = SkillLoadout::default();
    flo.toolbelt
        .insert("shared_slot".into(), "shared_charm".into());
    flo.extra_consumables.insert(
        "shared_slot".into(),
        ConsumableSlotConfig::new("shared_charm", DepletionMode::Deplete),
    );
    p.skill_loadouts.insert(FARMING.into(), flo);
    p.owned_pool.set_bank_quantity("shared_charm", 1); // 1st demand uses it; 2nd demand sync_with_shared_stocks strips it!

    // 1) Two sequential wave Farming demands sharing 1 shared_charm -> hits passive.rs L3869-L3882
    let demands = vec![
        PassiveDemand::farming("r1", 2).with_slot_override(2),
        PassiveDemand::farming("r2", 2),
    ];
    let plan = partition_passive_slots(&c, &p, &demands, &AfkSchedule::Continuous, false);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(99);
    let out = simulate_passive_trial(&c, &p, &plan, &mut rng);
    assert!(out.products.get("c1").copied().unwrap_or(0) >= 2);
    assert!(out.products.get("c2").copied().unwrap_or(0) >= 2);
    assert_eq!(
        out.consumables_consumed.get("shared_charm").copied(),
        Some(1)
    );

    // 2) Ranching with manual_checkin_lag_hours > 0 and maintenance decaying across 75% threshold -> hits passive.rs L6602-L6603!
    p.ranching.manual_checkin_lag_hours = 0.5;
    let r_demands =
        vec![PassiveDemand::ranching("cow", Some("milk".into()), 0).with_duration_hours(24.0)];
    let r_plan = partition_passive_slots(&c, &p, &r_demands, &AfkSchedule::Continuous, false);
    let r_out = simulate_passive_trial(&c, &p, &r_plan, &mut rng);
    assert!(r_out.products.get("milk").copied().unwrap_or(0) > 0);
}

// ============================================================================
// 17. schedule.rs & schedule/shop.rs & schedule/production.rs:
//     InvalidSchedule (L184), Passive/Currency targets (L196, L199),
//     toolbelt consumes_on auto-tracking (L374-L377), Continuous start_reserve
//     shortfall (L2267-L2274) + halting food deplete (L2283-L2293), food exhaustion
//     death (L1400-L1403), stochastic passive trial splitting (production.rs L160-L162),
//     shop-supplied passive consumable (L313-L315), coprime binary-search shop scaling
// ============================================================================

#[test]
fn schedule_errors_targets_halting_deplete_stochastic_passive_and_shop_scaling() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));

    c.items.insert(
        "hero_sword".into(),
        sword(
            "hero_sword",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            40.0,
            2000.0,
        ),
    );
    c.items.insert("berry".into(), food_item("berry", 15, 1));
    c.items
        .insert("seed".into(), item("seed", 1, Default::default()));
    c.items
        .insert("herb".into(), item("herb", 5, Default::default()));
    c.items
        .insert("spice".into(), item("spice", 3, Default::default()));
    c.items
        .insert("salt".into(), item("salt", 3, Default::default()));
    c.items
        .insert("rare_cat".into(), item("rare_cat", 50, Default::default()));
    c.items
        .insert("stew".into(), item("stew", 25, Default::default()));
    c.items
        .insert("wood".into(), item("wood", 2, Default::default()));

    // Toolbelt consumable with consumes_on (NOT put in extra_consumables -> hits schedule.rs L374-L377,
    // and also sold in shop -> hits schedule/production.rs L313-L315!)
    c.toolbelt_slots.insert(
        "farm_t_slot".into(),
        ToolbeltSlot {
            id: "farm_t_slot".into(),
            display_name: "Farm Tool".into(),
            skill_id: Some(FARMING.into()),
            fits_type: "farm_t".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "fert_charm".into(),
        item(
            "fert_charm",
            2,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "farm_t".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![comp_mod(
                        "MelvorBase:FarmingAction",
                        "DoublingChance",
                        0.50, // stochastic doubling splits passive trial ledgers (production.rs L160-L162)!
                    )])),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:FarmingRecipeHarvested".into(),
                        data: json!({ "Chance": 1.0 }),
                    }],
                }),
                ..Default::default()
            },
        ),
    );

    c.farming_categories
        .insert("allot".into(), farming_category("allot", true, true));
    c.farming_plots
        .insert("plot1".into(), farming_plot("plot1", "allot"));
    c.farming_recipes.insert(
        "grow_herb".into(),
        farming_recipe("grow_herb", "allot", "seed", "herb", 1_800_000.0),
    );

    // Shop sells spice (1 per buy), salt (1 per buy), and fert_charm (5 per buy)
    for (pid, iid, qty, gp) in [
        ("buy_spice", "spice", 1, 10),
        ("buy_salt", "salt", 1, 10),
        ("buy_fert", "fert_charm", 5, 10),
    ] {
        c.shop_purchases.insert(
            pid.into(),
            ShopPurchase {
                id: pid.into(),
                display_name: pid.into(),
                icon: String::new(),
                description: None,
                subcategory: "misc".into(),
                provides: ShopProvides {
                    items: vec![ItemQty {
                        item_id: iid.into(),
                        quantity: qty,
                    }],
                    currencies: vec![],
                    bonuses: None,
                },
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: GP.into(),
                        quantity: gp,
                    }],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }

    // Coprime needs (spice: 3, salt: 2 -> gcd(3,2)==1, scale>1 -> schedule/shop.rs L272-L282!)
    c.artisan_recipes.insert(
        "cook_stew".into(),
        basic_artisan(
            "cook_stew",
            SMITHING,
            "stew",
            1,
            vec![("herb", 1), ("spice", 3), ("salt", 2)],
            vec![],
            3_600_000.0,
        ),
    );
    // Recipe with an unproducible catalyst for start_reserve shortfall (schedule.rs L2267-L2274)
    c.woodcutting_recipes.insert(
        "wc_wood".into(),
        woodcutting_recipe("wc_wood", "wood", 2000.0, 10.0),
    );
    c.artisan_recipes.insert(
        "craft_rare".into(),
        basic_artisan(
            "craft_rare",
            SMITHING,
            "stew",
            1,
            vec![("wood", 1), ("rare_cat", 5)],
            vec![],
            2000.0,
        ),
    );

    // Enemy that hits hard enough to exhaust 2 berries and kill player (schedule.rs L1400-L1403)
    let mut brute = enemy("brute", 100, 60, 60, 40.0, 1000.0);
    brute.drops.fixed_currencies.push(CurrencyRange {
        currency_id: SC.into(),
        min_quantity: 10,
        max_quantity: 10,
    });
    c.enemies.insert("brute".into(), brute);
    c.combat_areas.insert(
        "brute_area".into(),
        combat_area("brute_area", vec!["brute"], 0),
    );

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 40);
    p.set_skill_level("MelvorBase:Hitpoints", 25);
    p.owned_pool.set_currency(GP, 80); // only enough for partial coprime scaling!
    p.owned_pool.set_bank_quantity("seed", 100);
    p.owned_pool.set_bank_quantity("berry", 2);
    p.owned_pool.set_bank_quantity("fert_charm", 2);
    p.owned_pool.set_bank_quantity("rare_cat", 1); // < 5 start_reserve!

    p.farming.unlocked_plots.insert("plot1".into());
    p.farming.plot_assignments.insert(
        "plot1".into(),
        FarmingPlotAssignment {
            auto_plant: true,
            auto_harvest: true,
            ..Default::default()
        },
    );
    // Put fert_charm ONLY in toolbelt (not extra_consumables) -> hits schedule.rs L374-L377!
    let mut flo = SkillLoadout::default();
    flo.toolbelt
        .insert("farm_t_slot".into(), "fert_charm".into());
    p.skill_loadouts.insert(FARMING.into(), flo);

    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "hero_sword".into());
    clo.food = Some(ConsumableSlotConfig::new("berry", DepletionMode::Deplete));
    p.skill_loadouts.insert(COMBAT.into(), clo);

    let runner = runner_for(c);

    // 1) InvalidSchedule on empty Repeating blocks (schedule.rs L184)
    let bad_req = base_chain_req(p.clone(), item_target("wood"), CalcMode::AfkSchedule);
    let err = runner.optimize_afk_schedule(
        &bad_req,
        &AfkSchedule::Repeating(vec![]),
        &SimJobToken::new(),
    );
    assert!(matches!(err, Err(SimError::InvalidSchedule(_))));

    // 2) Passive target in schedule (schedule.rs L196) + stochastic passive splitting (production.rs L160-L162)
    let mut pass_req = base_chain_req(
        p.clone(),
        ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "grow_herb".into(),
        }),
        CalcMode::AfkSchedule,
    );
    pass_req.stage2_trials = 8;
    let pass_sched = runner
        .optimize_afk_schedule(
            &pass_req,
            &AfkSchedule::Repeating(vec![2.0, 2.0]),
            &SimJobToken::new(),
        )
        .expect("passive schedule");
    assert_eq!(pass_sched.blocks.len(), 0);
    assert!(pass_sched.passive_wall_hours_aligned > 0.0);

    // 3) Currency target in schedule (schedule.rs L199) + combat food exhaustion death (L1400-L1403)
    let mut curr_req = base_chain_req(p.clone(), currency_target(SC), CalcMode::AfkSchedule);
    curr_req.stage2_trials = 6;
    let curr_sched = runner
        .optimize_afk_schedule(&curr_req, &AfkSchedule::Continuous, &SimJobToken::new())
        .expect("currency combat death schedule");
    assert!(curr_sched.max_death_probability > 0.0);

    // 4) Stew via herb (stochastic Farming + shop fert_charm) + coprime shop spice/salt with tight GP
    let mut stew_req = base_chain_req(p.clone(), item_target("stew"), CalcMode::AfkSchedule);
    stew_req.fund_gp = true;
    stew_req.stage2_trials = 8;
    stew_req.node_overrides.insert(
        "stew".into(),
        ChainNodeOverride {
            source_id: Some("recipe:MelvorBase:Smithing:cook_stew".into()),
            ..Default::default()
        },
    );
    let stew_sched = runner
        .optimize_afk_schedule(
            &stew_req,
            &AfkSchedule::Repeating(vec![4.0, 4.0]),
            &SimJobToken::new(),
        )
        .expect("stew coprime shop scaling");
    assert_eq!(stew_sched.blocks.len(), 2);

    // 5) Continuous mode with unproducible start_reserve shortfall (schedule.rs L2267-L2274)
    let mut rare_req = base_chain_req(p, item_target("stew"), CalcMode::AfkSchedule);
    rare_req.stage2_trials = 6;
    rare_req.node_overrides.insert(
        "stew".into(),
        ChainNodeOverride {
            source_id: Some("recipe:MelvorBase:Smithing:craft_rare".into()),
            ..Default::default()
        },
    );
    let rare_sched = runner
        .optimize_afk_schedule(&rare_req, &AfkSchedule::Continuous, &SimJobToken::new())
        .expect("continuous start_reserve shortfall");
    assert!(!rare_sched.blocks.is_empty());
}

// ============================================================================
// 18. chain/slots.rs (displace_global_buffs=true L87 & empty pen L108) and
//     chain/access.rs (OR-group toolbelt L353-L368, exhausted shop limit L680,
//     locked Thieving source L716-L717)
// ============================================================================

#[test]
fn chain_slots_empty_and_displace_pens_and_access_or_toolbelt_and_exhausted_shop() {
    let (mut c, mut p) = simple_ranching_catalog();
    c.skills
        .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));

    // Items & OR-group toolbelt requirements on Thieving
    c.items
        .insert("gem_loot".into(), item("gem_loot", 10, Default::default()));
    c.items.insert(
        "tool_a".into(),
        item(
            "tool_a",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "or_slot_t".into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:ActionComplete".into(),
                        data: json!({ "Chance": 1.0 }),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "tool_b".into(),
        item(
            "tool_b",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "or_slot_t2".into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.toolbelt_slots.insert(
        "slot_a".into(),
        ToolbeltSlot {
            id: "slot_a".into(),
            display_name: "Slot A".into(),
            skill_id: Some(THIEVING.into()),
            fits_type: "or_slot_t".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "slot_b".into(),
        ToolbeltSlot {
            id: "slot_b".into(),
            display_name: "Slot B".into(),
            skill_id: Some(THIEVING.into()),
            fits_type: "or_slot_t2".into(),
            unlock_requirements: vec![],
        },
    );

    // Exhausted 1-buy shop purchase for tool_a (chain/access.rs L680)
    c.shop_purchases.insert(
        "one_time_tool".into(),
        ShopPurchase {
            id: "one_time_tool".into(),
            display_name: "One-Time Tool".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "tool_a".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Locked Thieving recipe producing tool_a (chain/access.rs L716-L717)
    c.thieving_recipes.insert(
        "locked_thief_tool".into(),
        ThievingRecipe {
            id: "locked_thief_tool".into(),
            display_name: "Locked Source".into(),
            icon: String::new(),
            category: "town".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "tool_a".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 100.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![req_level(THIEVING, 99)],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Thieving recipe with OR-group toolbelt requirement (tool_a OR tool_b)
    c.thieving_recipes.insert(
        "heist_or".into(),
        ThievingRecipe {
            id: "heist_or".into(),
            display_name: "Heist OR".into(),
            icon: String::new(),
            category: "town".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "gem_loot".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 100.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![
                Requirement {
                    is_or: true,
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: THIEVING.into(),
                        item_id: "tool_a".into(),
                        quantity: 1,
                    },
                },
                Requirement {
                    is_or: true,
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: THIEVING.into(),
                        item_id: "tool_b".into(),
                        quantity: 1,
                    },
                },
            ],
            display_requirements: vec![],
        },
    );

    set_all_levels(&c, &mut p, 50);
    p.shop_purchases.insert("one_time_tool".into(), 1); // already bought -> limit exhausted!
    p.owned_pool.set_bank_quantity("tool_a", 5);
    p.owned_pool.set_bank_quantity("tool_b", 1);

    let mut tlo = SkillLoadout::default();
    tlo.toolbelt.insert("slot_a".into(), "tool_a".into());
    tlo.extra_consumables.insert(
        "slot_a".into(),
        ConsumableSlotConfig::new("tool_a", DepletionMode::Deplete),
    );
    p.skill_loadouts.insert(THIEVING.into(), tlo);

    let runner = runner_for(c);

    // 1) OR-group toolbelt with tool_a depleted/shop-exhausted/thief-locked
    let rep_or = run_chain(
        &runner,
        &base_chain_req(
            p.clone(),
            ChainTarget::SkillAction(SkillActionTarget::Thieving {
                recipe_id: "heist_or".into(),
            }),
            CalcMode::TargetQuantity(2),
        ),
        &SimJobToken::new(),
    )
    .expect("heist OR toolbelt");
    assert!(rep_or.output_quantity >= 2.0);

    // 2) chain/slots.rs L87 (displace_global_buffs=true) & L108 (empty pen with 0 feed & 0 GP -> shortfall!)
    let mut p_empty = p.clone();
    p_empty
        .ranching
        .enclosures
        .get_mut("land1")
        .unwrap()
        .animals
        .clear();
    p_empty.owned_pool.set_bank_quantity("feed", 0);
    p_empty.owned_pool.set_currency(GP, 0);
    let mut req_empty = base_chain_req(
        p_empty.clone(),
        ChainTarget::Passive(PassiveTarget::Ranching {
            animal_id: "cow".into(),
            target_item_id: Some("milk".into()),
        }),
        CalcMode::TargetQuantity(50),
    );
    req_empty.displace_global_buffs = Some(false);
    req_empty.use_bank_for_submaterials = false;
    let rep_empty =
        run_chain(&runner, &req_empty, &SimJobToken::new()).expect("empty pen shortfall");
    // No enclosure blocker because pen1 is empty & compatible (L108 returns None)
    assert!(!rep_empty.warnings.iter().any(|w| w.contains("Build ")));

    let mut req_disp = req_empty;
    req_disp.displace_global_buffs = Some(true);
    let rep_disp =
        run_chain(&runner, &req_disp, &SimJobToken::new()).expect("displace=true shortfall");
    assert!(!rep_disp.warnings.iter().any(|w| w.contains("Build ")));
}
