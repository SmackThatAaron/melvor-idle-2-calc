// Invoked by refresh_live_catalog_audit.py against the current mi2-data library.
use mi2_data::profile::PlayerProfile;

fn main() {
    let filename = std::env::args().nth(1).expect("extracted MelvorBase.json");
    let json = std::fs::read_to_string(filename).expect("read extracted game catalog");
    let catalog = mi2_data::load_catalog_from_str(&json, "", Default::default())
        .expect("load and normalize installed catalog");
    let profile = PlayerProfile::default();

    println!(
        "counts\t{}\t{}",
        catalog.tier1_stats.raw_items, catalog.tier1_stats.live_items
    );
    for id in &catalog.tier1_stats.stripped_items {
        println!("stripped\t{id}");
    }
    for id in catalog.items.keys() {
        println!("live\t{id}");
        for source in catalog
            .acquisition_index
            .sources_for_item(id, &profile, true)
        {
            let quantity = source
                .expected_quantity_per_action
                .map(|value| value.to_string())
                .unwrap_or_default();
            println!(
                "source\t{id}\t{}\t{quantity}\t{}",
                source.source_id,
                source.status.is_unlocked()
            );
        }
    }
}
