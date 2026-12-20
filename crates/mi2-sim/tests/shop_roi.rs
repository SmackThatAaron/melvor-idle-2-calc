use mi2_data::{GameCatalog, load_catalog_from_str, profile::PlayerProfile};
use mi2_sim::{
    chain::{ChainTarget, ObjectiveMetric},
    runner::{SimJobToken, SimRunner, UpgradeKind, UpgradeRoiReport, UpgradeRoiRequest},
    skills::SkillActionTarget,
};
use serde_json::json;

const SHOP: &str = "MelvorBase:Sling";
const GP: &str = "MelvorBase:GoldPieces";
const SC: &str = "MelvorBase:SlayerCoins";

fn catalog(linked: bool) -> GameCatalog {
    let bonus = json!({"Stat":{"StatsType":"MelvorBase:ThievingAction","Name":"PercentInterval"},
        "Value":-0.5,"LocalContext":{"Component":{"Entity":"MelvorBase:Thieving","Component":"Action"},
        "Category":if linked {"Placeholder:Placeholder"} else {"MelvorBase:Town"}}});
    let mut data = json!({"Namespace":"MelvorBase","Objects":{
        "ThievingLocation":[{"Id":"Town","DisplayName":"Town","AvailableDistractions":["MelvorBase:Trick"]}],
        "ThievingRecipe":[{"Id":"Citizen","DisplayName":"Citizen","Category":"MelvorBase:Town",
            "RecipeType":"MelvorBase:NPC","Stages":1,"Damage":0,"Perception":0,
            "BaseExperience":10,"BaseInterval":3000,"BaseCurrencyLootChance":1,"BaseCommonLootChance":0,"BaseRareLootChance":0,
            "CurrencyReward":{"Currency":GP,"MinQuantity":10,"MaxQuantity":10}}],
        "ShopPurchase":[{"Id":"Sling","DisplayName":"Sling","Subcategory":"MelvorBase:Test","DefaultBuyLimit":1,
            "Requirements":[{"Type":"MelvorBase:ShopPurchase","Data":{"ShopPurchase":"MelvorBase:First","Amount":1}}],
            "Costs":{"Currencies":[{"Currency":GP,"Quantity":100},{"Currency":SC,"Quantity":20}]}}]
    }});
    if linked {
        data["Objects"]["ThievingDistraction"] = json!([{"Id":"Trick","DisplayName":"Trick",
            "LinkedShopPurchase":SHOP,"Bonuses":[bonus],
            "Requirements":[{"Type":"MelvorBase:ShopPurchase","Data":{"ShopPurchase":SHOP,"Amount":1}}]}]);
    } else {
        data["Objects"]["ShopPurchase"][0]["Provides"] = json!({"Bonuses":{"Component":[bonus]}});
    }
    load_catalog_from_str(&data.to_string(), "", Default::default()).unwrap()
}

fn roi(c: &GameCatalog, p: &PlayerProfile, include_unaffordable: bool) -> UpgradeRoiReport {
    SimRunner::new(c.clone().into(), p.clone())
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: p.clone(),
                target: ChainTarget::SkillAction(SkillActionTarget::Thieving {
                    recipe_id: "MelvorBase:Citizen".into(),
                }),
                objective: ObjectiveMetric::TrueNetGpPerHr,
                use_bank_stock: true,
                include_unaffordable,
                max_results: 5,
                seed: 1,
            },
            &SimJobToken::new(),
        )
        .unwrap()
}

#[test]
fn shop_gates_before_purchase_and_distraction_gates_after() {
    for linked in [true, false] {
        let c = catalog(linked);
        let mut p = PlayerProfile::default();
        p.owned_pool.set_currency(GP, 100);
        p.owned_pool.set_currency(SC, 20);
        assert_eq!(roi(&c, &p, true).candidates_evaluated, 0);
        p.set_shop_purchase("MelvorBase:First", 1);
        let report = roi(&c, &p, false);
        assert_eq!(report.entries.len(), 1, "{report:?}");
        let row = &report.entries[0];
        assert_eq!(
            row.kind,
            if linked {
                UpgradeKind::ThievingDistraction
            } else {
                UpgradeKind::ShopPurchase
            }
        );
        assert!(row.affordable_now && row.delta_xp_per_hr > 0. && row.delta_gp_per_hr > 0.);
        assert_eq!(row.cost_gp, 100.);
        assert!(
            row.cost_label.contains("100 GP")
                && row.cost_label.contains("20 MelvorBase:SlayerCoins")
        );
        assert_eq!(row.payback_hours, None);
        p.set_shop_purchase(SHOP, 1);
        assert_eq!(roi(&c, &p, true).candidates_evaluated, 0);
    }
}

#[test]
fn both_balances_required_even_when_only_gp_is_valued() {
    let mut p = PlayerProfile::default();
    p.set_shop_purchase("MelvorBase:First", 1);
    for (gp, sc) in [(99, 20), (100, 19)] {
        p.owned_pool.set_currency(GP, gp);
        p.owned_pool.set_currency(SC, sc);
        let c = catalog(false);
        assert_eq!(roi(&c, &p, false).candidates_evaluated, 0);
        assert!(!roi(&c, &p, true).entries[0].affordable_now);
    }
}

#[test]
fn missing_link_or_unmet_additional_requirement_never_grants_distraction() {
    let mut c = catalog(true);
    let mut p = PlayerProfile::default();
    p.set_shop_purchase("MelvorBase:First", 1);
    let extra = c.shop_purchases[SHOP].requirements[0].clone();
    c.thieving_distractions
        .get_mut("MelvorBase:Trick")
        .unwrap()
        .requirements
        .push(extra);
    c.shop_purchases.get_mut(SHOP).unwrap().requirements.clear();
    p.set_shop_purchase("MelvorBase:First", 0);
    assert_eq!(roi(&c, &p, true).candidates_evaluated, 0);
    c.shop_purchases.remove(SHOP);
    c.thieving_distractions
        .get_mut("MelvorBase:Trick")
        .unwrap()
        .requirements
        .clear();
    assert_eq!(roi(&c, &p, true).candidates_evaluated, 0);
}

#[test]
fn item_priced_distraction_needs_the_full_bank_stack() {
    let mut c = catalog(true);
    let costs = &mut c.shop_purchases.get_mut(SHOP).unwrap().costs;
    costs.currencies.clear();
    costs.items.push(mi2_data::ItemQty {
        item_id: "MelvorBase:Stone".into(),
        quantity: 50,
    });
    let mut p = PlayerProfile::default();
    p.set_shop_purchase("MelvorBase:First", 1);
    for n in [49, 50] {
        p.owned_pool
            .bank_quantities
            .insert("MelvorBase:Stone".into(), n);
        assert_eq!(roi(&c, &p, false).entries.len(), usize::from(n == 50));
    }
}

#[test]
fn gp_only_payback_uses_incremental_income() {
    let mut c = catalog(false);
    c.shop_purchases
        .get_mut(SHOP)
        .unwrap()
        .costs
        .currencies
        .truncate(1);
    let mut p = PlayerProfile::default();
    p.set_shop_purchase("MelvorBase:First", 1);
    p.owned_pool.set_currency(GP, 100);
    let report = roi(&c, &p, false);
    let row = &report.entries[0];
    assert_eq!(row.payback_hours, Some(100. / row.delta_gp_per_hr));
}
