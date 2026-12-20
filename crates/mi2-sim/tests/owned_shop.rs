use mi2_data::{
    GameCatalog, load_catalog_from_str, profile::PlayerProfile, requirements::requirements_met,
};
use mi2_sim::stats::{ModifierContext, aggregate_stats};
use serde_json::json;

fn fixture() -> GameCatalog {
    let data = json!({"Namespace":"MelvorBase","Objects":{"ShopPurchase":[
        {"Id":"AutoEat2","DisplayName":"AutoEat2","Subcategory":"MelvorBase:Test","DefaultBuyLimit":1,"Requirements":[{"Type":"MelvorBase:Level","Data":{"Component":{"Entity":"MelvorBase:Hitpoints","Component":"Experience"},"Level":40}}],"Provides":{"Bonuses":{"Global":[
            {"StatGroup":"GlobalFlatAutoEatThreshold","Value":0.05},
            {"StatGroup":"GlobalFlatAutoEatEfficiency","Value":0.05}
        ]}}},
        {"Id":"AutoEat3","DisplayName":"AutoEat3","Subcategory":"MelvorBase:Test","Requirements":[{"Type":"MelvorBase:ShopPurchase","Data":{"ShopPurchase":"MelvorBase:AutoEat2","Amount":1}}],"Provides":{"Bonuses":{"Global":[
            {"StatGroup":"GlobalFlatAutoEatThreshold","Value":0.05},
            {"StatGroup":"GlobalFlatAutoEatEfficiency","Value":0.05}
        ]}}},
        {"Id":"CopperPickaxeHead","DisplayName":"CopperPickaxeHead","Subcategory":"MelvorBase:Test","Provides":{"Bonuses":{"Component":[
            {"Stat":{"StatsType":"MelvorBase:MiningAction","Name":"PercentIncreaseRockBreakChance"},"Value":0.25,"LocalContext":{"Component":{"Entity":"MelvorBase:Mining","Component":"Action"},"Category":"MelvorBase:Ore"}}
        ]}}}
    ]}});
    load_catalog_from_str(&data.to_string(), "", Default::default()).unwrap()
}

#[test]
fn owned_tiers_stack_without_rechecking_purchase_gates() {
    let c = fixture();
    let mut p = PlayerProfile::default();
    let next = &c.shop_purchases["MelvorBase:AutoEat3"].requirements;
    assert!(!requirements_met(next, &p, &c));
    for n in 0..=2 {
        if n > 0 {
            p.set_shop_purchase(format!("MelvorBase:AutoEat{}", n + 1), 1);
        }
        assert_eq!(requirements_met(next, &p, &c), n > 0);
        assert!(!requirements_met(
            &c.shop_purchases["MelvorBase:AutoEat2"].requirements,
            &p,
            &c
        ));
        for skill in ["Combat", "Thieving", "Agility"] {
            let ctx = ModifierContext {
                skill_id: Some(format!("MelvorBase:{skill}")),
                ..Default::default()
            };
            let stats = aggregate_stats(&c, &p, &Default::default(), &ctx);
            let food = stats.build_auto_eat_config(&c, &Default::default(), 100.);
            assert!((food.threshold_fraction - (0.25 + 0.05 * f64::from(n))).abs() < 1e-9);
            assert!((food.efficiency - (1. + 0.05 * f64::from(n))).abs() < 1e-9);
        }
    }
}

#[test]
fn counts_scale_only_in_matching_skill_and_category() {
    let c = fixture();
    let mut p = PlayerProfile::default();
    for count in [0, 1, 3] {
        p.set_shop_purchase("MelvorBase:CopperPickaxeHead", count);
        for (skill, category, unit) in [
            ("Mining", "Ore", 0.25),
            ("Mining", "Gem", 0.),
            ("Fishing", "Ore", 0.),
        ] {
            let ctx = ModifierContext {
                skill_id: Some(format!("MelvorBase:{skill}")),
                category_id: Some(format!("MelvorBase:{category}")),
                ..Default::default()
            };
            let stats = aggregate_stats(&c, &p, &Default::default(), &ctx);
            assert_eq!(
                stats.component_value("MelvorBase:MiningAction", "PercentIncreaseRockBreakChance"),
                unit * f64::from(count)
            );
        }
    }
}

#[test]
#[ignore = "requires MI2_BASE_JSON pointing to the extracted local catalog"]
fn local_shop_components_reach_matching_contexts() {
    let data = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    let c = load_catalog_from_str(&data, "", Default::default()).unwrap();
    let mut checked = 0;
    let mut misses = vec![];
    for sp in c.shop_purchases.values() {
        if sp.id == "MelvorBase:UnlockBonfire" {
            continue;
        }
        let Some(bundle) = &sp.provides.bonuses else {
            continue;
        };
        for m in &bundle.component {
            let local = m.local_context.as_ref().unwrap();
            let field = |k: &str| local[k].as_str().map(str::to_owned);
            let ctx = ModifierContext {
                skill_id: local["Component"]["Entity"].as_str().map(str::to_owned),
                category_id: field("Category"),
                subcategory_id: field("Subcategory"),
                recipe_id: field("Recipe"),
                item_id: field("Item"),
                hunting_tool_id: field("Tool"),
                combat_area_id: field("Area"),
                fighting_slayer_task: true,
                ..Default::default()
            };
            let value = |p: &PlayerProfile| {
                aggregate_stats(&c, p, &Default::default(), &ctx)
                    .component_value(&m.stat.stats_type, &m.stat.name)
            };
            let mut p = PlayerProfile::default();
            let before = value(&p);
            p.set_shop_purchase(&sp.id, 1);
            let delta = value(&p) - before;
            if (delta - m.value).abs() > 1e-8 {
                misses.push((&sp.id, &m.stat.name, delta, m.value));
            }
            checked += 1;
        }
    }
    assert_eq!(checked, 363);
    let mut p = PlayerProfile::default();
    p.set_shop_purchase("MelvorBase:AutoEat2", 1);
    p.set_shop_purchase("MelvorBase:AutoEat3", 1);
    p.set_shop_purchase("MelvorBase:GoldSlayerPermit", 1);
    let ctx = ModifierContext {
        skill_id: Some("MelvorBase:Combat".into()),
        ..Default::default()
    };
    let stats = aggregate_stats(&c, &p, &Default::default(), &ctx);
    let food = stats.build_auto_eat_config(&c, &Default::default(), 100.);
    assert_eq!(food.threshold_hp(), 35.);
    assert!((food.efficiency - 1.10).abs() < 1e-9);
    let baseline = aggregate_stats(&c, &PlayerProfile::default(), &Default::default(), &ctx);
    assert_eq!(
        stats.component_value("MelvorBase:Character", "PercentMaxHit"),
        baseline.component_value("MelvorBase:Character", "PercentMaxHit")
    );
    assert!(misses.is_empty(), "{misses:?}");
}
