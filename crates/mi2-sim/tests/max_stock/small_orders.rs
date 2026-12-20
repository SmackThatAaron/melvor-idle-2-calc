//! Independent count and time checks for a stocked recipe with two suppliers.
use super::*;
use mi2_sim::chain::ObjectiveMetric;

const TOMATO: &str = "MelvorBase:Tomato";

fn kitchen(drops: u64, bread_first: bool) -> Arc<GameCatalog> {
    let mut cat = two_bread_recipes();
    cat.mining_recipes.clear();
    let inputs = if bread_first {
        [BREAD, CROP]
    } else {
        [CROP, BREAD]
    };
    cat.artisan_recipes
        .insert("MakeMeal".into(), recipe("MakeMeal", &inputs, &[MEAL]));
    if drops > 0 {
        cat.items.insert(TOMATO.into(), item(TOMATO));
        let outputs = [CROP, SEED_BOX, SEED];
        let mut sauce = recipe("MakeSauce", &[TOMATO], &outputs[..=drops as usize]);
        sauce.products[0].quantity = 2;
        cat.artisan_recipes.insert(sauce.id.clone(), sauce);
    }
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    Arc::new(cat)
}

#[test]
fn stock_limits_and_fastest_times_match_integer_recipe_counts() {
    // Ten ready portions, or five tomatoes making two portions each.
    // Each sauce batch also makes zero, one or two inputs for bread.
    // Each recipe takes a second. No other sources, buffs or randomness.
    for (drops, bread_first) in [(0, false), (1, false), (1, true), (2, false), (2, true)] {
        let catalog = kitchen(drops, bread_first);
        for seeds in 0..=6 {
            for boxes in 0..=3 {
                for bread in 0..=2 {
                    let mut profile = PlayerProfile::default();
                    let portions = if drops == 0 { (CROP, 10) } else { (TOMATO, 5) };
                    for (id, count) in [portions, (SEED, seeds), (SEED_BOX, boxes), (BREAD, bread)]
                    {
                        profile.owned_pool.set_bank_quantity(id, count);
                    }
                    let sim = SimRunner::new(catalog.clone(), profile.clone());
                    let mut req = ChainRequest::new(
                        profile,
                        ChainTarget::Item {
                            item_id: MEAL.into(),
                        },
                    );
                    req.objective = ObjectiveMetric::FastestTime;
                    req.stage1_trials = 1;
                    req.stage2_trials = 1;
                    let limit = 10.min(bread + seeds + boxes + 5 * drops);
                    let case = format!(
                        "bread first {bread_first}, {drops} side drops, {bread} bread, {seeds} seeds, {boxes} boxes"
                    );
                    req.mode = CalcMode::MaxFromStock;
                    let stock = sim
                        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                        .unwrap();
                    assert_eq!(stock.output_quantity, limit as f64, "{case}");
                    for goal in 1..=limit + 1 {
                        req.mode = CalcMode::TargetQuantity(goal);
                        let r = sim
                            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                            .unwrap();
                        assert_eq!(
                            r.goal_completed_trials,
                            Some(usize::from(goal <= limit)),
                            "goal {goal}, {case}"
                        );
                        if goal > limit {
                            continue;
                        }
                        let bake = goal.saturating_sub(bread);
                        let sauce = if drops == 0 {
                            0
                        } else {
                            let missing = bake.saturating_sub(seeds + boxes);
                            goal.div_ceil(2).max(missing.div_ceil(drops))
                        };
                        let seconds = (goal + bake + sauce) as f64;
                        assert_eq!(r.output_quantity, goal as f64, "{case}");
                        assert!(
                            (r.wall_clock_hours * 3600. - seconds).abs() < 1e-6,
                            "goal {goal}, {case}, expected {seconds}s, got {}s",
                            r.wall_clock_hours * 3600.
                        );
                    }
                }
            }
        }
    }
}
