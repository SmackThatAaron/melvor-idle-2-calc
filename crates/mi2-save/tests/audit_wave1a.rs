use std::io::Write;

use mi2_data::GameCatalog;
use mi2_save::import_save_bytes;

fn write_7bit_len(out: &mut Vec<u8>, mut len: usize) {
    loop {
        let mut byte = (len & 0x7F) as u8;
        len >>= 7;
        if len != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
}

fn write_dotnet_string(out: &mut Vec<u8>, s: &str) {
    write_7bit_len(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

fn write_region(out: &mut Vec<u8>, payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as i32).to_le_bytes());
    out.extend_from_slice(payload);
}

fn brotli_compress(raw: &[u8]) -> Vec<u8> {
    let mut compressed = Vec::new();
    {
        let mut writer = brotli::CompressorWriter::new(&mut compressed, 4096, 5, 22);
        writer.write_all(raw).expect("compress write");
        writer.flush().expect("compress flush");
    }
    compressed
}

fn build_header_v34(name: &str) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&34i32.to_le_bytes());
    buf.extend_from_slice(&[
        0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x2d, 0x2e, 0x2f,
        0x30,
    ]);
    write_dotnet_string(&mut buf, name);
    write_dotnet_string(&mut buf, "MelvorBase:Standard");
    buf.extend_from_slice(&0i64.to_le_bytes());
    write_dotnet_string(&mut buf, "Woodcutting");
    write_dotnet_string(&mut buf, "res://icon.png");
    write_dotnet_string(&mut buf, "Normal Tree");
    write_dotnet_string(&mut buf, "res://tree.png");
    buf.extend_from_slice(&1i32.to_le_bytes());
    buf.extend_from_slice(&0i64.to_le_bytes());
    buf.extend_from_slice(&0i64.to_le_bytes());
    buf.push(0u8); // isDemo = false
    buf
}

#[test]
fn test_aud_data_03_saturating_addition_prevents_overflow_on_equipped_and_toolbelt() {
    let mut raw = build_header_v34("SaturatingHero");
    let mut entities: Vec<(&str, Vec<u8>)> = Vec::new();

    // Combat Equipment: 3 slots each holding i32::MAX of MegaAmmo (sum > u32::MAX)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Equipment");
        let mut eq = Vec::new();
        eq.extend_from_slice(&3i32.to_le_bytes());
        for slot_id in ["MelvorBase:Slot1", "MelvorBase:Slot2", "MelvorBase:Slot3"] {
            write_dotnet_string(&mut eq, slot_id);
            let mut slot = Vec::new();
            slot.extend_from_slice(&i32::MAX.to_le_bytes());
            slot.push(0u8); // isOccupied = false
            slot.push(1u8); // hasEquipped = true
            write_dotnet_string(&mut slot, "MelvorBase:MegaAmmo");
            write_region(&mut eq, &slot);
        }
        eq.extend_from_slice(&0i32.to_le_bytes()); // loadoutCount
        write_region(&mut ent, &eq);
        entities.push(("MelvorBase:Combat", ent));
    }

    // Woodcutting Toolbelt: 3 slots each holding i32::MAX of MegaTool (sum > u32::MAX)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Toolbelt");
        let mut tb = Vec::new();
        tb.extend_from_slice(&3i32.to_le_bytes());
        for slot_id in ["MelvorBase:Tb1", "MelvorBase:Tb2", "MelvorBase:Tb3"] {
            write_dotnet_string(&mut tb, slot_id);
            let mut slot = Vec::new();
            slot.extend_from_slice(&i32::MAX.to_le_bytes());
            slot.push(1u8); // hasEquipped = true
            write_dotnet_string(&mut slot, "MelvorBase:MegaTool");
            write_region(&mut tb, &slot);
        }
        tb.extend_from_slice(&0i32.to_le_bytes());
        write_region(&mut ent, &tb);
        entities.push(("MelvorBase:Woodcutting", ent));
    }

    // Bank Inventory: 2 stacks of i32::MAX of MegaBankItem
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Inventory");
        let mut inv = Vec::new();
        inv.extend_from_slice(&0i32.to_le_bytes()); // defaultNewItemTab
        inv.extend_from_slice(&1i32.to_le_bytes()); // tabCount
        inv.extend_from_slice(&100i32.to_le_bytes());
        inv.extend_from_slice(&0i32.to_le_bytes());
        inv.extend_from_slice(&i32::MAX.to_le_bytes());
        inv.push(1u8);
        inv.push(1u8);
        inv.extend_from_slice(&2i32.to_le_bytes()); // stackCount = 2
        for _ in 0..2 {
            inv.extend_from_slice(&i32::MAX.to_le_bytes());
            inv.push(0u8); // isPlaceholder
            inv.push(0u8); // isLocked
            write_dotnet_string(&mut inv, "MelvorBase:MegaBankItem");
        }
        write_dotnet_string(&mut inv, "Main");
        inv.extend_from_slice(&0i32.to_le_bytes()); // tagCount
        inv.push(0u8); // hasIcon
        write_region(&mut ent, &inv);
        entities.push(("MelvorBase:Bank", ent));
    }

    raw.extend_from_slice(&(entities.len() as i32).to_le_bytes());
    for (id, body) in entities {
        write_dotnet_string(&mut raw, id);
        write_region(&mut raw, &body);
    }

    let result =
        import_save_bytes(&brotli_compress(&raw), &GameCatalog::default()).expect("import ok");
    assert_eq!(
        result.profile.equipped_items.get("MelvorBase:MegaAmmo"),
        Some(&u32::MAX)
    );
    assert_eq!(
        result
            .profile
            .equipped_toolbelt_items
            .get("MelvorBase:MegaTool"),
        Some(&u32::MAX)
    );
    assert_eq!(
        result
            .profile
            .owned_pool
            .bank_quantity("MelvorBase:MegaBankItem"),
        (i32::MAX as u64) * 2
    );
}

#[test]
fn test_aud_data_04_ranching_sanitizes_non_finite_and_negative_f64_fields() {
    fn write_stopped_timer(bytes: &mut Vec<u8>) {
        bytes.push(1);
        bytes.extend_from_slice(&0i32.to_le_bytes());
        bytes.extend_from_slice(&7200i32.to_le_bytes());
        bytes.extend_from_slice(&0i32.to_le_bytes());
    }

    fn build_land(
        maintenance: f64,
        hunger: f64,
        safety: f64,
        satisfaction: f64,
        lifespan_ticks: f64,
        variant_ticks: f64,
        pet_ticks: f64,
    ) -> Vec<u8> {
        let mut land = vec![1u8, 1u8]; // purchased=true, hasEnclosure=true
        write_dotnet_string(&mut land, "Hive");
        let mut enclosure = vec![0u8; 21]; // v34 queued BreedTimer
        enclosure.extend_from_slice(&maintenance.to_le_bytes());
        enclosure.extend_from_slice(&1i32.to_le_bytes()); // animalCount = 1
        write_dotnet_string(&mut enclosure, "Bee");
        let mut animal = vec![0u8]; // isSick = false
        animal.extend_from_slice(&hunger.to_le_bytes());
        animal.extend_from_slice(&safety.to_le_bytes());
        animal.extend_from_slice(&satisfaction.to_le_bytes());
        animal.push(0u8); // wantsPets = false
        animal.extend_from_slice(&0i32.to_le_bytes()); // petCount = 0
        write_dotnet_string(&mut animal, ""); // variantId
        animal.extend_from_slice(&0i32.to_le_bytes()); // treatCount = 0
        animal.extend_from_slice(&lifespan_ticks.to_le_bytes());
        animal.extend_from_slice(&variant_ticks.to_le_bytes());
        animal.extend_from_slice(&pet_ticks.to_le_bytes());
        write_region(&mut enclosure, &animal);
        enclosure.extend_from_slice(&0i32.to_le_bytes()); // autoBuyCount
        enclosure.extend_from_slice(&[0u8; 21]); // v34 queued CustomTickTimer
        enclosure.extend_from_slice(&0i32.to_le_bytes()); // upgradeCount
        write_region(&mut land, &enclosure);
        land
    }

    let mut raw = build_header_v34("RanchSanitize");
    let mut passive = Vec::new();
    for _ in 0..4 {
        write_stopped_timer(&mut passive);
    }
    passive.extend_from_slice(&[0u8; 9]); // 9 tutorial booleans
    passive.extend_from_slice(&0i64.to_le_bytes()); // LandTimerQueue
    passive.extend_from_slice(&2i32.to_le_bytes()); // landCount = 2

    write_dotnet_string(&mut passive, "NonFiniteLand");
    write_region(
        &mut passive,
        &build_land(
            f64::NAN,
            f64::INFINITY,
            f64::NAN,
            f64::NEG_INFINITY,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ),
    );

    write_dotnet_string(&mut passive, "NegativeLand");
    write_region(
        &mut passive,
        &build_land(-3.5, -2.0, -1.0, -0.25, 12.0, 6.0, -1.0),
    );

    passive.extend_from_slice(&[0u8; 8]); // variant log + blacklist counts

    let mut entity = 1i32.to_le_bytes().to_vec();
    write_dotnet_string(&mut entity, "Passive");
    write_region(&mut entity, &passive);

    raw.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut raw, "MelvorBase:Ranching");
    write_region(&mut raw, &entity);

    let result =
        import_save_bytes(&brotli_compress(&raw), &GameCatalog::default()).expect("import ok");
    let snapshot = result
        .profile
        .ranching
        .snapshot
        .as_ref()
        .expect("ranching snapshot");

    let nf_land = &snapshot.lands["NonFiniteLand"];
    assert_eq!(nf_land.maintenance, 0.0);
    let nf_animal = &nf_land.animals[0];
    assert_eq!(nf_animal.hunger, 0.0);
    assert_eq!(nf_animal.safety, 0.0);
    assert_eq!(nf_animal.satisfaction, 0.0);
    assert_eq!(nf_animal.lifespan_ticks, 0.0);
    assert_eq!(nf_animal.variant_ticks, 0.0);
    assert_eq!(nf_animal.pet_ticks, 0.0);

    let neg_land = &snapshot.lands["NegativeLand"];
    assert_eq!(neg_land.maintenance, 0.0);
    let neg_animal = &neg_land.animals[0];
    assert_eq!(neg_animal.hunger, 0.0);
    assert_eq!(neg_animal.safety, 0.0);
    assert_eq!(neg_animal.satisfaction, -0.25);
    assert_eq!(neg_animal.lifespan_ticks, 12.0);
    assert_eq!(neg_animal.variant_ticks, 6.0);
    assert_eq!(neg_animal.pet_ticks, -1.0);

    // Must serialize and roundtrip cleanly without NaN/Infinity becoming JSON null
    let json = serde_json::to_string(&result.profile.ranching).expect("serialize ranching");
    assert_eq!(
        result.profile.ranching,
        serde_json::from_str(&json).expect("deserialize ranching")
    );
}
