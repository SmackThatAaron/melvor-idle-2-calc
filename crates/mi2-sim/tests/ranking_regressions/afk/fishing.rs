use super::*;
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
use mi2_data::{FishingBaitCapability, FishingRecipe, WeightedItemDrop};
use mi2_sim::schedule::AfkScheduleReport;

const FISHING: &str = "MelvorBase:Fishing";
const BAIT: &str = "Test:Worm";

fn fish(mode: DepletionMode, held: u64, potion: bool, valid: bool) -> AfkScheduleReport {
    let mut c = shop_catalog();
    let mut bait = item(BAIT);
    if valid {
        bait.capabilities.fishing_bait = Some(FishingBaitCapability { bonuses: None });
    }
    c.items.insert(BAIT.into(), bait);
    c.shop_purchases.get_mut("order").unwrap().provides.items[0].item_id = BAIT.into();
    c.fishing_recipes.insert(
        "Spot".into(),
        FishingRecipe {
            id: "Spot".into(),
            display_name: "Spot".into(),
            icon: String::new(),
            location: "Sea".into(),
            subcategory: None,
            base_experience: 10.,
            base_min_interval: 1000.,
            base_max_interval: 1000.,
            fish_chance: 1.,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: BAR.into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.,
            }],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut p = PlayerProfile::default();
    p.owned_pool.set_currency(GP, 10);
    p.owned_pool.set_bank_quantity(BAIT, held);
    let kit = p.skill_loadouts.entry(FISHING.into()).or_default();
    kit.bait = Some(ConsumableSlotConfig::new(BAIT, mode));
    if potion {
        c.items.insert("Potion".into(), item("Potion"));
        p.owned_pool.set_bank_quantity("Potion", 10);
        kit.potion = Some(ConsumableSlotConfig::new("Potion", DepletionMode::Deplete));
    }
    c.acquisition_index = AcquisitionIndex::build(&c);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let mut req = ChainRequest::new(
        p,
        ChainTarget::SkillAction(SkillActionTarget::Fishing {
            recipe_id: "Spot".into(),
            priority_product_id: None,
        }),
    );
    req.mode = CalcMode::AfkSchedule;
    req.stage1_trials = 8;
    req.fund_gp = true;
    runner
        .optimize_afk_schedule(
            &req,
            &AfkSchedule::Repeating(vec![6. / 3600.]),
            &SimJobToken::new(),
        )
        .unwrap()
}

#[test]
fn fishing_bait_is_counted_in_the_whole_afk_order() {
    for (mode, held, potion) in [
        (DepletionMode::SelfSustain, 0, true),
        (DepletionMode::Deplete, 1, false),
        (DepletionMode::Deplete, 6, false),
    ] {
        let r = fish(mode, held, potion, true);
        let b = &r.blocks[0];
        assert_eq!(b.completed_actions, 6.);
        let supplies = b
            .supplies
            .as_ref()
            .expect("bait required for six baited catches");
        assert_eq!(supplies.recommended.get(BAIT), Some(&6), "{supplies:?}");
        assert_eq!(supplies.mean.get(BAIT), Some(&6));
        assert_eq!(supplies.available[BAIT], held);
        assert_eq!(supplies.covered, supplies.trials);
        assert!(supplies.meets_target);
        if held < 6 {
            assert_eq!(supplies.prep_spent.get(GP), Some(&10), "{supplies:?}");
        }
        if potion {
            assert_eq!(supplies.recommended["Potion"], 6);
            assert!(!r.shop_orders.is_empty());
            assert_eq!(supplies.stocked_starts, supplies.replay_trials);
        }
    }
}

#[test]
fn missing_optional_or_incompatible_bait_is_never_an_afk_obligation() {
    for (held, valid) in [(0, true), (6, false)] {
        let r = fish(DepletionMode::Deplete, held, false, valid);
        let b = &r.blocks[0];
        assert_eq!(b.completed_actions, 6.);
        assert!(
            b.supplies
                .as_ref()
                .is_none_or(|s| !s.recommended.contains_key(BAIT))
        );
        assert!(r.shop_orders.is_empty());
        // The separate P90 table can show how many an empty optional
        // slot would use if stocked. An incompatible item never applies.
        if !valid {
            assert!(b.stock_requirements.iter().all(|s| s.item_id != BAIT));
        }
        assert_eq!(b.net_gp, 6.);
    }
}
