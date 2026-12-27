//! Installed-catalog checks for event boundaries and navigation requirements.
//! No save is required. Each test controls all unlocks on a fresh profile.
#[path = "support/real_catalog.rs"]
mod game;

use mi2_data::{
    GameCatalog,
    profile::{PlayerProfile, SkillLoadout},
    requirements::evaluate_requirements,
};
use mi2_sim::{
    combat::{
        CombatSimConfig, CombatStopCondition, CombatTarget, simulate_combat_trial_with_config,
    },
    skills::{
        SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopCondition, StopReason,
        simulate_skill_trial, standard_xp_for_level,
    },
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

fn id(local: &str) -> String {
    format!("MelvorBase:{local}")
}

fn level(p: &mut PlayerProfile, skill: &str, n: u32) {
    p.set_skill_progress(id(skill), n, standard_xp_for_level(n));
}

fn run(
    c: &GameCatalog,
    p: &PlayerProfile,
    target: &SkillActionTarget,
    stop: StopCondition,
) -> SkillTrialOutcome {
    simulate_skill_trial(
        c,
        p,
        &SkillLoadout::default(),
        target,
        &SkillSimConfig {
            stop_condition: stop,
            enforce_ingredient_stock: true,
            max_duration_hours: 2.,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    )
}

#[test]
fn fishing_checks_access_and_counts_primary_non_junk_only() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    let spot = SkillActionTarget::Fishing {
        recipe_id: id("ShallowPools"),
        priority_product_id: None,
    };
    assert_eq!(
        run(c, &p, &spot, StopCondition::Actions(1)).stop_reason,
        StopReason::InvalidTarget
    );
    level(&mut p, "Woodcutting", 2);
    let casts = run(c, &p, &spot, StopCondition::Actions(200));
    assert_eq!(casts.actions_completed, 200);
    assert_eq!(casts.fishing_catches, 158);
    assert_eq!(casts.mastery_increments[&id("FishingTask7")], 158);
    let goal = StopCondition::MasteryTasks([(id("FishingTask7"), 200)].into());
    let catches = run(c, &p, &spot, goal);
    assert_eq!(catches.fishing_catches, 200);
    assert_eq!(catches.actions_completed, 251);

    let mut forced = c.clone();
    let recipe = forced.fishing_recipes.get_mut(&id("ShallowPools")).unwrap();
    recipe.fish_chance = 0.;
    recipe.special_products = vec![mi2_data::ChanceItemQty {
        item_id: id("PearlClam"),
        quantity: 1,
        chance: 1.,
        is_collectable: false,
    }];
    let junk = run(&forced, &p, &spot, StopCondition::Actions(10));
    assert_eq!(junk.fishing_catches, 0);
    assert_eq!(
        junk.mastery_increments
            .get(&id("FishingTask7"))
            .copied()
            .unwrap_or(0),
        0
    );
    assert_eq!(junk.byproducts_produced[&id("PearlClam")], 10);
    assert!(junk.xp_gained[&id("Fishing")] > 0.);
}

#[test]
fn stock_cannot_substitute_for_lifetime_catches() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(id("RawShrimp"), 100);
    let recipe = &c.cooking_recipes[&id("Shrimp")];
    let reqs = c.effective_cooking_recipe_requirements(recipe);
    assert!(!evaluate_requirements(&reqs, &p, c).is_unlocked());
    p.set_item_statistic(id("FishingItemGained"), id("RawShrimp"), 20.);
    assert!(evaluate_requirements(&reqs, &p, c).is_unlocked());
}

#[test]
fn ranching_checks_sales_history_even_with_the_same_wallet() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    p.set_item_statistic(id("WoodcuttingItemGained"), id("NormalLog"), 200.);
    p.owned_pool.set_currency(id("GoldPieces"), 20_000);
    let reqs = &c.skills[&id("Ranching")].requirements;
    assert!(!evaluate_requirements(reqs, &p, c).is_unlocked());
    p.currency_statistics
        .entry(id("BankCurrencyFromSale"))
        .or_default()
        .insert(id("GoldPieces"), 20_000.);
    assert!(evaluate_requirements(reqs, &p, c).is_unlocked());
}

#[test]
fn completed_craft_credits_nominal_steps_and_debits_once() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    level(&mut p, "Hunting", 15);
    p.hunting_animal_statistics
        .entry(id("HuntingAnimalTrapped"))
        .or_default()
        .insert(id("BushlandRabbit"), 1.);
    for name in ["RabbitFur", "Leather", "String"] {
        p.owned_pool.set_bank_quantity(id(name), 1000);
    }
    let hat = SkillActionTarget::Artisan {
        skill_id: id("Beastcrafting"),
        recipe_id: id("FurCamoHat"),
        alternative_reward_mode_id: None,
    };
    let first = run(
        c,
        &p,
        &hat,
        StopCondition::MasteryTasks([(id("BeastcraftingTask25"), 1)].into()),
    );
    assert_eq!(first.mastery_increments[&id("BeastcraftingTask25")], 3);
    assert_eq!(first.items_produced[&id("FurCamoHat")], 1);
    assert_eq!(first.ingredients_consumed[&id("Leather")], 1);
    assert!((first.elapsed_hours * 3600. - 9.).abs() < 1e-8);
    level(&mut p, "Beastcrafting", 5);
    p.set_shop_purchase(id("BeastcraftingStationI"), 1);
    let bulk = run(c, &p, &hat, StopCondition::Actions(50));
    assert!(bulk.artisan_steps_skipped > 0);
    assert_eq!(bulk.mastery_increments[&id("BeastcraftingTask25")], 150);
    assert!(bulk.elapsed_hours * 3600. < 450.);
}

#[test]
fn sacrificed_products_give_value_without_inventory() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    level(&mut p, "Mining", 2);
    p.unlock_astrology_major_node(id("Iridan"), id("IridanMajor1"));
    p.owned_pool.set_bank_quantity(id("Stone"), 2);
    let result = run(
        c,
        &p,
        &SkillActionTarget::Artisan {
            skill_id: id("Smithing"),
            recipe_id: id("StoneSword"),
            alternative_reward_mode_id: Some(id("SacrificialAnvil")),
        },
        StopCondition::Actions(1),
    );
    assert_eq!(result.mastery_increments[&id("SmithingTask88")], 11);
    assert_eq!(result.sacrificed_products[&id("StoneSword")], 1);
    assert!(!result.items_produced.contains_key(&id("StoneSword")));
    assert_eq!(result.currency_gained[&id("GoldPieces")], 12);
}

#[test]
fn astral_offerings_mixes_real_helmets_and_gifts_without_banking_both() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    level(&mut p, "Hunting", 15);
    level(&mut p, "Beastcrafting", 55);
    p.hunting_animal_statistics
        .entry(id("HuntingAnimalTrapped"))
        .or_default()
        .insert(id("BushlandRabbit"), 1.);
    for name in ["WolfFur", "HarpyFeather", "Leather", "ReinforcedString"] {
        p.owned_pool.set_bank_quantity(id(name), 1000);
    }
    let helmet = id("BeastslayerHelmetI");
    let recipe = SkillActionTarget::Artisan {
        skill_id: id("Beastcrafting"),
        recipe_id: helmet.clone(),
        alternative_reward_mode_id: Some(id("AstralOfferings")),
    };
    assert_eq!(
        run(c, &p, &recipe, StopCondition::Actions(1)).stop_reason,
        StopReason::InvalidTarget
    );
    p.unlock_astrology_major_node(id("Ceedyr"), id("CeedyrMajor4"));
    let out = run(c, &p, &recipe, StopCondition::Actions(200));
    assert_eq!(out.actions_completed, 200);
    let gifts = out.byproducts_produced[&id("SimpleGiftOfCeedyr")];
    assert!(gifts > 0 && gifts < 200);
    assert_eq!(out.sacrificed_products[&helmet], gifts);
    assert_eq!(out.items_produced[&helmet] + gifts, 200);
    let value = c.items[&helmet].sells_for.quantity as u64;
    let gift_value = c.items[&id("SimpleGiftOfCeedyr")].sells_for.quantity as u64;
    assert_eq!(
        out.mastery_increments[&id("BeastcraftingTask6")],
        200 * value + gifts * gift_value
    );
}

#[test]
fn tree_hits_share_one_roll_and_bushes_spend_charges_independently() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    level(&mut p, "Woodcutting", 20);
    p.unlock_astrology_major_node(id("Deedree"), id("DeedreeMajor1"));
    let cut = |p: &PlayerProfile, recipe: &str, n| {
        run(
            c,
            p,
            &SkillActionTarget::Woodcutting {
                recipe_id: id(recipe),
            },
            StopCondition::Actions(n),
        )
    };
    let base = cut(&p, "FlaxBush", 1);
    p.woodcutting_overgrowth = cut(&p, "NormalTree", 100).final_overgrowth.unwrap();
    let effect = id("BushOvergrowth");
    let stacks = p.woodcutting_overgrowth[&id("FlaxBush")][&effect];
    assert!(stacks > 1);
    assert_eq!(
        p.woodcutting_overgrowth[&id("AmbervineBush")][&effect],
        stacks
    );
    assert_eq!(p.woodcutting_overgrowth.len(), 2);
    level(&mut p, "Woodcutting", 50);
    let charged = cut(&p, "FlaxBush", 1);
    assert!(
        charged.items_produced.values().sum::<u64>() > base.items_produced.values().sum::<u64>()
    );
    let left = charged.final_overgrowth.unwrap();
    assert_eq!(left[&id("FlaxBush")][&effect], stacks - 1);
    assert_eq!(left[&id("AmbervineBush")][&effect], stacks);
    assert_eq!(left.len(), 2);
}

#[test]
fn all_guild_observation_does_not_change_fights_or_enable_background_probes() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    for sid in ["Strength", "Attack", "Defence", "Hitpoints"] {
        level(&mut p, sid, 70);
    }
    p.set_item_statistic(id("SmithingItemGained"), id("StoneSword"), 1.);
    p.set_item_statistic(id("CookingItemGained"), id("Shrimp"), 10.);
    p.owned_pool.set_bank_quantity(id("StoneMallet"), 1);
    let mut kit = SkillLoadout::default();
    kit.equipment.insert(id("Weapon"), id("StoneMallet"));
    kit.attack_stance = Some(id("Crush"));
    let fight = |skill: Option<&str>, all| {
        simulate_combat_trial_with_config(
            c,
            &p,
            &kit,
            &CombatTarget::EnemyInArea {
                area_id: id("GolbinForest"),
                enemy_id: id("Golbin"),
            },
            CombatStopCondition::Kills(10),
            None,
            &CombatSimConfig {
                mastery_skill_id: skill.map(id),
                observe_all_combat_guilds: all,
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(42),
        )
    };
    let off = fight(None, false);
    let probe = fight(Some("Strength"), false);
    let paid = fight(None, true);
    assert!(off.mastery_increments.is_empty());
    assert_eq!(probe.mastery_increments[&id("StrengthTask9")], 200);
    assert!(!probe.mastery_increments.contains_key(&id("HitpointsTask9")));
    assert_eq!(paid.mastery_increments[&id("StrengthTask9")], 200);
    assert_eq!(paid.mastery_increments[&id("HitpointsTask9")], 200);
    assert_eq!(off.elapsed_ticks, paid.elapsed_ticks);
    assert_eq!(paid.kills, 10);
}
