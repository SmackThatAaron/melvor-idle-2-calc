#![allow(clippy::field_reassign_with_default)]

//! Wave 4C targeted synthetic integration tests closing remaining uncovered production
//! branches across `runner*`, `optimizer.rs`, `mastery*`, `seeds.rs`, and `quests.rs`.
//!
//! Purely synthetic catalogs and profiles only — never reads or references personal `.sav` files.

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use cov_fixtures::{
    GP, add_combat_foundation, add_rank, combat_area, comp_mod, currency, dungeon, easy_cat, enemy,
    equip_item, item, req_level, set_all_levels, shop_unlock, simple_agility_course, skill,
    slayer_master,
};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AgilityTechniqueProgress, ConsumableSlotConfig, DepletionMode, MasteryTaskProgress,
    PlayerProfile, RanchingAnimalSlot, RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AstrologyConstellation, AstrologyItemEvent, AstrologyNode,
    AstrologyObservationEvent, AstrologyTableEvent, ChanceItemQty, CombatPassive, CombatStatsBlock,
    CompostCapability, CostBundle, CurrencyQty, CurrencyRange, DropPool, DropTable,
    EquipmentCapability, EquipmentSetBonus, EquipmentSetBonusTier, EquipmentSlot, FarmingCategory,
    FarmingPlot, FarmingRecipe, FiremakingRecipe, FishingLocation, FishingRecipe, FoodCapability,
    GameCatalog, GlobalModifier, GrainMill, GrainMillRecipe, HuntingAnimal, HuntingAnimalSpecies,
    HuntingTrapCapability, Imbuement, Item, ItemCapabilities, ItemQty, ItemRange, MagicSpell,
    MasteryGuildBonus, MasteryGuildBonusRewards, MasteryGuildTask, MiningRecipe, ModifierBundle,
    OpenableCapability, Pet, Prayer, PrayerSlot, Quest, QuestRewards, QuestStep, QuestStepTask,
    QuestVisualRequirements, RanchingAnimal, RanchingAnimalVariant, RanchingEnclosure,
    RanchingLand, RanchingTreat, RecipeCategory, SacrificialAnvilRewardMode, ShopProvides,
    ShopPurchase, ThievingDistraction, ThievingLocation, ThievingRecipe, ToolbeltCapability,
    ToolbeltSlot, TypedData, WeaponCapability, WeightedEventRef, WeightedItemDrop,
    WeightedSpeciesRef, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget, auto_equip_best_owned};
use mi2_sim::passive::PassiveTarget;
use mi2_sim::quests::{QuestProgressionRequest, plan_quest_progression};
use mi2_sim::runner::{
    CombatLabRequest, RankingSimOptions, SimError, SimJobToken, SimProgressEvent, SimRunner,
    UpgradeKind, UpgradeRoiRequest,
};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, plan_seed_finder};
use mi2_sim::skills::{ProgressionMode, SkillActionTarget};
use serde_json::json;

const PRAYER_PTS: &str = "MelvorBase:PrayerPoints";

const DISABLED_DISTILLERY_CATEGORY: &str = "MelvorBase:Distillery";

fn finalize(mut catalog: GameCatalog) -> GameCatalog {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

fn fixed_drop(item_id: &str, qty: i64) -> ItemRange {
    ItemRange {
        item_id: item_id.into(),
        min_quantity: qty,
        max_quantity: qty,
    }
}

fn set_typed_combat_slots(c: &mut GameCatalog) {
    for (slot_id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
        ("MelvorBase:Ammo", "MelvorBase:Ammo"),
        ("MelvorBase:Head", "MelvorBase:Head"),
    ] {
        if let Some(s) = c.equipment_slots.get_mut(slot_id) {
            s.fits_type = fits.into();
        }
    }
}

fn weapon_item(
    id: &str,
    sell: i64,
    weapon_type: &str,
    occupies_slots: Vec<&str>,
    stats: BTreeMap<String, f64>,
    required_ammo_type: Option<&str>,
    bonuses: Option<ModifierBundle>,
) -> Item {
    let mut cs = CombatStatsBlock::default();
    cs.stats = stats;
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:Weapon".into(),
                occupies_slots: occupies_slots.into_iter().map(Into::into).collect(),
                requirements: vec![],
                stats: cs,
                bonuses,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            weapon: Some(WeaponCapability {
                weapon_type: weapon_type.into(),
                damage_type: "MelvorBase:Normal".into(),
                elements: vec![],
                required_ammo_type: required_ammo_type.map(Into::into),
            }),
            ..Default::default()
        },
    )
}

fn armor_item(
    id: &str,
    sell: i64,
    slot: &str,
    stats: BTreeMap<String, f64>,
    bonuses: Option<ModifierBundle>,
) -> Item {
    let mut cs = CombatStatsBlock::default();
    cs.stats = stats;
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: slot.into(),
                occupies_slots: vec![slot.into()],
                requirements: vec![],
                stats: cs,
                bonuses,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            ..Default::default()
        },
    )
}

fn food_item(id: &str, sell: i64, heal: i64) -> Item {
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

fn mod_bundle(component: Vec<mi2_data::ComponentModifier>) -> ModifierBundle {
    ModifierBundle {
        global: vec![],
        component,
        combat_effect: vec![],
    }
}

fn chance_item(item_id: &str, quantity: i64, chance: f64) -> ChanceItemQty {
    ChanceItemQty {
        item_id: item_id.into(),
        quantity,
        chance,
        is_collectable: false,
    }
}

fn simple_artisan_recipe(
    id: &str,
    skill_id: &str,
    interval_ms: f64,
    xp: f64,
    ingredients: Vec<(&str, i64)>,
    product: (&str, i64),
) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.into(),
        skill_id: skill_id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        goal_categories: vec![],
        base_experience: xp,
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
            currencies: vec![],
        },
        products: vec![chance_item(product.0, product.1, 1.0)],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn simple_mining_recipe(id: &str, prod_id: &str, interval_ms: f64, xp: f64) -> MiningRecipe {
    MiningRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: interval_ms,
        base_product_chance: 1.0,
        product: ItemQty {
            item_id: prod_id.into(),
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

fn simple_wc_recipe(id: &str, prod_id: &str, interval_ms: f64, xp: f64) -> WoodcuttingRecipe {
    WoodcuttingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: interval_ms,
        base_max_health: 10,
        product: ItemQty {
            item_id: prod_id.into(),
            quantity: 1,
        },
        random_products_per_hit: vec![],
        random_products_per_cut: vec![],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn simple_hunting_animal(
    id: &str,
    trap_type: Option<&str>,
    enable_trapless: bool,
    interval_ms: f64,
    track_succ: f64,
    trap_succ: f64,
    prod_id: &str,
) -> HuntingAnimal {
    HuntingAnimal {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        location: "loc1".into(),
        tool: None,
        preferred_bait: None,
        bait_modifier_template: vec![],
        trap_type: trap_type.map(Into::into),
        base_experience: 10.0,
        log_to_journal: true,
        base_journal_tracking_experience: 5.0,
        base_journal_trapping_experience: 10.0,
        base_min_tracking_steps: 1,
        base_max_tracking_steps: 1,
        base_min_track_interval: interval_ms,
        base_max_track_interval: interval_ms,
        base_min_trap_interval: interval_ms,
        base_max_trap_interval: interval_ms,
        base_track_success_chance: track_succ,
        base_trap_success_chance: trap_succ,
        products: vec![chance_item(prod_id, 1, 1.0)],
        surveying_products: vec![],
        rare_species: vec![],
        base_rare_species_chance: 0.0,
        enable_trapless,
        trapless_bonuses: vec![],
        trapless_requirements: vec![],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn simple_farming_category(id: &str) -> FarmingCategory {
    FarmingCategory {
        id: id.into(),
        display_name: id.into(),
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
    }
}

fn simple_farming_recipe(
    id: &str,
    category: &str,
    seed_id: &str,
    prod_id: &str,
    interval_ms: f64,
    xp: f64,
) -> FarmingRecipe {
    FarmingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: category.into(),
        base_experience: xp,
        base_interval: interval_ms,
        product: ItemQty {
            item_id: prod_id.into(),
            quantity: 1,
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

fn shop_pack(id: &str, gp_cost: i64, provides: Vec<(&str, i64)>, buy_limit: i64) -> ShopPurchase {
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
            items: vec![],
            currencies: if gp_cost > 0 {
                vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: gp_cost,
                }]
            } else {
                vec![]
            },
        },
        allow_bulk_purchase: true,
        default_buy_limit: buy_limit,
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn auto_eat_shop(id: &str, threshold: f64, limit: f64, eff: f64) -> ShopPurchase {
    let mut sp = shop_unlock(id, 1);
    sp.provides.bonuses = Some(mod_bundle(vec![
        comp_mod("MelvorBase:AutoEat", "Threshold", threshold),
        comp_mod("MelvorBase:AutoEat", "Limit", limit),
        comp_mod("MelvorBase:AutoEat", "Efficiency", eff),
    ]));
    sp
}

// ============================================================================
// SECTION A: runner/ranking_cache.rs, runner/treats.rs, runner/hunting.rs
// ============================================================================

/// Covers:
/// - `runner/ranking_cache.rs:90-91` (`Debug for RankingCache`)
/// - `runner/ranking_cache.rs:154` (`pending.len() == LIMIT` FIFO eviction during scan of >1024 rows)
#[test]
fn ranking_cache_debug_and_pending_fifo_overflow() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Mining".into(),
        skill("MelvorBase:Mining", "Mining", false),
    );
    c.currencies.insert(GP.into(), currency(GP));
    c.items.insert(
        "MelvorBase:Ore".into(),
        item("MelvorBase:Ore", 5, Default::default()),
    );
    for i in 0..1025 {
        let rid = format!("MelvorBase:Rock{i:04}");
        c.mining_recipes.insert(
            rid.clone(),
            simple_mining_recipe(&rid, "MelvorBase:Ore", 3_600_000.0, 10.0),
        );
    }
    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 10);
    let runner = SimRunner::new(catalog, profile.clone());

    let dbg = format!("{runner:?}");
    assert!(
        dbg.contains("RankingCache"),
        "SimRunner Debug should invoke RankingCache::fmt, got: {dbg}"
    );

    let opts = RankingSimOptions {
        trials: 4,
        steady_state_hours: 1.0,
        dynamic_leveling: false,
        ..Default::default()
    };
    let rows = runner
        .rank_skill_methods_with_progress(
            &profile,
            Some("MelvorBase:Mining"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts,
            false,
            &SimJobToken::new(),
            |_| {},
            |_, _, _| {},
        )
        .unwrap();
    assert_eq!(rows.len(), 1025);
    assert!(rows.iter().all(|r| r.effective_target_xp_per_hr > 0.0));
}

/// Covers:
/// - `runner/treats.rs:232` (beneficial missed treat has no non-bank source -> paid plan resolves
///   it to `UseBankStock` -> skipped, keeping stock-only warning)
#[test]
fn ranching_compare_treats_unobtainable_treat_falls_back_to_stock_only() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Ranching".into(),
        skill("MelvorBase:Ranching", "Ranching", false),
    );
    c.currencies.insert(GP.into(), currency(GP));
    c.items.insert(
        "MelvorBase:Milk".into(),
        item("MelvorBase:Milk", 10, Default::default()),
    );
    c.items.insert(
        "MelvorBase:RareTreat".into(),
        item("MelvorBase:RareTreat", 5, Default::default()),
    );
    c.ranching_lands.insert(
        "MelvorBase:Pasture".into(),
        RanchingLand {
            id: "MelvorBase:Pasture".into(),
            display_name: "Pasture".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "MelvorBase:Pen1".into(),
        RanchingEnclosure {
            id: "MelvorBase:Pen1".into(),
            display_name: "Pen 1".into(),
            icon: String::new(),
            category: None,
            animals: vec!["MelvorBase:Cow".into()],
            animal_limit: 2,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "MelvorBase:Cow".into(),
        RanchingAnimal {
            id: "MelvorBase:Cow".into(),
            display_name: "Cow".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 0.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "MelvorBase:Milk".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats: vec![RanchingTreat {
                item_id: "MelvorBase:RareTreat".into(),
                quantity: 1,
                satisfaction: 40.0,
            }],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 10);
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Pasture".into());
    profile.ranching.enclosures.insert(
        "MelvorBase:Pasture".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:Pen1".into(),
            animals: vec![],
            ..Default::default()
        },
    );
    let runner = SimRunner::new(catalog, profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Passive(PassiveTarget::Ranching {
            animal_id: "MelvorBase:Cow".into(),
            target_item_id: Some("MelvorBase:Milk".into()),
        }),
    );
    req.mode = CalcMode::TargetQuantity(30);
    req.objective = ObjectiveMetric::FastestTime;
    req.use_bank_for_submaterials = true;
    req.stage1_trials = 4;
    req.stage2_trials = 4;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("Used available treats only")),
        "expected stock-only treat warning, got: {:?}",
        report.warnings
    );
}

/// Covers:
/// - `runner/hunting.rs:43` (`animal.trap_type` is `None` -> early return in `trap_advice`)
/// - `runner/hunting.rs:46` (`req.preview_locked == true` -> early return in `trap_advice`)
/// - `runner/hunting.rs:114` (`" Trapless is unlocked for this animal."`)
#[test]
fn hunting_trap_advice_none_preview_locked_and_trapless_unlocked() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Hunting".into(),
        skill("MelvorBase:Hunting", "Hunting", false),
    );
    c.skills.insert(
        "MelvorBase:Crafting".into(),
        skill("MelvorBase:Crafting", "Crafting", false),
    );
    c.currencies.insert(GP.into(), currency(GP));
    c.items.insert(
        "MelvorBase:Hide".into(),
        item("MelvorBase:Hide", 10, Default::default()),
    );
    c.items.insert(
        "MelvorBase:Snare".into(),
        item(
            "MelvorBase:Snare",
            5,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "MelvorBase:SnareType".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    let mut snare_rec = simple_artisan_recipe(
        "MelvorBase:MakeSnare",
        "MelvorBase:Crafting",
        2000.0,
        10.0,
        vec![],
        ("MelvorBase:Snare", 1),
    );
    snare_rec
        .requirements
        .push(req_level("MelvorBase:Crafting", 50));
    c.artisan_recipes.insert(snare_rec.id.clone(), snare_rec);

    // Animal 1: trap_type = None, 0% track success -> hunting.rs:43.
    c.hunting_animals.insert(
        "MelvorBase:GhostFox".into(),
        simple_hunting_animal(
            "MelvorBase:GhostFox",
            None,
            false,
            3000.0,
            0.0,
            0.0,
            "MelvorBase:Hide",
        ),
    );
    // Animal 2: trap_type = SnareType, enable_trapless = true (unlocked), 0 snares -> hunting.rs:46 & :114.
    c.hunting_animals.insert(
        "MelvorBase:Rabbit".into(),
        simple_hunting_animal(
            "MelvorBase:Rabbit",
            Some("MelvorBase:SnareType"),
            true,
            3000.0,
            1.0,
            1.0,
            "MelvorBase:Hide",
        ),
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 1);
    let mut hunt_lo = SkillLoadout::default();
    hunt_lo.trapless_enabled = false;
    hunt_lo.trap = Some(ConsumableSlotConfig::new(
        "MelvorBase:Snare",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Hunting".into(), hunt_lo);
    let runner = SimRunner::new(catalog, profile.clone());

    // 1) trap_type: None -> hunting.rs:43
    let mut req_none = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "MelvorBase:GhostFox".into(),
        }),
    );
    req_none.mode = CalcMode::SteadyState;
    req_none.stage1_trials = 2;
    req_none.stage2_trials = 2;
    let rep_none = runner
        .run_chain_two_stage(&req_none, &SimJobToken::new(), |_| {})
        .unwrap();
    let reason_none = rep_none
        .blocked_reason
        .expect("GhostFox with no trap should be blocked");
    assert!(
        !reason_none.contains("Trapless"),
        "trap_type=None must return before trap advice: {reason_none}"
    );

    // 2) preview_locked = true -> hunting.rs:46
    let mut req_prev = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "MelvorBase:Rabbit".into(),
        }),
    );
    req_prev.mode = CalcMode::SteadyState;
    req_prev.preview_locked = true;
    req_prev.stage1_trials = 2;
    req_prev.stage2_trials = 2;
    let rep_prev = runner
        .run_chain_two_stage(&req_prev, &SimJobToken::new(), |_| {})
        .unwrap();
    let reason_prev = rep_prev
        .blocked_reason
        .expect("Rabbit with 0 snares should be blocked");
    assert!(
        !reason_prev.contains("Trapless is unlocked"),
        "preview_locked must return early before appending trap advice: {reason_prev}"
    );

    // 3) preview_locked = false, trapless unlocked -> hunting.rs:114
    let mut req_tl = req_prev;
    req_tl.preview_locked = false;
    let rep_tl = runner
        .run_chain_two_stage(&req_tl, &SimJobToken::new(), |_| {})
        .unwrap();
    let reason_tl = rep_tl
        .blocked_reason
        .expect("Rabbit with 0 snares should be blocked");
    assert!(
        reason_tl.contains("Trapless is unlocked for this animal."),
        "expected trapless unlocked hint, got: {reason_tl}"
    );
    assert!(
        reason_tl.contains("Crafting MelvorBase:Snare requires"),
        "expected locked trap crafting requirement hint, got: {reason_tl}"
    );
}

// ============================================================================
// SECTION B: runner/sourcing/bundles.rs, runner/sourcing.rs, runner/production.rs
// ============================================================================

/// Covers:
/// - `runner/sourcing/bundles.rs:88` (3+ shop packs providing both A and B -> hits cap `out.len() == 3`)
#[test]
fn sourcing_bundles_cap_at_three_packs() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Crafting".into(),
        skill("MelvorBase:Crafting", "Crafting", false),
    );
    c.currencies.insert(GP.into(), currency(GP));
    for (id, sell) in [
        ("MelvorBase:IngA", 1),
        ("MelvorBase:IngB", 1),
        ("MelvorBase:OutC", 500),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    c.shop_purchases.insert(
        "MelvorBase:BuyA".into(),
        shop_pack("MelvorBase:BuyA", 100, vec![("MelvorBase:IngA", 1)], 0),
    );
    c.shop_purchases.insert(
        "MelvorBase:BuyB".into(),
        shop_pack("MelvorBase:BuyB", 100, vec![("MelvorBase:IngB", 1)], 0),
    );
    for (pid, cost) in [
        ("MelvorBase:Pack1", 150),
        ("MelvorBase:Pack2", 140),
        ("MelvorBase:Pack3", 130),
        ("MelvorBase:Pack4", 120),
    ] {
        c.shop_purchases.insert(
            pid.into(),
            shop_pack(
                pid,
                cost,
                vec![("MelvorBase:IngA", 1), ("MelvorBase:IngB", 1)],
                0,
            ),
        );
    }
    c.artisan_recipes.insert(
        "MelvorBase:CraftC".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftC",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![("MelvorBase:IngA", 1), ("MelvorBase:IngB", 1)],
            ("MelvorBase:OutC", 1),
        ),
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 10);
    profile.owned_pool.set_currency(GP, 100_000);
    let runner = SimRunner::new(catalog, profile.clone());

    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Crafting".into(),
            recipe_id: "MelvorBase:CraftC".into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::TargetQuantity(10);
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    req.use_bank_for_submaterials = true;
    req.fund_gp = true;
    req.stage1_trials = 4;
    req.stage2_trials = 4;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        report.direct_gp < 1900.0,
        "expected bundle pack to beat 2000 GP singles, got direct_gp={}",
        report.direct_gp
    );
}

/// Covers:
/// - `runner/sourcing.rs:105` (`Score::improves` `_ => false` for `ObjectiveMetric::BestAfkSchedule`)
/// - `runner/sourcing.rs:588` (`quantity_mix_candidate` `preferred_sources` check)
/// - `runner/production.rs:37, 86, 100, 129, 148` (side-drop reject, staggered gold start reject, `split_start` break)
#[test]
fn sourcing_quantity_mix_best_afk_and_production_boundaries() {
    let mut c = GameCatalog::default();
    for (sid, name) in [
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Mining", "Mining"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    c.currencies.insert(GP.into(), currency(GP));
    for (id, sell) in [
        ("MelvorBase:Raw1", 1),
        ("MelvorBase:Raw2", 1),
        ("MelvorBase:Mid", 5),
        ("MelvorBase:Top", 50),
        ("MelvorBase:ShopIngA", 1),
        ("MelvorBase:ShopIngB", 1),
        ("MelvorBase:MidB", 10),
        ("MelvorBase:StaggerTop", 100),
        ("MelvorBase:SideItem", 1),
        ("MelvorBase:SideTop", 50),
        ("MelvorBase:GoldOre", 200),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    c.artisan_recipes.insert(
        "MelvorBase:MidFrom1".into(),
        simple_artisan_recipe(
            "MelvorBase:MidFrom1",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![("MelvorBase:Raw1", 1)],
            ("MelvorBase:Mid", 1),
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:MidFrom2".into(),
        simple_artisan_recipe(
            "MelvorBase:MidFrom2",
            "MelvorBase:Crafting",
            4000.0,
            10.0,
            vec![("MelvorBase:Raw2", 1)],
            ("MelvorBase:Mid", 1),
        ),
    );
    c.mining_recipes.insert(
        "MelvorBase:MineRaw1".into(),
        simple_mining_recipe("MelvorBase:MineRaw1", "MelvorBase:Raw1", 6000.0, 5.0),
    );
    c.mining_recipes.insert(
        "MelvorBase:MineRaw2".into(),
        simple_mining_recipe("MelvorBase:MineRaw2", "MelvorBase:Raw2", 6000.0, 5.0),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftTop".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftTop",
            "MelvorBase:Crafting",
            2000.0,
            25.0,
            vec![("MelvorBase:Mid", 1), ("MelvorBase:Raw2", 1)],
            ("MelvorBase:Top", 1),
        ),
    );

    // Staggered GP test (production.rs:100, 129)
    c.shop_purchases.insert(
        "MelvorBase:BuyShopA".into(),
        shop_pack(
            "MelvorBase:BuyShopA",
            10,
            vec![("MelvorBase:ShopIngA", 1)],
            0,
        ),
    );
    c.shop_purchases.insert(
        "MelvorBase:BuyShopB".into(),
        shop_pack(
            "MelvorBase:BuyShopB",
            10,
            vec![("MelvorBase:ShopIngB", 1)],
            0,
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftMidB".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftMidB",
            "MelvorBase:Crafting",
            2000.0,
            5.0,
            vec![("MelvorBase:ShopIngB", 1)],
            ("MelvorBase:MidB", 1),
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftStaggerTop".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftStaggerTop",
            "MelvorBase:Crafting",
            2000.0,
            20.0,
            vec![("MelvorBase:ShopIngA", 1), ("MelvorBase:MidB", 1)],
            ("MelvorBase:StaggerTop", 1),
        ),
    );
    let mut gold_mine =
        simple_mining_recipe("MelvorBase:MineGold", "MelvorBase:GoldOre", 2000.0, 5.0);
    gold_mine
        .random_products_per_hit
        .push(chance_item("MelvorBase:SideItem", 1, 1.0));
    c.mining_recipes.insert(gold_mine.id.clone(), gold_mine);
    c.artisan_recipes.insert(
        "MelvorBase:CraftSideTop".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftSideTop",
            "MelvorBase:Crafting",
            2000.0,
            15.0,
            vec![("MelvorBase:GoldOre", 1), ("MelvorBase:SideItem", 1)],
            ("MelvorBase:SideTop", 1),
        ),
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 10);
    profile.owned_pool.set_bank_quantity("MelvorBase:Raw1", 4);
    profile.owned_pool.set_bank_quantity("MelvorBase:Raw2", 12);
    profile.owned_pool.set_bank_quantity("MelvorBase:MidB", 5);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:GoldOre", 5);
    profile.owned_pool.set_currency(GP, 50);

    let runner = SimRunner::new(catalog, profile.clone());

    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Crafting".into(),
            recipe_id: "MelvorBase:CraftTop".into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::TargetQuantity(10);
    req.objective = ObjectiveMetric::BestAfkSchedule;
    req.use_bank_for_submaterials = true;
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(rep.output_quantity >= 10.0);

    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Crafting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                trials: 4,
                steady_state_hours: 1.0,
                dynamic_leveling: false,
                ..Default::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    let stagger_row = rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:CraftStaggerTop")
        .expect("CraftStaggerTop row present");
    assert!(
        stagger_row.training_breaks.is_empty(),
        "staggered GP purchases must reject linear boundary reconstruction"
    );
    let side_row = rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:CraftSideTop")
        .expect("CraftSideTop row present");
    assert!(
        side_row.training_breaks.is_empty(),
        "side-drop supply must reject linear boundary reconstruction"
    );
}

/// Covers:
/// - `runner/sourcing.rs:457` (larger order risks a lethal hit in `project_stock_window`)
/// - `runner/sourcing.rs:464` (larger order did not finish in every trial)
/// - `runner/sourcing.rs:474-476` (Hunting steady-state stock estimate reaches time limit without exhausting traps)
#[test]
fn sourcing_project_bank_lifetime_lethal_unfinished_and_hunt_cap() {
    // Subcase 1: Lethal larger order (sourcing.rs:457) + Hunting time-limit cap (sourcing.rs:474-476).
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    for (sid, name) in [
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Hunting", "Hunting"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    for (id, sell) in [
        ("MelvorBase:BulkA", 1),
        ("MelvorBase:ShopIng", 0),
        ("MelvorBase:LethalOut", 20),
        ("MelvorBase:BossDrop", 100),
        ("MelvorBase:Hide", 5),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    c.items.insert(
        "MelvorBase:Snare".into(),
        item(
            "MelvorBase:Snare",
            5,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "MelvorBase:SnareType".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    // ShopIng is GP-shop buyable (1 GP each) -> BulkA=600 sets limit=600 (> QUOTE_LIMIT=500).
    // Player has 520 GP: first 500 crafts cost 500 GP (clean from bank), 600 crafts need 80 more GP from GlassBoss!
    c.shop_purchases.insert(
        "MelvorBase:BuyShopIng".into(),
        shop_pack(
            "MelvorBase:BuyShopIng",
            1,
            vec![("MelvorBase:ShopIng", 1)],
            0,
        ),
    );
    let mut w_stats = BTreeMap::new();
    w_stats.insert("MelvorBase:MeleeStrengthBonus".into(), 500.0);
    w_stats.insert("MelvorBase:StabAttackBonus".into(), 500.0);
    w_stats.insert("MelvorBase:AttackInterval".into(), 1000.0);
    c.items.insert(
        "MelvorBase:FastSword".into(),
        weapon_item(
            "MelvorBase:FastSword",
            100,
            "MelvorBase:Melee",
            vec!["MelvorBase:Weapon"],
            w_stats,
            None,
            None,
        ),
    );
    let mut e_lethal = enemy("MelvorBase:GlassBoss", 10, 99, 99, 500.0, 60_000.0);
    e_lethal.drops.fixed_currencies.push(CurrencyRange {
        currency_id: GP.into(),
        min_quantity: 100,
        max_quantity: 100,
    });
    c.enemies.insert(e_lethal.id.clone(), e_lethal);
    c.combat_areas.insert(
        "MelvorBase:BossArea".into(),
        combat_area("MelvorBase:BossArea", vec!["MelvorBase:GlassBoss"], 0),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftLethal".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftLethal",
            "MelvorBase:Crafting",
            1000.0,
            10.0,
            vec![("MelvorBase:BulkA", 1), ("MelvorBase:ShopIng", 1)],
            ("MelvorBase:LethalOut", 1),
        ),
    );
    c.hunting_animals.insert(
        "MelvorBase:SlowDeer".into(),
        simple_hunting_animal(
            "MelvorBase:SlowDeer",
            Some("MelvorBase:SnareType"),
            false,
            1_000.0,
            1.0,
            1.0,
            "MelvorBase:Hide",
        ),
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 10);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:BulkA", 600);
    profile.owned_pool.set_currency(GP, 520);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Snare", 300_000_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Snare", 300_000_000);
    let mut combat_lo = SkillLoadout::default();
    combat_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:FastSword".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), combat_lo);

    let runner = SimRunner::new(catalog, profile.clone());
    let opts = RankingSimOptions {
        use_bank_stock: true,
        trials: 4,
        steady_state_hours: 1.0,
        dynamic_leveling: false,
        ..Default::default()
    };

    let craft_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Crafting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts,
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    let lethal_row = craft_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:CraftLethal")
        .expect("CraftLethal row");
    assert_eq!(
        lethal_row.stock_warning.as_deref(),
        Some(
            "Showing only the quoted batch. The larger order risks a lethal hit. Check armour, style and Auto-Eat."
        ),
        "expected lethal projection warning, got {:?}",
        lethal_row.stock_warning
    );

    let hunt_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Hunting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts,
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    let deer_row = hunt_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:SlowDeer")
        .expect("SlowDeer row");
    assert_eq!(
        deer_row.stock_warning.as_deref(),
        Some(
            "Showing only the quoted batch. The stock estimate reached the simulation time limit."
        ),
        "expected hunt projection time-limit warning, got {:?}",
        deer_row.stock_warning
    );

    // Subcase 2: Unfinished larger order (sourcing.rs:464) when GP runs out at 520 and NO GP source exists!
    let mut c2 = GameCatalog::default();
    c2.skills.insert(
        "MelvorBase:Crafting".into(),
        skill("MelvorBase:Crafting", "Crafting", false),
    );
    c2.currencies.insert(GP.into(), currency(GP));
    for (id, sell) in [
        ("MelvorBase:BulkA", 1),
        ("MelvorBase:ShopIng", 0),
        ("MelvorBase:StallOut", 0),
    ] {
        c2.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    c2.shop_purchases.insert(
        "MelvorBase:BuyShopIng".into(),
        shop_pack(
            "MelvorBase:BuyShopIng",
            1,
            vec![("MelvorBase:ShopIng", 1)],
            0,
        ),
    );
    c2.artisan_recipes.insert(
        "MelvorBase:CraftStall".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftStall",
            "MelvorBase:Crafting",
            1000.0,
            10.0,
            vec![("MelvorBase:BulkA", 1), ("MelvorBase:ShopIng", 1)],
            ("MelvorBase:StallOut", 1),
        ),
    );
    let cat2 = Arc::new(finalize(c2));
    let mut prof2 = PlayerProfile::default();
    set_all_levels(&cat2, &mut prof2, 10);
    prof2.owned_pool.set_bank_quantity("MelvorBase:BulkA", 600);
    prof2.owned_pool.set_currency(GP, 520);
    let runner2 = SimRunner::new(cat2, prof2.clone());
    let rows2 = runner2
        .rank_skill_methods_with_config(
            &prof2,
            Some("MelvorBase:Crafting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts,
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    let stall_row = rows2
        .iter()
        .find(|r| r.target_id == "MelvorBase:CraftStall")
        .expect("CraftStall row");
    assert_eq!(
        stall_row.stock_warning.as_deref(),
        Some("Showing only the quoted batch. The larger order did not finish in every trial."),
        "expected unfinished larger order warning, got {:?}",
        stall_row.stock_warning
    );
}

/// Covers:
/// - `runner/sourcing.rs:1192-1194` (`"Goal reached in {done} of {} trials."`)
/// - `runner/sourcing.rs:1199-1203` (`"This source cannot supply the order from stock."`)
/// - `runner.rs:1103` (Distillery Farming recipe excluded from `preview_node_alternatives`)
/// - `runner.rs:5699-5703` (`preview_sort_score` for `EffectiveTargetXpPerHr`, `TotalXpPerHr`, `BestAfkSchedule`)
#[test]
fn sourcing_preview_partial_trials_max_from_stock_and_sort_objectives() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (sid, name) in [
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Farming", "Farming"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    for (id, sell) in [
        ("MelvorBase:IngA", 1),
        ("MelvorBase:IngB", 1),
        ("MelvorBase:ItemX", 10),
        ("MelvorBase:SeedX", 1),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    c.artisan_recipes.insert(
        "MelvorBase:RecA".into(),
        simple_artisan_recipe(
            "MelvorBase:RecA",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![("MelvorBase:IngA", 1)],
            ("MelvorBase:ItemX", 1),
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:RecB".into(),
        simple_artisan_recipe(
            "MelvorBase:RecB",
            "MelvorBase:Crafting",
            2000.0,
            20.0,
            vec![("MelvorBase:IngB", 1)],
            ("MelvorBase:ItemX", 1),
        ),
    );
    c.mining_recipes.insert(
        "MelvorBase:MineX".into(),
        simple_mining_recipe("MelvorBase:MineX", "MelvorBase:ItemX", 3000.0, 15.0),
    );
    c.farming_categories.insert(
        DISABLED_DISTILLERY_CATEGORY.into(),
        simple_farming_category(DISABLED_DISTILLERY_CATEGORY),
    );
    c.farming_recipes.insert(
        "MelvorBase:DistillX".into(),
        simple_farming_recipe(
            "MelvorBase:DistillX",
            DISABLED_DISTILLERY_CATEGORY,
            "MelvorBase:SeedX",
            "MelvorBase:ItemX",
            60_000.0,
            10.0,
        ),
    );
    // QuestReward for ItemX -> filtered out by runner.rs:1096 in preview_node_alternatives!
    c.quests.insert(
        "MelvorBase:QuestX".into(),
        Quest {
            id: "MelvorBase:QuestX".into(),
            display_name: "Quest X".into(),
            description: None,
            category: None,
            step_count: 0,
            ignore_completion: false,
            requirements: vec![],
            display_requirements: vec![],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            steps: vec![],
            rewards: QuestRewards {
                items: vec![ItemQty {
                    item_id: "MelvorBase:ItemX".into(),
                    quantity: 5,
                }],
                currencies: vec![],
                custom_rewards: None,
            },
        },
    );
    let mut e_risky = enemy("MelvorBase:CoinFlipMob", 30, 50, 35, 30.0, 2000.0);
    e_risky
        .drops
        .fixed_items
        .push(fixed_drop("MelvorBase:ItemX", 1));
    c.enemies.insert(e_risky.id.clone(), e_risky);
    c.combat_areas.insert(
        "MelvorBase:RiskyArea".into(),
        combat_area("MelvorBase:RiskyArea", vec!["MelvorBase:CoinFlipMob"], 0),
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 20);
    profile.set_skill_level("MelvorBase:Hitpoints", 15);
    profile.owned_pool.set_bank_quantity("MelvorBase:IngA", 5);
    let runner = SimRunner::new(catalog, profile.clone());

    let mut req_stock = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:ItemX".into(),
        },
    );
    req_stock.mode = CalcMode::MaxFromStock;
    req_stock.stage1_trials = 4;
    req_stock.stage2_trials = 4;
    let alts_stock = runner
        .preview_node_alternatives(
            &req_stock,
            &["MelvorBase:ItemX".into()],
            &SimJobToken::new(),
        )
        .unwrap();
    assert!(
        !alts_stock.iter().any(|a| a.source_id.contains("DistillX")),
        "Distillery recipe must be filtered out of node alternatives"
    );
    let rec_b = alts_stock
        .iter()
        .find(|a| a.source_id.contains("RecB"))
        .expect("RecB alternative present");
    assert!(
        rec_b.blocked_reason.is_some(),
        "RecB with 0 stock must set blocked_reason in MaxFromStock"
    );

    for obj in [
        ObjectiveMetric::EffectiveTargetXpPerHr,
        ObjectiveMetric::TotalXpPerHr,
        ObjectiveMetric::BestAfkSchedule,
    ] {
        let mut req_obj = ChainRequest::new(
            profile.clone(),
            ChainTarget::Item {
                item_id: "MelvorBase:ItemX".into(),
            },
        );
        req_obj.mode = CalcMode::TargetQuantity(5);
        req_obj.objective = obj;
        req_obj.stage1_trials = 20;
        req_obj.stage2_trials = 20;
        let alts = runner
            .preview_node_alternatives(&req_obj, &["MelvorBase:ItemX".into()], &SimJobToken::new())
            .unwrap();
        assert!(alts.len() >= 3);
        assert!(
            !alts
                .iter()
                .any(|a| a.source_id == "quest:MelvorBase:QuestX"),
            "QuestReward must be excluded from preview_node_alternatives (runner.rs:1096)"
        );
    }
}

/// Covers:
/// - `runner.rs:955-957` (`recover_item_route` comparing materials on a Recipe fallback after a
///   deadly combat drop failed preview trials)
/// - `runner/sourcing.rs:566` (`replenishment_candidate` replacing initial supplier on `TrueNetGpPerHr`)
#[test]
fn runner_recover_item_route_recipe_and_replenishment_candidate() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (sid, name) in [
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Mining", "Mining"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    for (id, sell) in [
        ("MelvorBase:Mat", 5),
        ("MelvorBase:Target", 10),
        ("MelvorBase:Gem", 5000),
        ("MelvorBase:Final", 50),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    let mut killer = enemy("MelvorBase:Killer", 10, 99, 99, 500.0, 500.0);
    killer
        .drops
        .fixed_items
        .push(fixed_drop("MelvorBase:Target", 100));
    c.enemies.insert(killer.id.clone(), killer);
    c.combat_areas.insert(
        "MelvorBase:DeadlyArea".into(),
        combat_area("MelvorBase:DeadlyArea", vec!["MelvorBase:Killer"], 0),
    );
    c.mining_recipes.insert(
        "MelvorBase:MineMat".into(),
        simple_mining_recipe("MelvorBase:MineMat", "MelvorBase:Mat", 1000.0, 5.0),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftTarget".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftTarget",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![("MelvorBase:Mat", 1)],
            ("MelvorBase:Target", 1),
        ),
    );
    let mut gem_mine = simple_mining_recipe("MelvorBase:MineMatGem", "MelvorBase:Mat", 3000.0, 5.0);
    gem_mine
        .random_products_per_hit
        .push(chance_item("MelvorBase:Gem", 1, 1.0));
    c.mining_recipes.insert(gem_mine.id.clone(), gem_mine);
    c.artisan_recipes.insert(
        "MelvorBase:CraftFinal".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftFinal",
            "MelvorBase:Crafting",
            1000.0,
            10.0,
            vec![("MelvorBase:Mat", 1)],
            ("MelvorBase:Final", 1),
        ),
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 1);
    let runner = SimRunner::new(catalog, profile.clone());

    let mut req_rec = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:Target".into(),
        },
    );
    req_rec.mode = CalcMode::TargetQuantity(5);
    req_rec.objective = ObjectiveMetric::FastestTime;
    req_rec.stage1_trials = 4;
    req_rec.stage2_trials = 4;
    let rep_rec = runner
        .run_chain_two_stage(&req_rec, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(rep_rec.death_probability, 0.0);
    assert!(rep_rec.output_quantity >= 5.0);

    let mut prof_bank = profile;
    prof_bank.owned_pool.set_bank_quantity("MelvorBase:Mat", 5);
    let mut req_rep = ChainRequest::new(
        prof_bank,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Crafting".into(),
            recipe_id: "MelvorBase:CraftFinal".into(),
            alternative_reward_mode_id: None,
        }),
    );
    req_rep.mode = CalcMode::TargetQuantity(10);
    req_rep.objective = ObjectiveMetric::TrueNetGpPerHr;
    req_rep.use_bank_for_submaterials = true;
    req_rep.stage1_trials = 4;
    req_rep.stage2_trials = 4;
    let rep_gp = runner
        .run_chain_two_stage(&req_rep, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        rep_gp.true_net_gp_per_hr > 100_000.0,
        "expected Gem-dropping miner to win replenishment GP/hr, got {}",
        rep_gp.true_net_gp_per_hr
    );
}

// ============================================================================
// SECTION C: optimizer.rs
// ============================================================================

/// Covers:
/// - `optimizer.rs:219` (`ChainTarget::Combat(EnemyInArea)` root enemy detection)
/// - `optimizer.rs:232` (`req.node_overrides` keyed by `root_item_id`)
/// - `optimizer.rs:284` (`strip_toolbelt_potion_slots` `extra_consumables.retain`)
/// - `optimizer.rs:449` (`equip_toolbelt_safely` fallback by `item_id` in `base_loadout.extra_consumables`)
/// - `optimizer.rs:1406` (`is_cons && !include_consumables` toolbelt skip)
/// - `optimizer.rs:1427-1428` (14 toolbelt candidates pruning preserving set member + equipped)
#[test]
fn optimizer_chain_overrides_potion_strip_and_toolbelt_pruning() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    c.skills.insert(
        "MelvorBase:Mining".into(),
        skill("MelvorBase:Mining", "Mining", false),
    );
    c.items.insert(
        "MelvorBase:Ore".into(),
        item("MelvorBase:Ore", 50, Default::default()),
    );
    c.mining_recipes.insert(
        "MelvorBase:MineOre".into(),
        simple_mining_recipe("MelvorBase:MineOre", "MelvorBase:Ore", 3000.0, 20.0),
    );
    c.enemies.insert(
        "MelvorBase:Slime".into(),
        enemy("MelvorBase:Slime", 20, 5, 5, 0.0, 3000.0),
    );
    c.combat_areas.insert(
        "MelvorBase:Field".into(),
        combat_area("MelvorBase:Field", vec!["MelvorBase:Slime"], 0),
    );

    c.toolbelt_slots.insert(
        "MelvorBase:PickSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:PickSlot".into(),
            display_name: "Pick".into(),
            fits_type: "MelvorBase:PickType".into(),
            skill_id: Some("MelvorBase:Mining".into()),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:Potion".into(),
        ToolbeltSlot {
            id: "MelvorBase:Potion".into(),
            display_name: "Potion".into(),
            fits_type: "MelvorBase:Potion".into(),
            skill_id: Some("MelvorBase:Mining".into()),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "MelvorBase:MiningCharm".into(),
        item(
            "MelvorBase:MiningCharm",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:PickType".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![comp_mod(
                        "MelvorBase:MiningAction",
                        "PercentInterval",
                        -0.40,
                    )])),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:ActionComplete".into(),
                        data: Default::default(),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    let mut profile = PlayerProfile::default();
    for i in 0..14 {
        let id = format!("MelvorBase:Pick{i:02}");
        let bonus = if i < 12 {
            -0.05 - (i as f64) * 0.01
        } else {
            0.0
        };
        c.items.insert(
            id.clone(),
            item(
                &id,
                10,
                ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:PickType".into(),
                        requirements: vec![],
                        bonuses: if bonus != 0.0 {
                            Some(mod_bundle(vec![comp_mod(
                                "MelvorBase:MiningAction",
                                "PercentInterval",
                                bonus,
                            )]))
                        } else {
                            None
                        },
                        can_equip_quantity: false,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
            ),
        );
        profile.owned_pool.mark_owned(&id);
    }
    c.equipment_set_bonuses.insert(
        "MelvorBase:PickSet".into(),
        EquipmentSetBonus {
            id: "MelvorBase:PickSet".into(),
            display_name: "Pick Set".into(),
            items: vec!["MelvorBase:Pick12".into()],
            applies_to: vec![],
            bonuses: vec![EquipmentSetBonusTier {
                item_count: 1,
                modifiers: mod_bundle(vec![comp_mod(
                    "MelvorBase:MiningAction",
                    "PercentInterval",
                    -0.25,
                )]),
            }],
        },
    );
    c.items.insert(
        "MelvorBase:MiningPot".into(),
        item(
            "MelvorBase:MiningPot",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:ActionComplete".into(),
                        data: Default::default(),
                    }],
                }),
                ..Default::default()
            },
        ),
    );

    let catalog = finalize(c);
    set_all_levels(&catalog, &mut profile, 20);
    profile.owned_pool.mark_owned("MelvorBase:MiningCharm");
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:MiningCharm", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:MiningPot", 50);

    let mut mining_lo = SkillLoadout::default();
    mining_lo
        .toolbelt
        .insert("MelvorBase:PickSlot".into(), "MelvorBase:Pick13".into());
    mining_lo
        .toolbelt
        .insert("MelvorBase:Potion".into(), "MelvorBase:MiningPot".into());
    mining_lo.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:MiningPot",
        DepletionMode::Deplete,
    ));
    mining_lo.extra_consumables.insert(
        "alt_pot_key".into(),
        ConsumableSlotConfig::new("MelvorBase:MiningPot", DepletionMode::Deplete),
    );
    let mut other_charm_cfg =
        ConsumableSlotConfig::new("MelvorBase:MiningCharm", DepletionMode::Infinite);
    other_charm_cfg.enabled = false;
    mining_lo
        .extra_consumables
        .insert("other_charm_key".into(), other_charm_cfg);
    profile
        .skill_loadouts
        .insert("MelvorBase:Mining".into(), mining_lo);

    let res_no_cons = auto_equip_best_owned(
        &catalog,
        &profile,
        &AutoEquipTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: "MelvorBase:MineOre".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert_eq!(
        res_no_cons
            .recommended_loadout
            .toolbelt
            .get("MelvorBase:PickSlot")
            .map(String::as_str),
        Some("MelvorBase:Pick12"),
        "pruned set member Pick12 should be preserved and selected"
    );

    let res_cons = auto_equip_best_owned(
        &catalog,
        &profile,
        &AutoEquipTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: "MelvorBase:MineOre".into(),
        }),
        AutoEquipGoal::FastestActionSpeed,
        true,
        None,
    );
    assert_eq!(
        res_cons
            .recommended_loadout
            .toolbelt
            .get("MelvorBase:PickSlot")
            .map(String::as_str),
        Some("MelvorBase:MiningCharm")
    );
    assert_eq!(
        res_cons
            .recommended_loadout
            .extra_consumables
            .get("MelvorBase:PickSlot")
            .map(|c| c.depletion_mode),
        Some(DepletionMode::Infinite),
        "equip_toolbelt_safely must inherit DepletionMode::Infinite from extra_consumables by item_id"
    );

    let chain_combat = ChainRequest::new(
        profile.clone(),
        ChainTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:Slime".into(),
            area_id: "MelvorBase:Field".into(),
        }),
    );
    let res_chain_combat = auto_equip_best_owned(
        &catalog,
        &profile,
        &AutoEquipTarget::Chain(Box::new(chain_combat)),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert_eq!(res_chain_combat.skill_id, "MelvorBase:Combat");

    let mut chain_item = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:Ore".into(),
        },
    );
    let mut ov_lo = SkillLoadout::default();
    ov_lo
        .toolbelt
        .insert("MelvorBase:PickSlot".into(), "MelvorBase:Pick12".into());
    chain_item.node_overrides.insert(
        "MelvorBase:Ore".into(),
        ChainNodeOverride {
            loadout: Some(ov_lo),
            ..Default::default()
        },
    );
    let res_chain_item = auto_equip_best_owned(
        &catalog,
        &profile,
        &AutoEquipTarget::Chain(Box::new(chain_item)),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert_eq!(res_chain_item.skill_id, "MelvorBase:Mining");
    assert!(res_chain_item.baseline_xp_per_hr > 0.0);
}

/// Covers:
/// - `optimizer.rs:1067` (SkillAction with 0 XP for target skill falls back to summing `xp_gained`)
/// - `optimizer.rs:1084-1085` (GP currency spent deducted in `evaluate_loadout_for_target`)
/// - `optimizer.rs:1098-1099` (food consumed deducted in `evaluate_loadout_for_target` for Agility)
#[test]
fn optimizer_skill_action_zero_xp_currency_spent_and_food_cost() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c.currencies.insert(GP.into(), currency(GP));
    c.items.insert(
        "MelvorBase:Apple".into(),
        food_item("MelvorBase:Apple", 25, 20),
    );
    c.shop_purchases.insert(
        "MelvorBase:AE".into(),
        auto_eat_shop("MelvorBase:AE", 0.4, 0.8, 1.0),
    );
    simple_agility_course(
        &mut c,
        "MelvorBase:TrapCourse",
        "MelvorBase:SpikeTrap",
        "MelvorBase:Tech1",
        0.0,
    );
    if let Some(obs) = c.agility_obstacles.get_mut("MelvorBase:SpikeTrap") {
        obs.is_trap = true;
        obs.damage = 15.0;
        obs.difficulty = 50.0;
    }
    if let Some(path) = c.agility_course_paths.get_mut("MelvorBase:TrapCourse_path") {
        path.base_experience = 0.0;
    }
    if let Some(course) = c.agility_courses.get_mut("MelvorBase:TrapCourse") {
        course.entry_cost = Some(CostBundle {
            items: vec![],
            currencies: vec![CurrencyQty {
                currency_id: GP.into(),
                quantity: 50,
            }],
        });
    }

    let catalog = finalize(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 20);
    profile.set_shop_purchase("MelvorBase:AE", 1);
    profile.owned_pool.set_currency(GP, 100_000);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Apple", 500);
    let mut agil_lo = SkillLoadout::default();
    agil_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Apple",
        DepletionMode::Infinite,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Agility".into(), agil_lo);

    let res = auto_equip_best_owned(
        &catalog,
        &profile,
        &AutoEquipTarget::SkillAction(SkillActionTarget::Agility {
            course_id: "MelvorBase:TrapCourse".into(),
            path_id: "MelvorBase:TrapCourse_path".into(),
        }),
        AutoEquipGoal::MaxNetGpPerHr,
        false,
        None,
    );
    assert_eq!(res.baseline_xp_per_hr, 0.0);
    assert!(
        res.baseline_net_gp_per_hr < 0.0,
        "entry GP and food consumed should produce negative net GP/hr, got {}",
        res.baseline_net_gp_per_hr
    );
}

/// Covers:
/// - `optimizer.rs:1580-1587` (`score_2h > score_1h + score_oh` in `BestCombatSafeAutoEat` def_seed)
/// - `optimizer.rs:1631-1637` (`best_1h` equipped when no offhand in `BestCombatSafeAutoEat` def_seed)
/// - `optimizer.rs:1662` (toolbelt set seed prefers slot already holding item)
/// - `optimizer.rs:1695` (toolbelt set seed skips item already in another locked slot)
/// - `optimizer.rs:1849-1850` (coupled move 1: switching from 2H weapon to 1H + Offhand)
/// - `optimizer.rs:2153-2154` (5th set-group re-check beats best after acquiring food)
/// - `optimizer.rs:2281-2285` (`Ammo` slot diff when `loadout.ammo` changes without `equipment[Ammo]` diff)
#[test]
fn optimizer_combat_defense_seeds_coupled_moves_set_recheck_and_ammo_diff() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    c.shop_purchases.insert(
        "MelvorBase:AE".into(),
        auto_eat_shop("MelvorBase:AE", 0.4, 0.8, 1.0),
    );
    c.items.insert(
        "MelvorBase:Shark".into(),
        food_item("MelvorBase:Shark", 10, 120),
    );
    c.enemies.insert(
        "MelvorBase:Bruiser".into(),
        enemy("MelvorBase:Bruiser", 60, 40, 40, 40.0, 2400.0),
    );
    // Case D: Chipper has 100 HP, low max hit (never oneshot even at 0 Armour), fast attacks so all
    // helms need Shark (attaching Shark to best_loadout), while without food Helm1..4 outrank Helm5.
    c.enemies.insert(
        "MelvorBase:Chipper".into(),
        enemy("MelvorBase:Chipper", 100, 99, 10, 5.0, 400.0),
    );
    c.combat_areas.insert(
        "MelvorBase:Arena".into(),
        combat_area(
            "MelvorBase:Arena",
            vec!["MelvorBase:Bruiser", "MelvorBase:Chipper"],
            0,
        ),
    );

    let mut s_2h_def = BTreeMap::new();
    s_2h_def.insert("MelvorBase:Armour".into(), 200.0);
    s_2h_def.insert("MelvorBase:MeleeStrengthBonus".into(), 40.0);
    s_2h_def.insert("MelvorBase:AttackInterval".into(), 2400.0);
    c.items.insert(
        "MelvorBase:FortressMaul".into(),
        weapon_item(
            "MelvorBase:FortressMaul",
            100,
            "MelvorBase:Melee",
            vec!["MelvorBase:Weapon", "MelvorBase:Offhand", "MelvorBase:Ammo"],
            s_2h_def,
            None,
            None,
        ),
    );
    let mut s_1h_def = BTreeMap::new();
    s_1h_def.insert("MelvorBase:Armour".into(), 50.0);
    s_1h_def.insert("MelvorBase:MeleeStrengthBonus".into(), 30.0);
    s_1h_def.insert("MelvorBase:AttackInterval".into(), 2200.0);
    c.items.insert(
        "MelvorBase:GuardSword".into(),
        weapon_item(
            "MelvorBase:GuardSword",
            50,
            "MelvorBase:Melee",
            vec!["MelvorBase:Weapon"],
            s_1h_def,
            None,
            None,
        ),
    );
    let mut s_2h_weak = BTreeMap::new();
    s_2h_weak.insert("MelvorBase:MeleeStrengthBonus".into(), 35.0);
    s_2h_weak.insert("MelvorBase:AttackInterval".into(), 2200.0);
    c.items.insert(
        "MelvorBase:Weak2H".into(),
        weapon_item(
            "MelvorBase:Weak2H",
            10,
            "MelvorBase:Melee",
            vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
            s_2h_weak,
            None,
            None,
        ),
    );
    let mut s_oh = BTreeMap::new();
    s_oh.insert("MelvorBase:MeleeStrengthBonus".into(), 40.0);
    s_oh.insert("MelvorBase:Armour".into(), 20.0);
    c.items.insert(
        "MelvorBase:PowerOrb".into(),
        armor_item("MelvorBase:PowerOrb", 50, "MelvorBase:Offhand", s_oh, None),
    );

    c.toolbelt_slots.insert(
        "MelvorBase:CharmA".into(),
        ToolbeltSlot {
            id: "MelvorBase:CharmA".into(),
            display_name: "Charm A".into(),
            fits_type: "MelvorBase:Charm".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:CharmB".into(),
        ToolbeltSlot {
            id: "MelvorBase:CharmB".into(),
            display_name: "Charm B".into(),
            fits_type: "MelvorBase:Charm".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            unlock_requirements: vec![req_level("MelvorBase:Attack", 99)],
        },
    );
    for (id, dmg) in [("MelvorBase:Charm1", 0.05), ("MelvorBase:Charm2", 0.01)] {
        c.items.insert(
            id.into(),
            item(
                id,
                10,
                ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:Charm".into(),
                        requirements: vec![],
                        bonuses: Some(mod_bundle(vec![comp_mod(
                            "MelvorBase:Combat",
                            "PercentDamage",
                            dmg,
                        )])),
                        can_equip_quantity: false,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
            ),
        );
    }
    c.equipment_set_bonuses.insert(
        "MelvorBase:CharmSet1".into(),
        EquipmentSetBonus {
            id: "MelvorBase:CharmSet1".into(),
            display_name: "Charm Set 1".into(),
            items: vec!["MelvorBase:Charm1".into()],
            applies_to: vec![],
            bonuses: vec![EquipmentSetBonusTier {
                item_count: 1,
                modifiers: mod_bundle(vec![comp_mod("MelvorBase:Combat", "PercentDamage", 0.02)]),
            }],
        },
    );
    c.equipment_set_bonuses.insert(
        "MelvorBase:CharmSet2".into(),
        EquipmentSetBonus {
            id: "MelvorBase:CharmSet2".into(),
            display_name: "Charm Set 2".into(),
            items: vec!["MelvorBase:Charm2".into()],
            applies_to: vec![],
            bonuses: vec![EquipmentSetBonusTier {
                item_count: 1,
                modifiers: mod_bundle(vec![comp_mod("MelvorBase:Combat", "PercentDamage", 0.01)]),
            }],
        },
    );

    // 2-piece set for Helm5 + Shield5: single-slot ascent cannot discover it, and without food
    // Helm5+Shield5 dies (ranks outside top_k=4), then at L2135 it receives Shark and its +300% max hit wins!
    c.items.insert(
        "MelvorBase:Shield5".into(),
        armor_item(
            "MelvorBase:Shield5",
            10,
            "MelvorBase:Offhand",
            BTreeMap::new(),
            None,
        ),
    );
    for i in 1..=5 {
        let hid = format!("MelvorBase:Helm{i}");
        let mut hs = BTreeMap::new();
        if i == 5 {
            hs.insert("MelvorBase:Armour".into(), 0.0);
        } else {
            hs.insert("MelvorBase:Armour".into(), 20.0 + (i as f64) * 15.0);
            hs.insert("MelvorBase:MeleeStrengthBonus".into(), (i as f64) * 2.0);
        }
        c.items.insert(
            hid.clone(),
            armor_item(&hid, 10, "MelvorBase:Head", hs, None),
        );
        let (items, count) = if i == 5 {
            (vec![hid, "MelvorBase:Shield5".into()], 2)
        } else {
            (vec![hid], 1)
        };
        c.equipment_set_bonuses.insert(
            format!("MelvorBase:HelmSet{i}"),
            EquipmentSetBonus {
                id: format!("MelvorBase:HelmSet{i}"),
                display_name: format!("Helm Set {i}"),
                items,
                applies_to: vec![],
                bonuses: vec![EquipmentSetBonusTier {
                    item_count: count,
                    modifiers: mod_bundle(vec![comp_mod(
                        "MelvorBase:Experience",
                        "PercentXPGained",
                        if i == 5 { 3.0 } else { 0.05 * i as f64 },
                    )]),
                }],
            },
        );
    }

    let catalog = finalize(c);

    // Case A
    let mut prof_a = PlayerProfile::default();
    set_all_levels(&catalog, &mut prof_a, 40);
    prof_a.set_shop_purchase("MelvorBase:AE", 1);
    for id in [
        "MelvorBase:FortressMaul",
        "MelvorBase:GuardSword",
        "MelvorBase:Charm1",
        "MelvorBase:Charm2",
    ] {
        prof_a.owned_pool.mark_owned(id);
    }
    let mut lo_a = SkillLoadout::default();
    lo_a.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:StaleArrow",
        DepletionMode::Deplete,
    ));
    lo_a.toolbelt
        .insert("MelvorBase:CharmA".into(), "MelvorBase:Charm1".into());
    lo_a.toolbelt
        .insert("MelvorBase:CharmB".into(), "MelvorBase:Charm2".into());
    prof_a
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_a);

    let res_a = auto_equip_best_owned(
        &catalog,
        &prof_a,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:Bruiser".into(),
            area_id: "MelvorBase:Arena".into(),
        }),
        AutoEquipGoal::BestCombatSafeAutoEat,
        true,
        None,
    );
    assert_eq!(
        res_a
            .recommended_loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str),
        Some("MelvorBase:FortressMaul")
    );
    assert!(
        res_a
            .slot_diffs
            .iter()
            .any(|d| d.category == "Ammo" && d.slot_id == "Ammo"),
        "clearing stale ammo without equipment[Ammo] diff must emit Ammo slot_diff, got {:?}",
        res_a.slot_diffs
    );

    // Case B
    let mut prof_b = PlayerProfile::default();
    set_all_levels(&catalog, &mut prof_b, 40);
    prof_b.owned_pool.mark_owned("MelvorBase:GuardSword");
    let res_b = auto_equip_best_owned(
        &catalog,
        &prof_b,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:Bruiser".into(),
            area_id: "MelvorBase:Arena".into(),
        }),
        AutoEquipGoal::BestCombatSafeAutoEat,
        false,
        None,
    );
    assert_eq!(
        res_b
            .recommended_loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str),
        Some("MelvorBase:GuardSword")
    );

    // Case C
    let mut prof_c = PlayerProfile::default();
    set_all_levels(&catalog, &mut prof_c, 50);
    prof_c.set_shop_purchase("MelvorBase:AE", 1);
    prof_c.owned_pool.mark_owned("MelvorBase:Weak2H");
    prof_c.owned_pool.mark_owned("MelvorBase:GuardSword");
    prof_c.owned_pool.mark_owned("MelvorBase:PowerOrb");
    let mut lo_c = SkillLoadout::default();
    lo_c.equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:Weak2H".into());
    prof_c
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_c);
    let res_c = auto_equip_best_owned(
        &catalog,
        &prof_c,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:Bruiser".into(),
            area_id: "MelvorBase:Arena".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert_eq!(
        res_c
            .recommended_loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str),
        Some("MelvorBase:GuardSword")
    );
    assert_eq!(
        res_c
            .recommended_loadout
            .equipment
            .get("MelvorBase:Offhand")
            .map(String::as_str),
        Some("MelvorBase:PowerOrb")
    );

    // Case D: Chipper hits below Auto-Eat limit with Shark, but kills no-food setups.
    let mut prof_d = PlayerProfile::default();
    set_all_levels(&catalog, &mut prof_d, 25);
    prof_d.set_skill_level("MelvorBase:Hitpoints", 25);
    prof_d.set_shop_purchase("MelvorBase:AE", 1);
    prof_d
        .owned_pool
        .set_consumable_quantity("MelvorBase:Shark", 50_000);
    prof_d.owned_pool.mark_owned("MelvorBase:GuardSword");
    prof_d.owned_pool.mark_owned("MelvorBase:Shield5");
    for i in 1..=5 {
        prof_d.owned_pool.mark_owned(format!("MelvorBase:Helm{i}"));
    }
    let mut lo_d = SkillLoadout::default();
    lo_d.equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:GuardSword".into());
    prof_d
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_d);
    let res_d = auto_equip_best_owned(
        &catalog,
        &prof_d,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:Chipper".into(),
            area_id: "MelvorBase:Arena".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
    );
    assert_eq!(
        res_d
            .recommended_loadout
            .equipment
            .get("MelvorBase:Head")
            .map(String::as_str),
        Some("MelvorBase:Helm5"),
        "Helm5 with Shark should win via set-group re-check; res_d={res_d:?}"
    );
}

/// Covers:
/// - `optimizer.rs:2482` (`DISABLED_SLOT_IDS` skipped in `combat_presets`)
/// - `optimizer.rs:2487` (locked `EquipmentSlot` skipped in `combat_presets`)
/// - `optimizer.rs:2754` (compatible ammo tie-break by `id` in `combat_presets`)
/// - `optimizer.rs:3014` (`player_imbuement_rune_costs` in `analytical_combat_loadout_metrics`)
/// - `optimizer.rs:3065-3071` (`eval_one_enemy` returns `None` when 0 DPS in `analytical_combat_loadout_metrics`)
#[test]
fn optimizer_combat_presets_imbuement_and_zero_dps() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    c.equipment_slots.insert(
        "MelvorBase:RingSlot2".into(),
        EquipmentSlot {
            id: "MelvorBase:RingSlot2".into(),
            display_name: "Ring 2".into(),
            fits_type: "MelvorBase:Ring".into(),
            unlock_requirements: vec![],
        },
    );
    c.equipment_slots.insert(
        "MelvorBase:LockedSlot".into(),
        EquipmentSlot {
            id: "MelvorBase:LockedSlot".into(),
            display_name: "Locked".into(),
            fits_type: "MelvorBase:Locked".into(),
            unlock_requirements: vec![req_level("MelvorBase:Attack", 99)],
        },
    );
    let mut bow_stats = BTreeMap::new();
    bow_stats.insert("MelvorBase:RangedStrengthBonus".into(), 20.0);
    bow_stats.insert("MelvorBase:AttackInterval".into(), 2400.0);
    c.items.insert(
        "MelvorBase:Shortbow".into(),
        weapon_item(
            "MelvorBase:Shortbow",
            50,
            "MelvorBase:Bow",
            vec!["MelvorBase:Weapon"],
            bow_stats,
            Some("MelvorBase:Arrow"),
            None,
        ),
    );
    for aid in ["MelvorBase:ArrowA", "MelvorBase:ArrowB"] {
        let mut arrow = equip_item(
            aid,
            5,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrow"),
        );
        arrow
            .capabilities
            .equipment
            .as_mut()
            .unwrap()
            .equipment_type = "MelvorBase:Ammo".into();
        c.items.insert(aid.into(), arrow);
    }
    c.items.insert(
        "MelvorBase:AirRune".into(),
        item("MelvorBase:AirRune", 10, Default::default()),
    );
    let mut staff_stats = BTreeMap::new();
    staff_stats.insert("MelvorBase:AttackInterval".into(), 2400.0);
    c.items.insert(
        "MelvorBase:Staff".into(),
        weapon_item(
            "MelvorBase:Staff",
            50,
            "MelvorBase:Staff",
            vec!["MelvorBase:Weapon"],
            staff_stats,
            None,
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:Character",
                "PercentMaxHit",
                -1.0,
            )])),
        ),
    );
    let mut sp_zero = MagicSpell {
        id: "MelvorBase:ZeroSpell".into(),
        display_name: "Zero Spell".into(),
        icon: String::new(),
        book: "standard".into(),
        element: "MelvorBase:Air".into(),
        stats: CombatStatsBlock::default(),
        rune_costs: vec![],
        unlock_requirements: vec![],
        attack_override: None,
    };
    sp_zero
        .stats
        .stats
        .insert("MelvorBase:MagicBaseMaxHit".into(), 0.0);
    c.magic_spells.insert(sp_zero.id.clone(), sp_zero);
    let mut sp_real = MagicSpell {
        id: "MelvorBase:BoltSpell".into(),
        display_name: "Bolt Spell".into(),
        icon: String::new(),
        book: "standard".into(),
        element: "MelvorBase:Air".into(),
        stats: CombatStatsBlock::default(),
        rune_costs: vec![ItemQty {
            item_id: "MelvorBase:AirRune".into(),
            quantity: 1,
        }],
        unlock_requirements: vec![],
        attack_override: None,
    };
    sp_real
        .stats
        .stats
        .insert("MelvorBase:MagicBaseMaxHit".into(), 30.0);
    c.magic_spells.insert(sp_real.id.clone(), sp_real);
    c.imbuements.insert(
        "MelvorBase:AirImbue".into(),
        Imbuement {
            id: "MelvorBase:AirImbue".into(),
            display_name: "Air Imbue".into(),
            icon: String::new(),
            element: "MelvorBase:Air".into(),
            bonuses: None,
            rune_costs: vec![ItemQty {
                item_id: "MelvorBase:AirRune".into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
        },
    );
    c.combat_passives.insert(
        "MelvorBase:FullImmunity".into(),
        CombatPassive {
            id: "MelvorBase:FullImmunity".into(),
            display_name: "Immune".into(),
            modifiers: mod_bundle(vec![comp_mod("MelvorBase:Target", "ImmunityFrom", 1.0)]),
        },
    );
    let mut e_immune = enemy("MelvorBase:ImmuneDummy", 50, 1, 1, 0.0, 4000.0);
    e_immune.passives.push("MelvorBase:FullImmunity".into());
    c.enemies.insert(e_immune.id.clone(), e_immune);
    c.enemies.insert(
        "MelvorBase:Dummy".into(),
        enemy("MelvorBase:Dummy", 50, 1, 1, 0.0, 4000.0),
    );
    c.combat_areas.insert(
        "MelvorBase:Yard".into(),
        combat_area(
            "MelvorBase:Yard",
            vec!["MelvorBase:Dummy", "MelvorBase:ImmuneDummy"],
            0,
        ),
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 20);
    profile.owned_pool.mark_owned("MelvorBase:Shortbow");
    profile.owned_pool.mark_owned("MelvorBase:Staff");
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:ArrowA", 200);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:ArrowB", 200);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:AirRune", 500);

    let runner = SimRunner::new(catalog.clone(), profile.clone());
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                optimize_owned_gear: true,
                trials: 4,
                steady_state_hours: 1.0,
                dynamic_leveling: false,
                ..Default::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    assert_eq!(rows.len(), 2);

    let mut lo_imbue = SkillLoadout::default();
    lo_imbue
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:Staff".into());
    lo_imbue.attack_stance = Some("MelvorBase:MagicStandard".into());
    lo_imbue.magic_spell = Some("MelvorBase:BoltSpell".into());
    lo_imbue.magic_imbuement = Some("MelvorBase:AirImbue".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_imbue);
    let res_imb = auto_equip_best_owned(
        &catalog,
        &profile,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:Dummy".into(),
            area_id: "MelvorBase:Yard".into(),
        }),
        AutoEquipGoal::MaxNetGpPerHr,
        false,
        None,
    );
    assert!(res_imb.baseline_net_gp_per_hr <= 0.0);

    profile
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .magic_spell = Some("MelvorBase:ZeroSpell".into());
    let res_zero = auto_equip_best_owned(
        &catalog,
        &profile,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:ImmuneDummy".into(),
            area_id: "MelvorBase:Yard".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert_eq!(res_zero.baseline_xp_per_hr, 0.0);
    assert!(res_zero.candidates_evaluated >= 2);
}

// ============================================================================
// SECTION D: seeds.rs & quests.rs
// ============================================================================

/// Covers:
/// - `seeds.rs:429` (`rate <= 1e-9` skipped in `project_items_to_seeds`)
/// - `seeds.rs:434-436` (direct drop overrides `via_container` label)
/// - `seeds.rs:444` (`srate <= 1e-9` skipped for container EV)
/// - `seeds.rs:1143` (0-DPS Enemy skipped in `plan_seed_finder`)
/// - `seeds.rs:1221` (0-DPS Dungeon skipped in `plan_seed_finder`)
/// - `seeds.rs:1241` (Dungeon wave with only nonexistent enemy skipped)
/// - `seeds.rs:1266` (Dungeon with empty projected `seed_rates` skipped)
#[test]
fn seeds_direct_overrides_container_tiny_rates_zero_dps_and_invalid_dungeon() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    for id in [
        "MelvorBase:SeedDirect",
        "MelvorBase:SeedTiny",
        "MelvorBase:SeedZeroDps",
        "MelvorBase:Log",
        "MelvorBase:Junk",
    ] {
        c.items.insert(id.into(), item(id, 1, Default::default()));
    }
    let mut wc_rec = simple_wc_recipe("MelvorBase:SeedTree", "MelvorBase:Log", 2000.0, 10.0);
    for i in 0..25 {
        let box_id = format!("MelvorBase:SeedBox{i:02}");
        c.items.insert(
            box_id.clone(),
            item(
                &box_id,
                1,
                ItemCapabilities {
                    openable: Some(OpenableCapability {
                        always_drops: vec![ItemQty {
                            item_id: "MelvorBase:SeedDirect".into(),
                            quantity: 1,
                        }],
                        drop_table: vec![],
                        requirements: vec![],
                    }),
                    ..Default::default()
                },
            ),
        );
        wc_rec
            .random_products_per_cut
            .push(chance_item(&box_id, 1, 0.5));
    }
    wc_rec
        .random_products_per_cut
        .push(chance_item("MelvorBase:SeedDirect", 1, 1.0));
    wc_rec
        .random_products_per_cut
        .push(chance_item("MelvorBase:SeedTiny", 1, 1e-13));
    c.woodcutting_recipes.insert(wc_rec.id.clone(), wc_rec);

    // Openable with tiny relative weight (1e-13 vs 1.0) so EV * rate <= 1e-9 -> hits seeds.rs:444 & :1266!
    c.items.insert(
        "MelvorBase:TinyChest".into(),
        item(
            "MelvorBase:TinyChest",
            1,
            ItemCapabilities {
                openable: Some(OpenableCapability {
                    always_drops: vec![],
                    drop_table: vec![
                        WeightedItemDrop {
                            item_id: "MelvorBase:SeedTiny".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: 1e-13,
                        },
                        WeightedItemDrop {
                            item_id: "MelvorBase:Junk".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: 1.0,
                        },
                    ],
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    // Immune enemy + dungeon for seeds.rs:1143 & :1221 (player_hit_chance == 0 -> raw_dps == 0!).
    c.combat_passives.insert(
        "MelvorBase:FullImmunity".into(),
        CombatPassive {
            id: "MelvorBase:FullImmunity".into(),
            display_name: "Immune".into(),
            modifiers: mod_bundle(vec![comp_mod("MelvorBase:Target", "ImmunityFrom", 1.0)]),
        },
    );
    let mut e_immune = enemy("MelvorBase:ImmuneMob", 20, 1, 1, 0.0, 3000.0);
    e_immune.passives.push("MelvorBase:FullImmunity".into());
    e_immune
        .drops
        .fixed_items
        .push(fixed_drop("MelvorBase:SeedZeroDps", 1));
    c.enemies.insert(e_immune.id.clone(), e_immune);
    c.combat_areas.insert(
        "MelvorBase:ImmuneArea".into(),
        combat_area("MelvorBase:ImmuneArea", vec!["MelvorBase:ImmuneMob"], 0),
    );
    c.dungeons.insert(
        "MelvorBase:ImmuneDungeon".into(),
        dungeon(
            "MelvorBase:ImmuneDungeon",
            vec!["MelvorBase:ImmuneMob"],
            0,
            DropPool {
                fixed_items: vec![fixed_drop("MelvorBase:SeedZeroDps", 1)],
                ..Default::default()
            },
        ),
    );
    let e_ok = enemy("MelvorBase:WeakGoblin", 20, 1, 1, 0.0, 3000.0);
    c.enemies.insert(e_ok.id.clone(), e_ok);
    c.combat_areas.insert(
        "MelvorBase:GoblinArea".into(),
        combat_area("MelvorBase:GoblinArea", vec!["MelvorBase:WeakGoblin"], 0),
    );
    c.dungeons.insert(
        "MelvorBase:TinyDungeon".into(),
        dungeon(
            "MelvorBase:TinyDungeon",
            vec!["MelvorBase:WeakGoblin"],
            0,
            DropPool {
                fixed_items: vec![fixed_drop("MelvorBase:TinyChest", 1)],
                ..Default::default()
            },
        ),
    );
    c.dungeons.insert(
        "MelvorBase:GhostDungeon".into(),
        dungeon(
            "MelvorBase:GhostDungeon",
            vec!["MelvorBase:NoSuchEnemy"],
            0,
            DropPool {
                fixed_items: vec![fixed_drop("MelvorBase:SeedDirect", 1)],
                ..Default::default()
            },
        ),
    );

    let catalog = finalize(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 20);

    let rep1 = plan_seed_finder(
        &catalog,
        &SeedFinderRequest {
            profile,
            targets: vec![
                SeedTargetQty {
                    item_id: "MelvorBase:SeedDirect".into(),
                    quantity: 50,
                },
                SeedTargetQty {
                    item_id: "MelvorBase:SeedTiny".into(),
                    quantity: 1,
                },
                SeedTargetQty {
                    item_id: "MelvorBase:SeedZeroDps".into(),
                    quantity: 5,
                },
            ],
            use_bank_stock: false,
            allow_shop_purchases: false,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    let direct_step = rep1
        .steps
        .iter()
        .find(|s| s.activity_id == "wc:MelvorBase:SeedTree")
        .expect("SeedTree step");
    assert!(
        direct_step
            .yields
            .iter()
            .find(|y| y.item_id == "MelvorBase:SeedDirect")
            .unwrap()
            .via_container
            .is_none(),
        "direct drop must take precedence over container label"
    );
    for unobt in ["MelvorBase:SeedTiny", "MelvorBase:SeedZeroDps"] {
        let sum = rep1
            .seed_summaries
            .iter()
            .find(|s| s.item_id == unobt)
            .unwrap();
        assert!(
            sum.unobtainable_reason.is_some(),
            "{unobt} should be unobtainable"
        );
    }
}

/// Covers:
/// - `quests.rs:1009` (`best_m.xp_per_hr <= 1e-6` -> `0.0` prep hours)
/// - `quests.rs:1256` (`CompleteDungeon` detail `"Check gear/Auto-Eat"` when !lethal && !safe)
/// - `quests.rs:1659` (`AgilityTechniqueLevel` condition goal already met -> `eta = 0.0`)
/// - `quests.rs:1694` (`AstrologyMajorNodeUnlockCount` condition goal already met -> `eta = 0.0`)
/// - `quests.rs:1726` (unknown `condition_goal` type ignored)
#[test]
fn quests_zero_xp_farming_check_gear_dungeon_and_met_conditions() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    for (sid, name) in [
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Astrology", "Astrology"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    c.items.insert(
        "MelvorBase:Seed".into(),
        item("MelvorBase:Seed", 1, Default::default()),
    );
    c.items.insert(
        "MelvorBase:Crop".into(),
        item("MelvorBase:Crop", 1, Default::default()),
    );
    c.farming_categories
        .insert("cat".into(), simple_farming_category("cat"));
    c.farming_plots.insert(
        "p1".into(),
        FarmingPlot {
            id: "p1".into(),
            display_name: "P1".into(),
            category: "cat".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "MelvorBase:ZeroCrop".into(),
        simple_farming_recipe(
            "MelvorBase:ZeroCrop",
            "cat",
            "MelvorBase:Seed",
            "MelvorBase:Crop",
            60_000.0,
            0.0,
        ),
    );
    c.combat_passives.insert(
        "MelvorBase:FullImmunity".into(),
        CombatPassive {
            id: "MelvorBase:FullImmunity".into(),
            display_name: "Immune".into(),
            modifiers: mod_bundle(vec![comp_mod("MelvorBase:Target", "ImmunityFrom", 1.0)]),
        },
    );
    let mut pacifist = enemy("MelvorBase:PacifistBoss", 100, 1, 1, 0.0, 3000.0);
    pacifist.passives.push("MelvorBase:FullImmunity".into());
    c.enemies.insert(pacifist.id.clone(), pacifist);
    c.dungeons.insert(
        "MelvorBase:ZeroDpsDungeon".into(),
        dungeon(
            "MelvorBase:ZeroDpsDungeon",
            vec!["MelvorBase:PacifistBoss"],
            0,
            DropPool::default(),
        ),
    );
    let mut staff_stats = BTreeMap::new();
    staff_stats.insert("MelvorBase:AttackInterval".into(), 2400.0);
    c.items.insert(
        "MelvorBase:Staff".into(),
        weapon_item(
            "MelvorBase:Staff",
            10,
            "MelvorBase:Staff",
            vec!["MelvorBase:Weapon"],
            staff_stats,
            None,
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:Character",
                "PercentMaxHit",
                -1.0,
            )])),
        ),
    );
    let mut sp_zero = MagicSpell {
        id: "MelvorBase:ZeroSpell".into(),
        display_name: "Zero".into(),
        icon: String::new(),
        book: "standard".into(),
        element: "MelvorBase:Air".into(),
        stats: CombatStatsBlock::default(),
        rune_costs: vec![],
        unlock_requirements: vec![],
        attack_override: None,
    };
    sp_zero
        .stats
        .stats
        .insert("MelvorBase:MagicBaseMaxHit".into(), 0.0);
    c.magic_spells.insert(sp_zero.id.clone(), sp_zero);
    c.astrology_constellations.insert(
        "MelvorBase:StarA".into(),
        AstrologyConstellation {
            id: "MelvorBase:StarA".into(),
            display_name: "Star A".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes_per_major_node: 1,
            minor_nodes: vec!["m1".into()],
            major_nodes: vec!["M1".into()],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.quests.insert(
        "MelvorBase:EdgeQuest".into(),
        Quest {
            id: "MelvorBase:EdgeQuest".into(),
            display_name: "Edge Quest".into(),
            description: None,
            category: Some("MelvorBase:Main".into()),
            step_count: 1,
            ignore_completion: false,
            requirements: vec![req_level("MelvorBase:Farming", 5)],
            display_requirements: vec![],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            steps: vec![QuestStep {
                id: "step1".into(),
                description: Some("Do edge checks".into()),
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "t1".into(),
                    cost_items: vec![],
                    cost_currencies: vec![],
                    goals: vec![json!({
                        "Type": "MelvorBase:CompleteDungeon",
                        "Data": { "Dungeon": "MelvorBase:ZeroDpsDungeon", "MaxProgress": 1 }
                    })],
                    condition_goals: vec![
                        json!({
                            "Type": "MelvorBase:AgilityTechniqueLevel",
                            "Data": { "Technique": "MelvorBase:Leap", "Level": 3 }
                        }),
                        json!({
                            "Type": "MelvorBase:AstrologyMajorNodeUnlockCount",
                            "Data": { "Constellation": "MelvorBase:StarA", "Count": 1 }
                        }),
                        json!({
                            "Type": "MelvorBase:UnknownConditionType",
                            "Data": {}
                        }),
                    ],
                }],
            }],
            rewards: QuestRewards::default(),
        },
    );

    let catalog = finalize(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 20);
    profile.set_skill_level("MelvorBase:Farming", 1);
    profile.agility_techniques.insert(
        "MelvorBase:Leap".into(),
        AgilityTechniqueProgress { level: 5, xp: 0.0 },
    );
    profile
        .astrology_constellations
        .entry("MelvorBase:StarA".into())
        .or_default()
        .unlocked_major_nodes
        .insert("M1".into());
    let mut combat_lo = SkillLoadout::default();
    combat_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:Staff".into());
    combat_lo.attack_stance = Some("MelvorBase:MagicStandard".into());
    combat_lo.magic_spell = Some("MelvorBase:ZeroSpell".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), combat_lo);

    let rep = plan_quest_progression(
        &catalog,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .unwrap();
    let q = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "MelvorBase:EdgeQuest")
        .expect("EdgeQuest present");
    let farm_req = q
        .skill_requirements
        .iter()
        .find(|r| r.skill_id == "MelvorBase:Farming")
        .unwrap();
    assert_eq!(farm_req.best_method_xp_per_hr, 0.0);
    assert_eq!(farm_req.estimated_hours, 0.0);

    let objs = &q.steps[0].objectives;
    let d_obj = objs.iter().find(|o| o.kind == "Dungeon").unwrap();
    assert!(
        d_obj.detail.contains("Check gear/Auto-Eat"),
        "expected Check gear/Auto-Eat detail, got: {}",
        d_obj.detail
    );
    let ag_obj = objs.iter().find(|o| o.kind == "Agility").unwrap();
    assert!(ag_obj.is_satisfied && ag_obj.estimated_hours == 0.0);
    let ast_obj = objs.iter().find(|o| o.kind == "Astrology").unwrap();
    assert!(ast_obj.is_satisfied && ast_obj.estimated_hours == 0.0);
    assert_eq!(objs.len(), 3, "unknown condition goal should be ignored");
}

// ============================================================================
// SECTION E: mastery/payout.rs, mastery/gear.rs, mastery/matchup.rs,
// mastery/training.rs, mastery/training/discoveries.rs, mastery/supplies.rs,
// and mastery.rs
// ============================================================================

fn rush_req(profile: PlayerProfile, skill_id: &str, include_locked: bool) -> MasteryRushRequest {
    MasteryRushRequest {
        profile,
        skill_id: skill_id.into(),
        target_rank_id: None,
        include_locked,
        use_bank_stock: true,
        min_thieving_success_chance: None,
    }
}

/// Covers:
/// - `mastery/payout.rs:71-74` (`ItemRoll::completion_rate` > 2M state bound: both `<= 32` matrix
///   solver and `> 32` steady-rate fallback)
/// - `mastery/payout.rs:204` (`Payouts::finish_products` `size > 17` fallback)
#[test]
fn mastery_payout_large_item_rolls_and_wide_artisan_products() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Fishing".into(),
        skill("MelvorBase:Fishing", "Fishing", false),
    );
    c.skills.insert(
        "MelvorBase:Crafting".into(),
        skill("MelvorBase:Crafting", "Crafting", false),
    );
    c.currencies.insert(GP.into(), currency(GP));
    for id in [
        "MelvorBase:FishNarrow",
        "MelvorBase:FishWide",
        "MelvorBase:ArtA",
        "MelvorBase:ArtB",
    ] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Fishing", "f_r1", 1.0);
    add_rank(&mut c, "MelvorBase:Crafting", "c_r1", 1.0);

    c.fishing_locations.insert(
        "MelvorBase:Pond".into(),
        FishingLocation {
            id: "MelvorBase:Pond".into(),
            display_name: "Pond".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![],
        },
    );
    // FishNarrow: qty 1..=5 (probabilities.len() = 6 <= 32). Goal 500_000 -> 500_000 * 6 = 3M > 2M -> payout.rs:71-72!
    // FishWide: qty 1..=40 (probabilities.len() = 41 > 32). Goal 100_000 -> 100_000 * 41 = 4.1M > 2M -> payout.rs:71,74!
    c.fishing_recipes.insert(
        "MelvorBase:SpotNarrow".into(),
        FishingRecipe {
            id: "MelvorBase:SpotNarrow".into(),
            display_name: "Narrow Spot".into(),
            icon: String::new(),
            location: "MelvorBase:Pond".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1000.0,
            base_max_interval: 1000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "MelvorBase:FishNarrow".into(),
                min_quantity: 1,
                max_quantity: 5,
                weight: 1.0,
            }],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.fishing_recipes.insert(
        "MelvorBase:SpotWide".into(),
        FishingRecipe {
            id: "MelvorBase:SpotWide".into(),
            display_name: "Wide Spot".into(),
            icon: String::new(),
            location: "MelvorBase:Pond".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1000.0,
            base_max_interval: 1000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "MelvorBase:FishWide".into(),
                min_quantity: 1,
                max_quantity: 40,
                weight: 1.0,
            }],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "f_narrow".into(),
        MasteryGuildTask {
            id: "f_narrow".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {
                    "Statistic": "MelvorBase:FishingItemGained",
                    "Item": "MelvorBase:FishNarrow",
                    "Value": 500_000
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "f_wide".into(),
        MasteryGuildTask {
            id: "f_wide".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {
                    "Statistic": "MelvorBase:FishingItemGained",
                    "Item": "MelvorBase:FishWide",
                    "Value": 100_000
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // Artisan recipe with 2 products of qty 1 and qty 20 -> gcd=1, size = 1 + 20 = 21 > 17 -> payout.rs:204!
    let mut wide_art = simple_artisan_recipe(
        "MelvorBase:WideArt",
        "MelvorBase:Crafting",
        2000.0,
        10.0,
        vec![],
        ("MelvorBase:ArtA", 1),
    );
    wide_art
        .products
        .push(chance_item("MelvorBase:ArtB", 20, 1.0));
    c.artisan_recipes.insert(wide_art.id.clone(), wide_art);
    c.mastery_guild_tasks.insert(
        "c_wide".into(),
        MasteryGuildTask {
            id: "c_wide".into(),
            skill_id: Some("MelvorBase:Crafting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "MelvorBase:WideArt", "UseOutputQuantity": true, "MaxProgress": 100 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let catalog = finalize(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 20);

    let f_rep = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Fishing", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    for tid in ["f_narrow", "f_wide"] {
        let row = f_rep.all_tasks.iter().find(|r| r.task_id == tid).unwrap();
        assert_eq!(row.status, MasteryTaskStatus::Ready);
        assert!(row.estimated_hours > 0.0 && row.estimated_hours.is_finite());
    }

    let c_rep = plan_mastery_rush(
        &catalog,
        &rush_req(profile, "MelvorBase:Crafting", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    let crow = c_rep
        .all_tasks
        .iter()
        .find(|r| r.task_id == "c_wide")
        .unwrap();
    assert_eq!(crow.status, MasteryTaskStatus::Ready);
    assert!(crow.estimated_hours > 0.0);
}

/// Covers:
/// - `mastery/gear.rs:74` (`TotalPrayerCostActive` with `MaxBaseTotalCost` in `prayer_sets`)
/// - `mastery/gear.rs:124` (`stances` returning `&[]` when equipped weapon lacks `weapon` capability)
/// - `mastery/gear.rs:258` (invalid/non-catalog item in `base.equipment` skipped)
/// - `mastery/gear.rs:312, 314, 322` (Bow with `lo.ammo` fallback, no ammo, and incompatible ammo)
/// - `mastery/gear.rs:357, 368` (Magic staff spell refill via `has_refill` vs no-refill skip)
/// - `mastery/matchup.rs:346-347, 358-363` (`TotalPrayerCostActive` `ManualOrRng` explanation when
///   unlocked prayers meet required cost but no qualifying event happened in sample)
/// - `mastery.rs:1585, 1616, 1620, 1625` (`combat_drop_rates`: kph==0 return, empty/0-chance table,
///   all-zero-weight table, mixed positive+zero weight row)
#[test]
fn mastery_gear_matchup_and_combat_drop_rate_edge_branches() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    c.currencies.insert(PRAYER_PTS.into(), currency(PRAYER_PTS));
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    for sk in [
        "MelvorBase:Attack",
        "MelvorBase:Ranged",
        "MelvorBase:Magic",
        "MelvorBase:Prayer",
    ] {
        add_rank(&mut c, sk, &format!("{sk}_r1"), 1.0);
    }

    // Prayer slot + prayer of cost 5 + Prayer task with MaxBaseTotalCost (gear.rs:74).
    c.prayer_slots.insert(
        "MelvorBase:PSlot1".into(),
        PrayerSlot {
            id: "MelvorBase:PSlot1".into(),
            fits_type: "combat".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "MelvorBase:BigPrayer".into(),
        Prayer {
            id: "MelvorBase:BigPrayer".into(),
            display_name: "Big Prayer".into(),
            icon: String::new(),
            fits_in_slot: "combat".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: PRAYER_PTS.into(),
                quantity: 5,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttack".into(),
                data: Default::default(),
            }),
            unlock_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "p_bound".into(),
        MasteryGuildTask {
            id: "p_bound".into(),
            skill_id: Some("MelvorBase:Prayer".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatDamageEnemy",
                "Data": {
                    "MaxProgress": 10,
                    "Conditions": [{
                        "Type": "MelvorBase:TotalPrayerCostActive",
                        "Data": { "MinBaseTotalCost": 3, "MaxBaseTotalCost": 6 }
                    }]
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    // Same TotalPrayerCostActive task under Attack (where gear::alternatives doesn't auto-turn on prayers -> matchup.rs:346-347, 358-363!).
    c.mastery_guild_tasks.insert(
        "atk_pray_cond".into(),
        MasteryGuildTask {
            id: "atk_pray_cond".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatDamageEnemy",
                "Data": {
                    "MaxProgress": 10,
                    "Conditions": [{
                        "Type": "MelvorBase:TotalPrayerCostActive",
                        "Data": { "MinBaseTotalCost": 3 }
                    }]
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // Non-weapon equipment that fits MelvorBase:Weapon slot -> gear.rs:124!
    c.items.insert(
        "MelvorBase:FakeWeapon".into(),
        armor_item(
            "MelvorBase:FakeWeapon",
            1,
            "MelvorBase:Weapon",
            BTreeMap::new(),
            None,
        ),
    );
    // Bow + Arrow + incompatible Bolt (for gear.rs:312, 314, 322).
    let mut bow_stats = BTreeMap::new();
    bow_stats.insert("MelvorBase:RangedStrengthBonus".into(), 10.0);
    bow_stats.insert("MelvorBase:AttackInterval".into(), 2400.0);
    c.items.insert(
        "MelvorBase:Bow".into(),
        weapon_item(
            "MelvorBase:Bow",
            20,
            "MelvorBase:Bow",
            vec!["MelvorBase:Weapon"],
            bow_stats,
            Some("MelvorBase:Arrow"),
            None,
        ),
    );
    let mut arrow = equip_item(
        "MelvorBase:Arrow",
        1,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrow"),
    );
    arrow
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .equipment_type = "MelvorBase:Ammo".into();
    c.items.insert(arrow.id.clone(), arrow);
    let mut bolt = equip_item(
        "MelvorBase:Bolt",
        1,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Bolt"),
    );
    bolt.capabilities.equipment.as_mut().unwrap().equipment_type = "MelvorBase:Ammo".into();
    c.items.insert(bolt.id.clone(), bolt);

    // Magic staff + 2 spells: SpellRefill (rune sold in shop -> gear.rs:357) and SpellUnrefill (no rune source -> gear.rs:368).
    c.items.insert(
        "MelvorBase:ShopRune".into(),
        item("MelvorBase:ShopRune", 1, Default::default()),
    );
    c.items.insert(
        "MelvorBase:NoSrcRune".into(),
        item("MelvorBase:NoSrcRune", 1, Default::default()),
    );
    c.shop_purchases.insert(
        "MelvorBase:BuyShopRune".into(),
        shop_pack(
            "MelvorBase:BuyShopRune",
            1,
            vec![("MelvorBase:ShopRune", 10)],
            0,
        ),
    );
    let mut staff_stats = BTreeMap::new();
    staff_stats.insert("MelvorBase:AttackInterval".into(), 2400.0);
    c.items.insert(
        "MelvorBase:AirStaff".into(),
        weapon_item(
            "MelvorBase:AirStaff",
            20,
            "MelvorBase:Staff",
            vec!["MelvorBase:Weapon"],
            staff_stats.clone(),
            None,
            None,
        ),
    );
    c.items.insert(
        "MelvorBase:WaterStaff".into(),
        weapon_item(
            "MelvorBase:WaterStaff",
            20,
            "MelvorBase:Staff",
            vec!["MelvorBase:Weapon"],
            staff_stats,
            None,
            None,
        ),
    );
    if let Some(w) = c
        .items
        .get_mut("MelvorBase:AirStaff")
        .unwrap()
        .capabilities
        .weapon
        .as_mut()
    {
        w.elements = vec!["MelvorBase:Air".into()];
    }
    if let Some(w) = c
        .items
        .get_mut("MelvorBase:WaterStaff")
        .unwrap()
        .capabilities
        .weapon
        .as_mut()
    {
        w.elements = vec!["MelvorBase:Water".into()];
    }
    let mut sp_air = MagicSpell {
        id: "MelvorBase:AirBolt".into(),
        display_name: "Air Bolt".into(),
        icon: String::new(),
        book: "std".into(),
        element: "MelvorBase:Air".into(),
        stats: CombatStatsBlock::default(),
        rune_costs: vec![ItemQty {
            item_id: "MelvorBase:ShopRune".into(),
            quantity: 1,
        }],
        unlock_requirements: vec![],
        attack_override: None,
    };
    sp_air
        .stats
        .stats
        .insert("MelvorBase:MagicBaseMaxHit".into(), 20.0);
    c.magic_spells.insert(sp_air.id.clone(), sp_air);
    let mut sp_water = MagicSpell {
        id: "MelvorBase:WaterBolt".into(),
        display_name: "Water Bolt".into(),
        icon: String::new(),
        book: "std".into(),
        element: "MelvorBase:Water".into(),
        stats: CombatStatsBlock::default(),
        rune_costs: vec![ItemQty {
            item_id: "MelvorBase:NoSrcRune".into(),
            quantity: 1,
        }],
        unlock_requirements: vec![],
        attack_override: None,
    };
    sp_water
        .stats
        .stats
        .insert("MelvorBase:MagicBaseMaxHit".into(), 20.0);
    c.magic_spells.insert(sp_water.id.clone(), sp_water);

    // Enemies:
    // 1) Normal enemy with edge-case drop tables (mastery.rs:1616, 1620, 1625)
    c.items.insert(
        "MelvorBase:Loot".into(),
        item("MelvorBase:Loot", 10, Default::default()),
    );
    let mut e_norm = enemy("MelvorBase:Mob1", 20, 1, 1, 0.0, 4000.0);
    e_norm.drops.item_tables = vec![
        DropTable {
            chance: 0.0,
            table: vec![],
        }, // L1616
        DropTable {
            chance: 1.0,
            table: vec![WeightedItemDrop {
                item_id: "MelvorBase:Loot".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 0.0,
            }],
        }, // L1620
        DropTable {
            chance: 1.0,
            table: vec![
                WeightedItemDrop {
                    item_id: "MelvorBase:Loot".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 0.0, // L1625
                },
                WeightedItemDrop {
                    item_id: "MelvorBase:Loot".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
            ],
        },
    ];
    c.enemies.insert(e_norm.id.clone(), e_norm);
    // 2) Immune enemy -> 0 kills in 1h -> kph == 0.0 -> mastery.rs:1585!
    c.combat_passives.insert(
        "MelvorBase:Imm".into(),
        CombatPassive {
            id: "MelvorBase:Imm".into(),
            display_name: "Imm".into(),
            modifiers: mod_bundle(vec![comp_mod("MelvorBase:Target", "ImmunityFrom", 1.0)]),
        },
    );
    let mut e_imm = enemy("MelvorBase:ImmMob", 50, 1, 1, 0.0, 4000.0);
    e_imm.passives.push("MelvorBase:Imm".into());
    c.enemies.insert(e_imm.id.clone(), e_imm);
    c.combat_areas.insert(
        "MelvorBase:Area1".into(),
        combat_area(
            "MelvorBase:Area1",
            vec!["MelvorBase:Mob1", "MelvorBase:ImmMob"],
            0,
        ),
    );

    c.mastery_guild_tasks.insert(
        "rng_t".into(),
        MasteryGuildTask {
            id: "rng_t".into(),
            skill_id: Some("MelvorBase:Ranged".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(
                json!({ "Type": "MelvorBase:CombatKillEnemy", "Data": { "MaxProgress": 2 } }),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "mag_t".into(),
        MasteryGuildTask {
            id: "mag_t".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(
                json!({ "Type": "MelvorBase:CombatKillEnemy", "Data": { "MaxProgress": 2 } }),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    c.shop_purchases.insert(
        "MelvorBase:AE".into(),
        auto_eat_shop("MelvorBase:AE", 0.4, 0.8, 1.0),
    );
    c.items.insert(
        "MelvorBase:Food".into(),
        food_item("MelvorBase:Food", 5, 100),
    );

    let catalog = finalize(c);
    let mut base_prof = PlayerProfile::default();
    set_all_levels(&catalog, &mut base_prof, 20);
    base_prof.set_shop_purchase("MelvorBase:AE", 1);
    base_prof.owned_pool.set_currency(GP, 10_000);
    base_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:Food", 500);
    base_prof
        .owned_pool
        .set_consumable_quantity("MelvorBase:Food", 500);
    base_prof
        .skill_loadouts
        .entry("MelvorBase:Combat".into())
        .or_default()
        .food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Food",
        DepletionMode::Deplete,
    ));

    // 1) Attack task with TotalPrayerCostActive -> hits matchup.rs:346-347, 358-363 & mastery.rs:1585, 1616, 1620, 1625!
    let atk_rep = plan_mastery_rush(
        &catalog,
        &rush_req(base_prof.clone(), "MelvorBase:Attack", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    let pray_row = atk_rep
        .all_tasks
        .iter()
        .find(|r| r.task_id == "atk_pray_cond")
        .unwrap();
    assert_eq!(pray_row.status, MasteryTaskStatus::ManualOrRng);
    assert!(
        pray_row.detail.contains("combined base cost of at least 3"),
        "expected TotalPrayerCostActive explanation, got: {}",
        pray_row.detail
    );

    // 2) Prayer rush hits gear.rs:74 (MaxBaseTotalCost)
    let pray_rep = plan_mastery_rush(
        &catalog,
        &rush_req(base_prof.clone(), "MelvorBase:Prayer", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert_eq!(pray_rep.all_tasks.len(), 1);

    // 3) Invalid equipment ID in base loadout -> gear.rs:258
    let mut prof_bad = base_prof.clone();
    prof_bad
        .skill_loadouts
        .entry("MelvorBase:Combat".into())
        .or_default()
        .equipment
        .insert("MelvorBase:Head".into(), "MelvorBase:MissingItem".into());
    let bad_rep = plan_mastery_rush(
        &catalog,
        &rush_req(prof_bad, "MelvorBase:Attack", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert_eq!(
        bad_rep.all_tasks[0].status,
        MasteryTaskStatus::ManualOrRng,
        "invalid Head equipment must be skipped without aborting Attack planning"
    );

    // 4) Non-weapon equipped in Weapon slot -> gear.rs:124
    let mut prof_fake = base_prof.clone();
    prof_fake
        .skill_loadouts
        .entry("MelvorBase:Combat".into())
        .or_default()
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:FakeWeapon".into());
    let fake_rep = plan_mastery_rush(
        &catalog,
        &rush_req(prof_fake, "MelvorBase:Attack", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(!fake_rep.all_tasks.is_empty());

    // 5) Ranged bow cases: (a) lo.ammo fallback without equipment[Ammo] (gear.rs:312), (b) no ammo (gear.rs:314), (c) wrong ammo Bolt (gear.rs:322)
    for ammo_cfg in [
        Some(ConsumableSlotConfig::new(
            "MelvorBase:Arrow",
            DepletionMode::Deplete,
        )),
        None,
        Some(ConsumableSlotConfig::new(
            "MelvorBase:Bolt",
            DepletionMode::Deplete,
        )),
    ] {
        let mut p = base_prof.clone();
        p.owned_pool.mark_owned("MelvorBase:Bow");
        let lo = p
            .skill_loadouts
            .entry("MelvorBase:Combat".into())
            .or_default();
        lo.equipment
            .insert("MelvorBase:Weapon".into(), "MelvorBase:Bow".into());
        lo.ammo = ammo_cfg;
        let r = plan_mastery_rush(
            &catalog,
            &rush_req(p, "MelvorBase:Ranged", true),
            None,
            &SimJobToken::new(),
        )
        .unwrap();
        assert_eq!(r.all_tasks.len(), 1);
    }

    // 6) Magic staff: equip AirStaff with magic_spell=None so gear.rs:357 uses shop refill;
    //    equip WaterStaff with magic_spell=None so gear.rs:368 skips (no refill for NoSrcRune).
    let mut p_air = base_prof.clone();
    p_air.owned_pool.mark_owned("MelvorBase:AirStaff");
    p_air
        .skill_loadouts
        .entry("MelvorBase:Combat".into())
        .or_default()
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:AirStaff".into());
    let r_air = plan_mastery_rush(
        &catalog,
        &rush_req(p_air, "MelvorBase:Magic", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert_eq!(
        r_air.all_tasks[0].status,
        MasteryTaskStatus::Ready,
        "r_air detail: {}",
        r_air.all_tasks[0].detail
    );

    let mut p_water = base_prof;
    p_water.owned_pool.mark_owned("MelvorBase:WaterStaff");
    p_water
        .skill_loadouts
        .entry("MelvorBase:Combat".into())
        .or_default()
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:WaterStaff".into());
    let r_water = plan_mastery_rush(
        &catalog,
        &rush_req(p_water, "MelvorBase:Magic", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert_ne!(r_water.all_tasks[0].status, MasteryTaskStatus::Ready);
}

/// Covers:
/// - `mastery/training.rs:57` & `mastery.rs:2056` (`ValueStatistic` non-Astrology stat)
/// - `mastery/training.rs:396, 581, 781` & `mastery/training/discoveries.rs:68` (non-matching rate skipped)
/// - `mastery/training.rs:562` (`AgilityNumTechniquesLevel` with `eligible.len() < need`)
/// - `mastery/training.rs:725` (2nd completed Agility technique path beats 1st on active+prep time)
/// - `mastery/training.rs:755, 770, 824, 855` (Hunting training wrong stat, out-of-range level,
///   duplicate animal across Trapless+Snare setups, and MaxDurationReached skip)
#[test]
fn mastery_training_and_discoveries_edge_branches() {
    let mut c = GameCatalog::default();
    for (sid, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Mining", "Mining"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    c.currencies.insert(GP.into(), currency(GP));
    for id in ["MelvorBase:Log", "MelvorBase:EntryRock", "MelvorBase:Hide"] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    c.items.insert(
        "MelvorBase:Snare".into(),
        item(
            "MelvorBase:Snare",
            5,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "MelvorBase:SnareType".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.woodcutting_recipes.insert(
        "MelvorBase:Tree".into(),
        simple_wc_recipe("MelvorBase:Tree", "MelvorBase:Log", 2000.0, 10.0),
    );
    // Slow Mining recipe for EntryRock (takes ~1h per EntryRock).
    c.mining_recipes.insert(
        "MelvorBase:MineEntry".into(),
        simple_mining_recipe(
            "MelvorBase:MineEntry",
            "MelvorBase:EntryRock",
            1_800_000.0,
            5.0,
        ),
    );

    // Two Agility courses for Tech1:
    // FastCostly: 500ms/lap, 50 tech XP/lap, costs 1 EntryRock/lap (fast active, huge prep!).
    // SlowFree: 2000ms/lap, 50 tech XP/lap, 0 entry cost (slower active, 0 prep -> wins at training.rs:725!).
    simple_agility_course(
        &mut c,
        "MelvorBase:FastCostly",
        "MelvorBase:Obs1",
        "MelvorBase:Tech1",
        50.0,
    );
    c.agility_obstacles
        .get_mut("MelvorBase:Obs1")
        .unwrap()
        .base_interval = 500.0;
    c.agility_obstacles
        .get_mut("MelvorBase:Obs1")
        .unwrap()
        .difficulty = 0.0;
    c.agility_courses
        .get_mut("MelvorBase:FastCostly")
        .unwrap()
        .entry_cost = Some(CostBundle {
        items: vec![ItemQty {
            item_id: "MelvorBase:EntryRock".into(),
            quantity: 1,
        }],
        currencies: vec![],
    });
    simple_agility_course(
        &mut c,
        "MelvorBase:SlowFree",
        "MelvorBase:Obs2",
        "MelvorBase:Tech1",
        50.0,
    );
    c.agility_obstacles
        .get_mut("MelvorBase:Obs2")
        .unwrap()
        .base_interval = 2000.0;
    c.agility_obstacles
        .get_mut("MelvorBase:Obs2")
        .unwrap()
        .difficulty = 0.0;

    // Hunting animal with Trapless + Snare (2 setups with same target_id -> hits training.rs:824!)
    // plus an ultra-rare species with huge expected time (> 10_000h cap -> hits training.rs:855!).
    c.hunting_animal_species.insert(
        "MelvorBase:UltraRare".into(),
        HuntingAnimalSpecies {
            id: "MelvorBase:UltraRare".into(),
            display_name: "Ultra Rare".into(),
            icon: String::new(),
            extra_products: vec![],
            requirements: vec![],
        },
    );
    let mut anim = simple_hunting_animal(
        "MelvorBase:Fox",
        Some("MelvorBase:SnareType"),
        true,
        36_000_000.0, // 10h per step -> 20h per catch; rare chance 0.0005 -> expected 40_000h > 10_000h cap!
        1.0,
        1.0,
        "MelvorBase:Hide",
    );
    anim.base_rare_species_chance = 0.0005;
    anim.rare_species.push(WeightedSpeciesRef {
        species_id: "MelvorBase:UltraRare".into(),
        weight: 1.0,
    });
    c.hunting_animals.insert(anim.id.clone(), anim);

    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    for sk in [
        "MelvorBase:Woodcutting",
        "MelvorBase:Agility",
        "MelvorBase:Hunting",
    ] {
        add_rank(&mut c, sk, &format!("{sk}_r1"), 1.0);
    }

    // Cross-skill condition tasks under Woodcutting to hit non-matching rate skips:
    // - ValueStatistic non-Astrology (training.rs:57 & mastery.rs:2056)
    // - AstrologyMinorNodeUnlockCount (training.rs:396)
    // - AgilityTechniqueLevel (training.rs:581)
    // - HuntingMaxLevelAnimals (training.rs:781)
    // - HuntingUniqueRareSpeciesFound (discoveries.rs:68)
    for (tid, cond) in [
        (
            "wc_valstat",
            json!({ "Type": "MelvorBase:ValueStatistic", "Data": { "Statistic": "MelvorBase:CustomStat", "Value": 5 } }),
        ),
        (
            "wc_astro_skip",
            json!({ "Type": "MelvorBase:AstrologyMinorNodeUnlockCount", "Data": { "Constellation": "MelvorBase:C1", "Count": 1 } }),
        ),
        (
            "wc_agil_skip",
            json!({ "Type": "MelvorBase:AgilityTechniqueLevel", "Data": { "Technique": "MelvorBase:Tech1", "Level": 2 } }),
        ),
        (
            "wc_hunt_skip",
            json!({ "Type": "MelvorBase:HuntingMaxLevelAnimals", "Data": { "Level": 2, "Count": 1 } }),
        ),
        (
            "wc_disc_skip",
            json!({ "Type": "MelvorBase:HuntingUniqueRareSpeciesFound", "Data": { "Count": 1 } }),
        ),
    ] {
        c.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some("MelvorBase:Woodcutting".into()),
                category: "easy".into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(cond),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }
    // Add one Astrology constellation so max >= 1 for wc_astro_skip (so nodes() enters the loop at L396!).
    c.astrology_constellations.insert(
        "MelvorBase:C1".into(),
        AstrologyConstellation {
            id: "MelvorBase:C1".into(),
            display_name: "C1".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes_per_major_node: 1,
            minor_nodes: vec!["m1".into()],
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

    // Agility tasks:
    // 1) NumTechniques = 5 when catalog only has 1 -> training.rs:562!
    // 2) Tech1 Lv 2 -> FastCostly vs SlowFree -> SlowFree wins at training.rs:725!
    c.mastery_guild_tasks.insert(
        "ag_too_many".into(),
        MasteryGuildTask {
            id: "ag_too_many".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AgilityNumTechniquesLevel",
                "Data": { "NumTechniques": 5, "Level": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "ag_compare".into(),
        MasteryGuildTask {
            id: "ag_compare".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AgilityTechniqueLevel",
                "Data": { "Technique": "MelvorBase:Tech1", "Level": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // Hunting tasks:
    // 1) Wrong statistic -> training.rs:755
    // 2) Out-of-range journal level 1 -> training.rs:770
    // 3) Count: 2 animals at level 2 (only 1 animal with 2 setups) -> training.rs:824
    // 4) UltraRare species (>10_000h cap) -> training.rs:855
    for (tid, cond) in [
        (
            "h_bad_stat",
            json!({ "Type": "MelvorBase:HuntingAnimalSpecies", "Data": { "Statistic": "MelvorBase:OtherStat", "Species": "MelvorBase:UltraRare", "Value": 1 } }),
        ),
        (
            "h_bad_lvl",
            json!({ "Type": "MelvorBase:HuntingMaxLevelAnimals", "Data": { "Level": 1, "Count": 1 } }),
        ),
        (
            "h_dup_animal",
            json!({ "Type": "MelvorBase:HuntingMaxLevelAnimals", "Data": { "Level": 2, "Count": 2 } }),
        ),
        (
            "h_cap_rare",
            json!({ "Type": "MelvorBase:HuntingAnimalSpecies", "Data": { "Species": "MelvorBase:UltraRare", "Value": 1 } }),
        ),
    ] {
        c.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some("MelvorBase:Hunting".into()),
                category: "easy".into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(cond),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }

    let catalog = finalize(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 10);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Snare", 5000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Snare", 5000);

    let wc_rep = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Woodcutting", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    let val_row = wc_rep
        .all_tasks
        .iter()
        .find(|r| r.task_id == "wc_valstat")
        .unwrap();
    assert_eq!(val_row.title, "CustomStat: 5");
    let disc_row = wc_rep
        .all_tasks
        .iter()
        .find(|r| r.task_id == "wc_disc_skip")
        .unwrap();
    assert_eq!(disc_row.status, MasteryTaskStatus::Locked);
    assert!(
        disc_row
            .detail
            .contains("Found funded, eligible hunts for 0 of 1")
    );

    let ag_rep = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Agility", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    let too_many = ag_rep
        .all_tasks
        .iter()
        .find(|r| r.task_id == "ag_too_many")
        .unwrap();
    assert_eq!(too_many.status, MasteryTaskStatus::Locked);
    assert!(too_many.detail.contains("5 more techniques at level 2"));
    let cmp_row = ag_rep
        .all_tasks
        .iter()
        .find(|r| r.task_id == "ag_compare")
        .unwrap();
    assert_eq!(
        cmp_row.status,
        MasteryTaskStatus::Ready,
        "ag_compare detail: {}",
        cmp_row.detail
    );
    assert!(
        cmp_row
            .best_activity_name
            .as_deref()
            .is_some_and(|n| n.contains("SlowFree")),
        "SlowFree (0 prep) must beat FastCostly (huge prep) at training.rs:725, got {:?}",
        cmp_row.best_activity_name
    );

    let h_rep = plan_mastery_rush(
        &catalog,
        &rush_req(profile, "MelvorBase:Hunting", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    for tid in ["h_bad_stat", "h_bad_lvl", "h_dup_animal", "h_cap_rare"] {
        let row = h_rep.all_tasks.iter().find(|r| r.task_id == tid).unwrap();
        assert_eq!(
            row.status,
            MasteryTaskStatus::Locked,
            "{tid} must be Locked"
        );
        assert!(
            row.detail
                .contains("No funded hunt reaches this journal milestone")
        );
    }
}

/// Covers:
/// - `mastery/supplies.rs:862` (leaf CombatDrop supply with active Deplete prayer and `qty > probe`)
/// - `mastery/supplies.rs:1000-1004` (`replay_finite_debits` charged during CombatDrop supply quote)
/// - `mastery/supplies.rs:1017-1019` (`replay_passive_consumables` charged during Farming supply quote)
/// - `mastery/supplies.rs:1060-1068` (free leaf shop pack returning surplus change)
/// - `mastery/supplies.rs:1208` (supply retry loop hitting `Err(None) => break` on exhausted buy limit)
/// - `mastery/supplies.rs:1282` (multi-input task exceeding `remaining_shop_purchases` across 2 items)
#[test]
fn mastery_supplies_leaf_pack_prayers_consumables_retries_and_limits() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    for (sid, name) in [
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Farming", "Farming"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    c.currencies.insert(PRAYER_PTS.into(), currency(PRAYER_PTS));
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Crafting", "c_r1", 1.0);

    for (id, sell) in [
        ("MelvorBase:FreeA", 1),
        ("MelvorBase:FreeB", 1),
        ("MelvorBase:OutFree", 10),
        ("MelvorBase:LimitX", 1),
        ("MelvorBase:LimitA", 1),
        ("MelvorBase:LimitB", 1),
        ("MelvorBase:OutLimit", 10),
        ("MelvorBase:RetryIng", 1),
        ("MelvorBase:OutRetry", 10),
        ("MelvorBase:MobIng", 1),
        ("MelvorBase:OutMob", 10),
        ("MelvorBase:SeedF", 1),
        ("MelvorBase:CropF", 1),
        ("MelvorBase:OutFarm", 10),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    c.items.insert(
        "MelvorBase:Food".into(),
        food_item("MelvorBase:Food", 5, 50),
    );
    c.items.insert(
        "MelvorBase:Compost".into(),
        item(
            "MelvorBase:Compost",
            5,
            ItemCapabilities {
                compost: Some(CompostCapability {
                    compost_modifier_template: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.shop_purchases.insert(
        "MelvorBase:AE".into(),
        auto_eat_shop("MelvorBase:AE", 0.4, 0.8, 1.0),
    );

    // 1) Free leaf shop pack (!nested && pack.is_some()) giving 10x FreeA + 5x FreeB -> supplies.rs:1060-1068!
    c.shop_purchases.insert(
        "MelvorBase:FreePack".into(),
        shop_pack(
            "MelvorBase:FreePack",
            0,
            vec![("MelvorBase:FreeA", 10), ("MelvorBase:FreeB", 5)],
            0,
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftFree".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftFree",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![("MelvorBase:FreeA", 1)],
            ("MelvorBase:OutFree", 1),
        ),
    );

    // 2) Two ingredients (LimitA, LimitB) both crafted from LimitX which has buy_limit=1 -> supplies.rs:1282!
    c.shop_purchases.insert(
        "MelvorBase:BuyLimitX".into(),
        shop_pack("MelvorBase:BuyLimitX", 0, vec![("MelvorBase:LimitX", 1)], 1),
    );
    c.artisan_recipes.insert(
        "MelvorBase:MakeLimitA".into(),
        simple_artisan_recipe(
            "MelvorBase:MakeLimitA",
            "MelvorBase:Crafting",
            1000.0,
            5.0,
            vec![("MelvorBase:LimitX", 1)],
            ("MelvorBase:LimitA", 1),
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:MakeLimitB".into(),
        simple_artisan_recipe(
            "MelvorBase:MakeLimitB",
            "MelvorBase:Crafting",
            1000.0,
            5.0,
            vec![("MelvorBase:LimitX", 1)],
            ("MelvorBase:LimitB", 1),
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftLimit".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftLimit",
            "MelvorBase:Crafting",
            1000.0,
            10.0,
            vec![("MelvorBase:LimitA", 1), ("MelvorBase:LimitB", 1)],
            ("MelvorBase:OutLimit", 1),
        ),
    );

    // 3) RetryIng: deadly enemy drop (tried first -> Err(Some(bad))) + shop with buy_limit=1 when 5 needed -> Err(None) => break (supplies.rs:1208)!
    let mut e_deadly = enemy("MelvorBase:DeadlyMob", 10, 99, 99, 500.0, 400.0);
    e_deadly
        .drops
        .fixed_items
        .push(fixed_drop("MelvorBase:RetryIng", 100));
    c.enemies.insert(e_deadly.id.clone(), e_deadly);
    c.shop_purchases.insert(
        "MelvorBase:BuyRetry1".into(),
        shop_pack(
            "MelvorBase:BuyRetry1",
            10,
            vec![("MelvorBase:RetryIng", 1)],
            1,
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftRetry".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftRetry",
            "MelvorBase:Crafting",
            1000.0,
            10.0,
            vec![("MelvorBase:RetryIng", 1)],
            ("MelvorBase:OutRetry", 1),
        ),
    );

    // 4) Leaf CombatDrop supply with active Deplete prayer + finite Food -> supplies.rs:862 & :1000-1004!
    c.prayer_slots.insert(
        "MelvorBase:PS1".into(),
        PrayerSlot {
            id: "MelvorBase:PS1".into(),
            fits_type: "combat".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "MelvorBase:TinyPray".into(),
        Prayer {
            id: "MelvorBase:TinyPray".into(),
            display_name: "Tiny Pray".into(),
            icon: String::new(),
            fits_in_slot: "combat".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: PRAYER_PTS.into(),
                quantity: 1,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttack".into(),
                data: Default::default(),
            }),
            unlock_requirements: vec![],
        },
    );
    let mut e_safe = enemy("MelvorBase:SafeMob", 10, 1, 1, 0.0, 2000.0);
    e_safe
        .drops
        .fixed_items
        .push(fixed_drop("MelvorBase:MobIng", 1));
    c.enemies.insert(e_safe.id.clone(), e_safe);
    c.combat_areas.insert(
        "MelvorBase:SupplyArea".into(),
        combat_area(
            "MelvorBase:SupplyArea",
            vec!["MelvorBase:DeadlyMob", "MelvorBase:SafeMob"],
            0,
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftMob".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftMob",
            "MelvorBase:Crafting",
            1000.0,
            10.0,
            vec![("MelvorBase:MobIng", 1)],
            ("MelvorBase:OutMob", 1),
        ),
    );

    // 5) Farming passive supply consuming banked Compost -> supplies.rs:1017-1019!
    let mut fcat = simple_farming_category("fcat");
    fcat.can_compost = true;
    c.farming_categories.insert("fcat".into(), fcat);
    c.farming_plots.insert(
        "fp1".into(),
        FarmingPlot {
            id: "fp1".into(),
            display_name: "FP1".into(),
            category: "fcat".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut frec = simple_farming_recipe(
        "MelvorBase:GrowF",
        "fcat",
        "MelvorBase:SeedF",
        "MelvorBase:CropF",
        60_000.0,
        10.0,
    );
    frec.can_compost = Some(true);
    c.farming_recipes.insert(frec.id.clone(), frec);
    c.artisan_recipes.insert(
        "MelvorBase:CraftFarm".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftFarm",
            "MelvorBase:Crafting",
            1000.0,
            10.0,
            vec![("MelvorBase:CropF", 1)],
            ("MelvorBase:OutFarm", 1),
        ),
    );

    for (tid, rec, qty) in [
        ("t_free", "MelvorBase:CraftFree", 3),
        ("t_limit", "MelvorBase:CraftLimit", 1),
        ("t_retry", "MelvorBase:CraftRetry", 5),
        ("t_mob", "MelvorBase:CraftMob", 100),
        ("t_farm", "MelvorBase:CraftFarm", 2),
    ] {
        c.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some("MelvorBase:Crafting".into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:ArtisanCreateRecipe",
                    "Data": { "Recipe": rec, "MaxProgress": qty }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }

    let catalog = finalize(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 30);
    profile.set_shop_purchase("MelvorBase:AE", 1);
    profile.owned_pool.set_currency(GP, 1000);
    profile.owned_pool.set_currency(PRAYER_PTS, 10_000);
    profile.owned_pool.set_bank_quantity("MelvorBase:Food", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Food", 500);
    profile.owned_pool.set_bank_quantity("MelvorBase:SeedF", 50);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Compost", 50);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Compost", 50);
    profile.farming.default_compost_item = Some("MelvorBase:Compost".into());
    profile.farming.unlocked_plots.insert("fp1".into());

    let mut combat_lo = SkillLoadout::default();
    combat_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Food",
        DepletionMode::Deplete,
    ));
    combat_lo
        .prayers
        .insert("MelvorBase:PS1".into(), "MelvorBase:TinyPray".into());
    combat_lo.prayer_depletion_mode = DepletionMode::Deplete;
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), combat_lo);

    let rep = plan_mastery_rush(
        &catalog,
        &rush_req(profile, "MelvorBase:Crafting", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert_eq!(
        rep.all_tasks
            .iter()
            .find(|r| r.task_id == "t_free")
            .unwrap()
            .status,
        MasteryTaskStatus::Ready
    );
    assert_eq!(
        rep.all_tasks
            .iter()
            .find(|r| r.task_id == "t_limit")
            .unwrap()
            .status,
        MasteryTaskStatus::Locked
    );
    assert_eq!(
        rep.all_tasks
            .iter()
            .find(|r| r.task_id == "t_retry")
            .unwrap()
            .status,
        MasteryTaskStatus::Locked
    );
    let mob_row = rep.all_tasks.iter().find(|r| r.task_id == "t_mob").unwrap();
    assert_eq!(
        mob_row.status,
        MasteryTaskStatus::Ready,
        "t_mob detail: {}",
        mob_row.detail
    );
    let farm_row = rep
        .all_tasks
        .iter()
        .find(|r| r.task_id == "t_farm")
        .unwrap();
    assert_eq!(
        farm_row.status,
        MasteryTaskStatus::Ready,
        "t_farm detail: {}",
        farm_row.detail
    );
}

/// Covers remaining reachable branches in `mastery.rs`:
/// - `L340, 345`: Thieving drop table all-zero weights & individual zero weight
/// - `L2845-2848`: Thieving `required_access` non-consumed item
/// - `L419, 580`: Astrology recursive table depth >= 8 & unstable probe observed events
/// - `L878, 894`: Mining `stone_item` + `essence_item` payouts
/// - `L1082-1084`: Hunting `preferred_bait` in `Deplete` mode with bank stock > 0
/// - `L1670, 1677, 1683`: `format_bonus_rewards` unknown item, unknown currency, empty bonus
/// - `L1725, 1728, 1737, 1781, 1942, 2116, 2134`: category/subcategory/entity names & goal descriptions
/// - `L3294, 3304, 3316-3317, 3345, 3415, 3472, 3474, 3619, 4764, 5173-5174, 5229-5230`: passive/ranching
/// - `L4126, 4133-4134`: incidental task progress (wrong item stat, AgilityCourseStatistic)
/// - `L4234-4235, 4351, 4358, 4363-4366, 5521-5523, 5528-5531`: Firemaking/Hunting/Farming LevelBridge + `grant_projected_ranks`
#[test]
fn mastery_analytical_descriptions_rewards_incidental_and_bridges() {
    let mut c = GameCatalog::default();
    for (sid, name) in [
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Firemaking", "Firemaking"),
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Ranching", "Ranching"),
        ("MelvorBase:Cooking", "Cooking"),
        ("MelvorBase:Crafting", "Crafting"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    c.currencies.insert(GP.into(), currency(GP));
    c.mastery_guild_categories.insert("easy".into(), easy_cat());

    for id in [
        "MelvorBase:ThievLoot",
        "MelvorBase:KeyItem",
        "MelvorBase:Ore",
        "MelvorBase:Stone",
        "MelvorBase:Essence",
        "MelvorBase:Hide",
        "MelvorBase:Bait",
        "MelvorBase:Log",
        "MelvorBase:Seed1",
        "MelvorBase:Crop1",
        "MelvorBase:Seed2",
        "MelvorBase:Crop2",
        "MelvorBase:Milk",
        "MelvorBase:Wool",
        "MelvorBase:UselessTreat",
        "MelvorBase:RewardCons",
        "MelvorBase:Ash",
        "MelvorBase:ArtOut",
    ] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }

    // 1) Thieving: L340 (all-zero table), L345 (zero-weight entry), L2845-2848 (non-consumed access req)
    c.toolbelt_slots.insert(
        "MelvorBase:ThievKeySlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievKeySlot".into(),
            display_name: "Thiev Key Slot".into(),
            fits_type: "MelvorBase:ThievKeySlot".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            unlock_requirements: vec![],
        },
    );
    if let Some(key_item) = c.items.get_mut("MelvorBase:KeyItem") {
        key_item.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "MelvorBase:ThievKeySlot".into(),
            requirements: vec![],
            bonuses: None,
            can_equip_quantity: true,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:NeverFires".into(),
                data: json!({}),
            }],
        });
    }
    c.thieving_locations.insert(
        "MelvorBase:Town".into(),
        ThievingLocation {
            id: "MelvorBase:Town".into(),
            display_name: "Town".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_recipes.insert(
        "MelvorBase:PickMan".into(),
        ThievingRecipe {
            id: "MelvorBase:PickMan".into(),
            display_name: "Man".into(),
            icon: String::new(),
            category: "MelvorBase:Town".into(),
            recipe_type: Some("MelvorBase:NPC".into()),
            base_experience: 10.0,
            base_interval: 2000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![
                WeightedItemDrop {
                    item_id: "MelvorBase:ThievLoot".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 0.0, // L345
                },
                WeightedItemDrop {
                    item_id: "MelvorBase:ThievLoot".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
            ],
            base_rare_loot_chance: 1.0,
            rare_drop_table: vec![WeightedItemDrop {
                item_id: "MelvorBase:ThievLoot".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 0.0, // L340 (total_w == 0)
            }],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: "MelvorBase:Thieving".into(),
                    item_id: "MelvorBase:KeyItem".into(),
                    quantity: 1,
                },
            }],
            display_requirements: vec![],
        },
    );
    add_rank(&mut c, "MelvorBase:Thieving", "th_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "th_t1".into(),
        MasteryGuildTask {
            id: "th_t1".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ThievingPickpocketTargetType",
                "Data": { "TargetType": "MelvorBase:NPC", "MaxProgress": 5 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 2) Astrology: L419 (self-referencing table event -> depth >= 8), L580 (unstable probe observed event),
    //    & L1547-1550 (items_produced fallback when unstable probe returns early before analytical item events)
    c.items.insert(
        "MelvorBase:AstroDrop".into(),
        item("MelvorBase:AstroDrop", 5, Default::default()),
    );
    c.astrology_item_events.insert(
        "MelvorBase:AstroItemEv".into(),
        AstrologyItemEvent {
            id: "MelvorBase:AstroItemEv".into(),
            display_name: "Astro Item Ev".into(),
            icon: String::new(),
            event_type: "item".into(),
            chance: 1.0,
            item_id: "MelvorBase:AstroDrop".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![],
        },
    );
    c.astrology_observation_events.insert(
        "MelvorBase:StarEv".into(),
        AstrologyObservationEvent {
            id: "MelvorBase:StarEv".into(),
            display_name: "Star Ev".into(),
            icon: String::new(),
            event_type: "obs".into(),
            chance: 1.0,
            requirements: vec![],
        },
    );
    c.astrology_table_events.insert(
        "MelvorBase:LoopTable".into(),
        AstrologyTableEvent {
            id: "MelvorBase:LoopTable".into(),
            display_name: "Loop".into(),
            icon: String::new(),
            event_type: "table".into(),
            chance: 1.0,
            requirements: vec![],
            events: vec![WeightedEventRef {
                event_id: "MelvorBase:LoopTable".into(),
                weight: 1.0,
            }],
        },
    );
    c.astrology_constellations.insert(
        "MelvorBase:Const1".into(),
        AstrologyConstellation {
            id: "MelvorBase:Const1".into(),
            display_name: "Const 1".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes_per_major_node: 1,
            minor_nodes: vec![],
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![
                "MelvorBase:LoopTable".into(),
                "MelvorBase:StarEv".into(),
                "MelvorBase:AstroItemEv".into(),
            ],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.items.insert(
        "MelvorBase:AstroPot".into(),
        item(
            "MelvorBase:AstroPot",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:ActionComplete".into(),
                        data: Default::default(),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    add_rank(&mut c, "MelvorBase:Astrology", "as_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "as_t1".into(),
        MasteryGuildTask {
            id: "as_t1".into(),
            skill_id: Some("MelvorBase:Astrology".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AstrologyEventStatistic",
                "Data": { "Statistic": "MelvorBase:AstrologyTimesEventObserved", "Event": "MelvorBase:StarEv", "Value": 5 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 3) Mining: L878 (stone_item payout) & L894 (essence_item payout) + L1670, 1677, 1683 (bonus rewards)
    let mut m_rec = simple_mining_recipe("MelvorBase:Rock1", "MelvorBase:Ore", 2000.0, 10.0);
    m_rec.stone_item = Some("MelvorBase:Stone".into());
    m_rec.essence_item = Some("MelvorBase:Essence".into());
    c.mining_recipes.insert(m_rec.id.clone(), m_rec);
    let mut m_sp = shop_unlock("MelvorBase:MiningBoost", 1);
    m_sp.provides.bonuses = Some(mod_bundle(vec![
        comp_mod("MelvorBase:MiningAction", "StoneItemChance", 0.5),
        comp_mod("MelvorBase:MiningAction", "EssenceItemChance", 0.5),
    ]));
    c.shop_purchases.insert(m_sp.id.clone(), m_sp);
    add_rank(&mut c, "MelvorBase:Mining", "m_r1", 1.0);
    c.mastery_guild_bonuses.insert(
        "m_bonus_edge".into(),
        MasteryGuildBonus {
            id: "m_bonus_edge".into(),
            skill_id: Some("MelvorBase:Mining".into()),
            display_name: "Unknown Rewards".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: "MelvorBase:Mining".into(),
                    rank_id: "m_r1".into(),
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![ItemQty {
                    item_id: "MelvorBase:NoSuchItem".into(),
                    quantity: 1,
                }], // L1670
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:NoSuchCurrency".into(),
                    quantity: 5,
                }], // L1677
                bonuses: None,
            },
        },
    );
    c.mastery_guild_bonuses.insert(
        "m_bonus_empty".into(),
        MasteryGuildBonus {
            id: "m_bonus_empty".into(),
            skill_id: Some("MelvorBase:Mining".into()),
            display_name: "Empty Bonus".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: "MelvorBase:Mining".into(),
                    rank_id: "m_r1".into(),
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards::default(), // L1683
        },
    );
    c.mastery_guild_tasks.insert(
        "m_t1".into(),
        MasteryGuildTask {
            id: "m_t1".into(),
            skill_id: Some("MelvorBase:Mining".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({ "Type": "MelvorBase:MiningMineRock", "Data": { "Recipe": "MelvorBase:Rock1", "MaxProgress": 5 } })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 4) Descriptions & names (L1725, 1728, 1737, 1781, 1942, 2116, 2134, 3472, 3474) + Woodcutting incidental L4126
    c.woodcutting_recipe_categories.insert(
        "MelvorBase:WcCat".into(),
        RecipeCategory {
            id: "MelvorBase:WcCat".into(),
            display_name: "WC Cat".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mining_recipe_categories.insert(
        "MelvorBase:MineCat".into(),
        RecipeCategory {
            id: "MelvorBase:MineCat".into(),
            display_name: "Mine Cat".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.woodcutting_recipes.insert(
        "MelvorBase:Tree1".into(),
        simple_wc_recipe("MelvorBase:Tree1", "MelvorBase:Log", 2000.0, 10.0),
    );
    c.artisan_recipes.insert(
        "MelvorBase:Art1".into(),
        simple_artisan_recipe(
            "MelvorBase:Art1",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![],
            ("MelvorBase:ArtOut", 1),
        ),
    );
    add_rank(&mut c, "MelvorBase:Woodcutting", "wc_r1", 0.08);
    add_rank(&mut c, "MelvorBase:Woodcutting", "wc_r2", 0.35);
    // Projected rank bonus with consumable item (L4358) + GP currency (L4363-4366) on wc_r2, while wc_r1 already unlocked (L4351)!
    c.mastery_guild_bonuses.insert(
        "wc_bonus_r2".into(),
        MasteryGuildBonus {
            id: "wc_bonus_r2".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            display_name: "WC R2 Bonus".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    rank_id: "wc_r2".into(),
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RewardCons".into(),
                    quantity: 3,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 250,
                }],
                bonuses: None,
            },
        },
    );
    for (tid, goal, cond) in [
        (
            "wc_done",
            Some(json!({ "Type": "MelvorBase:WoodcuttingCutTree", "Data": { "MaxProgress": 1 } })),
            None,
        ),
        (
            "wc_step1",
            Some(json!({ "Type": "MelvorBase:WoodcuttingCutTree", "Data": { "MaxProgress": 3 } })),
            None,
        ),
        (
            "wc_step2",
            Some(json!({ "Type": "MelvorBase:WoodcuttingCutTree", "Data": { "MaxProgress": 6 } })),
            None,
        ),
        (
            "wc_step3",
            Some(json!({ "Type": "MelvorBase:WoodcuttingCutTree", "Data": { "MaxProgress": 9 } })),
            None,
        ),
        (
            "wc_step4",
            Some(json!({ "Type": "MelvorBase:WoodcuttingCutTree", "Data": { "MaxProgress": 12 } })),
            None,
        ),
        // Non-earned item stat -> L4126!
        (
            "wc_wrong_stat",
            None,
            Some(
                json!({ "Type": "MelvorBase:ItemStatistic", "Data": { "Statistic": "MelvorBase:MiningItemGained", "Item": "MelvorBase:Log", "Value": 5 } }),
            ),
        ),
        // L1725 (woodcutting category), L1737 (unknown subcategory)
        (
            "wc_desc1",
            Some(
                json!({ "Type": "MelvorBase:CookRecipe", "Data": { "Category": "MelvorBase:WcCat", "Subcategory": "MelvorBase:MissingSub", "MaxProgress": 1 } }),
            ),
            None,
        ),
        // L1728 (mining category)
        (
            "wc_desc2",
            Some(
                json!({ "Type": "MelvorBase:ArtisanCreateRecipe", "Data": { "Category": "MelvorBase:MineCat", "MaxProgress": 1 } }),
            ),
            None,
        ),
        // L2116 (CookRecipe "any food")
        (
            "wc_desc3",
            Some(json!({ "Type": "MelvorBase:CookRecipe", "Data": { "MaxProgress": 1 } })),
            None,
        ),
        // L2134 (ArtisanCompleteStep with Recipe)
        (
            "wc_desc4",
            Some(
                json!({ "Type": "MelvorBase:ArtisanCompleteStep", "Data": { "Recipe": "MelvorBase:Art1", "MaxProgress": 1 } }),
            ),
            None,
        ),
        // L3472, L3474 (non-combat goal with Enemy filter != target_id)
        (
            "wc_enemy_filter",
            Some(
                json!({ "Type": "MelvorBase:WoodcuttingCutTree", "Data": { "Enemy": "MelvorBase:OtherMob", "MaxProgress": 1 } }),
            ),
            None,
        ),
        // L1942 (RanchingAnimalStatistic non-time stat)
        (
            "wc_ranch_stat",
            None,
            Some(
                json!({ "Type": "MelvorBase:RanchingAnimalStatistic", "Data": { "Statistic": "MelvorBase:RanchingFedCount", "Animal": "MelvorBase:Deer", "Value": 5 } }),
            ),
        ),
    ] {
        c.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some("MelvorBase:Woodcutting".into()),
                category: "easy".into(),
                custom_description: None,
                goal,
                condition_goal: cond,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }

    // 5) Agility incidental AgilityCourseStatistic (L4133-4134)
    simple_agility_course(
        &mut c,
        "MelvorBase:CourseA",
        "MelvorBase:ObsA",
        "MelvorBase:TechA",
        50.0,
    );
    c.agility_obstacles
        .get_mut("MelvorBase:ObsA")
        .unwrap()
        .difficulty = 0.0;
    add_rank(&mut c, "MelvorBase:Agility", "ag_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "ag_t1".into(),
        MasteryGuildTask {
            id: "ag_t1".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AgilityCourseStatistic",
                "Data": { "Statistic": "MelvorBase:AgilityCourseCompleted", "Course": "MelvorBase:CourseA", "Value": 3 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "ag_t2".into(),
        MasteryGuildTask {
            id: "ag_t2".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AgilityCourseStatistic",
                "Data": { "Statistic": "MelvorBase:AgilityCourseCompleted", "Course": "MelvorBase:CourseA", "Value": 10 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 6) Firemaking LevelBridge -> L4234-4235 (`find_next_skill_unlock_level("MelvorBase:Firemaking")`)
    for (rid, lvl) in [("MelvorBase:Burn1", 1), ("MelvorBase:Burn2", 2)] {
        c.firemaking_recipes.insert(
            rid.into(),
            FiremakingRecipe {
                id: rid.into(),
                display_name: rid.into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                ingredients: CostBundle::default(),
                products: vec![chance_item("MelvorBase:Ash", 1, 1.0)],
                currency_reward: None,
                requirements: if lvl > 1 {
                    vec![req_level("MelvorBase:Firemaking", lvl)]
                } else {
                    vec![]
                },
                display_requirements: vec![],
            },
        );
    }
    add_rank(&mut c, "MelvorBase:Firemaking", "fm_r1", 1.0);
    for (tid, rid) in [("fm_t1", "MelvorBase:Burn1"), ("fm_t2", "MelvorBase:Burn2")] {
        c.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some("MelvorBase:Firemaking".into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({ "Type": "MelvorBase:FiremakingBurnRecipe", "Data": { "Recipe": rid, "MaxProgress": 1 } })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }

    // 7) Hunting: preferred_bait Deplete (L1082-1084), L1781 (recipe_or_entity_name hunting animal), LevelBridge journal (L5521-5523)
    let mut deer = simple_hunting_animal(
        "MelvorBase:Deer",
        None,
        true,
        1000.0,
        1.0,
        1.0,
        "MelvorBase:Hide",
    );
    deer.preferred_bait = Some("MelvorBase:Bait".into());
    deer.base_experience = 50.0;
    c.hunting_animals.insert(deer.id.clone(), deer);
    let mut elk = simple_hunting_animal(
        "MelvorBase:Elk",
        None,
        true,
        1000.0,
        1.0,
        1.0,
        "MelvorBase:Hide",
    );
    elk.requirements.push(req_level("MelvorBase:Hunting", 2));
    c.hunting_animals.insert(elk.id.clone(), elk);
    add_rank(&mut c, "MelvorBase:Hunting", "hu_r1", 1.0);
    for (tid, aid) in [("hu_t1", "MelvorBase:Deer"), ("hu_t2", "MelvorBase:Elk")] {
        c.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some("MelvorBase:Hunting".into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({ "Type": "MelvorBase:HuntingTrapAnimal", "Data": { "Animal": aid, "MaxProgress": 1 } })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }

    // 8) Farming: L3294 (category mismatch in passive_goal_increments), L3415 (unsupported passive goal), L5528-5531 (Farming LevelBridge project_passive)
    c.farming_categories
        .insert("catA".into(), simple_farming_category("catA"));
    c.farming_categories
        .insert("catB".into(), simple_farming_category("catB"));
    c.farming_plots.insert(
        "fpA".into(),
        FarmingPlot {
            id: "fpA".into(),
            display_name: "FPA".into(),
            category: "catA".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let f1 = simple_farming_recipe(
        "MelvorBase:F1",
        "catA",
        "MelvorBase:Seed1",
        "MelvorBase:Crop1",
        30_000.0,
        50.0,
    );
    let mut f2 = simple_farming_recipe(
        "MelvorBase:F2",
        "catA",
        "MelvorBase:Seed2",
        "MelvorBase:Crop2",
        30_000.0,
        50.0,
    );
    f2.requirements.push(req_level("MelvorBase:Farming", 2));
    c.farming_recipes.insert(f1.id.clone(), f1);
    c.farming_recipes.insert(f2.id.clone(), f2);
    add_rank(&mut c, "MelvorBase:Farming", "fa_r1", 0.45);
    c.mastery_guild_tasks.insert(
        "fa_t1".into(),
        MasteryGuildTask {
            id: "fa_t1".into(),
            skill_id: Some("MelvorBase:Farming".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({ "Type": "MelvorBase:FarmingHarvestRecipe", "Data": { "Recipe": "MelvorBase:F1", "MaxProgress": 1 } })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "fa_t2".into(),
        MasteryGuildTask {
            id: "fa_t2".into(),
            skill_id: Some("MelvorBase:Farming".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({ "Type": "MelvorBase:FarmingHarvestRecipe", "Data": { "Recipe": "MelvorBase:F2", "MaxProgress": 1 } })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "fa_cat_other".into(),
        MasteryGuildTask {
            id: "fa_cat_other".into(),
            skill_id: Some("MelvorBase:Farming".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({ "Type": "MelvorBase:FarmingHarvestRecipe", "Data": { "Category": "catB", "MaxProgress": 5 } })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "fa_unknown".into(),
        MasteryGuildTask {
            id: "fa_unknown".into(),
            skill_id: Some("MelvorBase:Farming".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(
                json!({ "Type": "MelvorBase:UnknownPassiveGoal", "Data": { "MaxProgress": 1 } }),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 9) Ranching: L3304, L3316-3317 (displaced land), L3345 (locked animal), L3619 (treat count tie-break),
    //    L4764 ("across enclosures"), L5173-5174 & L5229-5230 (stage > 0 trigger_met completion reaching target!)
    c.ranching_lands.insert(
        "MelvorBase:Land1".into(),
        RanchingLand {
            id: "MelvorBase:Land1".into(),
            display_name: "Land 1".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_lands.insert(
        "MelvorBase:Land2".into(),
        RanchingLand {
            id: "MelvorBase:Land2".into(),
            display_name: "Land 2".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "MelvorBase:PenR".into(),
        RanchingEnclosure {
            id: "MelvorBase:PenR".into(),
            display_name: "Pen R".into(),
            icon: String::new(),
            category: None,
            animals: vec![
                "MelvorBase:Cow".into(),
                "MelvorBase:Sheep".into(),
                "MelvorBase:LockedBeast".into(),
            ],
            animal_limit: 3,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animal_variants.insert(
        "MelvorBase:BuffVariant".into(),
        RanchingAnimalVariant {
            id: "MelvorBase:BuffVariant".into(),
            display_name: "Buff Variant".into(),
            icon: String::new(),
            requirements: vec![],
            self_bonuses: vec![],
            global_bonuses: Some(mod_bundle(vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "PercentInterval",
                -0.05,
            )])),
        },
    );
    c.ranching_animals.insert(
        "MelvorBase:Cow".into(),
        RanchingAnimal {
            id: "MelvorBase:Cow".into(),
            display_name: "Cow".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 300_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "MelvorBase:Milk".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats: vec![RanchingTreat {
                item_id: "MelvorBase:UselessTreat".into(),
                quantity: 1,
                satisfaction: 0.0, // identical rate -> hits L3619 treat count tie-breaker!
            }],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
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
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 300_000.0,
            base_variant: Some("MelvorBase:BuffVariant".into()),
            variants: vec![],
            products: vec![ItemQty {
                item_id: "MelvorBase:Wool".into(),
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
        "MelvorBase:LockedBeast".into(),
        RanchingAnimal {
            id: "MelvorBase:LockedBeast".into(),
            display_name: "Locked Beast".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 300_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "MelvorBase:Milk".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![req_level("MelvorBase:Ranching", 90)],
            display_requirements: vec![],
        },
    );
    add_rank(&mut c, "MelvorBase:Ranching", "ra_r1", 0.50);
    // Two SameEnclosure tasks: ra_keep2 stocks 2 Cows -> triggers ra_keep1 too at stage 1 (L5173-5174 & L5229-5230)!
    c.mastery_guild_tasks.insert(
        "ra_keep1".into(),
        MasteryGuildTask {
            id: "ra_keep1".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: true,
            linked_task: None,
        },
    );
    c.mastery_guild_triggers.insert(
        "ra_keep1".into(),
        json!({ "Type": "MelvorBase:RanchingSameAnimalCount", "Data": { "Animal": "MelvorBase:Cow", "MinimumCount": 1, "SameEnclosure": true } }),
    );
    c.mastery_guild_tasks.insert(
        "ra_keep2".into(),
        MasteryGuildTask {
            id: "ra_keep2".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: true,
            linked_task: None,
        },
    );
    c.mastery_guild_triggers.insert(
        "ra_keep2".into(),
        json!({ "Type": "MelvorBase:RanchingSameAnimalCount", "Data": { "Animal": "MelvorBase:Cow", "MinimumCount": 2, "SameEnclosure": true } }),
    );
    // SameEnclosure = false -> L4764 ("across enclosures")!
    c.mastery_guild_tasks.insert(
        "ra_across".into(),
        MasteryGuildTask {
            id: "ra_across".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: true,
            linked_task: None,
        },
    );
    c.mastery_guild_triggers.insert(
        "ra_across".into(),
        json!({ "Type": "MelvorBase:RanchingSameAnimalCount", "Data": { "Animal": "MelvorBase:Cow", "MinimumCount": 3, "SameEnclosure": false } }),
    );
    // Also a normal milk task so Cow with UselessTreat vs no treats hits L3619, plus unknown goal hits L3304.
    c.mastery_guild_tasks.insert(
        "ra_milk".into(),
        MasteryGuildTask {
            id: "ra_milk".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({ "Type": "MelvorBase:ActionGainItemValue", "Data": { "Item": "MelvorBase:Milk", "MaxProgress": 20 } })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let catalog = finalize(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 1);
    profile.set_shop_purchase("MelvorBase:MiningBoost", 1);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:KeyItem", 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:KeyItem", 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:AstroPot", 1);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:AstroPot", 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Bait", 50);
    profile.owned_pool.set_bank_quantity("MelvorBase:Bait", 50);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:RewardCons", 1);
    profile.owned_pool.set_bank_quantity("MelvorBase:Seed1", 50);
    profile.owned_pool.set_bank_quantity("MelvorBase:Seed2", 50);
    profile.farming.unlocked_plots.insert("fpA".into());
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:UselessTreat", 50);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:UselessTreat", 50);

    // Equip KeyItem in Thieving toolbelt + extra_consumables (Deplete, never consumed -> L2845-2848).
    let mut thiev_lo = SkillLoadout::default();
    thiev_lo.toolbelt.insert(
        "MelvorBase:ThievKeySlot".into(),
        "MelvorBase:KeyItem".into(),
    );
    thiev_lo.extra_consumables.insert(
        "MelvorBase:ThievKeySlot".into(),
        ConsumableSlotConfig::new("MelvorBase:KeyItem", DepletionMode::Deplete),
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), thiev_lo);

    // Equip 1-charge AstroPot so Astrology hits unstable probe (L580).
    let mut astro_lo = SkillLoadout::default();
    let mut pot_cfg = ConsumableSlotConfig::new("MelvorBase:AstroPot", DepletionMode::Deplete);
    pot_cfg.quantity_override = Some(1);
    astro_lo.potion = Some(pot_cfg);
    profile
        .skill_loadouts
        .insert("MelvorBase:Astrology".into(), astro_lo);

    // Equip Bait in Deplete mode on Hunting (L1082-1084).
    let mut hunt_lo = SkillLoadout::default();
    hunt_lo.bait = Some(ConsumableSlotConfig::new(
        "MelvorBase:Bait",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Hunting".into(), hunt_lo);

    // Pre-complete wc_done so wc_r1 (20%) is already unlocked by points without being in mastery_guild_ranks (L4351).
    profile
        .mastery_guild_task_progress
        .entry("MelvorBase:Woodcutting".into())
        .or_default()
        .insert(
            "wc_done".into(),
            MasteryTaskProgress {
                completed: true,
                progress: 1.0,
                trigger_met: false,
            },
        );

    // Pre-occupy Land1 with BuffVariant Sheep + displace_global_buffs=true -> L3316-3317!
    // Also unlock empty Land2 with PenR so Cow can stock it (can_stock == true) while Land1 is retained/pruned!
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".into());
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land2".into());
    profile.ranching.displace_global_buffs = true;
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:PenR".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "MelvorBase:Sheep".into(),
                variant_id: Some("MelvorBase:BuffVariant".into()),
                count: 1,
            }],
            ..Default::default()
        },
    );
    profile.ranching.enclosures.insert(
        "MelvorBase:Land2".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:PenR".into(),
            animals: vec![],
            ..Default::default()
        },
    );

    // Execute each skill rush and assert concrete domain outputs!
    let th = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Thieving", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert_eq!(th.all_tasks[0].status, MasteryTaskStatus::Ready);

    let ast = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Astrology", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert_eq!(ast.all_tasks[0].status, MasteryTaskStatus::Ready);

    let min = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Mining", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    let m_rewards = &min.all_ranks[0].reward_summaries;
    assert!(
        m_rewards.iter().any(|s| s.contains("NoSuchItem")),
        "got {:?}",
        m_rewards
    );
    assert!(
        m_rewards.iter().any(|s| s.contains("NoSuchCurrency")),
        "got {:?}",
        m_rewards
    );
    assert!(
        m_rewards.iter().any(|s| s == "Empty Bonus"),
        "got {:?}",
        m_rewards
    );

    let wc = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Woodcutting", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert_eq!(
        wc.all_tasks
            .iter()
            .find(|r| r.task_id == "wc_desc1")
            .unwrap()
            .title,
        "Cook 1 WC Cat · MissingSub"
    );
    assert_eq!(
        wc.all_tasks
            .iter()
            .find(|r| r.task_id == "wc_desc2")
            .unwrap()
            .title,
        "Craft 1 Mine Cat"
    );
    assert_eq!(
        wc.all_tasks
            .iter()
            .find(|r| r.task_id == "wc_desc3")
            .unwrap()
            .title,
        "Cook 1 any food"
    );
    assert_eq!(
        wc.all_tasks
            .iter()
            .find(|r| r.task_id == "wc_desc4")
            .unwrap()
            .title,
        "Complete 1 steps (MelvorBase:Art1)"
    );
    assert_eq!(
        wc.all_tasks
            .iter()
            .find(|r| r.task_id == "wc_ranch_stat")
            .unwrap()
            .title,
        "RanchingFedCount (5 MelvorBase:Deer)"
    );
    assert!(
        wc.can_reach_target,
        "wc cannot reach target: points_needed={}, gained={}, tasks={:?}",
        wc.points_needed,
        wc.rush_points_gained,
        wc.all_tasks
            .iter()
            .map(|t| (&t.task_id, &t.status, &t.detail))
            .collect::<Vec<_>>()
    );

    let ag = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Agility", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(ag.can_reach_target);

    let fm = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Firemaking", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        fm.recommended_steps
            .iter()
            .any(|s| s.category_id == "LevelBridge"),
        "Firemaking should insert LevelBridge"
    );

    let hu = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Hunting", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        hu.recommended_steps
            .iter()
            .any(|s| s.category_id == "LevelBridge"),
        "Hunting should insert LevelBridge"
    );

    let fa = plan_mastery_rush(
        &catalog,
        &rush_req(profile.clone(), "MelvorBase:Farming", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        fa.recommended_steps
            .iter()
            .any(|s| s.category_id == "LevelBridge"),
        "Farming should insert LevelBridge"
    );

    let ra = plan_mastery_rush(
        &catalog,
        &rush_req(profile, "MelvorBase:Ranching", true),
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert_eq!(
        ra.all_tasks
            .iter()
            .find(|r| r.task_id == "ra_across")
            .unwrap()
            .title,
        "Keep 3 Cow across enclosures"
    );
    assert!(
        ra.can_reach_target,
        "ra cannot reach target: needed={}, gained={}, tasks={:?}",
        ra.points_needed,
        ra.rush_points_gained,
        ra.all_tasks
            .iter()
            .map(|t| (&t.task_id, &t.status, &t.detail))
            .collect::<Vec<_>>()
    );
}

// ============================================================================
// SECTION F: runner.rs (callback cancellations, upgrade ROI, Combat Lab,
// rankings craft-ups/badges/safety guard/shortfalls/analytical presets)
// ============================================================================

/// Covers deterministic callback-driven cancellations in `runner.rs`:
/// - `L856` (`run_chain_two_stage` cancel inside `Stage1Complete`)
/// - `L1037` (`run_trial_range_chunked` cancel inside `Stage2Progress`)
/// - `L1422, 1455, 1476, 1494, 1508, 1511, 1545, 1563, 1566, 1630, 1662`
///   (`rank_skill_methods_with_progress` cancellations via `on_progress` and `on_batch`)
#[test]
fn runner_deterministic_callback_cancellations() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills.insert(
        "MelvorBase:Mining".into(),
        skill("MelvorBase:Mining", "Mining", false),
    );
    c.items.insert(
        "MelvorBase:Ore".into(),
        item("MelvorBase:Ore", 5, Default::default()),
    );
    // 10 Mining recipes (> 1 streaming batch chunk) + 3 Combat enemies for Stage-1 & Stage-2 combat callbacks.
    for i in 0..10 {
        let rid = format!("MelvorBase:Rock{i:02}");
        c.mining_recipes.insert(
            rid.clone(),
            simple_mining_recipe(&rid, "MelvorBase:Ore", 360_000.0, 10.0),
        );
    }
    c.shop_purchases.insert(
        "MelvorBase:AE".into(),
        auto_eat_shop("MelvorBase:AE", 0.4, 0.8, 1.0),
    );
    c.items.insert(
        "MelvorBase:Food".into(),
        food_item("MelvorBase:Food", 5, 100),
    );
    for i in 0..3 {
        let eid = format!("MelvorBase:Mob{i}");
        c.enemies
            .insert(eid.clone(), enemy(&eid, 10, 1, 1, 0.0, 4000.0));
    }
    c.combat_areas.insert(
        "MelvorBase:Field".into(),
        combat_area(
            "MelvorBase:Field",
            vec!["MelvorBase:Mob0", "MelvorBase:Mob1", "MelvorBase:Mob2"],
            0,
        ),
    );
    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 20);
    profile.set_shop_purchase("MelvorBase:AE", 1);
    profile.owned_pool.set_bank_quantity("MelvorBase:Food", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Food", 500);
    let mut cb_lo = SkillLoadout::default();
    cb_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Food",
        DepletionMode::Infinite,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), cb_lo);
    let runner = SimRunner::new(catalog, profile.clone());

    // 1) run_chain_two_stage cancel on Stage1Complete -> runner.rs:856
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: "MelvorBase:Rock00".into(),
        }),
    );
    req.mode = CalcMode::TargetQuantity(5);
    req.stage1_trials = 2;
    req.stage2_trials = 40;
    let tok1 = SimJobToken::new();
    let res1 = runner.run_chain_two_stage(&req, &tok1, |ev| {
        if matches!(ev, SimProgressEvent::Stage1Complete { .. }) {
            tok1.cancel();
        }
    });
    assert!(matches!(res1, Err(SimError::Cancelled)));

    // 2) run_chain_two_stage cancel on Stage2Progress -> runner.rs:1037
    req.stage2_trials = 200;
    let tok2 = SimJobToken::new();
    let res2 = runner.run_chain_two_stage(&req, &tok2, |ev| {
        if matches!(ev, SimProgressEvent::Stage2Progress { .. }) {
            tok2.cancel();
        }
    });
    assert!(matches!(res2, Err(SimError::Cancelled)));

    let base_opts = RankingSimOptions {
        trials: 4,
        steady_state_hours: 1.0,
        dynamic_leveling: false,
        ..Default::default()
    };

    // 3) Cancel inside on_progress("Optimizing gear…") with optimize_owned_gear=true -> runner.rs:1630
    let tok3 = SimJobToken::new();
    let res3 = runner.rank_skill_methods_with_progress(
        &profile,
        Some("MelvorBase:Mining"),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        RankingSimOptions {
            optimize_owned_gear: true,
            ..base_opts
        },
        true,
        &tok3,
        |_| {},
        |_, _, label| {
            if label == "Optimizing gear…" {
                tok3.cancel();
            }
        },
    );
    assert!(matches!(res3, Err(SimError::Cancelled)));

    // 4) Cancel inside on_batch after first non-combat chunk -> runner.rs:1422 (next chunk)
    let tok4 = SimJobToken::new();
    let batches_seen = AtomicUsize::new(0);
    let res4 = runner.rank_skill_methods_with_progress(
        &profile,
        None,
        ObjectiveMetric::EffectiveTargetXpPerHr,
        base_opts,
        true,
        &tok4,
        |_| {
            if batches_seen.fetch_add(1, Ordering::Relaxed) == 0 {
                tok4.cancel();
            }
        },
        |_, _, _| {},
    );
    assert!(matches!(res4, Err(SimError::Cancelled)));

    // 5) Cancel on last non-combat progress event (stream_batches=false, all skills) -> runner.rs:1455
    let tok5 = SimJobToken::new();
    let res5 = runner.rank_skill_methods_with_progress(
        &profile,
        None,
        ObjectiveMetric::EffectiveTargetXpPerHr,
        base_opts,
        false,
        &tok5,
        |_| {},
        |done, _, _| {
            if done == 10 {
                tok5.cancel();
            }
        },
    );
    assert!(matches!(res5, Err(SimError::Cancelled)));

    // 6) Cancel right before combat starts (1 non-combat batch finishes, next is combat) -> runner.rs:1476
    let tok6 = SimJobToken::new();
    let res6 = runner.rank_skill_methods_with_progress(
        &profile,
        None,
        ObjectiveMetric::EffectiveTargetXpPerHr,
        base_opts,
        true,
        &tok6,
        |batch| {
            if batch.iter().any(|r| r.target_id == "MelvorBase:Rock09") {
                tok6.cancel();
            }
        },
        |_, _, _| {},
    );
    assert!(matches!(res6, Err(SimError::Cancelled)));

    // 7) Cancel during Stage-1 combat progress -> runner.rs:1494, 1508, 1511
    let tok7 = SimJobToken::new();
    let res7 = runner.rank_skill_methods_with_progress(
        &profile,
        Some("MelvorBase:Combat"),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        base_opts,
        true,
        &tok7,
        |_| {},
        |done, _, _| {
            if done >= 1 {
                tok7.cancel();
            }
        },
    );
    assert!(matches!(res7, Err(SimError::Cancelled)));

    // 8) Cancel during Stage-2 combat Deep refinement -> runner.rs:1545, 1563, 1566
    let tok8 = SimJobToken::new();
    let deep_cancelled = AtomicBool::new(false);
    let res8 = runner.rank_skill_methods_with_progress(
        &profile,
        Some("MelvorBase:Combat"),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        base_opts,
        true,
        &tok8,
        |_| {},
        |_, _, label| {
            if label.starts_with("Deep:") && !deep_cancelled.swap(true, Ordering::Relaxed) {
                tok8.cancel();
            }
        },
    );
    assert!(matches!(res8, Err(SimError::Cancelled)));
}

/// Covers `evaluate_upgrade_roi` edge branches in `runner.rs`:
/// - `L1739-1745` (`root.loadout_used` is `None` fallback on Passive target)
/// - `L1818-1822, 1830` (`stats_differ` equal-length global & component stat changes)
/// - `L1886` (`eval_cost_bundle` item with `quantity: 0`)
/// - `L1994, 1997, 2014, 2038` (Astrology already unlocked, missing node ID, unaffordable skip, 0-knowledge label)
/// - `L2064` (Agility missing obstacle ID)
/// - `L2147, 2154, 2177, 2219, 2255, 2295` (Thieving dup distraction, non-shop distraction, unmet req distraction,
///   missing heist ID, MasteryGuildBonus bonuses=None, Pet bonuses=None)
/// - `L2334` (`loadout_slot_key` fallback when `root_skill` is `None`)
/// - `L2534` (unaffordable shop gear skipped when `include_unaffordable == false`)
/// - `L2656-2659, 2705, 5727-5730` (craftable gear with `mat_gp > 10.0`, `format_compact_hours` in `m` and `h`,
///   and `EffectiveTargetXpPerHr` sort tie-breaker by `delta_gp_per_hr`)
#[test]
fn runner_upgrade_roi_all_edge_branches() {
    let mut c = GameCatalog::default();
    for (sid, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Farming", "Farming"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    c.currencies.insert(GP.into(), currency(GP));
    for (id, sell) in [
        ("MelvorBase:Log", 10),
        ("MelvorBase:ExpMat", 200),
        ("MelvorBase:Seed", 1),
        ("MelvorBase:Crop", 5),
        ("MelvorBase:ThievLoot", 5),
        ("MelvorBase:ShopToken", 1),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    c.woodcutting_recipes.insert(
        "MelvorBase:Tree".into(),
        simple_wc_recipe("MelvorBase:Tree", "MelvorBase:Log", 2000.0, 20.0),
    );
    // Toolbelt slot for Woodcutting axes.
    c.toolbelt_slots.insert(
        "MelvorBase:AxeSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:AxeSlot".into(),
            display_name: "Axe".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            fits_type: "MelvorBase:Axe".into(),
            unlock_requirements: vec![],
        },
    );
    // 1) Baseline already has 1 global stat (GlobalXP) & 1 component stat (PercentInterval) -> L1818-1822, L1830!
    let mut sp_base = shop_unlock("MelvorBase:BaseShop", 1);
    sp_base.provides.bonuses = Some(ModifierBundle {
        global: vec![GlobalModifier {
            stat_group: "MelvorBase:GlobalXP".into(),
            value: 0.05,
            condition: None,
            scaling: None,
        }],
        component: vec![comp_mod(
            "MelvorBase:WoodcuttingAction",
            "PercentInterval",
            -0.05,
        )],
        combat_effect: vec![],
    });
    c.shop_purchases.insert(sp_base.id.clone(), sp_base);

    // Two shop upgrades with IDENTICAL delta_xp_per_hr (both -10% interval), one ALSO has +50% doubling -> tie-break at L2705!
    // Plus 0-quantity cost item -> L1886!
    let mut sp_tie1 = shop_unlock("MelvorBase:TieUp1", 10);
    sp_tie1.costs.items.push(ItemQty {
        item_id: "MelvorBase:Log".into(),
        quantity: 0, // L1886
    });
    sp_tie1.provides.bonuses = Some(ModifierBundle {
        global: vec![GlobalModifier {
            stat_group: "MelvorBase:GlobalXP".into(),
            value: 0.10,
            condition: None,
            scaling: None,
        }],
        component: vec![comp_mod(
            "MelvorBase:WoodcuttingAction",
            "PercentInterval",
            -0.10,
        )],
        combat_effect: vec![],
    });
    c.shop_purchases.insert(sp_tie1.id.clone(), sp_tie1);
    let mut sp_tie2 = shop_unlock("MelvorBase:TieUp2", 10);
    sp_tie2.provides.bonuses = Some(mod_bundle(vec![
        comp_mod("MelvorBase:WoodcuttingAction", "PercentInterval", -0.10),
        comp_mod("MelvorBase:WoodcuttingAction", "DoublingChance", 0.50),
    ]));
    c.shop_purchases.insert(sp_tie2.id.clone(), sp_tie2);

    // 2) Craftable gear upgrades:
    // - AxeMin: craft takes 5 minutes (300_000ms) + uses 1 ExpMat (200 GP > 10.0) -> L2656-2659 & L5727-5728 ("5m", "GP mats")!
    // - AxeHr: craft takes 2 hours (7_200_000ms) -> L5730 ("2.0h")!
    // - ExpensiveShopAxe: costs 999_999 GP -> skipped when include_unaffordable=false (L2534)!
    for (aid, speed) in [
        ("MelvorBase:AxeMin", -0.25),
        ("MelvorBase:AxeHr", -0.35),
        ("MelvorBase:ShopAxe", -0.20),
    ] {
        c.items.insert(
            aid.into(),
            item(
                aid,
                10,
                ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:Axe".into(),
                        requirements: vec![],
                        bonuses: Some(mod_bundle(vec![comp_mod(
                            "MelvorBase:WoodcuttingAction",
                            "PercentInterval",
                            speed,
                        )])),
                        can_equip_quantity: false,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
            ),
        );
    }
    c.artisan_recipes.insert(
        "MelvorBase:CraftAxeMin".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftAxeMin",
            "MelvorBase:Crafting",
            300_000.0, // 5m
            10.0,
            vec![("MelvorBase:ExpMat", 1)],
            ("MelvorBase:AxeMin", 1),
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftAxeHr".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftAxeHr",
            "MelvorBase:Crafting",
            7_200_000.0, // 2.0h
            10.0,
            vec![],
            ("MelvorBase:AxeHr", 1),
        ),
    );
    c.shop_purchases.insert(
        "MelvorBase:BuyShopAxe".into(),
        shop_pack(
            "MelvorBase:BuyShopAxe",
            999_999,
            vec![("MelvorBase:ShopAxe", 1)],
            1,
        ),
    );
    // Also a free shop purchase of ShopToken so ChainTarget::Item(ShopToken) has root_skill == None (L2334).
    c.shop_purchases.insert(
        "MelvorBase:BuyToken".into(),
        shop_pack(
            "MelvorBase:BuyToken",
            1,
            vec![("MelvorBase:ShopToken", 1)],
            0,
        ),
    );

    // 3) Astrology nodes: m_owned (already unlocked -> L1994), m_missing (not in catalog -> L1997),
    //    m_zero (0 knowledge -> L2038 "{name} Minor Node"), and c2 with high knowledge (-> L2014 unaffordable)!
    c.astrology_nodes.insert(
        "m_owned".into(),
        AstrologyNode {
            id: "m_owned".into(),
            display_name: "Owned".into(),
            node_type: "minor".into(),
            description: None,
            bonuses: Some(mod_bundle(vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "PercentInterval",
                -0.05,
            )])),
            unlock_requirements: vec![],
        },
    );
    c.astrology_nodes.insert(
        "m_zero".into(),
        AstrologyNode {
            id: "m_zero".into(),
            display_name: "ZeroK".into(),
            node_type: "minor".into(),
            description: None,
            bonuses: Some(mod_bundle(vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "PercentInterval",
                -0.08,
            )])),
            unlock_requirements: vec![],
        },
    );
    c.astrology_nodes.insert(
        "m_costly".into(),
        AstrologyNode {
            id: "m_costly".into(),
            display_name: "CostlyK".into(),
            node_type: "minor".into(),
            description: None,
            bonuses: Some(mod_bundle(vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "PercentInterval",
                -0.09,
            )])),
            unlock_requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "MelvorBase:Astro1".into(),
        AstrologyConstellation {
            id: "MelvorBase:Astro1".into(),
            display_name: "Astro One".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![0, 0], // next_minor_knowledge == 0 -> L2038!
            minor_nodes_per_major_node: 1,
            minor_nodes: vec!["m_owned".into(), "m_missing".into(), "m_zero".into()],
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
    c.astrology_constellations.insert(
        "MelvorBase:Astro2".into(),
        AstrologyConstellation {
            id: "MelvorBase:Astro2".into(),
            display_name: "Astro Two".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![500], // unaffordable when knowledge=0 -> L2014!
            minor_nodes_per_major_node: 1,
            minor_nodes: vec!["m_costly".into()],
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

    // 4) MasteryGuildBonus with bonuses=None (L2255) & Pet with bonuses=None (L2295).
    c.mastery_guild_bonuses.insert(
        "b_none".into(),
        MasteryGuildBonus {
            id: "b_none".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            display_name: "No Bonus".into(),
            requirements: vec![],
            custom_description: None,
            rewards: MasteryGuildBonusRewards::default(),
        },
    );
    c.pets.insert(
        "pet_none".into(),
        Pet {
            id: "pet_none".into(),
            display_name: "No Bonus Pet".into(),
            skill_id: None,
            description: None,
            icon: String::new(),
            bonuses: None,
        },
    );

    // 5) Agility course with a missing obstacle ID in path -> L2064!
    simple_agility_course(
        &mut c,
        "MelvorBase:AgC",
        "MelvorBase:AgObs",
        "MelvorBase:AgT",
        10.0,
    );
    c.agility_course_paths
        .get_mut("MelvorBase:AgC_path")
        .unwrap()
        .obstacles
        .push("MelvorBase:MissingObstacle".into());

    // 6) Thieving: duplicate distraction across 2 locations (L2147), non-shop distraction (L2154),
    //    unmet requirement after shop purchase (L2177), missing heist bonus ID (L2219)!
    c.shop_purchases.insert(
        "MelvorBase:DistShop".into(),
        shop_unlock("MelvorBase:DistShop", 10),
    );
    c.thieving_distractions.insert(
        "MelvorBase:DistNoShop".into(),
        ThievingDistraction {
            id: "MelvorBase:DistNoShop".into(),
            display_name: "No Shop".into(),
            bonuses: vec![],
            requirements: vec![],
            linked_shop_purchase: None, // L2154
        },
    );
    c.thieving_distractions.insert(
        "MelvorBase:DistLocked".into(),
        ThievingDistraction {
            id: "MelvorBase:DistLocked".into(),
            display_name: "Locked Dist".into(),
            bonuses: vec![comp_mod(
                "MelvorBase:ThievingAction",
                "PercentInterval",
                -0.1,
            )],
            requirements: vec![req_level("MelvorBase:Thieving", 99)], // L2177
            linked_shop_purchase: Some("MelvorBase:DistShop".into()),
        },
    );
    for lid in ["MelvorBase:TLoc1", "MelvorBase:TLoc2"] {
        c.thieving_locations.insert(
            lid.into(),
            ThievingLocation {
                id: lid.into(),
                display_name: lid.into(),
                icon: String::new(),
                available_distractions: vec![
                    "MelvorBase:DistNoShop".into(),
                    "MelvorBase:DistLocked".into(),
                ], // second location hits L2147!
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c.thieving_recipes.insert(
        "MelvorBase:TRec".into(),
        ThievingRecipe {
            id: "MelvorBase:TRec".into(),
            display_name: "TRec".into(),
            icon: String::new(),
            category: "MelvorBase:TLoc1".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "MelvorBase:ThievLoot".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec!["MelvorBase:MissingHeist".into()], // L2219
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // 7) Farming target so root.loadout_used is None -> L1739-1745!
    c.farming_categories
        .insert("fc".into(), simple_farming_category("fc"));
    c.farming_plots.insert(
        "fp".into(),
        FarmingPlot {
            id: "fp".into(),
            display_name: "FP".into(),
            category: "fc".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "MelvorBase:FarmR".into(),
        simple_farming_recipe(
            "MelvorBase:FarmR",
            "fc",
            "MelvorBase:Seed",
            "MelvorBase:Crop",
            60_000.0,
            10.0,
        ),
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 10);
    profile.set_shop_purchase("MelvorBase:BaseShop", 1);
    profile.owned_pool.set_currency(GP, 500);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:ExpMat", 10);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Seed", 5_000);
    profile.farming.unlocked_plots.insert("fp".into());
    profile
        .astrology_constellations
        .entry("MelvorBase:Astro1".into())
        .or_default()
        .unlocked_minor_nodes
        .insert("m_owned".into());

    let runner = SimRunner::new(catalog, profile.clone());

    // A) Woodcutting ROI with include_unaffordable=false -> L1818-1822, 1830, 1886, 1994, 1997, 2014, 2038, 2534, 2656-2659, 2705, 5727-5730!
    let wc_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile.clone(),
                target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                    recipe_id: "MelvorBase:Tree".into(),
                }),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                include_unaffordable: false,
                use_bank_stock: true,
                max_results: 20,
                seed: 1,
            },
            &SimJobToken::new(),
        )
        .unwrap();
    let axe_min = wc_roi
        .entries
        .iter()
        .find(|e| e.upgrade_id == "equip:MelvorBase:AxeMin")
        .expect("AxeMin craftable upgrade present");
    assert!(
        axe_min.cost_label.contains("5m") && axe_min.cost_label.contains("GP mats"),
        "expected 5m and GP mats in AxeMin cost_label, got: {}",
        axe_min.cost_label
    );
    let axe_hr = wc_roi
        .entries
        .iter()
        .find(|e| e.upgrade_id == "equip:MelvorBase:AxeHr")
        .expect("AxeHr craftable upgrade present");
    assert!(
        axe_hr.cost_label.contains("2.0h"),
        "expected 2.0h in AxeHr cost_label, got: {}",
        axe_hr.cost_label
    );
    let astro_zero = wc_roi
        .entries
        .iter()
        .find(|e| e.upgrade_id == "m_zero")
        .expect("m_zero astrology node present");
    assert_eq!(astro_zero.cost_label, "Astro One Minor Node");
    assert!(
        !wc_roi
            .entries
            .iter()
            .any(|e| e.upgrade_id == "equip:MelvorBase:ShopAxe")
    );
    assert!(!wc_roi.entries.iter().any(|e| e.upgrade_id == "m_costly"));
    let i1 = wc_roi
        .entries
        .iter()
        .position(|e| e.upgrade_id == "MelvorBase:TieUp1")
        .unwrap();
    let i2 = wc_roi
        .entries
        .iter()
        .position(|e| e.upgrade_id == "MelvorBase:TieUp2")
        .unwrap();
    assert!(
        i2 < i1,
        "TieUp2 (higher GP/hr on tied XP/hr) must sort before TieUp1"
    );

    // B) Woodcutting with include_unaffordable=true -> hits L2255 (b_none), L2295 (pet_none)
    let wc_all = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile.clone(),
                target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                    recipe_id: "MelvorBase:Tree".into(),
                }),
                objective: ObjectiveMetric::TrueNetGpPerHr,
                include_unaffordable: true,
                use_bank_stock: true,
                max_results: 20,
                seed: 1,
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert!(
        wc_all
            .entries
            .iter()
            .any(|e| e.kind == UpgradeKind::EquipmentUpgrade)
    );

    // C) Agility ROI -> hits L2064 (missing obstacle)
    let ag_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile.clone(),
                target: ChainTarget::SkillAction(SkillActionTarget::Agility {
                    course_id: "MelvorBase:AgC".into(),
                    path_id: "MelvorBase:AgC_path".into(),
                }),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                include_unaffordable: true,
                use_bank_stock: true,
                max_results: 10,
                seed: 1,
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert_eq!(ag_roi.target_label, "MelvorBase:AgC");

    // D) Thieving ROI -> hits L2147, 2154, 2177, 2219
    let th_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile.clone(),
                target: ChainTarget::SkillAction(SkillActionTarget::Thieving {
                    recipe_id: "MelvorBase:TRec".into(),
                }),
                objective: ObjectiveMetric::TrueNetGpPerHr,
                include_unaffordable: true,
                use_bank_stock: true,
                max_results: 10,
                seed: 1,
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert_eq!(th_roi.target_label, "TRec");

    // E) Farming ROI (Passive -> root.loadout_used is None -> L1739, 1743-1745) & ShopToken (root_skill is None -> L2334)
    let fa_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile.clone(),
                target: ChainTarget::Passive(PassiveTarget::Farming {
                    recipe_id: "MelvorBase:FarmR".into(),
                }),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                include_unaffordable: false,
                use_bank_stock: true,
                max_results: 10,
                seed: 1,
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert!(
        fa_roi.baseline_xp_per_hr > 0.0 || fa_roi.target_label == "MelvorBase:FarmR",
        "unexpected fa_roi: {:?}",
        fa_roi
    );
    assert!(
        fa_roi.baseline_xp_per_hr > 0.0,
        "fa_roi had 0 baseline_xp_per_hr: {:?}",
        fa_roi
    );

    let tok_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile,
                target: ChainTarget::Item {
                    item_id: "MelvorBase:ShopToken".into(),
                },
                objective: ObjectiveMetric::TrueNetGpPerHr,
                include_unaffordable: false,
                use_bank_stock: true,
                max_results: 10,
                seed: 1,
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert!(tok_roi.candidates_evaluated > 0);
    assert_eq!(tok_roi.target_label, "MelvorBase:ShopToken");
}

/// Covers `run_combat_lab` & `is_worse_encounter` edge branches in `runner.rs`:
/// - `L2781` (`duration_hours: f64::NAN` falls back to `default_combat_lab_hours()`)
/// - `L3051` (SlayerMaster `food_exhaustion_deaths > 0`)
/// - `L3094-3095, 3102` (SlayerMaster `resolved_ammo` fallback & `consumables_consumed` potion)
/// - `L3344-3345, 3352` (Enemy `resolved_ammo` fallback & `consumables_consumed` potion)
/// - `L5596, 5604` (`is_worse_encounter` without Auto-Eat & stronger wave 1 before weaker wave 2)
#[test]
fn runner_combat_lab_edge_branches() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    c.shop_purchases.insert(
        "MelvorBase:AE".into(),
        auto_eat_shop("MelvorBase:AE", 0.4, 0.8, 1.0),
    );
    c.items.insert(
        "MelvorBase:TinyFood".into(),
        food_item("MelvorBase:TinyFood", 5, 10),
    );
    // Bow + Arrow + 100% ammo preservation potion (so ammo_consumed_by_item is empty while resolved_ammo is Some, AND potion populates consumables_consumed!).
    let mut bow_stats = BTreeMap::new();
    bow_stats.insert("MelvorBase:RangedStrengthBonus".into(), 15.0);
    bow_stats.insert("MelvorBase:AttackInterval".into(), 2000.0);
    c.items.insert(
        "MelvorBase:Bow".into(),
        weapon_item(
            "MelvorBase:Bow",
            20,
            "MelvorBase:Bow",
            vec!["MelvorBase:Weapon"],
            bow_stats,
            Some("MelvorBase:Arrow"),
            None,
        ),
    );
    let mut arrow = equip_item(
        "MelvorBase:Arrow",
        10,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrow"),
    );
    arrow
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .equipment_type = "MelvorBase:Ammo".into();
    c.items.insert(arrow.id.clone(), arrow);
    c.items.insert(
        "MelvorBase:PresPot".into(),
        item(
            "MelvorBase:PresPot",
            50,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![comp_mod(
                        "MelvorBase:Character",
                        "AmmoPreservation",
                        1.0,
                    )])),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:PlayerAttack".into(),
                        data: Default::default(),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    // Wave 1 stronger (str 15), Wave 2 weaker (str 1) -> hits L5596 & L5604 without Auto-Eat!
    c.enemies.insert(
        "MelvorBase:StrongW1".into(),
        enemy("MelvorBase:StrongW1", 20, 30, 15, 10.0, 1200.0),
    );
    c.enemies.insert(
        "MelvorBase:WeakW2".into(),
        enemy("MelvorBase:WeakW2", 20, 1, 1, 0.0, 4000.0),
    );
    // Chip-damage enemy for SlayerMaster food-exhaustion death (hits below AE threshold, kills after 1 TinyFood runs out!).
    c.enemies.insert(
        "MelvorBase:ChipMob".into(),
        enemy("MelvorBase:ChipMob", 80, 99, 15, 10.0, 600.0),
    );
    c.combat_areas.insert(
        "MelvorBase:SlayArea".into(),
        combat_area("MelvorBase:SlayArea", vec!["MelvorBase:ChipMob"], 0),
    );
    c.slayer_masters.insert(
        "MelvorBase:SM".into(),
        slayer_master("MelvorBase:SM", vec!["MelvorBase:SlayArea"], vec![]),
    );
    c.dungeons.insert(
        "MelvorBase:TwoWaveD".into(),
        dungeon(
            "MelvorBase:TwoWaveD",
            vec!["MelvorBase:StrongW1", "MelvorBase:WeakW2"],
            0,
            DropPool::default(),
        ),
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 25);
    profile.set_shop_purchase("MelvorBase:AE", 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Arrow", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:PresPot", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:TinyFood", 1);
    let mut bow_lo = SkillLoadout::default();
    bow_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:Bow".into());
    bow_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "MelvorBase:Arrow".into());
    bow_lo.attack_stance = Some("MelvorBase:Accurate".into());
    bow_lo.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:Arrow",
        DepletionMode::Deplete,
    ));
    bow_lo.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:PresPot",
        DepletionMode::Deplete,
    ));
    bow_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TinyFood",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), bow_lo.clone());

    let runner = SimRunner::new(catalog, profile.clone());

    // 1) NaN duration_hours -> L2781 + SlayerMaster food exhaustion death (L3051), resolved_ammo (L3094-3095), potion (L3102)!
    let rep_sm = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: profile.clone(),
                target: CombatTarget::SlayerMaster("MelvorBase:SM".into()),
                loadout_override: None,
                duration_hours: f64::NAN,
                trials: 4,
                progression_mode: ProgressionMode::FrozenSnapshot,
                fighting_slayer_task: false,
                slayer_master_id: None,
                seed: 1,
                time_weather: None,
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert_eq!(rep_sm.window.duration_hours, 1.0);
    assert!(rep_sm.food_exhaustion_death_rate > 0.0);
    assert!(rep_sm.consumable_gp_cost_per_hr > 0.0);

    // 2) Enemy with Bow + PresPot -> L3344-3345 & L3352!
    let rep_en = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: profile.clone(),
                target: CombatTarget::EnemyInArea {
                    enemy_id: "MelvorBase:WeakW2".into(),
                    area_id: "MelvorBase:SlayArea".into(),
                },
                loadout_override: Some(bow_lo),
                duration_hours: 0.5,
                trials: 4,
                progression_mode: ProgressionMode::FrozenSnapshot,
                fighting_slayer_task: false,
                slayer_master_id: None,
                seed: 1,
                time_weather: None,
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert!(rep_en.consumable_gp_cost_per_hr > 0.0);

    // 3) 2-wave Dungeon with NO Auto-Eat / NO food -> L5596 & L5604!
    let mut prof_no_ae = profile;
    prof_no_ae.shop_purchases.clear();
    let mut bare_lo = SkillLoadout::default();
    bare_lo.food = None;
    let rep_d = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: prof_no_ae,
                target: CombatTarget::Dungeon("MelvorBase:TwoWaveD".into()),
                loadout_override: Some(bare_lo),
                duration_hours: 0.25,
                trials: 2,
                progression_mode: ProgressionMode::FrozenSnapshot,
                fighting_slayer_task: false,
                slayer_master_id: None,
                seed: 1,
                time_weather: None,
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert_eq!(
        rep_d
            .encounter_summary
            .as_ref()
            .map(|s| s.target_id.as_str()),
        Some("MelvorBase:StrongW1"),
        "StrongW1 (smaller margin) must remain worst encounter over WeakW2"
    );
}

/// Covers remaining ranking, shortfall, badge, safety-guard, and analytical-preset branches in `runner.rs`:
/// - `L1648-1649, 1658` (`precompute_owned_skill_loadouts` `MaxNetGpPerHr`, `FastestActionSpeed`, tiny-delta reject)
/// - `L3686, 3748, 3846` (Distillery excluded, combat area missing enemy, Mining `bar_item` craft-up)
/// - `L4103, 4124, 4210, 4355` (Combat Best Owned death-prob delta; Fishing `merge_badge`; Smithing alt mode `category: None`; Hunting trap ID tie-break)
/// - `L4445-4461` (Combat Best Owned safety guard reverting risky glass-cannon `MaxNetGpPerHr` swap)
/// - `L4754` (`schedule_aware: true, use_bank_stock: false` clearing non-root currency stock)
/// - `L5174-5175, 5181, 5185` (Combat screen: `resolved_ammo`, potion `consumables_consumed`, non-oneshot death)
/// - `L5322, 5330, 5335` (`ranking_shortfall`: locked child, short non-bank child, lethal root with 0 deaths)
/// - `L5767, 5818` (`source_kind_activity_identity`: Astrology gathering child, GrainMill passive child)
/// - `L6158, 6197` (`analytical_enemy_preset_score` missing enemy in Dungeon; `analytical_dungeon_preset_score` 0-DPS Immune Dungeon)
#[test]
fn runner_rankings_craft_ups_badges_safety_guard_and_shortfalls() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    for (sid, name) in [
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Smithing", "Smithing"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Crafting", "Crafting"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    for (id, sell) in [
        ("MelvorBase:Ore", 5),
        ("MelvorBase:Bar", 20),
        ("MelvorBase:Plate", 100),
        ("MelvorBase:Fish1", 50),
        ("MelvorBase:Hide", 10),
        ("MelvorBase:SeedD", 1),
        ("MelvorBase:CropD", 5),
        ("MelvorBase:Wheat", 1),
        ("MelvorBase:Flour", 5),
        ("MelvorBase:Bread", 50),
        ("MelvorBase:StarDust", 5),
        ("MelvorBase:StarGem", 50),
        ("MelvorBase:LockedOre", 5),
        ("MelvorBase:LockedOut", 50),
        ("MelvorBase:ZeroIng", 5),
        ("MelvorBase:ZeroOut", 50),
        ("MelvorBase:ShopIng", 5),
        ("MelvorBase:ShopOut", 50),
        ("MelvorBase:MobLoot", 500),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    c.shop_purchases.insert(
        "MelvorBase:AE".into(),
        auto_eat_shop("MelvorBase:AE", 0.4, 0.8, 1.0),
    );
    c.items.insert(
        "MelvorBase:Cake".into(),
        food_item("MelvorBase:Cake", 1, 100),
    );

    // Mining with bar_item (L3846) + Smithing recipe with category: None & SacrificialAnvilRewardMode (L4210)!
    let mut mine = simple_mining_recipe("MelvorBase:MineIron", "MelvorBase:Ore", 2000.0, 10.0);
    mine.bar_item = Some("MelvorBase:Bar".into());
    c.mining_recipes.insert(mine.id.clone(), mine);
    c.artisan_recipes.insert(
        "MelvorBase:SmithPlate".into(),
        simple_artisan_recipe(
            "MelvorBase:SmithPlate",
            "MelvorBase:Smithing",
            2000.0,
            20.0,
            vec![("MelvorBase:Bar", 1)],
            ("MelvorBase:Plate", 1),
        ),
    );
    c.sacrificial_anvil_reward_modes.insert(
        "MelvorBase:AnvilMode".into(),
        SacrificialAnvilRewardMode {
            id: "MelvorBase:AnvilMode".into(),
            display_name: "Anvil Mode".into(),
            unlock_requirements: vec![],
            bonus_xp_weight: 1.0,
            bonus_xp_multiplier: 1.5,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 0.0,
            collectables: vec![],
            allowed_categories: vec![], // category: None -> allowed.is_empty() (L4210)!
            disallowed_categories: vec![],
        },
    );

    // Fishing + toolbelt rod for L1648, L1649, L4124 (merge_badge Priority + Best Owned) + tiny rod for L1658!
    c.toolbelt_slots.insert(
        "MelvorBase:RodSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:RodSlot".into(),
            display_name: "Rod".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            fits_type: "MelvorBase:Rod".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "MelvorBase:GoodRod".into(),
        item(
            "MelvorBase:GoodRod",
            10,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Rod".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![
                        comp_mod("MelvorBase:FishingAction", "PercentMinInterval", -0.40),
                        comp_mod("MelvorBase:FishingAction", "PercentMaxInterval", -0.40),
                    ])),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "MelvorBase:TinyRod".into(),
        item(
            "MelvorBase:TinyRod",
            10,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Rod".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![
                        comp_mod("MelvorBase:FishingAction", "PercentMinInterval", -0.0001),
                        comp_mod("MelvorBase:FishingAction", "PercentMaxInterval", -0.0001),
                    ])),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.fishing_locations.insert(
        "MelvorBase:Lake".into(),
        FishingLocation {
            id: "MelvorBase:Lake".into(),
            display_name: "Lake".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![],
        },
    );
    c.items.insert(
        "MelvorBase:Fish2".into(),
        item("MelvorBase:Fish2", 500, Default::default()),
    );
    c.fishing_recipes.insert(
        "MelvorBase:Spot1".into(),
        FishingRecipe {
            id: "MelvorBase:Spot1".into(),
            display_name: "Spot 1".into(),
            icon: String::new(),
            location: "MelvorBase:Lake".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 2000.0,
            base_max_interval: 2000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![
                WeightedItemDrop {
                    item_id: "MelvorBase:Fish1".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
                WeightedItemDrop {
                    item_id: "MelvorBase:Fish2".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
            ],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Hunting: 2 identical-qty, identical-sell-price traps for L4355 tie-break by id!
    for tid in ["MelvorBase:TrapA", "MelvorBase:TrapB"] {
        c.items.insert(
            tid.into(),
            item(
                tid,
                5,
                ItemCapabilities {
                    hunting_trap: Some(HuntingTrapCapability {
                        trap_type: "MelvorBase:SnareT".into(),
                        trap_bonuses: vec![],
                        fail_bonuses: vec![],
                    }),
                    ..Default::default()
                },
            ),
        );
    }
    c.hunting_animals.insert(
        "MelvorBase:Hare".into(),
        simple_hunting_animal(
            "MelvorBase:Hare",
            Some("MelvorBase:SnareT"),
            false,
            2000.0,
            1.0,
            1.0,
            "MelvorBase:Hide",
        ),
    );

    // Distillery Farming recipe excluded from ranking -> L3686!
    c.farming_categories.insert(
        DISABLED_DISTILLERY_CATEGORY.into(),
        simple_farming_category(DISABLED_DISTILLERY_CATEGORY),
    );
    c.farming_recipes.insert(
        "MelvorBase:DistillR".into(),
        simple_farming_recipe(
            "MelvorBase:DistillR",
            DISABLED_DISTILLERY_CATEGORY,
            "MelvorBase:SeedD",
            "MelvorBase:CropD",
            60_000.0,
            10.0,
        ),
    );

    // GrainMill passive child (L5818) & Astrology gathering child (L5767) & Shop GP child (L4754)
    c.farming_categories
        .insert("fc".into(), simple_farming_category("fc"));
    c.farming_plots.insert(
        "fp".into(),
        FarmingPlot {
            id: "fp".into(),
            display_name: "FP".into(),
            category: "fc".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "MelvorBase:GrowWheat".into(),
        simple_farming_recipe(
            "MelvorBase:GrowWheat",
            "fc",
            "MelvorBase:SeedD",
            "MelvorBase:Wheat",
            30_000.0,
            5.0,
        ),
    );
    c.shop_purchases.insert(
        "MelvorBase:BuySeedD".into(),
        shop_pack("MelvorBase:BuySeedD", 1, vec![("MelvorBase:SeedD", 1)], 0),
    );
    c.grain_mills.insert(
        "MelvorBase:Mill1".into(),
        GrainMill {
            id: "MelvorBase:Mill1".into(),
            display_name: "Mill 1".into(),
            icon: String::new(),
            storage_items: vec!["MelvorBase:Wheat".into()],
            requirements: vec![],
        },
    );
    c.grain_mill_recipes.insert(
        "MelvorBase:MillFlour".into(),
        GrainMillRecipe {
            id: "MelvorBase:MillFlour".into(),
            display_name: "Mill Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 5.0,
            product: ItemQty {
                item_id: "MelvorBase:Flour".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Wheat".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "MelvorBase:BakeBread".into(),
        simple_artisan_recipe(
            "MelvorBase:BakeBread",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![("MelvorBase:Flour", 1)],
            ("MelvorBase:Bread", 1),
        ),
    );
    c.astrology_item_events.insert(
        "MelvorBase:DustEv".into(),
        AstrologyItemEvent {
            id: "MelvorBase:DustEv".into(),
            display_name: "Dust Ev".into(),
            icon: String::new(),
            event_type: "item".into(),
            chance: 1.0,
            item_id: "MelvorBase:StarDust".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "MelvorBase:DustConst".into(),
        AstrologyConstellation {
            id: "MelvorBase:DustConst".into(),
            display_name: "Dust Const".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes_per_major_node: 1,
            minor_nodes: vec![],
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec!["MelvorBase:DustEv".into()],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftStarGem".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftStarGem",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![("MelvorBase:StarDust", 1)],
            ("MelvorBase:StarGem", 1),
        ),
    );
    c.shop_purchases.insert(
        "MelvorBase:BuyShopIng".into(),
        shop_pack(
            "MelvorBase:BuyShopIng",
            5,
            vec![("MelvorBase:ShopIng", 1)],
            0,
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftShopOut".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftShopOut",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![("MelvorBase:ShopIng", 1)],
            ("MelvorBase:ShopOut", 1),
        ),
    );

    // Shortfalls:
    // - L5322: Locked child ("is locked.") via explicit node_override to a locked QuestReward
    c.quests.insert(
        "MelvorBase:LockedQ".into(),
        Quest {
            id: "MelvorBase:LockedQ".into(),
            display_name: "Locked Quest".into(),
            description: None,
            category: None,
            step_count: 0,
            ignore_completion: false,
            requirements: vec![req_level("MelvorBase:Mining", 99)],
            display_requirements: vec![],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            steps: vec![],
            rewards: QuestRewards {
                items: vec![ItemQty {
                    item_id: "MelvorBase:LockedOre".into(),
                    quantity: 5,
                }],
                currencies: vec![],
                custom_rewards: None,
            },
        },
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftLocked".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftLocked",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![("MelvorBase:LockedOre", 1)],
            ("MelvorBase:LockedOut", 1),
        ),
    );
    // - L5330: Non-bank unlocked child that produces 0 ("did not supply enough")
    c.hunting_animals.insert(
        "MelvorBase:ZeroHunt".into(),
        simple_hunting_animal(
            "MelvorBase:ZeroHunt",
            None,
            true,
            2000.0,
            0.0,
            0.0,
            "MelvorBase:ZeroIng",
        ),
    );
    c.artisan_recipes.insert(
        "MelvorBase:CraftZero".into(),
        simple_artisan_recipe(
            "MelvorBase:CraftZero",
            "MelvorBase:Crafting",
            2000.0,
            10.0,
            vec![("MelvorBase:ZeroIng", 1)],
            ("MelvorBase:ZeroOut", 1),
        ),
    );

    // Combat enemies & dungeons:
    // - Missing enemy in CombatArea (L3748) and Dungeon (L6158)
    // - Immune Dungeon (0 DPS -> L6197)
    // - Non-oneshot killer (no food -> dies in screen_combat_candidate -> L5185)
    // - Glass-cannon enemy + safe armour vs greedy GP helm for L4445-4461 safety guard & L4103!
    c.combat_passives.insert(
        "MelvorBase:FullImm".into(),
        CombatPassive {
            id: "MelvorBase:FullImm".into(),
            display_name: "Imm".into(),
            modifiers: mod_bundle(vec![{
                let mut m = comp_mod("MelvorBase:Target", "ImmunityFrom", 1.0);
                m.local_context = Some(json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Enemy" }
                }));
                m
            }]),
        },
    );
    let mut e_imm = enemy("MelvorBase:ImmBoss", 50, 1, 1, 0.0, 4000.0);
    e_imm.passives.push("MelvorBase:FullImm".into());
    c.enemies.insert(e_imm.id.clone(), e_imm);
    let mut e_chip = enemy("MelvorBase:ChipKiller", 60, 80, 12, 5.0, 600.0);
    e_chip
        .drops
        .fixed_items
        .push(fixed_drop("MelvorBase:MobLoot", 1));
    c.enemies.insert(e_chip.id.clone(), e_chip);
    let mut e_guard = enemy("MelvorBase:GuardCheckMob", 15, 30, 35, 35.0, 3000.0);
    e_guard
        .drops
        .fixed_items
        .push(fixed_drop("MelvorBase:MobLoot", 1));
    c.enemies.insert(e_guard.id.clone(), e_guard);
    c.combat_areas.insert(
        "MelvorBase:MixArea".into(),
        combat_area(
            "MelvorBase:MixArea",
            vec![
                "MelvorBase:NoSuchEnemy",
                "MelvorBase:ChipKiller",
                "MelvorBase:GuardCheckMob",
            ],
            0,
        ),
    );
    c.dungeons.insert(
        "MelvorBase:GhostD".into(),
        dungeon(
            "MelvorBase:GhostD",
            vec!["MelvorBase:MissingMob"],
            0,
            DropPool::default(),
        ),
    );
    c.dungeons.insert(
        "MelvorBase:ImmD".into(),
        dungeon(
            "MelvorBase:ImmD",
            vec!["MelvorBase:ImmBoss"],
            0,
            DropPool::default(),
        ),
    );

    // Bow + Arrow + PresPot for screen_combat_candidate L5174-5175 & L5181!
    let mut bow_stats = BTreeMap::new();
    bow_stats.insert("MelvorBase:RangedStrengthBonus".into(), 20.0);
    bow_stats.insert("MelvorBase:AttackInterval".into(), 2000.0);
    c.items.insert(
        "MelvorBase:Bow".into(),
        weapon_item(
            "MelvorBase:Bow",
            20,
            "MelvorBase:Bow",
            vec!["MelvorBase:Weapon"],
            bow_stats,
            Some("MelvorBase:Arrow"),
            None,
        ),
    );
    let mut arrow = equip_item(
        "MelvorBase:Arrow",
        5,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrow"),
    );
    arrow
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .equipment_type = "MelvorBase:Ammo".into();
    c.items.insert(arrow.id.clone(), arrow);
    c.items.insert(
        "MelvorBase:PresPot".into(),
        item(
            "MelvorBase:PresPot",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    requirements: vec![],
                    bonuses: Some(mod_bundle(vec![comp_mod(
                        "MelvorBase:Character",
                        "AmmoPreservation",
                        1.0,
                    )])),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:PlayerAttack".into(),
                        data: Default::default(),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    // SafeHelm (gives +300 FlatMaxHitpoints + Armour so Tanky preset & Best Owned pick it vs GuardCheckMob)
    // vs GreedyHelm (+100% ItemDoublingChance, 0 HP -> lethal!).
    let mut safe_helm_stats = BTreeMap::new();
    safe_helm_stats.insert("MelvorBase:Armour".into(), 50.0);
    c.items.insert(
        "MelvorBase:SafeHelm".into(),
        armor_item(
            "MelvorBase:SafeHelm",
            10,
            "MelvorBase:Head",
            safe_helm_stats,
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:Character",
                "FlatMaxHitpoints",
                300.0,
            )])),
        ),
    );
    c.items.insert(
        "MelvorBase:GreedyHelm".into(),
        armor_item(
            "MelvorBase:GreedyHelm",
            10,
            "MelvorBase:Head",
            BTreeMap::new(),
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:CombatLoot",
                "ItemDoublingChance",
                1.0,
            )])),
        ),
    );

    let catalog = Arc::new(finalize(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 20);
    profile.set_shop_purchase("MelvorBase:AE", 1);
    profile.owned_pool.set_currency(GP, 50_000);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:TrapA", 10);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:TrapB", 10);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Arrow", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:PresPot", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Cake", 500);
    profile.owned_pool.mark_owned("MelvorBase:GoodRod");
    profile.farming.unlocked_plots.insert("fp".into());

    let runner = SimRunner::new(catalog.clone(), profile.clone());
    let opts = RankingSimOptions {
        trials: 4,
        steady_state_hours: 1.0,
        dynamic_leveling: false,
        ..Default::default()
    };

    // 1) Mining with include_craft_ups=true, TrueNetGpPerHr -> bar_item craft-up (L3846) + Smithing alt mode (L4210)!
    let min_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Mining"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                include_craft_ups: true,
                ..opts
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    assert!(
        min_rows
            .iter()
            .any(|r| r.target_id == "MelvorBase:SmithPlate"),
        "Mining bar_item should pull SmithPlate as downstream craft-up"
    );

    // 2) Fishing with optimize_owned_gear=true under TrueNetGpPerHr (L1648, L4124) & FastestTime (L1649),
    //    and TinyRod under MaxXpPerHr (L1658)!
    for obj in [
        ObjectiveMetric::TrueNetGpPerHr,
        ObjectiveMetric::FastestTime,
    ] {
        let f_rows = runner
            .rank_skill_methods_with_config(
                &profile,
                Some("MelvorBase:Fishing"),
                obj,
                RankingSimOptions {
                    optimize_owned_gear: true,
                    ..opts
                },
                &SimJobToken::new(),
                |_| {},
            )
            .unwrap();
        let spot = f_rows
            .iter()
            .find(|r| r.target_id == "MelvorBase:Spot1")
            .unwrap();
        if obj == ObjectiveMetric::TrueNetGpPerHr {
            assert!(
                spot.auto_selected_badge
                    .as_deref()
                    .is_some_and(|b| b.contains("Priority:") && b.contains("Best Owned")),
                "expected merged Priority + Best Owned badge, got {:?}",
                spot.auto_selected_badge
            );
        } else {
            assert!(
                spot.auto_selected_badge
                    .as_deref()
                    .is_some_and(|b| b.contains("Best Owned")),
                "expected Best Owned badge under FastestTime, got {:?}",
                spot.auto_selected_badge
            );
        }
    }
    let mut prof_tiny = profile.clone();
    prof_tiny
        .owned_pool
        .owned_items
        .remove("MelvorBase:GoodRod");
    prof_tiny.owned_pool.mark_owned("MelvorBase:TinyRod");
    let f_tiny = runner
        .rank_skill_methods_with_config(
            &prof_tiny,
            Some("MelvorBase:Fishing"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                optimize_owned_gear: true,
                ..opts
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    assert_eq!(f_tiny.len(), 1);

    // 3) Hunting trap tie-break (L4355) & Farming Distillery exclusion (L3686)
    let h_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Hunting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                ..opts
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    assert!(h_rows.iter().any(|r| r.target_id == "MelvorBase:Hare"));
    let fa_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Farming"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts,
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    assert!(!fa_rows.iter().any(|r| r.target_id == "MelvorBase:DistillR"));

    // 4) Crafting: Astrology child (L5767), GrainMill child (L5818), schedule currency zeroing (L4754),
    //    and shortfalls L5322 (locked child) & L5330 (short non-bank child)!
    let mut prof_craft = profile.clone();
    prof_craft.preferred_sources.insert(
        "MelvorBase:LockedOre".into(),
        "quest:MelvorBase:LockedQ".into(),
    );
    let cr_rows = runner
        .rank_skill_methods_with_config(
            &prof_craft,
            Some("MelvorBase:Crafting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                schedule_aware: true,
                use_bank_stock: false,
                ..opts
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    let bread = cr_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:BakeBread")
        .unwrap();
    assert!(
        bread
            .chain_steps
            .iter()
            .any(|s| s.target_id == "MelvorBase:MillFlour")
    );
    let gem = cr_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:CraftStarGem")
        .unwrap();
    assert!(
        gem.chain_steps
            .iter()
            .any(|s| s.target_id == "MelvorBase:DustEv")
    );
    let zero_r = cr_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:CraftZero")
        .unwrap();
    assert!(
        zero_r
            .blocked_reason
            .as_deref()
            .is_some_and(|s| s.contains("did not supply enough")),
        "expected 'did not supply enough', got {:?}",
        zero_r.blocked_reason
    );
    // Explicitly test L5322 via ChainRequest with node_override pointing to locked MineLocked!
    let mut req_locked = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Crafting".into(),
            recipe_id: "MelvorBase:CraftLocked".into(),
            alternative_reward_mode_id: None,
        }),
    );
    req_locked.mode = CalcMode::SteadyState;
    req_locked.stage1_trials = 2;
    req_locked.stage2_trials = 2;
    req_locked.node_overrides.insert(
        "MelvorBase:LockedOre".into(),
        ChainNodeOverride {
            source_id: Some("quest:MelvorBase:LockedQ".into()),
            ..Default::default()
        },
    );
    let rep_locked = runner
        .run_chain_two_stage(&req_locked, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        rep_locked
            .blocked_reason
            .as_deref()
            .is_some_and(|s| s.contains("is locked.")),
        "expected locked child shortfall, got {:?}",
        rep_locked.blocked_reason
    );

    // 5) Combat screen & deep refinement:
    //    - Bow + PresPot + NO food -> L5174-5175 (resolved_ammo), L5181 (consumables_consumed), L5185 (deaths), L3748, L6158, L6197!
    let mut prof_c1 = profile.clone();
    let mut bow_lo = SkillLoadout::default();
    bow_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:Bow".into());
    bow_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "MelvorBase:Arrow".into());
    bow_lo.attack_stance = Some("MelvorBase:Accurate".into());
    bow_lo.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:Arrow",
        DepletionMode::Deplete,
    ));
    bow_lo.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:PresPot",
        DepletionMode::Deplete,
    ));
    prof_c1
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), bow_lo);
    let c_rows1 = runner
        .rank_skill_methods_with_config(
            &prof_c1,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts,
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    assert!(
        c_rows1
            .iter()
            .any(|r| r.target_id == "MelvorBase:GhostD" && r.lethal_oneshot_warning)
    );
    assert!(c_rows1.iter().any(|r| r.target_id == "MelvorBase:ImmD"));

    //    - Combat Best Owned safety guard (L4445-4461):
    //      Build a dedicated ChipGuardMob that hits rapidly for non-lethal chip damage (~15 vs 300 HP, AE=120).
    //      Baseline wears SafeArmourHelm (Armour=500, DR=0.90) + 3 finite Cakes (Deplete) -> takes tiny damage, survives 1h!
    //      Player also owns GreedyGpHelm (+100% ItemDoublingChance, 0 Armour/DR): analytically non-lethal with 2x GP/hr,
    //      so auto_equip_best_owned(MaxNetGpPerHr) recommends GreedyGpHelm!
    //      Then full Monte Carlo in evaluate_ranking_candidate runs out of 3 Cakes -> death_probability > 0.001,
    //      triggering runner.rs:4445-4461 to re-evaluate baseline and revert to SafeArmourHelm (auto_selected_badge == None)!
    let mut c_sg = GameCatalog::default();
    add_combat_foundation(&mut c_sg);
    set_typed_combat_slots(&mut c_sg);
    c_sg.shop_purchases.insert(
        "MelvorBase:AE".into(),
        auto_eat_shop("MelvorBase:AE", 0.4, 0.8, 1.0),
    );
    c_sg.items.insert(
        "MelvorBase:Cake".into(),
        food_item("MelvorBase:Cake", 1, 50),
    );
    c_sg.items.insert(
        "MelvorBase:ValLoot".into(),
        item("MelvorBase:ValLoot", 1_000, Default::default()),
    );
    let mut sw_stats = BTreeMap::new();
    sw_stats.insert("MelvorBase:StabAttackBonus".into(), 50.0);
    sw_stats.insert("MelvorBase:MeleeStrengthBonus".into(), 10.0);
    sw_stats.insert("MelvorBase:AttackInterval".into(), 2000.0);
    c_sg.items.insert(
        "MelvorBase:FastBlade".into(),
        weapon_item(
            "MelvorBase:FastBlade",
            10,
            "MelvorBase:Melee",
            vec!["MelvorBase:Weapon"],
            sw_stats,
            None,
            None,
        ),
    );
    let mut safe_arm = BTreeMap::new();
    safe_arm.insert("MelvorBase:Armour".into(), 2000.0);
    safe_arm.insert("MelvorBase:DamageReduction".into(), 0.90);
    c_sg.items.insert(
        "MelvorBase:SafeArmourHelm".into(),
        armor_item(
            "MelvorBase:SafeArmourHelm",
            10,
            "MelvorBase:Head",
            safe_arm,
            None,
        ),
    );
    let mut greedy_stats = BTreeMap::new();
    greedy_stats.insert("MelvorBase:MeleeStrengthBonus".into(), 80.0);
    c_sg.items.insert(
        "MelvorBase:GreedyGpHelm".into(),
        armor_item(
            "MelvorBase:GreedyGpHelm",
            10,
            "MelvorBase:Head",
            greedy_stats,
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:CombatLoot",
                "ItemDoublingChance",
                1.0,
            )])),
        ),
    );
    let mut chip_mob = enemy("MelvorBase:ChipGuardMob", 200, 80, 1, 0.0, 2000.0);
    chip_mob
        .drops
        .fixed_items
        .push(fixed_drop("MelvorBase:ValLoot", 1));
    c_sg.enemies.insert(chip_mob.id.clone(), chip_mob);
    c_sg.combat_areas.insert(
        "MelvorBase:GuardArea".into(),
        combat_area("MelvorBase:GuardArea", vec!["MelvorBase:ChipGuardMob"], 0),
    );
    let cat_sg = Arc::new(finalize(c_sg));
    let mut prof_guard = PlayerProfile::default();
    set_all_levels(&cat_sg, &mut prof_guard, 30);
    prof_guard.set_shop_purchase("MelvorBase:AE", 1);
    // 400 Cakes (~20,000 HP total healing): survives auto_equip_best_owned's 0.5h verification
    // with GreedyGpHelm (~9,000 dmg -> 0 deaths, higher GP/hr), but exhausts during 4.0h steady-state
    // ranking trials (~72,000 dmg -> death_probability == 1.0), triggering runner.rs:4445-4461 to
    // re-evaluate SafeArmourHelm (0 deaths) and revert (auto_selected_badge == None)!
    prof_guard
        .owned_pool
        .set_consumable_quantity("MelvorBase:Cake", 400);
    prof_guard
        .owned_pool
        .set_bank_quantity("MelvorBase:Cake", 400);
    prof_guard.owned_pool.mark_owned("MelvorBase:FastBlade");
    prof_guard
        .owned_pool
        .mark_owned("MelvorBase:SafeArmourHelm");
    prof_guard.owned_pool.mark_owned("MelvorBase:GreedyGpHelm");
    let mut safe_lo = SkillLoadout::default();
    safe_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:FastBlade".into());
    safe_lo
        .equipment
        .insert("MelvorBase:Head".into(), "MelvorBase:SafeArmourHelm".into());
    safe_lo.attack_stance = Some("MelvorBase:Stab".into());
    safe_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Cake",
        DepletionMode::Deplete,
    ));
    prof_guard
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), safe_lo);
    let opt_check = auto_equip_best_owned(
        &cat_sg,
        &prof_guard,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:ChipGuardMob".into(),
            area_id: "MelvorBase:GuardArea".into(),
        }),
        AutoEquipGoal::MaxNetGpPerHr,
        true,
        None,
    );
    assert_eq!(
        opt_check
            .recommended_loadout
            .equipment
            .get("MelvorBase:Head")
            .map(String::as_str),
        Some("MelvorBase:GreedyGpHelm"),
        "optimizer must recommend GreedyGpHelm before ranking safety guard reverts it (base_gp={}, rec_gp={}, base_dp={}, rec_dp={}, cands={}, diffs={:?}, warn={:?})",
        opt_check.baseline_net_gp_per_hr,
        opt_check.recommended_net_gp_per_hr,
        opt_check.baseline_death_probability,
        opt_check.recommended_death_probability,
        opt_check.candidates_evaluated,
        opt_check.slot_diffs,
        opt_check.warnings,
    );
    let run_sg = SimRunner::new(cat_sg, prof_guard.clone());
    let c_rows_guard = run_sg
        .rank_skill_methods_with_config(
            &prof_guard,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                optimize_owned_gear: true,
                use_bank_stock: true,
                steady_state_hours: 4.0,
                ..opts
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    let guard_row = c_rows_guard
        .iter()
        .find(|r| r.target_id == "MelvorBase:ChipGuardMob")
        .unwrap();
    assert!(
        !guard_row.lethal_oneshot_warning && guard_row.death_probability == 0.0,
        "safety guard must revert risky GreedyGpHelm swap to SafeArmourHelm"
    );
    assert!(
        guard_row.auto_selected_badge.is_none(),
        "reverted safety-guard row must drop Best Owned badge (runner.rs:4461), got {:?}",
        guard_row.auto_selected_badge
    );

    //    - L4103: Best Owned improves safety (delta_death_probability < -0.001):
    //      baseline wears Bow + Arrow + Cake (with AE) but NO SafeHelm vs GuardCheckMob (lethal at 100 HP),
    //      owns SafeHelm (+300 HP + Armour -> safe!). Stage 1 Safe preset passes GuardCheckMob into Stage 2,
    //      and Best Owned equips SafeHelm!
    let mut prof_safe_up = profile.clone();
    prof_safe_up.set_skill_level("MelvorBase:Hitpoints", 10);
    prof_safe_up.owned_pool.mark_owned("MelvorBase:Bow");
    prof_safe_up.owned_pool.mark_owned("MelvorBase:Arrow");
    prof_safe_up.owned_pool.mark_owned("MelvorBase:SafeHelm");
    let mut bow_no_helm = SkillLoadout::default();
    bow_no_helm
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:Bow".into());
    bow_no_helm
        .equipment
        .insert("MelvorBase:Ammo".into(), "MelvorBase:Arrow".into());
    bow_no_helm.attack_stance = Some("MelvorBase:Accurate".into());
    bow_no_helm.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:Arrow",
        DepletionMode::Infinite,
    ));
    bow_no_helm.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Cake",
        DepletionMode::Infinite,
    ));
    prof_safe_up
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), bow_no_helm);
    let c_rows_safe = runner
        .rank_skill_methods_with_config(
            &prof_safe_up,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                optimize_owned_gear: true,
                ..opts
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    let guard_safe_row = c_rows_safe
        .iter()
        .find(|r| r.target_id == "MelvorBase:GuardCheckMob")
        .unwrap();
    assert_eq!(guard_safe_row.death_probability, 0.0);
    assert!(
        guard_safe_row
            .auto_selected_badge
            .as_deref()
            .is_some_and(|b| b.contains("Best Owned")),
        "expected Best Owned badge on GuardCheckMob safety swap, got {:?}",
        guard_safe_row.auto_selected_badge
    );

    //    - L5335: lethal root with 0 deaths & 0 actions -> "Combat risk stopped the route."
    //      Immune + Lethal enemy: 0 kills, 0 deaths (slow 60s attack interval vs short 0.001h? Wait:
    //      a CombatTarget::Dungeon("MelvorBase:GhostD") or Immune+Lethal enemy with 0 kills and 0 deaths!)
    let mut c_leth = GameCatalog::default();
    add_combat_foundation(&mut c_leth);
    c_leth.combat_passives.insert(
        "MelvorBase:FullImm".into(),
        CombatPassive {
            id: "MelvorBase:FullImm".into(),
            display_name: "Imm".into(),
            modifiers: mod_bundle(vec![{
                let mut m = comp_mod("MelvorBase:Target", "ImmunityFrom", 1.0);
                m.local_context = Some(json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Enemy" }
                }));
                m
            }]),
        },
    );
    let mut e_leth_imm = enemy("MelvorBase:LethalImm", 50, 1, 99, 500.0, 9_999_999.0);
    e_leth_imm.passives.push("MelvorBase:FullImm".into());
    c_leth.enemies.insert(e_leth_imm.id.clone(), e_leth_imm);
    c_leth.combat_areas.insert(
        "MelvorBase:LethArea".into(),
        combat_area("MelvorBase:LethArea", vec!["MelvorBase:LethalImm"], 0),
    );
    let cat_leth = Arc::new(finalize(c_leth));
    let mut p_leth = PlayerProfile::default();
    set_all_levels(&cat_leth, &mut p_leth, 10);
    let run_leth = SimRunner::new(cat_leth, p_leth.clone());
    let mut req_leth = ChainRequest::new(
        p_leth,
        ChainTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:LethalImm".into(),
            area_id: "MelvorBase:LethArea".into(),
        }),
    );
    req_leth.mode = CalcMode::SteadyState;
    req_leth.steady_state_hours = 1.0;
    req_leth.stage1_trials = 2;
    req_leth.stage2_trials = 2;
    let rep_leth = run_leth
        .run_chain_two_stage(&req_leth, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(
        rep_leth.blocked_reason.as_deref(),
        Some("Combat risk stopped the route. Check style, damage reduction and food."),
        "expected lethal-root shortfall, got {:?}",
        rep_leth.blocked_reason
    );
}
