use mi2_data::load_catalog_from_str;
use mi2_save::import_save_bytes;
use serde_json::json;
use std::io::Write;

fn save(version: i32, entries: &[(&str, i32)]) -> Vec<u8> {
    fn string(out: &mut Vec<u8>, s: &str) {
        assert!(s.len() < 128);
        out.push(s.len() as u8);
        out.extend(s.as_bytes());
    }
    fn region(out: &mut Vec<u8>, data: &[u8]) {
        out.extend((data.len() as i32).to_le_bytes());
        out.extend(data);
    }
    let mut raw = version.to_le_bytes().to_vec();
    raw.extend([0; 16]); // UUID
    string(&mut raw, "Synthetic");
    string(&mut raw, "MelvorBase:Standard");
    raw.extend([0; 8]); // timestamp
    for _ in 0..if version < 9 { 1 } else { 4 } {
        string(&mut raw, "");
    }
    raw.extend(1i32.to_le_bytes());
    raw.extend(100i64.to_le_bytes());
    raw.extend(0i64.to_le_bytes());
    if version >= 24 {
        raw.push(0);
    }
    raw.extend(1i32.to_le_bytes());
    string(&mut raw, "MelvorBase:Shop");
    let mut entity = 1i32.to_le_bytes().to_vec();
    string(&mut entity, "Shop");
    let mut shop = vec![0; 11]; // three flags and two i32 settings
    shop.extend((entries.len() as i32).to_le_bytes());
    for (id, count) in entries {
        shop.extend(count.to_le_bytes());
        string(&mut shop, id);
    }
    region(&mut entity, &shop);
    region(&mut raw, &entity);
    let mut compressed = Vec::new();
    {
        let mut writer = brotli::CompressorWriter::new(&mut compressed, 4096, 5, 22);
        writer.write_all(&raw).unwrap();
    }
    compressed
}

#[test]
fn retired_tools_refund_once_and_current_purchases_keep_saved_counts() {
    let data = json!({"Namespace":"MelvorBase","Objects":{"Item":[{"Id":"CopperBar","DisplayName":"Copper Bar"}],
        "Currency":[{"Id":"GoldPieces","DisplayName":"GP"}],
        "ShopPurchase":[
        {"Id":"CopperAxeHead","DisplayName":"Copper Axe Head","Subcategory":"MelvorBase:WoodcuttingTools","DefaultBuyLimit":1}
    ]}});
    let catalog = load_catalog_from_str(&data.to_string(), "", Default::default()).unwrap();
    let bytes = save(
        34,
        &[
            ("MelvorBase:CopperAxe", 2),
            ("MelvorBase:CopperAxeHead", 3),
            ("MelvorBase:AutoEat2", 0),
        ],
    );
    let p = import_save_bytes(&bytes, &catalog).unwrap().profile;
    assert_eq!(p.shop_purchase_count("MelvorBase:CopperAxeHead"), 3);
    assert_eq!(p.shop_purchase_count("MelvorBase:AutoEat2"), 0);
    assert_eq!(p.shop_purchase_count("MelvorBase:CopperAxe"), 0);
    assert_eq!(p.owned_pool.bank_quantity("MelvorBase:CopperBar"), 25);
    assert_eq!(p.owned_pool.currency("MelvorBase:GoldPieces"), 2100);
}

#[test]
fn sprinkler_reimbursement_ends_at_alpha_0_5_3_and_keeps_unlock() {
    let data = json!({"Namespace":"MelvorBase","Objects":{"ShopPurchase":[
        {"Id":"SprinklersI","DisplayName":"Sprinklers","Subcategory":"MelvorBase:Farming"}
    ]}});
    let catalog = load_catalog_from_str(&data.to_string(), "", Default::default()).unwrap();
    for (version, gp) in [(5, 1_000_100), (6, 100), (34, 100)] {
        let p = import_save_bytes(&save(version, &[("MelvorBase:SprinklersI", 1)]), &catalog)
            .unwrap()
            .profile;
        assert_eq!(p.shop_purchase_count("MelvorBase:SprinklersI"), 1);
        assert_eq!(p.owned_pool.currency("MelvorBase:GoldPieces"), gp);
    }
}

#[test]
#[ignore = "requires MI2_BASE_JSON pointing to the extracted local catalog"]
fn retired_tool_refunds_match_raw_costs_after_live_filtering() {
    let data = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    let catalog = load_catalog_from_str(&data, "", Default::default()).unwrap();
    let raw: serde_json::Value = serde_json::from_str(&data).unwrap();
    let mut checked = 0;
    for row in raw["Objects"]["ShopPurchase"].as_array().unwrap() {
        let id = row["Id"].as_str().unwrap();
        if !["Axe", "Pickaxe", "FishingRod"]
            .iter()
            .any(|s| id.ends_with(s))
        {
            continue;
        }
        let key = format!("MelvorBase:{id}");
        assert!(!catalog.shop_purchases.contains_key(&key));
        let p = import_save_bytes(&save(34, &[(&key, 1)]), &catalog)
            .unwrap()
            .profile;
        let item = &row["Costs"]["Items"][0];
        assert_eq!(
            p.owned_pool.bank_quantity(item["Item"].as_str().unwrap()),
            item["Quantity"].as_u64().unwrap()
        );
        assert_eq!(
            p.owned_pool.currency("MelvorBase:GoldPieces"),
            100 + row["Costs"]["Currencies"][0]["Quantity"].as_i64().unwrap()
        );
        checked += 1;
    }
    assert_eq!(checked, 24);
}
