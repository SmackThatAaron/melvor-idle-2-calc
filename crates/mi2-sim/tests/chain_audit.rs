use std::sync::Arc;

use mi2_data::acquisition::{AcquisitionIndex, SourceKind};
use mi2_data::profile::{AfkSchedule, PlayerProfile};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AstralOfferingsReward, AstralOfferingsRewardMode, ChanceItemQty, CostBundle,
    CurrencyQty, GameCatalog, Item, ItemCapabilities, ItemQty, MiningRecipe, OpenableCapability,
    SacrificialAnvilRewardMode, ThievingRecipe, WeightedItemDrop,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainSimulationReport, ChainTarget, ObjectiveMetric,
};
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use mi2_sim::skills::{ProgressionMode, SkillActionTarget};

const SMITHING: &str = "MelvorBase:Smithing";
const MINING: &str = "MelvorBase:Mining";
const ORE: &str = "MelvorBase:Ore";
const FINISHED: &str = "MelvorBase:Finished";
const MISSING: &str = "MelvorBase:Missing";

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

fn item_qty(id: &str) -> ItemQty {
    ItemQty {
        item_id: id.into(),
        quantity: 1,
    }
}

fn recipe(id: &str, ingredients: &[&str], products: &[&str]) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.into(),
        skill_id: SMITHING.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 20.0,
        base_interval: 1_000.0,
        steps: 1,
        ingredients: CostBundle {
            items: ingredients.iter().map(|id| item_qty(id)).collect(),
            currencies: Vec::new(),
        },
        products: products
            .iter()
            .map(|&id| ChanceItemQty {
                item_id: id.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            })
            .collect(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        goal_categories: Vec::new(),
    }
}

fn fixture() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for id in [ORE, FINISHED, MISSING] {
        catalog.items.insert(id.into(), item(id));
    }
    let mine = MiningRecipe {
        id: "MelvorBase:MineOre".into(),
        display_name: "Ore".into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 10.0,
        base_interval: 1_000.0,
        base_product_chance: 1.0,
        product: item_qty(ORE),
        random_products_per_hit: Vec::new(),
        bar_item: None,
        stone_item: None,
        essence_item: None,
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    };
    catalog.mining_recipes.insert(mine.id.clone(), mine);
    catalog
}

fn runner(mut catalog: GameCatalog) -> SimRunner {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    SimRunner::new(Arc::new(catalog), PlayerProfile::default())
}

fn request(item_id: &str, count: u64) -> ChainRequest {
    let mut req = ChainRequest::new(
        PlayerProfile::default(),
        ChainTarget::Item {
            item_id: item_id.into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(count);
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 2;
    req.stage2_trials = 2;
    req
}

fn run(runner: &SimRunner, req: &ChainRequest) -> ChainSimulationReport {
    runner
        .run_chain_two_stage(req, &SimJobToken::new(), |_| {})
        .unwrap()
}

fn pin(req: &mut ChainRequest, item_id: &str, source_id: &str) {
    req.node_overrides.insert(
        item_id.into(),
        ChainNodeOverride {
            source_id: Some(source_id.into()),
            ..Default::default()
        },
    );
}

#[test]
fn stock_only_source_credits_actual_stock_and_honors_quantity_self_supply() {
    let runner = runner(fixture());
    let mut req = request(MISSING, 5);
    let empty = run(&runner, &req);
    assert_eq!(empty.output_quantity, 0.0);
    assert_eq!(empty.goal_completed_trials, Some(0));
    assert_eq!(empty.root.qty_from_bank, 0.0);
    assert!(empty.warnings.iter().any(|w| w.contains("stopped before")));

    req.profile.owned_pool.set_bank_quantity(MISSING, 3);
    let partial = run(&runner, &req);
    assert_eq!(partial.output_quantity, 3.0);
    assert_eq!(partial.goal_completed_trials, Some(0));
    assert_eq!(partial.root.qty_from_bank, 3.0);
    assert_eq!(partial.banked_gp, 30.0);

    req.self_supply_quantity = true;
    assert_eq!(run(&runner, &req).output_quantity, 0.0);
    req.self_supply_quantity = false;
    req.mode = CalcMode::SteadyState;
    assert_eq!(run(&runner, &req).output_quantity, 0.0);

    req.mode = CalcMode::TargetQuantity(5);
    req.self_supply_quantity = true;
    pin(&mut req, MISSING, "bank_stock");
    assert_eq!(run(&runner, &req).output_quantity, 3.0);
}

#[test]
fn unfunded_intermediate_cannot_supply_products_xp_or_side_drops() {
    const PART: &str = "MelvorBase:Part";
    const SCRAP: &str = "MelvorBase:Scrap";
    let mut catalog = fixture();
    for id in [PART, SCRAP] {
        catalog.items.insert(id.into(), item(id));
    }
    for recipe in [
        recipe("MelvorBase:MakePart", &[MISSING], &[PART, SCRAP]),
        recipe("MelvorBase:Assemble", &[PART, SCRAP, ORE], &[FINISHED]),
    ] {
        catalog.artisan_recipes.insert(recipe.id.clone(), recipe);
    }
    let runner = runner(catalog);
    let mut req = request(FINISHED, 3);
    pin(&mut req, SCRAP, "bank_stock");
    let report = run(&runner, &req);
    assert_eq!(report.output_quantity, 0.0);
    assert_eq!(report.root.actions_completed, 0.0);
    assert_eq!(report.xp_by_skill.get(SMITHING), None);
    assert_eq!(report.xp_by_skill.get(MINING), Some(&30.0));
    assert!(report.active_hours > 0.0);
    assert_eq!(report.side_drops_credited.get(SCRAP), None);
    assert_eq!(report.net_surplus_byproducts.get(SCRAP), None);
    assert!(report.warnings.iter().any(|w| w.contains("stopped before")));

    req.mode = CalcMode::TargetDuration(0.01);
    let limited = run(&runner, &req);
    assert_eq!(limited.output_quantity, 0.0);
    assert!(limited.active_hours <= 0.01);
    assert!(
        limited
            .warnings
            .iter()
            .any(|w| w.contains("stopped before"))
    );
}

#[test]
fn death_of_input_source_preserves_attempt_time_without_crafting() {
    let mut catalog = fixture();
    let craft = recipe("MelvorBase:Assemble", &[MISSING, ORE], &[FINISHED]);
    catalog.artisan_recipes.insert(craft.id.clone(), craft);
    let source = ThievingRecipe {
        id: "MelvorBase:DeadlyTarget".into(),
        display_name: "Deadly Target".into(),
        icon: String::new(),
        category: "MelvorBase:Town".into(),
        recipe_type: None,
        base_experience: 10.0,
        base_interval: 1_000.0,
        stages: 1,
        damage: 100_000,
        perception: 1e9,
        base_currency_loot_chance: 0.0,
        currency_reward: None,
        base_common_loot_chance: 1.0,
        common_drop_table: vec![WeightedItemDrop {
            item_id: MISSING.into(),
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
    };
    catalog.thieving_recipes.insert(source.id.clone(), source);
    let runner = runner(catalog);
    let mut req = request(FINISHED, 3);
    pin(
        &mut req,
        MISSING,
        "gather:MelvorBase:Thieving:MelvorBase:DeadlyTarget",
    );
    let report = run(&runner, &req);
    assert_eq!(report.death_probability, 1.0);
    assert_eq!(report.output_quantity, 0.0);
    assert_eq!(report.xp_by_skill.get(SMITHING), None);
    assert_eq!(report.xp_by_skill.get(MINING), Some(&30.0));
    assert!(report.active_hours > 3.0 / 3600.0);
    req.mode = CalcMode::SteadyState;
    let rate = run(&runner, &req);
    assert!(rate.total_combined_xp_per_hr > 0.);
    assert_eq!(rate.output_quantity, 0.);
    let reason = rate.blocked_reason.unwrap();
    assert!(
        reason.contains("Deadly Target") && reason.contains("stealth"),
        "{reason}"
    );
}

#[test]
fn direct_skill_target_requires_recipe_unlock_unless_previewed() {
    const RECIPE: &str = "MelvorBase:FireStaff";
    let mut catalog = fixture();
    let mut craft = recipe(RECIPE, &[ORE], &[FINISHED]);
    craft.display_requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: SMITHING.into(),
            level: 31,
        },
    });
    catalog.artisan_recipes.insert(craft.id.clone(), craft);
    let runner = runner(catalog);
    let mut req = request(FINISHED, 2);
    req.target = ChainTarget::SkillAction(SkillActionTarget::Artisan {
        recipe_id: RECIPE.into(),
        skill_id: SMITHING.into(),
        alternative_reward_mode_id: None,
    });
    req.profile.set_skill_level(SMITHING, 26);

    let locked = run(&runner, &req);
    assert!(!locked.root.requirement_status.is_unlocked());
    assert_eq!(locked.output_quantity, 0.0);
    assert_eq!(locked.active_hours, 0.0);
    assert!(locked.warnings.iter().any(|w| w.contains("locked")));

    let schedule = AfkSchedule::SingleWindow {
        hours: 0.5,
        offline_cap_hours: None,
    };
    let token = SimJobToken::new();
    assert!(matches!(
        runner.optimize_afk_schedule(&req, &schedule, &token),
        Err(SimError::InvalidTarget(message)) if message.contains("locked")
    ));

    req.preview_locked = true;
    let preview = run(&runner, &req);
    assert!(!preview.root.requirement_status.is_unlocked());
    assert_eq!(preview.output_quantity, 2.0);
    assert_eq!(
        preview.goal_completed_trials,
        Some(preview.trials_completed)
    );
    req.profile.owned_pool.set_bank_quantity(ORE, 10_000);
    req.objective = ObjectiveMetric::EffectiveTargetXpPerHr;
    let scheduled_preview = runner
        .optimize_afk_schedule(&req, &schedule, &token)
        .unwrap();
    assert!(scheduled_preview.true_xp_per_day > 0.0);

    req.preview_locked = false;
    req.profile.set_skill_level(SMITHING, 31);
    let unlocked = run(&runner, &req);
    assert!(unlocked.root.requirement_status.is_unlocked());
    assert_eq!(unlocked.output_quantity, 2.0);
}

#[test]
fn opening_stocked_chests_cannot_satisfy_an_xp_or_level_goal() {
    const CHEST: &str = "MelvorBase:Chest";
    let mut catalog = fixture();
    let mut chest = item(CHEST);
    chest.capabilities.openable = Some(OpenableCapability {
        always_drops: vec![item_qty(FINISHED)],
        drop_table: Vec::new(),
        requirements: Vec::new(),
    });
    catalog.items.insert(CHEST.into(), chest);
    let runner = runner(catalog);
    let mut req = request(FINISHED, 3);
    req.profile.owned_pool.set_bank_quantity(CHEST, 100);

    assert_eq!(run(&runner, &req).output_quantity, 3.0);
    for mode in [
        CalcMode::TargetXp {
            skill_id: Some(SMITHING.into()),
            xp_gain: 100.0,
        },
        CalcMode::TargetLevel {
            skill_id: Some(SMITHING.into()),
            target_level: 10,
        },
    ] {
        req.mode = mode;
        let report = run(&runner, &req);
        assert_eq!(report.output_quantity, 0.0);
        assert!(report.xp_by_skill.is_empty());
        assert_eq!(report.banked_gp, 0.0);
        assert!(report.warnings.iter().any(|w| w.contains("fell short")));
    }
}

#[test]
fn reward_mode_pins_use_an_eligible_recipe_and_its_ingredients() {
    const MODE: &str = "MelvorBase:SacrificialAnvil";
    const LEGACY_PIN: &str = "reward_mode:MelvorBase:Smithing:MelvorBase:SacrificialAnvil";
    const PRODUCT: &str = "MelvorBase:ForgedProduct";
    const ALLOWED: &str = "MelvorBase:Weapons";
    let mut catalog = fixture();
    catalog.items.insert(PRODUCT.into(), item(PRODUCT));
    let mut excluded = recipe("MelvorBase:A_Excluded", &[], &[PRODUCT]);
    excluded.category = Some("MelvorBase:Armour".into());
    let mut locked = recipe("MelvorBase:B_Locked", &[MISSING], &[PRODUCT]);
    locked.category = Some(ALLOWED.into());
    locked.requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: SMITHING.into(),
            level: 31,
        },
    });
    for recipe in [excluded, locked] {
        catalog.artisan_recipes.insert(recipe.id.clone(), recipe);
    }
    catalog.sacrificial_anvil_reward_modes.insert(
        MODE.into(),
        SacrificialAnvilRewardMode {
            id: MODE.into(),
            display_name: "Sacrificial Anvil".into(),
            unlock_requirements: Vec::new(),
            bonus_xp_weight: 0.0,
            bonus_xp_multiplier: 1.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 1.0,
            collectables: vec![WeightedItemDrop {
                item_id: FINISHED.into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            allowed_categories: vec![ALLOWED.into()],
            disallowed_categories: Vec::new(),
        },
    );
    let mut req = request(FINISHED, 3);
    pin(&mut req, FINISHED, LEGACY_PIN);
    let blocked = run(&runner(catalog.clone()), &req);
    assert_eq!(blocked.output_quantity, 0.0);
    assert_eq!(blocked.active_hours, 0.0);
    assert!(blocked.root.source_label.contains("no eligible recipe"));

    let mut eligible = recipe("MelvorBase:C_Eligible", &[ORE], &[PRODUCT]);
    eligible.category = Some(ALLOWED.into());
    catalog
        .artisan_recipes
        .insert(eligible.id.clone(), eligible);
    req.profile.owned_pool.set_bank_quantity(ORE, 5);
    let report = run(&runner(catalog), &req);
    assert_eq!(report.root.source_id, LEGACY_PIN);
    assert!(matches!(
        report.root.source_kind,
        SourceKind::RewardMode { .. }
    ));
    assert!(report.root.source_label.contains("C_Eligible"));
    assert_eq!(report.root.children.len(), 1);
    assert_eq!(report.root.children[0].item_id, ORE);
    assert_eq!(report.root.children[0].qty_from_bank, 3.0);
    assert_eq!(report.output_quantity, 3.0);
    assert_eq!(report.output_gp, 30.0);
    assert_eq!(report.banked_gp, 30.0);
}

#[test]
fn astral_offering_source_matches_reward_to_recipe_level_band() {
    const BEASTCRAFTING: &str = "MelvorBase:Beastcrafting";
    const MODE: &str = "MelvorBase:AstralOfferings";
    const PRODUCT: &str = "MelvorBase:BeastProduct";
    let mut catalog = fixture();
    catalog.items.insert(PRODUCT.into(), item(PRODUCT));
    for (id, level, ingredient) in [
        ("MelvorBase:A_LowTier", 5, MISSING),
        ("MelvorBase:B_HighTier", 45, MISSING),
        ("MelvorBase:C_RewardTier", 31, ORE),
    ] {
        let mut craft = recipe(id, &[ingredient], &[PRODUCT]);
        craft.skill_id = BEASTCRAFTING.into();
        craft.requirements.push(Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: BEASTCRAFTING.into(),
                level,
            },
        });
        catalog.artisan_recipes.insert(craft.id.clone(), craft);
    }
    catalog.astral_offerings_reward_modes.insert(
        MODE.into(),
        AstralOfferingsRewardMode {
            id: MODE.into(),
            display_name: "Astral Offerings".into(),
            unlock_requirements: Vec::new(),
            rewards: vec![AstralOfferingsReward {
                item_id: FINISHED.into(),
                quantity: 2,
                min_level: 20,
                max_level: 39,
            }],
            allowed_categories: Vec::new(),
            disallowed_categories: Vec::new(),
        },
    );
    let mut req = request(FINISHED, 4);
    req.profile.set_skill_level(BEASTCRAFTING, 50);
    let report = run(&runner(catalog), &req);
    assert!(report.root.source_label.contains("C_RewardTier"));
    assert!(!report.output_is_actions);
    assert_eq!(report.output_quantity, 4.0);
    assert!(
        report
            .activity_drops
            .iter()
            .any(|drop| { drop.is_primary && drop.item_id == FINISHED && drop.total_qty == 4. })
    );
    assert_eq!(report.root.children.len(), 1);
    assert_eq!(report.root.children[0].item_id, ORE);
    assert_eq!(
        report.root.children[0].qty_farmed,
        report.root.actions_completed
    );
    assert!(report.root.actions_completed > 2.0);
}

#[test]
fn a_quicker_intermediate_and_a_more_profitable_drop_are_distinct_orders() {
    let mut catalog = fixture();
    let gem = "MelvorBase:Gem";
    let mut extra = item(gem);
    extra.sells_for.quantity = 120;
    catalog.items.insert(gem.into(), extra);
    catalog.items.get_mut(FINISHED).unwrap().sells_for.quantity = 50;
    let mine = catalog
        .mining_recipes
        .get_mut("MelvorBase:MineOre")
        .unwrap();
    mine.base_interval = 4_000.;
    mine.random_products_per_hit.push(ChanceItemQty {
        item_id: gem.into(),
        quantity: 1,
        chance: 1.,
        is_collectable: false,
    });
    for r in [
        recipe("MelvorBase:MakeOre", &[MISSING], &[ORE]),
        recipe("MelvorBase:Finish", &[ORE], &[FINISHED]),
    ] {
        catalog.artisan_recipes.insert(r.id.clone(), r);
    }
    let runner = runner(catalog);
    let mut req = request(FINISHED, 5);
    req.profile.owned_pool.set_bank_quantity(MISSING, 5);
    req.objective = ObjectiveMetric::FastestTime;
    let fast = run(&runner, &req);
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    let money = run(&runner, &req);
    // Make five intermediates and five products for 5 * (50 - 10) GP.
    assert_eq!(fast.output_quantity, 5.);
    assert!((fast.wall_clock_hours * 3600. - 10.).abs() < 1e-9);
    assert!((fast.true_net_gp_per_hr - 72_000.).abs() < 1e-6);
    assert!(fast.root.children[0].source_id.ends_with(":MakeOre"));
    // Gathering takes an extra 15 seconds and adds five 120 GP drops.
    assert_eq!(money.output_quantity, 5.);
    assert!((money.wall_clock_hours * 3600. - 25.).abs() < 1e-9);
    assert!((money.true_net_gp_per_hr - 122_400.).abs() < 1e-6);
    assert!(money.root.children[0].source_id.ends_with(":MineOre"));
    pin(
        &mut req,
        ORE,
        "recipe:MelvorBase:Smithing:MelvorBase:MakeOre",
    );
    let forced = run(&runner, &req);
    assert_eq!(forced.true_net_gp_per_hr, fast.true_net_gp_per_hr);
    assert_eq!(forced.wall_clock_hours, fast.wall_clock_hours);
}

#[test]
fn failed_automatic_batch_retries_a_viable_source_but_respects_pins() {
    let mut catalog = fixture();
    let make_fast = recipe("MelvorBase:Fast", &[MISSING], &[FINISHED]);
    let mut make_slow = recipe("MelvorBase:Slow", &[ORE], &[FINISHED]);
    make_slow.base_interval = 10_000.0;
    for r in [make_fast, make_slow] {
        catalog.artisan_recipes.insert(r.id.clone(), r);
    }
    let runner = runner(catalog);
    let mut req = request(FINISHED, 3);
    req.objective = mi2_sim::chain::ObjectiveMetric::FastestTime;
    req.profile.owned_pool.set_bank_quantity(MISSING, 1);
    let actual = run(&runner, &req);
    assert!(actual.root.source_id.ends_with(":Slow"));
    assert_eq!(actual.output_quantity, 3.0);
    assert_eq!(
        actual.root.selection_reason,
        mi2_sim::chain::SourceSelectionReason::AutoOptimized
    );
    let fast = "recipe:MelvorBase:Smithing:MelvorBase:Fast";
    let choices = runner
        .preview_node_alternatives(&req, &actual.root.node_path, &SimJobToken::new())
        .unwrap();
    let active = choices.iter().find(|c| c.is_current_selection).unwrap();
    assert_eq!(active.source_id, actual.root.source_id);
    assert_eq!(active.blocked_reason, None);
    assert!(
        choices
            .iter()
            .any(|c| c.source_id == fast && c.blocked_reason.is_some())
    );
    pin(&mut req, FINISHED, fast);
    let pinned = run(&runner, &req);
    assert_eq!(pinned.root.source_id, fast);
    assert_eq!(pinned.output_quantity, 0.0);
    assert!(pinned.warnings.iter().any(|w| w.contains("stopped before")));
}

#[path = "chain_audit/planner_cases.rs"]
mod planner_cases;

#[test]
fn quest_repairs_count_actions_and_do_not_offer_a_fictitious_craft_up() {
    const REPAIR: &str = "MelvorBase:Repair";
    let mut catalog = fixture();
    let mut repair = recipe(REPAIR, &[ORE], &[FINISHED]);
    repair.products[0].chance = 0.;
    catalog.artisan_recipes.insert(REPAIR.into(), repair);
    let runner = runner(catalog);
    let mut req = request(REPAIR, 2);
    req.target = ChainTarget::SkillAction(SkillActionTarget::Artisan {
        skill_id: SMITHING.into(),
        recipe_id: REPAIR.into(),
        alternative_reward_mode_id: None,
    });
    req.profile.owned_pool.set_bank_quantity(ORE, 2);
    req.use_bank_for_submaterials = true;
    let report = run(&runner, &req);
    assert_eq!(report.root.item_id, REPAIR);
    assert!(report.output_is_actions);
    assert_eq!(report.output_quantity, 2.);
    assert_eq!(report.goal_completed_trials, Some(2));
    assert_eq!(report.root.children[0].qty_from_bank, 2.);
    assert_eq!(report.output_gp, 0.);
    assert_eq!(report.xp_by_skill[SMITHING], 40.);
    let rows = runner
        .rank_skill_methods_with_config(
            &req.profile,
            Some(MINING),
            ObjectiveMetric::TrueNetGpPerHr,
            mi2_sim::runner::RankingSimOptions {
                trials: 4,
                preview_locked: true,
                include_craft_ups: true,
                ..Default::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    assert!(rows.iter().any(|r| r.skill_id == MINING));
    assert!(!rows.iter().any(|r| r.target_id == REPAIR));
}

#[test]
fn recipe_with_a_placeholder_before_a_real_product_selects_the_real_product() {
    const CRAFT: &str = "MelvorBase:Mixed";
    let mut catalog = fixture();
    let mut craft = recipe(CRAFT, &[], &[MISSING, FINISHED]);
    craft.products[0].chance = 0.;
    catalog.artisan_recipes.insert(CRAFT.into(), craft);
    let mut req = request(CRAFT, 1);
    req.target = ChainTarget::SkillAction(SkillActionTarget::Artisan {
        skill_id: SMITHING.into(),
        recipe_id: CRAFT.into(),
        alternative_reward_mode_id: None,
    });
    let report = run(&runner(catalog), &req);
    assert_eq!(report.root.item_id, FINISHED);
    assert!(!report.output_is_actions);
    assert_eq!(report.output_quantity, 1.);
}

#[test]
fn zero_chance_placeholders_are_not_acquisition_routes() {
    let mut catalog = fixture();
    let mut craft = recipe("MelvorBase:Repair", &[], &[FINISHED]);
    craft.products[0].chance = 0.;
    catalog.artisan_recipes.insert(craft.id.clone(), craft);
    let spot = mi2_data::FishingRecipe {
        id: "Spot".into(),
        display_name: "Spot".into(),
        icon: String::new(),
        location: "Sea".into(),
        subcategory: None,
        base_experience: 10.,
        base_min_interval: 1_000.,
        base_max_interval: 2_000.,
        fish_chance: 1.,
        junk_item: Some(MISSING.into()),
        random_products: vec![WeightedItemDrop {
            item_id: ORE.into(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 1.,
        }],
        special_products: vec![],
        requirements: vec![],
        display_requirements: vec![],
    };
    catalog.fishing_recipes.insert(spot.id.clone(), spot);
    let index = AcquisitionIndex::build(&catalog);
    let profile = PlayerProfile::default();
    for id in [FINISHED, MISSING] {
        assert!(
            index
                .sources_for_item(id, &profile, true)
                .iter()
                .all(|s| s.kind == SourceKind::UseBankStock),
            "{id}"
        );
    }
    assert!(
        index
            .sources_for_item(ORE, &profile, true)
            .iter()
            .any(|s| s.source_id.ends_with(":Spot"))
    );
    assert!(catalog.artisan_recipes.contains_key("MelvorBase:Repair"));
}

fn preservation_fixture(inputs: &[&str], chance: f64) -> (GameCatalog, ChainRequest) {
    use mi2_data::{ComponentModifier, ModifierBundle, ShopProvides, ShopPurchase, StatKey};
    let mut catalog = fixture();
    let craft = recipe("MelvorBase:Preserve", inputs, &[FINISHED]);
    catalog.artisan_recipes.insert(craft.id.clone(), craft);
    let bonus = ComponentModifier {
        stat: StatKey {
            stats_type: "MelvorBase:ArtisanAction".into(),
            name: "PreservationChance".into(),
        },
        value: chance,
        local_context: None,
        from_context: None,
        condition: None,
        scaling: None,
    };
    catalog.shop_purchases.insert(
        "Preserve".into(),
        ShopPurchase {
            id: "Preserve".into(),
            display_name: "Preserve".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![bonus],
                    ..Default::default()
                }),
                ..Default::default()
            },
            costs: Default::default(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut req = request(FINISHED, 3);
    req.profile.set_shop_purchase("Preserve", 1);
    req.use_bank_for_submaterials = true;
    (catalog, req)
}

#[test]
fn preserved_ingredients_must_be_sourced_once_and_returned_unspent() {
    use mi2_sim::planner::ledger::Ledger;
    let (catalog, mut req) = preservation_fixture(&[MISSING], 1.);
    let sim = runner(catalog.clone());
    let blocked = run(&sim, &req);
    assert_eq!(blocked.output_quantity, 0.);
    assert_eq!(blocked.xp_by_skill.get(SMITHING), None);
    req.profile.owned_pool.set_bank_quantity(MISSING, 1);
    let ready = run(&sim, &req);
    assert_eq!(ready.output_quantity, 3.);
    assert_eq!(ready.root.children[0].qty_from_bank, 1.);
    assert_eq!(ready.root.children[0].banked_gp_cost, 0.);
    let mut ledger = Ledger::new(req.profile.clone(), AfkSchedule::default());
    let result = ledger
        .apply_chain(&catalog, &req, None, 12, &SimJobToken::new())
        .unwrap();
    assert!(result.complete, "{:?}", result.warnings);
    assert_eq!(ledger.profile.owned_pool.bank_quantity(MISSING), 1);
    assert_eq!(ledger.profile.owned_pool.bank_quantity(FINISHED), 3);

    let (catalog, req) = preservation_fixture(&[ORE], 1.);
    let mut ledger = Ledger::new(req.profile.clone(), AfkSchedule::default());
    let result = ledger
        .apply_chain(&catalog, &req, None, 12, &SimJobToken::new())
        .unwrap();
    assert!(result.complete, "{:?}", result.warnings);
    assert_eq!(ledger.profile.owned_pool.bank_quantity(ORE), 1);
    assert_eq!(ledger.steps[0].step.actions, 1);
    assert_eq!(ledger.steps.last().unwrap().step.actions, 3);
}

#[test]
fn preserved_last_action_matches_stock_enforced_skill_replay_across_seeds() {
    use mi2_sim::planner::ledger::Ledger;
    use mi2_sim::skills::{SkillSimConfig, StopCondition, simulate_skill_trial};
    use rand_core::SeedableRng;
    use rand_xoshiro::Xoshiro256PlusPlus;
    let mut cases = std::collections::BTreeSet::new();
    for count in [1, 2] {
        let (catalog, mut req) = preservation_fixture(&[MISSING, MISSING], 0.5);
        req.mode = CalcMode::TargetQuantity(2);
        req.profile.owned_pool.set_bank_quantity(MISSING, count);
        let target = SkillActionTarget::Artisan {
            recipe_id: "MelvorBase:Preserve".into(),
            skill_id: SMITHING.into(),
            alternative_reward_mode_id: None,
        };
        let cfg = SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            enforce_ingredient_stock: true,
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        };
        for seed in 0..64 {
            let trial = simulate_skill_trial(
                &catalog,
                &req.profile,
                &Default::default(),
                &target,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            let used = trial
                .ingredients_consumed
                .get(MISSING)
                .copied()
                .unwrap_or(0);
            if count == 1 {
                assert_eq!(
                    trial.actions_completed, 0,
                    "Two matching lines still require two inputs"
                );
            }
            let mut ledger = Ledger::new(req.profile.clone(), AfkSchedule::default());
            let result = ledger
                .apply_chain(&catalog, &req, None, seed, &SimJobToken::new())
                .unwrap();
            assert_eq!(
                result.complete,
                trial.actions_completed == 2,
                "seed {seed}, {count} in bank, {:?}",
                result.warnings
            );
            assert_eq!(
                result.output_quantity, trial.actions_completed,
                "seed {seed}, {count} in bank"
            );
            assert_eq!(
                ledger.profile.owned_pool.bank_quantity(MISSING),
                count - used,
                "seed {seed}"
            );
            cases.insert((count, trial.actions_completed, used));
        }
    }
    for case in [(1, 0, 0), (2, 1, 2), (2, 2, 2), (2, 2, 0)] {
        assert!(cases.contains(&case), "{cases:?}");
    }
}
