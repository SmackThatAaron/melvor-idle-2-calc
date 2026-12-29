use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{AfkSchedule, PlayerProfile};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, CostBundle, CurrencyQty, GameCatalog, Item, ItemCapabilities,
    ItemQty, MiningRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner, SkillRankingRow};
use mi2_sim::skills::SkillActionTarget;

const ORE: &str = "MelvorBase:Ore";
const BAR: &str = "MelvorBase:Bar";
const SMITHING: &str = "MelvorBase:Smithing";

fn item(id: &str) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 1,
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

fn smithing_fixture() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(ORE.into(), item(ORE));
    catalog.items.insert(BAR.into(), item(BAR));
    catalog.mining_recipes.insert(
        ORE.into(),
        MiningRecipe {
            id: ORE.into(),
            display_name: "Mine ore".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 360_000.0,
            base_product_chance: 1.0,
            product: item_qty(ORE),
            random_products_per_hit: Vec::new(),
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.artisan_recipes.insert(
        BAR.into(),
        ArtisanRecipe {
            id: BAR.into(),
            skill_id: SMITHING.into(),
            display_name: "Smelt bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 60_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![item_qty(ORE)],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: BAR.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    catalog
}

fn rank(
    runner: &SimRunner,
    profile: &PlayerProfile,
    use_bank_stock: bool,
    schedule_aware: bool,
) -> SkillRankingRow {
    let objective = if schedule_aware {
        ObjectiveMetric::BestAfkSchedule
    } else {
        ObjectiveMetric::EffectiveTargetXpPerHr
    };
    let mut rows = runner
        .rank_skill_methods_with_config(
            profile,
            Some(SMITHING),
            objective,
            RankingSimOptions {
                schedule_aware,
                use_bank_stock,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 1.0,
                trials: 4,
                ..Default::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    assert_eq!(rows.len(), 1);
    rows.pop().unwrap()
}

#[test]
fn showing_locked_xp_methods_keeps_real_ingredient_routes_for_unlocked_methods() {
    use mi2_data::requirements::{Requirement, RequirementKind};

    let mut catalog = smithing_fixture();
    let later = Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: SMITHING.into(),
            level: 50,
        },
    };
    // A locked ore source would make an unlocked method look much faster.
    let mut fast = catalog.mining_recipes[ORE].clone();
    fast.id = "MelvorBase:FastOre".into();
    fast.requirements.push(later.clone());
    fast.base_interval = 1_000.;
    catalog.mining_recipes.insert(fast.id.clone(), fast);
    let mut future = catalog.artisan_recipes[BAR].clone();
    future.id = "MelvorBase:Future".into();
    future.requirements.push(later);
    future.display_name = "Smelt later".into();
    catalog.artisan_recipes.insert(future.id.clone(), future);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let profile = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let regular = rank(&runner, &profile, false, false);
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some(SMITHING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                preview_locked: true,
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 1.,
                trials: 4,
                ..Default::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    assert_eq!(rows.len(), 2);
    let preview = rows
        .iter()
        .find(|r| !r.requirement_status.is_unlocked())
        .unwrap();
    assert!(preview.effective_target_xp_per_hr > 0.);
    let real = rows.iter().find(|r| r.target_id == BAR).unwrap();
    assert_eq!(
        real.effective_target_xp_per_hr,
        regular.effective_target_xp_per_hr
    );
    assert_eq!(real, &regular);
}

#[test]
fn no_bank_afk_ranking_cannot_use_stocked_recipe_materials() {
    let mut catalog = smithing_fixture();
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let empty = PlayerProfile {
        afk_schedule: AfkSchedule::SingleWindow {
            hours: 1.0,
            offline_cap_hours: None,
        },
        ..Default::default()
    };
    let mut stocked = empty.clone();
    stocked.owned_pool.set_bank_quantity(ORE, 1000);
    let runner = SimRunner::new(Arc::new(catalog), empty.clone());

    let baseline = rank(&runner, &empty, false, true);
    let no_bank = rank(&runner, &stocked, false, true);
    let use_bank = rank(&runner, &stocked, true, true);

    // A one-hour mining window funds ten one-minute smithing actions.
    // They earn 100 XP per two-hour cycle, despite the idle time.
    assert!((baseline.afk_xp_per_day.unwrap() - 1200.0).abs() < 1e-9);
    assert_eq!(no_bank.afk_xp_per_day, baseline.afk_xp_per_day);
    assert_eq!(no_bank.afk_net_gp_per_day, baseline.afk_net_gp_per_day);
    assert_eq!(
        no_bank.afk_idle_waste_fraction,
        baseline.afk_idle_waste_fraction
    );
    assert!((use_bank.afk_xp_per_day.unwrap() - 14_400.0).abs() < 1e-9);

    let mut finite = ChainRequest::new(
        empty.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: BAR.into(),
            alternative_reward_mode_id: None,
        }),
    );
    finite.mode = CalcMode::TargetQuantity(10);
    let finite_report = runner
        .optimize_afk_schedule(&finite, &empty.afk_schedule, &SimJobToken::new())
        .unwrap();
    assert!((finite_report.true_xp_per_day - 1200.0).abs() < 1e-9);
}

fn stock_only_smithing_fixture() -> GameCatalog {
    let mut catalog = smithing_fixture();
    catalog.mining_recipes.clear();
    let recipe = catalog.artisan_recipes.get_mut(BAR).unwrap();
    recipe.ingredients.items[0].quantity = 2;
    recipe.products[0].quantity = 2;
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

#[test]
fn bank_craft_rank_counts_only_complete_input_batches() {
    let catalog = stock_only_smithing_fixture();
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity(ORE, 3);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());

    let row = rank(&runner, &profile, true, false);
    assert!(row.uses_bank_stock);
    assert!(!row.is_endless);
    assert_eq!(row.bank_limited_actions, Some(1));
    assert!((row.sustainable_hours.unwrap() - 1.0 / 60.0).abs() < 1e-9);
    assert!((row.effective_target_xp_per_hr - 600.0).abs() < 1e-9);
}

fn smithing_tool(stat: &str, value: f64, ore: u64) -> (GameCatalog, PlayerProfile) {
    use mi2_data::profile::SkillLoadout;
    use mi2_data::{ComponentModifier, ModifierBundle, StatKey, ToolbeltCapability};

    const TOOL: &str = "MelvorBase:SmithingTool";
    const SLOT: &str = "MelvorBase:SmithingPotionSlot";
    let mut catalog = stock_only_smithing_fixture();
    let mut tool = item(TOOL);
    tool.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: SLOT.into(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ArtisanAction".into(),
                    name: stat.into(),
                },
                value,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(TOOL.into(), tool);
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity(ORE, ore);
    profile.owned_pool.mark_owned(TOOL);
    let mut loadout = SkillLoadout::default();
    loadout.toolbelt.insert(SLOT.into(), TOOL.into());
    profile.skill_loadouts.insert(SMITHING.into(), loadout);
    (catalog, profile)
}

#[test]
fn a_doubled_output_still_costs_one_complete_craft() {
    let (catalog, profile) = smithing_tool("DoublingChance", 0.49, 2);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let row = rank(&runner, &profile, true, false);
    assert_eq!(row.bank_limited_actions, Some(1));
    assert!((row.sustainable_hours.unwrap() - 1. / 60.).abs() < 1e-9);
    assert!((row.bank_target_xp.unwrap() - 10.).abs() < 1e-9);
}

#[test]
fn bank_craft_rank_requires_full_starting_batch_even_with_preservation() {
    let (catalog, profile) = smithing_tool("PreservationChance", 0.8, 1);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());

    let row = rank(&runner, &profile, true, false);
    assert_eq!(row.effective_target_xp_per_hr, 0.0);
    assert_eq!(row.bank_limited_actions, Some(0));
    assert_eq!(row.sustainable_hours, Some(0.0));
    assert!(!row.uses_bank_stock);
}

#[test]
fn bank_craft_rank_can_gather_an_unstocked_input_when_another_input_is_bank_only() {
    const FLUX: &str = "MelvorBase:Flux";
    let mut catalog = stock_only_smithing_fixture();
    let mut mine = smithing_fixture().mining_recipes.remove(ORE).unwrap();
    mine.product = item_qty(FLUX);
    catalog.items.insert(FLUX.into(), item(FLUX));
    catalog.mining_recipes.insert(mine.id.clone(), mine);
    catalog
        .artisan_recipes
        .get_mut(BAR)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(FLUX));
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity(ORE, 2);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());

    let row = rank(&runner, &profile, true, false);
    assert!(row.uses_bank_stock);
    assert_eq!(row.bank_limited_actions, Some(1));
    assert!((row.effective_target_xp_per_hr - 600.0 / 7.0).abs() < 1e-9);
}

#[test]
fn fully_credited_side_drop_does_not_make_a_ranked_recipe_bank_limited() {
    const FLUX: &str = "MelvorBase:Flux";
    let mut catalog = smithing_fixture();
    catalog.items.insert(FLUX.into(), item(FLUX));
    catalog
        .mining_recipes
        .get_mut(ORE)
        .unwrap()
        .random_products_per_hit
        .push(ChanceItemQty {
            item_id: FLUX.into(),
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        });
    catalog
        .artisan_recipes
        .get_mut(BAR)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(FLUX));
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut profile = PlayerProfile::default();
    profile
        .preferred_sources
        .insert(FLUX.into(), "bank_stock".into());
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());

    let row = rank(&runner, &profile, false, false);
    assert!(!row.uses_bank_stock);
    assert!(!row.is_endless);
    assert_eq!(row.sustainable_hours, None);
    assert_eq!(row.bank_limited_actions, None);
    assert!((row.effective_target_xp_per_hr - 600.0 / 7.0).abs() < 1e-9);
}

#[test]
fn passive_afk_ranking_only_credits_xp_for_its_target_skill() {
    use mi2_data::{FarmingCategory, FarmingPlot, FarmingRecipe};

    const FARMING: &str = "MelvorBase:Farming";
    const GARDEN: &str = "MelvorBase:Garden";
    const PLOT: &str = "MelvorBase:GardenPlot";
    let mut catalog = smithing_fixture();
    catalog.farming_categories.insert(
        GARDEN.into(),
        FarmingCategory {
            id: GARDEN.into(),
            display_name: "Garden".into(),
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
    catalog.farming_plots.insert(
        PLOT.into(),
        FarmingPlot {
            id: PLOT.into(),
            display_name: "Plot".into(),
            category: GARDEN.into(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_recipes.insert(
        BAR.into(),
        FarmingRecipe {
            id: BAR.into(),
            display_name: "Crop".into(),
            icon: String::new(),
            category: GARDEN.into(),
            base_experience: 0.0,
            base_interval: 600_000.0,
            product: item_qty(BAR),
            ingredients: CostBundle {
                items: vec![item_qty(ORE)],
                currencies: Vec::new(),
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut profile = PlayerProfile::default();
    profile.farming.unlocked_plots.insert(PLOT.into());
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());

    let rank = |profile: &PlayerProfile| {
        runner
            .rank_skill_methods_with_config(
                profile,
                Some(FARMING),
                ObjectiveMetric::BestAfkSchedule,
                RankingSimOptions {
                    use_bank_stock: false,
                    optimize_owned_gear: false,
                    include_craft_ups: false,
                    dynamic_leveling: false,
                    steady_state_hours: 1.0,
                    trials: 4,
                    ..Default::default()
                },
                &SimJobToken::new(),
                |_| {},
            )
            .unwrap()
    };
    let rows = rank(&profile);
    let row = &rows[0];
    assert!(row.total_combined_xp_per_hr > 0.0);
    assert_eq!(row.effective_target_xp_per_hr, 0.0);
    assert_eq!(row.afk_xp_per_day, Some(0.0));
    assert_eq!(row.afk_net_gp_per_day, Some(row.true_net_gp_per_hr * 24.0));

    // Reuse the same runner. An explicit check-in cannot share the cached
    // continuous result even when both comparisons cover exactly 24 hours.
    profile.afk_schedule = mi2_data::profile::AfkSchedule::SingleWindow {
        hours: 24.,
        offline_cap_hours: None,
    };
    let scheduled = rank(&profile);
    assert_ne!(scheduled[0].afk_net_gp_per_day, row.afk_net_gp_per_day);
    assert_eq!(scheduled[0].afk_xp_per_day, Some(0.0));
}

#[path = "ranking_regressions/afk.rs"]
mod afk;
#[path = "ranking_regressions/ingredients.rs"]
mod ingredients;

#[test]
fn money_guide_uses_partial_stock_and_reopens_the_mixed_batch() {
    const SECOND: &str = "MelvorBase:Second";
    let mut catalog = smithing_fixture();
    catalog.items.insert(SECOND.into(), item(SECOND));
    let mut second = catalog.mining_recipes[ORE].clone();
    second.id = SECOND.into();
    second.product = item_qty(SECOND);
    catalog.mining_recipes.insert(SECOND.into(), second);
    catalog
        .artisan_recipes
        .get_mut(BAR)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(SECOND));
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 2);
    let runner = SimRunner::new(Arc::new(catalog), p.clone());
    let row = runner
        .rank_skill_methods_with_config(
            &p,
            Some(SMITHING),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                trials: 8,
                optimize_owned_gear: false,
                include_craft_ups: false,
                ..Default::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap()
        .pop()
        .unwrap();
    let settings = row.calculator_settings.unwrap();
    assert!(row.uses_bank_stock);
    assert_eq!(
        row.bank_limited_actions,
        Some(2),
        "qty={:?} rate={:?} window={:?}",
        settings.mode,
        row.actions_per_hr,
        row.sustainable_hours
    );
    assert_eq!(settings.mode, CalcMode::TargetQuantity(2));
    assert_eq!(
        settings.denominator,
        mi2_sim::chain::RateDenominator::WallClockMax
    );
    let mut req = ChainRequest::new(p, row.target);
    req.mode = settings.mode;
    req.objective = settings.objective;
    req.denominator = settings.denominator;
    req.progression_mode = Some(settings.progression_mode);
    req.fund_gp = settings.fund_gp;
    req.afk_schedule = Some(settings.afk_schedule);
    req.stage1_trials = 8;
    req.stage2_trials = 8;
    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(report.output_quantity, 2.);
    assert!((report.wall_clock_hours * 60. - 14.).abs() < 1e-7);
    assert_eq!(row.true_net_gp_per_hr, report.true_net_gp_per_hr);
}
