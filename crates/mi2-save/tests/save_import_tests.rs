use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use mi2_data::profile::{PlayerProfile, load_profile, save_profile_atomic};
use mi2_data::requirements::{Requirement, RequirementKind, evaluate_requirements};
use mi2_data::{
    CombatStatsBlock, CurrencyQty, EquipmentCapability, EquipmentSlot, GameCatalog, Item,
    ItemCapabilities, Skill, ToolbeltCapability, ToolbeltSlot,
};
use mi2_save::{
    MAX_SUPPORTED_SAVE_VERSION, SaveError, SaveImportResult, discover_local_saves,
    discover_local_saves_in_roots, import_save_bytes, import_save_file,
};
use tempfile::TempDir;

// ==================== Binary Writer Helpers for Synthetic .sav Fixtures ====================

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

/// Simulates Melvor Idle 2's `LocalSaveSource.WriteSaveToId` quirk where
/// `BrotliStream.Flush()` is called and bytes are read BEFORE `Dispose()` writes
/// the terminating `ISLAST` EOF block.
fn brotli_compress_flushed_without_islast(raw: &[u8]) -> Vec<u8> {
    let mut compressed = Vec::new();
    let mut writer = brotli::CompressorWriter::new(&mut compressed, 4096, 5, 22);
    writer.write_all(raw).expect("compress write");
    writer.flush().expect("compress flush");
    // Read the flushed buffer before Drop writes the final ISLAST meta-block.
    let snapshot = writer.get_ref().to_vec();
    std::mem::forget(writer);
    snapshot
}

fn build_synthetic_header(version: i32, name: &str, total_level: i32, gp: i64) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&version.to_le_bytes());
    buf.extend_from_slice(&[
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
        0x01,
    ]);
    write_dotnet_string(&mut buf, name);
    write_dotnet_string(&mut buf, "MelvorBase:Standard");
    buf.extend_from_slice(&0i64.to_le_bytes()); // DateTime.ToBinary()
    if version < 9 {
        write_dotnet_string(&mut buf, "Woodcutting");
    } else {
        write_dotnet_string(&mut buf, "Woodcutting");
        write_dotnet_string(&mut buf, "res://icon.png");
        write_dotnet_string(&mut buf, "Normal Tree");
        write_dotnet_string(&mut buf, "res://tree.png");
    }
    buf.extend_from_slice(&total_level.to_le_bytes());
    buf.extend_from_slice(&gp.to_le_bytes());
    buf.extend_from_slice(&500i64.to_le_bytes()); // slayerCoins
    if version >= 24 {
        buf.push(0u8); // isDemo = false
    }
    buf
}

fn build_synthetic_v34_save_raw() -> Vec<u8> {
    let mut raw = build_synthetic_header(34, "SyntheticHero", 55, 12_345);

    // Entities: Woodcutting, Bank, Shop, Quests, Combat, Hunting, Agility, Astrology, Slayer
    let mut entities: Vec<(&str, Vec<u8>)> = Vec::new();

    // 1. MelvorBase:Woodcutting (Experience + Pets + Toolbelt)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&3i32.to_le_bytes()); // 3 components

        // Experience (v34 -> f64 only = 8 bytes; XP for level 50 = 101_331.0)
        write_dotnet_string(&mut ent, "Experience");
        let exp = 101_331.0f64.to_le_bytes();
        write_region(&mut ent, &exp);

        // Pets
        write_dotnet_string(&mut ent, "Pets");
        let mut pets = Vec::new();
        pets.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut pets, "MelvorBase:WoodcuttingPet");
        let active_pet = vec![
            1u8, // isUnlocked = true
            0u8, // hasActiveGoal = false
            0u8, // hasObtainedInfo = false
        ];
        write_region(&mut pets, &active_pet);
        write_region(&mut ent, &pets);

        // Toolbelt
        write_dotnet_string(&mut ent, "Toolbelt");
        let mut tb = Vec::new();
        tb.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut tb, "MelvorBase:WoodcuttingAxeSlot");
        let mut slot = Vec::new();
        slot.extend_from_slice(&1i32.to_le_bytes()); // qty
        slot.push(1u8); // hasEquipped
        write_dotnet_string(&mut slot, "MelvorBase:BronzeAxe");
        write_region(&mut tb, &slot);
        tb.extend_from_slice(&0i32.to_le_bytes()); // loadoutCount = 0
        write_region(&mut ent, &tb);

        entities.push(("MelvorBase:Woodcutting", ent));
    }

    // 2. MelvorBase:Bank (Inventory + Wallet)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&2i32.to_le_bytes());

        // Inventory
        write_dotnet_string(&mut ent, "Inventory");
        let mut inv = Vec::new();
        inv.extend_from_slice(&0i32.to_le_bytes()); // defaultNewItemTab
        inv.extend_from_slice(&1i32.to_le_bytes()); // tabCount = 1
        // Tab 0 (StackableInventory + BankTabInventory)
        inv.extend_from_slice(&100i32.to_le_bytes()); // maxStacks
        inv.extend_from_slice(&0i32.to_le_bytes()); // minStackQty
        inv.extend_from_slice(&i32::MAX.to_le_bytes()); // maxStackQty
        inv.push(1u8); // allowCombining
        inv.push(0u8); // allowSameItem
        inv.extend_from_slice(&3i32.to_le_bytes()); // stackCount = 3
        // Stack 0: NormalLogs x 250
        inv.extend_from_slice(&250i32.to_le_bytes());
        inv.push(0u8); // isPlaceholder
        inv.push(1u8); // isLocked
        write_dotnet_string(&mut inv, "MelvorBase:NormalLogs");
        // Stack 1: placeholder Shrimp x 0 (should NOT show qty > 0)
        inv.extend_from_slice(&0i32.to_le_bytes());
        inv.push(1u8); // isPlaceholder
        inv.push(1u8); // isLocked
        write_dotnet_string(&mut inv, "MelvorBase:CookedShrimp");
        inv.extend_from_slice(&3i32.to_le_bytes());
        inv.extend_from_slice(&[0, 0]); // ordinary unlocked stack
        write_dotnet_string(&mut inv, "MelvorBase:CopperOre");
        // BankTabInventory trailing fields
        write_dotnet_string(&mut inv, "Main"); // label
        inv.extend_from_slice(&0i32.to_le_bytes()); // tagCount
        inv.push(0u8); // hasIcon (v32+)
        write_region(&mut ent, &inv);

        // Wallet
        write_dotnet_string(&mut ent, "Wallet");
        let mut wallet = Vec::new();
        wallet.extend_from_slice(&2i32.to_le_bytes());
        wallet.extend_from_slice(&12_345i64.to_le_bytes());
        write_dotnet_string(&mut wallet, "MelvorBase:GP");
        wallet.extend_from_slice(&500i64.to_le_bytes());
        write_dotnet_string(&mut wallet, "MelvorBase:SlayerCoins");
        write_region(&mut ent, &wallet);

        entities.push(("MelvorBase:Bank", ent));
    }

    // 3. MelvorBase:Shop (Shop)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Shop");
        let mut shop = Vec::new();
        shop.push(1u8); // showPurchased
        shop.push(1u8); // showLocked
        shop.push(0u8); // holdToBuy
        shop.extend_from_slice(&1i32.to_le_bytes()); // customQuantity
        shop.extend_from_slice(&0i32.to_le_bytes()); // purchaseMode
        shop.extend_from_slice(&1i32.to_le_bytes()); // count
        shop.extend_from_slice(&1i32.to_le_bytes()); // purchaseCount
        write_dotnet_string(&mut shop, "MelvorBase:AutoEat2");
        write_region(&mut ent, &shop);
        entities.push(("MelvorBase:Shop", ent));
    }

    // 4. MelvorBase:Quests (Quests)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Quests");
        let mut quests = Vec::new();
        quests.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut quests, "MelvorBase:MQ1");
        let mut aq = Vec::new();
        aq.extend_from_slice(&3i32.to_le_bytes()); // Claimed
        aq.extend_from_slice(&0i32.to_le_bytes()); // stepCount
        write_region(&mut quests, &aq);
        write_region(&mut ent, &quests);
        entities.push(("MelvorBase:Quests", ent));
    }

    // 5. MelvorBase:Hunting (Journal)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Journal");
        let mut journal = Vec::new();
        journal.extend_from_slice(&2i32.to_le_bytes());
        write_dotnet_string(&mut journal, "MelvorBase:Rabbit");
        let mut entry = Vec::new();
        entry.push(1u8); // isDiscovered
        entry.extend_from_slice(&500.0f64.to_le_bytes()); // journal XP (L10 = 499 -> level 10)
        entry.push(0u8); // hasBestOverall = false
        entry.extend_from_slice(&0.0f64.to_le_bytes());
        entry.extend_from_slice(&0.0f64.to_le_bytes());
        write_region(&mut journal, &entry);
        write_dotnet_string(&mut journal, "MelvorBase:Undiscovered");
        entry.fill(0);
        write_region(&mut journal, &entry);
        journal.extend_from_slice(&0i32.to_le_bytes());
        journal.extend_from_slice(&0i32.to_le_bytes());
        write_region(&mut ent, &journal);
        entities.push(("MelvorBase:Hunting", ent));
    }

    // 6. MelvorBase:Agility (Techniques)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Techniques");
        let mut techs = Vec::new();
        techs.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut techs, "MelvorBase:Climbing");
        let tech_xp = 3_043.0f64.to_le_bytes(); // Agility Technique L10 = 3043
        write_region(&mut techs, &tech_xp);
        write_region(&mut ent, &techs);
        entities.push(("MelvorBase:Agility", ent));
    }

    // 7. MelvorBase:Astrology (Action)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Action");
        let mut astro = Vec::new();
        astro.push(0u8); // ActionComponent.IsStarted
        // TickTimer (13 bytes: bool + i32 + i32 + i32)
        astro.push(0u8);
        astro.extend_from_slice(&0i32.to_le_bytes());
        astro.extend_from_slice(&60i32.to_le_bytes());
        astro.extend_from_slice(&0i32.to_le_bytes());
        astro.push(1u8); // showImage
        astro.push(1u8); // showLines
        astro.extend_from_slice(&1i32.to_le_bytes()); // constellationCount
        write_dotnet_string(&mut astro, "MelvorBase:Deedree");
        let mut c = Vec::new();
        c.extend_from_slice(&420.5f64.to_le_bytes());
        c.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut c, "MelvorBase:DeedreeMinor1");
        c.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut c, "MelvorBase:DeedreeMajor1");
        write_region(&mut astro, &c);
        write_region(&mut ent, &astro);
        entities.push(("MelvorBase:Astrology", ent));
    }

    // 8. MelvorBase:Slayer (Tasks)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Tasks");
        let mut tasks = Vec::new();
        tasks.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut tasks, "MelvorBase:EasySlayerMaster");
        let mut master = Vec::new();
        master.push(1u8); // hasCurrentTask
        write_dotnet_string(&mut master, "MelvorBase:Cow");
        master.extend_from_slice(&30i32.to_le_bytes()); // taskLength
        master.extend_from_slice(&7i32.to_le_bytes()); // taskProgress
        master.push(0u8); // isExtended
        master.push(1u8); // autoSlayer
        master.extend_from_slice(&1i32.to_le_bytes()); // blockSlotCount
        write_dotnet_string(&mut master, "BlockSlot1");
        let mut bslot = Vec::new();
        bslot.push(1u8); // isUnlocked
        bslot.push(1u8); // hasBlockedEnemy
        write_dotnet_string(&mut bslot, "MelvorBase:Goblin");
        write_region(&mut master, &bslot);
        write_region(&mut tasks, &master);
        tasks.push(0u8); // hasRecentMaster
        write_region(&mut ent, &tasks);
        entities.push(("MelvorBase:Slayer", ent));
    }

    raw.extend_from_slice(&(entities.len() as i32).to_le_bytes());
    for (id, body) in entities {
        write_dotnet_string(&mut raw, id);
        write_region(&mut raw, &body);
    }

    raw
}

// ==================== Tests ====================

#[test]
fn test_discover_local_saves_paths() {
    let dir = TempDir::new().expect("temp dir");

    // Synthetic Linux layout: <data_local>/Games By Malcs/Melvor Idle 2/steam/<steamId>/saves/*.sav
    let linux_root = dir.path().join("linux_local_share");
    let linux_saves = linux_root
        .join("Games By Malcs")
        .join("Melvor Idle 2")
        .join("steam")
        .join("76561198000000001")
        .join("saves");
    fs::create_dir_all(&linux_saves).expect("mkdir linux");
    let linux_sav = linux_saves.join("save_11111111-1111-1111-1111-111111111111.sav");
    let linux_bak_dup = linux_saves.join("save_11111111-1111-1111-1111-111111111111.bak");
    fs::write(&linux_sav, brotli_compress(&build_synthetic_v34_save_raw()))
        .expect("write linux sav");
    fs::write(&linux_bak_dup, b"backup bytes").expect("write dup bak");

    // Synthetic Windows layout: <APPDATA>/Games By Malcs/Melvor Idle 2/steam/<steamId>/saves/*.sav
    let windows_root = dir.path().join("windows_appdata_roaming");
    let windows_saves = windows_root
        .join("Games By Malcs")
        .join("Melvor Idle 2")
        .join("steam")
        .join("76561198000000002")
        .join("saves");
    fs::create_dir_all(&windows_saves).expect("mkdir windows");
    let windows_sav = windows_saves.join("save_22222222-2222-2222-2222-222222222222.sav");
    let windows_orphan_bak = windows_saves.join("save_33333333-3333-3333-3333-333333333333.bak");
    fs::write(
        &windows_sav,
        brotli_compress(&build_synthetic_v34_save_raw()),
    )
    .expect("write windows sav");
    fs::write(
        &windows_orphan_bak,
        brotli_compress(&build_synthetic_v34_save_raw()),
    )
    .expect("write orphan bak");

    let discovered = discover_local_saves_in_roots(&[linux_root, windows_root]);

    // Expect linux .sav, windows .sav, and orphan windows .bak (companion linux .bak is skipped)
    let paths: Vec<&Path> = discovered.iter().map(|s| s.path.as_path()).collect();
    assert_eq!(discovered.len(), 3, "discovered saves: {discovered:#?}");
    assert!(paths.contains(&linux_sav.as_path()));
    assert!(paths.contains(&windows_sav.as_path()));
    assert!(paths.contains(&windows_orphan_bak.as_path()));
    assert!(!paths.contains(&linux_bak_dup.as_path()));

    let linux_entry = discovered
        .iter()
        .find(|s| s.path == linux_sav)
        .expect("linux entry");
    assert_eq!(linux_entry.steam_id, "76561198000000001");
    assert!(!linux_entry.is_backup);
    assert_eq!(
        linux_entry
            .header
            .as_ref()
            .map(|h| h.character_name.as_str()),
        Some("SyntheticHero")
    );

    let bak_entry = discovered
        .iter()
        .find(|s| s.path == windows_orphan_bak)
        .expect("orphan bak");
    assert!(bak_entry.is_backup);
    assert_eq!(bak_entry.steam_id, "76561198000000002");
}

#[test]
fn test_import_corrupted_or_unknown_version_save_returns_graceful_error() {
    let catalog = GameCatalog::default();

    // 1. Future save version -> typed SaveError::UnsupportedVersion
    let future_ver = MAX_SUPPORTED_SAVE_VERSION + 100;
    let future_raw = build_synthetic_header(future_ver, "FutureHero", 10, 0);
    let future_bytes = brotli_compress(&future_raw);
    let err = import_save_bytes(&future_bytes, &catalog).expect_err("future version must fail");
    assert!(
        matches!(err, SaveError::UnsupportedVersion { found, .. } if found == future_ver),
        "expected UnsupportedVersion({future_ver}), got {err:?}"
    );

    // 2. Negative / Unknown version (-1) -> typed SaveError::UnsupportedVersion
    let unknown_raw = (-1i32).to_le_bytes().to_vec();
    let unknown_bytes = brotli_compress(&unknown_raw);
    let err = import_save_bytes(&unknown_bytes, &catalog).expect_err("negative version must fail");
    assert!(
        matches!(err, SaveError::UnsupportedVersion { found: -1, .. }),
        "expected UnsupportedVersion(-1), got {err:?}"
    );

    // 3. Garbage non-Brotli bytes -> graceful Decompression error (no panic)
    let garbage = [0xFFu8, 0xFE, 0x00, 0xDE, 0xAD, 0xBE, 0xEF, 0x42];
    let err = import_save_bytes(&garbage, &catalog).expect_err("garbage must fail");
    assert!(
        matches!(err, SaveError::Decompression(_) | SaveError::CorruptData(_)),
        "expected Decompression/CorruptData, got {err:?}"
    );

    // 4. Truncated stream after valid version -> graceful CorruptData error (no panic)
    let truncated_raw = 34i32.to_le_bytes().to_vec();
    let truncated_bytes = brotli_compress(&truncated_raw);
    let err = import_save_bytes(&truncated_bytes, &catalog).expect_err("truncated must fail");
    assert!(
        matches!(err, SaveError::CorruptData(_)),
        "expected CorruptData, got {err:?}"
    );
}

#[test]
fn synthetic_bank_locks_survive_profile_round_trip_without_creating_stock() {
    let bytes = brotli_compress(&build_synthetic_v34_save_raw());
    let profile = import_save_bytes(&bytes, &GameCatalog::default())
        .unwrap()
        .profile;
    assert_eq!(
        profile.locked_bank_items,
        [
            "MelvorBase:NormalLogs".into(),
            "MelvorBase:CookedShrimp".into()
        ]
        .into()
    );
    assert_eq!(profile.owned_pool.bank_quantity("MelvorBase:CopperOre"), 3);
    assert!(!profile.owned_pool.is_owned("MelvorBase:CookedShrimp"));
    assert!(
        profile
            .bank_placeholders
            .contains("MelvorBase:CookedShrimp")
    );
    let mut json = serde_json::to_value(&profile).unwrap();
    let read = |value| serde_json::from_value::<mi2_data::profile::PlayerProfile>(value).unwrap();
    assert_eq!(
        read(json.clone()).locked_bank_items,
        profile.locked_bank_items
    );
    json.as_object_mut().unwrap().remove("locked_bank_items");
    assert!(read(json).locked_bank_items.is_empty());
}

#[test]
fn synthetic_quest_states_survive_import_and_profile_round_trip() {
    const CLAIMABLE: &str = "MelvorBase:ClaimableQuest";
    const CLAIMED: &str = "MelvorBase:ClaimedQuest";
    const ACTIVE: &str = "MelvorBase:ActiveQuest";
    const UNKNOWN: &str = "MelvorBase:UnknownQuest";
    let mut quests = 4i32.to_le_bytes().to_vec();
    for (id, state, steps) in [
        (CLAIMABLE, 2i32, &[2i32][..]),
        (CLAIMED, 3, &[2][..]),
        (ACTIVE, 1, &[2, 1][..]),
        (UNKNOWN, 2, &[][..]),
    ] {
        write_dotnet_string(&mut quests, id);
        let mut quest = state.to_le_bytes().to_vec();
        quest.extend_from_slice(&(steps.len() as i32).to_le_bytes());
        for (idx, step_state) in steps.iter().enumerate() {
            write_dotnet_string(&mut quest, &format!("Step{idx}"));
            let mut step = 0i32.to_le_bytes().to_vec(); // task count
            step.push(1); // visible
            step.extend_from_slice(&step_state.to_le_bytes());
            write_region(&mut quest, &step);
        }
        write_region(&mut quests, &quest);
    }
    let mut entity = 1i32.to_le_bytes().to_vec();
    write_dotnet_string(&mut entity, "Quests");
    write_region(&mut entity, &quests);
    let mut raw = build_synthetic_header(34, "QuestHero", 1, 0);
    raw.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut raw, "MelvorBase:Quests");
    write_region(&mut raw, &entity);
    let bytes = brotli_compress(&raw);

    let decoded = mi2_save::decode_save_bytes(&bytes).unwrap();
    assert_eq!(
        decoded.claimable_quests,
        [CLAIMABLE.into(), UNKNOWN.into()].into()
    );
    assert_eq!(decoded.completed_quests, [CLAIMED.into()].into());
    assert_eq!(decoded.active_quest_steps, [(ACTIVE.into(), 1)].into());

    let mut catalog = mi2_data::load_catalog_from_str(
        r#"{"Namespace":"MelvorBase","Objects":{
            "Quest":[
                {"Id":"ClaimableQuest","DisplayName":"Claimable Quest"},
                {"Id":"ClaimedQuest","DisplayName":"Claimed Quest"},
                {"Id":"ActiveQuest","DisplayName":"Active Quest"}
            ]
        }}"#,
        "",
        Default::default(),
    )
    .unwrap();
    catalog.skills.insert(
        "MelvorBase:Woodcutting".into(),
        Skill {
            id: "MelvorBase:Woodcutting".into(),
            display_name: "Woodcutting".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: Vec::new(),
        },
    );
    let SaveImportResult { profile, warnings } = import_save_bytes(&bytes, &catalog).unwrap();
    assert!(warnings.contains(&format!("Skipped unknown/unreleased quest `{UNKNOWN}`")));
    let mut json = serde_json::to_value(&profile).unwrap();
    let mut restored: PlayerProfile = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(restored.claimable_quests, [CLAIMABLE.into()].into());
    assert_eq!(restored.completed_quests, [CLAIMED.into()].into());
    assert_eq!(restored.active_quest_steps, [(ACTIVE.into(), 1)].into());

    let gate_unlocked = |profile: &PlayerProfile, quest_id: &str| {
        let requirement = Requirement {
            is_or: false,
            kind: RequirementKind::QuestComplete {
                quest_id: quest_id.into(),
            },
        };
        evaluate_requirements(&[requirement], profile, &catalog).is_unlocked()
    };
    assert!(!gate_unlocked(&restored, CLAIMABLE));
    assert!(!gate_unlocked(&restored, ACTIVE));
    assert!(gate_unlocked(&restored, CLAIMED));

    restored.complete_quest(CLAIMABLE);
    restored.complete_quest(ACTIVE);
    assert!(restored.claimable_quests.is_empty());
    assert!(restored.active_quest_steps.is_empty());
    assert!(gate_unlocked(&restored, CLAIMABLE));
    assert!(gate_unlocked(&restored, ACTIVE));

    json.as_object_mut().unwrap().remove("claimable_quests");
    let legacy: PlayerProfile = serde_json::from_value(json).unwrap();
    assert!(legacy.claimable_quests.is_empty());
    assert!(gate_unlocked(&legacy, CLAIMED));
}

#[test]
fn test_import_synthetic_flushed_brotli_without_islast() {
    let catalog = GameCatalog::default();
    let raw = build_synthetic_v34_save_raw();
    let flushed_without_islast = brotli_compress_flushed_without_islast(&raw);

    let SaveImportResult { profile, warnings } =
        import_save_bytes(&flushed_without_islast, &catalog).expect("import flushed brotli");

    assert_eq!(profile.name, "SyntheticHero");
    assert_eq!(profile.skill_level("MelvorBase:Woodcutting"), 50);
    assert_eq!(
        profile.owned_pool.bank_quantity("MelvorBase:NormalLogs"),
        250
    );
    assert_eq!(
        profile.owned_pool.bank_quantity("MelvorBase:CookedShrimp"),
        0
    );
    assert_eq!(profile.owned_pool.currency("MelvorBase:GP"), 12_345);
    assert_eq!(profile.owned_pool.currency("MelvorBase:SlayerCoins"), 500);
    assert_eq!(profile.shop_purchase_count("MelvorBase:AutoEat2"), 1);
    assert!(profile.has_completed_quest("MelvorBase:MQ1"));
    assert!(profile.owned_pets.contains("MelvorBase:WoodcuttingPet"));
    assert_eq!(
        profile.skill_loadouts["MelvorBase:Woodcutting"]
            .toolbelt
            .get("MelvorBase:WoodcuttingAxeSlot")
            .map(String::as_str),
        Some("MelvorBase:BronzeAxe")
    );
    assert_eq!(
        profile.hunting_journal["MelvorBase:Rabbit"].journal_level,
        10
    );
    assert!(!profile.hunting_journal["MelvorBase:Undiscovered"].discovered);
    assert_eq!(profile.agility_techniques["MelvorBase:Climbing"].level, 10);
    assert!(profile.has_astrology_major_node("MelvorBase:DeedreeMajor1"));
    assert!(
        profile.slayer_preferences.masters["MelvorBase:EasySlayerMaster"]
            .blocked_enemies
            .contains("MelvorBase:Goblin")
    );
    assert!(profile.slayer_preferences.masters["MelvorBase:EasySlayerMaster"].auto_slayer);
    let _ = warnings;
}

#[test]
fn test_import_real_local_save() {
    let saves = discover_local_saves();
    let Some(save) = saves.iter().find(|s| !s.is_backup) else {
        // Gracefully skip on CI machines without local Melvor Idle 2 saves.
        return;
    };

    let Ok(install) = mi2_pck::steam::detect_melvor_install(None) else {
        return;
    };

    let cache_dir = TempDir::new().expect("cache temp dir");
    let bundle =
        mi2_pck::extract_game_bundle(&install, cache_dir.path()).expect("extract game bundle");
    let catalog = mi2_data::load_catalog(&bundle).expect("load live catalog");

    // Import live local save directly (strictly read-only; no writes to game dir).
    let SaveImportResult { profile, warnings } =
        import_save_file(&save.path, &catalog).expect("import live local save");

    // Also verify import succeeds on a strictly read-only permissioned copy of the file.
    let ro_dir = TempDir::new().expect("readonly temp dir");
    let ro_copy = ro_dir.path().join("readonly_copy.sav");
    fs::copy(&save.path, &ro_copy).expect("copy save for readonly check");
    let mut perms = fs::metadata(&ro_copy).expect("ro meta").permissions();
    perms.set_readonly(true);
    fs::set_permissions(&ro_copy, perms).expect("set readonly");
    let ro_result = import_save_file(&ro_copy, &catalog).expect("import read-only .sav copy");
    assert_eq!(ro_result.profile.name, profile.name);
    assert_eq!(ro_result.profile.skills.len(), profile.skills.len());

    // Profile identity & exact total level parity with SaveHeader
    assert!(!profile.id.is_empty());
    assert!(!profile.name.is_empty());
    if let Some(header) = &save.header {
        assert_eq!(
            profile.total_level() as i32,
            header.total_level,
            "decoded skill levels must sum exactly to SaveHeader.TotalLevel"
        );
    }

    // Non-empty skills, all valid catalog skill IDs, sane levels
    assert!(!profile.skills.is_empty(), "expected decoded skills");
    for (skill_id, prog) in &profile.skills {
        assert!(
            catalog.skills.contains_key(skill_id),
            "decoded skill `{skill_id}` not in catalog.skills"
        );
        assert!(
            (1..=120).contains(&prog.level),
            "skill `{skill_id}` level out of range: {}",
            prog.level
        );
        assert!(prog.xp >= 0.0);
    }

    // Non-empty bank quantities, valid catalog item IDs
    assert!(
        !profile.owned_pool.bank_quantities.is_empty(),
        "expected non-empty bank quantities"
    );
    for (item_id, qty) in &profile.owned_pool.bank_quantities {
        assert!(*qty > 0, "bank item `{item_id}` should have qty > 0");
        assert!(
            catalog.items.contains_key(item_id),
            "imported bank item `{item_id}` should exist in live catalog"
        );
    }

    // Valid currencies
    assert!(!profile.owned_pool.currencies.is_empty());
    for currency_id in profile.owned_pool.currencies.keys() {
        assert!(
            catalog.currencies.contains_key(currency_id),
            "imported currency `{currency_id}` not in catalog"
        );
    }

    // Valid unlocks across subsystems
    for purchase_id in profile.shop_purchases.keys() {
        assert!(
            catalog.shop_purchases.contains_key(purchase_id),
            "imported shop purchase `{purchase_id}` not in catalog"
        );
    }
    for quest_id in &profile.completed_quests {
        assert!(
            catalog.quests.contains_key(quest_id),
            "imported quest `{quest_id}` not in catalog"
        );
    }
    for pet_id in &profile.owned_pets {
        assert!(
            catalog.pets.contains_key(pet_id),
            "imported pet `{pet_id}` not in catalog"
        );
    }
    for (skill_id, ranks) in &profile.mastery_guild_ranks {
        assert!(catalog.skills.contains_key(skill_id));
        for rank_id in ranks {
            assert!(
                catalog.mastery_guild_ranks.contains_key(rank_id),
                "imported mastery guild rank `{rank_id}` not in catalog"
            );
        }
    }
    for bonus_id in &profile.mastery_guild_bonuses {
        assert!(
            catalog.mastery_guild_bonuses.contains_key(bonus_id),
            "imported mastery guild bonus `{bonus_id}` not in catalog"
        );
    }
    for animal_id in profile.hunting_journal.keys() {
        assert!(
            catalog.hunting_animals.contains_key(animal_id),
            "imported hunting journal animal `{animal_id}` not in catalog"
        );
    }
    for tech_id in profile.agility_techniques.keys() {
        assert!(
            catalog.agility_techniques.contains_key(tech_id),
            "imported agility technique `{tech_id}` not in catalog"
        );
    }
    for (constellation_id, state) in &profile.astrology_constellations {
        assert!(
            catalog
                .astrology_constellations
                .contains_key(constellation_id),
            "imported astrology constellation `{constellation_id}` not in catalog"
        );
        for node_id in state
            .unlocked_minor_nodes
            .iter()
            .chain(state.unlocked_major_nodes.iter())
        {
            assert!(
                catalog.astrology_nodes.contains_key(node_id),
                "imported astrology node `{node_id}` not in catalog"
            );
        }
    }
    for plot_id in &profile.farming.unlocked_plots {
        assert!(
            catalog.farming_plots.contains_key(plot_id),
            "imported farming plot `{plot_id}` not in catalog"
        );
    }
    for land_id in &profile.ranching.unlocked_lands {
        assert!(
            catalog.ranching_lands.contains_key(land_id),
            "imported ranching land `{land_id}` not in catalog"
        );
    }
    for (skill_id, loadout) in &profile.skill_loadouts {
        assert!(
            skill_id == "MelvorBase:Combat" || catalog.skills.contains_key(skill_id),
            "imported loadout skill `{skill_id}` not in catalog"
        );
        for (slot_id, item_id) in &loadout.equipment {
            assert!(catalog.equipment_slots.contains_key(slot_id));
            assert!(catalog.items.contains_key(item_id));
        }
        for (slot_id, item_id) in &loadout.toolbelt {
            assert!(catalog.toolbelt_slots.contains_key(slot_id));
            assert!(catalog.items.contains_key(item_id));
        }
        if let Some(food) = &loadout.food {
            assert!(catalog.items.contains_key(&food.item_id));
        }
        if let Some(potion) = &loadout.potion {
            assert!(catalog.items.contains_key(&potion.item_id));
        }
        for (slot_id, prayer_id) in &loadout.prayers {
            assert!(catalog.prayer_slots.contains_key(slot_id));
            assert!(catalog.prayers.contains_key(prayer_id));
        }
    }

    // Imported profile persists cleanly via atomic save + reload
    assert!(
        profile.hunting_unique_rare_species_found > 0,
        "expected decoded HuntingJournal unique_rare_species_found > 0 on live save"
    );
    assert!(
        !profile.ranching_animal_statistics.is_empty(),
        "expected decoded Ranching::Statistics RanchingAnimalStatistics on live save"
    );
    assert!(
        !profile.simple_statistics.is_empty(),
        "expected decoded SimpleStatistics on live save"
    );
    let profile_dir = TempDir::new().expect("profile dir");
    save_profile_atomic(profile_dir.path(), &profile).expect("save imported profile");
    let reloaded = load_profile(profile_dir.path(), &profile.id).expect("reload imported profile");
    assert_eq!(reloaded, profile);

    // Emit compact diagnostics when run with --nocapture
    let total_level: u32 = profile.skills.values().map(|s| s.level).sum();
    eprintln!(
        "Live save imported: name={} skills={} total_level={} (header={:?}) bank_items={} consumables={} currencies={} shop={} quests={} pets={} mg_ranks={} mg_bonuses={} loadouts={} hunting={} agility_techs={} shortcuts={} astro={} plots={} lands={} slayer_masters={} thieving_distractions={} discovered={} warnings={}",
        profile.name,
        profile.skills.len(),
        total_level,
        save.header.as_ref().map(|h| h.total_level),
        profile.owned_pool.bank_quantities.len(),
        profile.owned_pool.consumable_quantities.len(),
        profile.owned_pool.currencies.len(),
        profile.shop_purchases.len(),
        profile.completed_quests.len(),
        profile.owned_pets.len(),
        profile
            .mastery_guild_ranks
            .values()
            .map(std::collections::BTreeSet::len)
            .sum::<usize>(),
        profile.mastery_guild_bonuses.len(),
        profile.skill_loadouts.len(),
        profile.hunting_journal.len(),
        profile.agility_techniques.len(),
        profile.agility_shortcuts.len(),
        profile.astrology_constellations.len(),
        profile.farming.unlocked_plots.len(),
        profile.ranching.unlocked_lands.len(),
        profile.slayer_preferences.masters.len(),
        profile.thieving_distractions.len(),
        profile.discovered_items.len(),
        warnings.len()
    );

    let _unused: PathBuf = save.path.clone();
}

#[test]
fn test_import_accumulates_stackable_consumables_across_bank_and_multiple_loadouts() {
    let mut catalog = GameCatalog::default();
    for skill_id in ["MelvorBase:Woodcutting", "MelvorBase:Mining"] {
        catalog.skills.insert(
            skill_id.to_string(),
            Skill {
                id: skill_id.to_string(),
                display_name: skill_id.to_string(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: Vec::new(),
            },
        );
    }
    catalog.equipment_slots.insert(
        "MelvorBase:AmmoSlot".to_string(),
        EquipmentSlot {
            id: "MelvorBase:AmmoSlot".to_string(),
            display_name: "Ammo".to_string(),
            fits_type: "Ammo".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    for (slot_id, skill_id) in [
        ("MelvorBase:WcUtilitySlot", "MelvorBase:Woodcutting"),
        ("MelvorBase:MiningUtilitySlot", "MelvorBase:Mining"),
    ] {
        catalog.toolbelt_slots.insert(
            slot_id.to_string(),
            ToolbeltSlot {
                id: slot_id.to_string(),
                display_name: slot_id.to_string(),
                skill_id: Some(skill_id.to_string()),
                fits_type: "Utility".to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }
    catalog.items.insert(
        "MelvorBase:SharedCharge".to_string(),
        Item {
            id: "MelvorBase:SharedCharge".to_string(),
            display_name: "Shared Charge".to_string(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GP".to_string(),
                quantity: 10,
            },
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "Ammo".to_string(),
                    occupies_slots: vec!["MelvorBase:AmmoSlot".to_string()],
                    requirements: Vec::new(),
                    stats: CombatStatsBlock::default(),
                    bonuses: None,
                    can_equip_quantity: true,
                    attacks: Vec::new(),
                    ammo_type: Some("Arrow".to_string()),
                    consumes_on: Vec::new(),
                }),
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "Utility".to_string(),
                    requirements: Vec::new(),
                    bonuses: None,
                    can_equip_quantity: true,
                    consumes_on: Vec::new(),
                }),
                ..ItemCapabilities::default()
            },
            bank_tags: Vec::new(),
            ignore_completion: false,
        },
    );

    let mut raw = build_synthetic_header(34, "MultiSlotHero", 2, 0);
    let mut entities: Vec<(&str, Vec<u8>)> = Vec::new();

    // Bank: 100 SharedCharge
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
        inv.push(0u8);
        inv.extend_from_slice(&1i32.to_le_bytes()); // stackCount = 1
        inv.extend_from_slice(&100i32.to_le_bytes()); // qty = 100
        inv.push(0u8); // isPlaceholder
        inv.push(0u8); // isLocked
        write_dotnet_string(&mut inv, "MelvorBase:SharedCharge");
        write_dotnet_string(&mut inv, "Main");
        inv.extend_from_slice(&0i32.to_le_bytes()); // tagCount
        inv.push(0u8); // hasIcon
        write_region(&mut ent, &inv);
        entities.push(("MelvorBase:Bank", ent));
    }

    // Combat Equipment: 15 SharedCharge in AmmoSlot
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Equipment");
        let mut eq = Vec::new();
        eq.extend_from_slice(&1i32.to_le_bytes()); // slotCount
        write_dotnet_string(&mut eq, "MelvorBase:AmmoSlot");
        let mut slot = Vec::new();
        slot.extend_from_slice(&15i32.to_le_bytes()); // qty = 15
        slot.push(0u8); // isOccupied = false
        slot.push(1u8); // hasEquipped = true
        write_dotnet_string(&mut slot, "MelvorBase:SharedCharge");
        write_region(&mut eq, &slot);
        eq.extend_from_slice(&0i32.to_le_bytes()); // loadoutCount
        write_region(&mut ent, &eq);
        entities.push(("MelvorBase:Combat", ent));
    }

    // Woodcutting Toolbelt: 25 SharedCharge
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Toolbelt");
        let mut tb = Vec::new();
        tb.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut tb, "MelvorBase:WcUtilitySlot");
        let mut slot = Vec::new();
        slot.extend_from_slice(&25i32.to_le_bytes()); // qty = 25
        slot.push(1u8);
        write_dotnet_string(&mut slot, "MelvorBase:SharedCharge");
        write_region(&mut tb, &slot);
        tb.extend_from_slice(&0i32.to_le_bytes());
        write_region(&mut ent, &tb);
        entities.push(("MelvorBase:Woodcutting", ent));
    }

    // Mining Toolbelt: 40 SharedCharge
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Toolbelt");
        let mut tb = Vec::new();
        tb.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut tb, "MelvorBase:MiningUtilitySlot");
        let mut slot = Vec::new();
        slot.extend_from_slice(&40i32.to_le_bytes()); // qty = 40
        slot.push(1u8);
        write_dotnet_string(&mut slot, "MelvorBase:SharedCharge");
        write_region(&mut tb, &slot);
        tb.extend_from_slice(&0i32.to_le_bytes());
        write_region(&mut ent, &tb);
        entities.push(("MelvorBase:Mining", ent));
    }

    raw.extend_from_slice(&(entities.len() as i32).to_le_bytes());
    for (id, body) in entities {
        write_dotnet_string(&mut raw, id);
        write_region(&mut raw, &body);
    }

    let compressed = brotli_compress(&raw);
    let SaveImportResult { profile, warnings } =
        import_save_bytes(&compressed, &catalog).expect("import multi-slot save");
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    assert_eq!(
        profile.owned_pool.bank_quantity("MelvorBase:SharedCharge"),
        100
    );
    // Bank (100) + Combat Ammo (15) + Woodcutting Toolbelt (25) + Mining Toolbelt (40) = 180
    assert_eq!(
        profile
            .owned_pool
            .consumable_quantity("MelvorBase:SharedCharge"),
        180
    );
}

#[test]
fn test_import_farming_plot_states_only_providing_bonus_sets_flag() {
    let catalog = GameCatalog::default();
    let mut raw = build_synthetic_header(34, "FarmerHero", 1, 0);

    let mut ent = Vec::new();
    ent.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut ent, "Passive");

    let mut passive = Vec::new();
    passive.push(0u8); // hasSelectedCategory = false
    passive.extend_from_slice(&9_007_199_254_740_995i64.to_le_bytes()); // PlotTimerQueue (v >= 21)
    passive.extend_from_slice(&6i32.to_le_bytes()); // 6 plots covering states 0..=5

    let write_plot_prefix = |buf: &mut Vec<u8>| {
        buf.extend_from_slice(&[0u8, 0u8, 0u8, 0u8, 0u8]); // isWatered, autoPlant/Harvest/Compost/Water
        buf.push(0u8); // hasSelectedRecipe
        buf.push(0u8); // hasSelectedCompost
        buf.push(0u8); // hasCurrentCompost
    };
    let write_queued_timer_v34 = |buf: &mut Vec<u8>| {
        buf.push(0);
        buf.extend_from_slice(&2i32.to_le_bytes());
        buf.extend_from_slice(&5400i32.to_le_bytes());
        buf.extend_from_slice(&9_007_199_254_741_595i64.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
    };

    // Plot 0: Locked (0)
    write_dotnet_string(&mut passive, "MelvorBase:PlotLocked");
    let mut p0 = Vec::new();
    write_plot_prefix(&mut p0);
    p0.extend_from_slice(&0i32.to_le_bytes());
    write_region(&mut passive, &p0);

    // Plot 1: Empty (1)
    write_dotnet_string(&mut passive, "MelvorBase:PlotEmpty");
    let mut p1 = Vec::new();
    write_plot_prefix(&mut p1);
    p1.extend_from_slice(&1i32.to_le_bytes());
    write_region(&mut passive, &p1);

    // Plot 2: Growing (2)
    write_dotnet_string(&mut passive, "MelvorBase:PlotGrowing");
    let mut p2 = Vec::new();
    write_plot_prefix(&mut p2);
    p2.extend_from_slice(&2i32.to_le_bytes());
    write_dotnet_string(&mut p2, "MelvorBase:Potato");
    write_queued_timer_v34(&mut p2);
    write_region(&mut passive, &p2);

    // Plot 3: Grown (3) — harvestable crop, MUST have providing_bonuses == false
    write_dotnet_string(&mut passive, "MelvorBase:PlotGrown");
    let mut p3 = Vec::new();
    write_plot_prefix(&mut p3);
    p3.extend_from_slice(&3i32.to_le_bytes());
    write_dotnet_string(&mut p3, "MelvorBase:Sugarcane");
    p3.extend_from_slice(&12i32.to_le_bytes()); // product qty
    write_dotnet_string(&mut p3, "MelvorBase:SugarcaneItem");
    p3.extend_from_slice(&0i32.to_le_bytes()); // regrows remaining
    write_region(&mut passive, &p3);

    // Plot 4: Regrowing (4)
    write_dotnet_string(&mut passive, "MelvorBase:PlotRegrowing");
    let mut p4 = Vec::new();
    write_plot_prefix(&mut p4);
    p4.extend_from_slice(&4i32.to_le_bytes());
    write_dotnet_string(&mut p4, "MelvorBase:BerryBush");
    write_queued_timer_v34(&mut p4);
    p4.extend_from_slice(&2i32.to_le_bytes()); // regrows remaining
    write_region(&mut passive, &p4);

    // Plot 5: ProvidingBonus (5) — global-buff crop, MUST have providing_bonuses == true
    write_dotnet_string(&mut passive, "MelvorBase:PlotBonus");
    let mut p5 = Vec::new();
    write_plot_prefix(&mut p5);
    p5.extend_from_slice(&5i32.to_le_bytes());
    write_dotnet_string(&mut p5, "MelvorBase:Sunflower");
    write_queued_timer_v34(&mut p5);
    write_region(&mut passive, &p5);

    write_region(&mut ent, &passive);

    raw.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut raw, "MelvorBase:Farming");
    write_region(&mut raw, &ent);

    let compressed = brotli_compress(&raw);
    let SaveImportResult { profile, warnings } =
        import_save_bytes(&compressed, &catalog).expect("import farming states");
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

    assert!(
        !profile
            .farming
            .unlocked_plots
            .contains("MelvorBase:PlotLocked")
    );
    assert!(
        profile
            .farming
            .unlocked_plots
            .contains("MelvorBase:PlotEmpty")
    );
    assert!(
        profile
            .farming
            .unlocked_plots
            .contains("MelvorBase:PlotGrowing")
    );
    assert!(
        profile
            .farming
            .unlocked_plots
            .contains("MelvorBase:PlotGrown")
    );
    assert!(
        profile
            .farming
            .unlocked_plots
            .contains("MelvorBase:PlotRegrowing")
    );
    assert!(
        profile
            .farming
            .unlocked_plots
            .contains("MelvorBase:PlotBonus")
    );

    use mi2_data::profile::FarmingCrop;
    let plots = &profile.farming.plot_assignments;
    assert_eq!(
        plots["MelvorBase:PlotGrowing"].crop,
        Some(FarmingCrop::Growing { ticks_left: 600 })
    );
    assert_eq!(
        plots["MelvorBase:PlotGrown"].crop,
        Some(FarmingCrop::Ready {
            item_id: "MelvorBase:SugarcaneItem".into(),
            quantity: 12,
            regrows_remaining: 0
        })
    );
    assert_eq!(
        plots["MelvorBase:PlotRegrowing"].crop,
        Some(FarmingCrop::Regrowing {
            ticks_left: 600,
            regrows_remaining: 2
        })
    );
    assert!(plots["MelvorBase:PlotEmpty"].crop.is_none());
    assert!(!profile.farming.plot_assignments["MelvorBase:PlotEmpty"].providing_bonuses);
    assert!(!profile.farming.plot_assignments["MelvorBase:PlotGrowing"].providing_bonuses);
    assert_eq!(
        profile.farming.plot_assignments["MelvorBase:PlotGrown"]
            .recipe_id
            .as_deref(),
        Some("MelvorBase:Sugarcane")
    );
    assert!(
        !profile.farming.plot_assignments["MelvorBase:PlotGrown"].providing_bonuses,
        "FarmingPlotState::Grown (3) must NOT set providing_bonuses = true"
    );
    assert!(!profile.farming.plot_assignments["MelvorBase:PlotRegrowing"].providing_bonuses);
    assert_eq!(
        profile.farming.plot_assignments["MelvorBase:PlotBonus"]
            .recipe_id
            .as_deref(),
        Some("MelvorBase:Sunflower")
    );
    assert!(
        profile.farming.plot_assignments["MelvorBase:PlotBonus"].providing_bonuses,
        "FarmingPlotState::ProvidingBonus (5) must set providing_bonuses = true"
    );
}

#[test]
fn test_wave_a_save_import_lit_lantern_farming_stance_gp_and_mastery_guild_linked_chains() {
    use mi2_data::{
        AttackStance, Currency, MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask,
        WeaponType,
    };

    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(
        "MelvorBase:GoldPieces".to_string(),
        Currency {
            id: "MelvorBase:GoldPieces".to_string(),
            display_name: "Gold Pieces".to_string(),
            display_name_short: "GP".to_string(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    catalog.skills.insert(
        "MelvorBase:Woodcutting".to_string(),
        Skill {
            id: "MelvorBase:Woodcutting".to_string(),
            display_name: "Woodcutting".to_string(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: Vec::new(),
        },
    );
    catalog.skills.insert(
        "MelvorBase:Hunting".to_string(),
        Skill {
            id: "MelvorBase:Hunting".to_string(),
            display_name: "Hunting".to_string(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: Vec::new(),
        },
    );
    catalog.skills.insert(
        "MelvorBase:Ranching".to_string(),
        Skill {
            id: "MelvorBase:Ranching".to_string(),
            display_name: "Ranching".to_string(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: Vec::new(),
        },
    );
    for (slot_id, fits) in [
        ("MelvorBase:Ammo", "MelvorBase:Ammo"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
    ] {
        catalog.equipment_slots.insert(
            slot_id.to_string(),
            EquipmentSlot {
                id: slot_id.to_string(),
                display_name: slot_id.to_string(),
                fits_type: fits.to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }
    catalog.weapon_types.insert(
        "MelvorBase:Melee".to_string(),
        WeaponType {
            id: "MelvorBase:Melee".to_string(),
            display_name: "Melee".to_string(),
            stances: vec!["MelvorBase:Stab".to_string()],
        },
    );
    for (sid, style) in [
        ("MelvorBase:Stab", "MelvorBase:Melee"),
        ("MelvorBase:Accurate", "MelvorBase:Ranged"),
    ] {
        catalog.attack_stances.insert(
            sid.to_string(),
            AttackStance {
                id: sid.to_string(),
                display_name: sid.to_string(),
                icon: String::new(),
                combat_style: style.to_string(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: Vec::new(),
                bonuses: None,
            },
        );
    }
    catalog.items.insert(
        "MelvorBase:IronArrow".to_string(),
        Item {
            id: "MelvorBase:IronArrow".to_string(),
            display_name: "Iron Arrow".to_string(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".to_string(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Ammo".to_string(),
                    occupies_slots: vec!["MelvorBase:Ammo".to_string()],
                    requirements: Vec::new(),
                    stats: CombatStatsBlock::default(),
                    bonuses: None,
                    can_equip_quantity: true,
                    attacks: Vec::new(),
                    ammo_type: Some("MelvorBase:Arrow".to_string()),
                    consumes_on: Vec::new(),
                }),
                ..ItemCapabilities::default()
            },
            bank_tags: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.items.insert(
        "MelvorBase:LitLantern".to_string(),
        Item {
            id: "MelvorBase:LitLantern".to_string(),
            display_name: "Lit Lantern".to_string(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".to_string(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Offhand".to_string(),
                    occupies_slots: vec!["MelvorBase:Offhand".to_string()],
                    requirements: Vec::new(),
                    stats: CombatStatsBlock::default(),
                    bonuses: None,
                    can_equip_quantity: true,
                    attacks: Vec::new(),
                    ammo_type: None,
                    consumes_on: vec![mi2_data::TypedData {
                        kind: "MelvorBase:OnAttack".to_string(),
                        data: serde_json::json!({}),
                    }],
                }),
                ..ItemCapabilities::default()
            },
            bank_tags: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.items.insert(
        "MelvorBase:Compost".to_string(),
        Item {
            id: "MelvorBase:Compost".to_string(),
            display_name: "Compost".to_string(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".to_string(),
                quantity: 1,
            },
            capabilities: ItemCapabilities::default(),
            bank_tags: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.farming_plots.insert(
        "MelvorBase:Allotment1".to_string(),
        mi2_data::FarmingPlot {
            id: "MelvorBase:Allotment1".to_string(),
            display_name: "Allotment 1".to_string(),
            category: "MelvorBase:Allotments".to_string(),
            costs: mi2_data::CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_recipes.insert(
        "MelvorBase:Potato".to_string(),
        mi2_data::FarmingRecipe {
            id: "MelvorBase:Potato".to_string(),
            display_name: "Potato".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 10.0,
            base_interval: 60_000.0,
            product: mi2_data::ItemQty {
                item_id: "MelvorBase:Compost".to_string(),
                quantity: 1,
            },
            ingredients: mi2_data::CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: mi2_data::CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(true),
            can_compost: Some(true),
            attracts_disease: None,
            attracts_pests: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Mastery Guild setup: 3-hop LinkedTask chain (T1 -> T2 -> T3), mismatched goal_id T4,
    // plus Hunting RareSpecies ConditionGoal and RanchingAnimalStatistic ConditionGoal.
    catalog.mastery_guild_categories.insert(
        "MelvorBase:Easy".to_string(),
        MasteryGuildCategory {
            id: "MelvorBase:Easy".to_string(),
            display_name: "Easy".to_string(),
            icon: String::new(),
            base_points: 10,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:WcRank75".to_string(),
        MasteryGuildRank {
            id: "MelvorBase:WcRank75".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            display_name: "WC 75%".to_string(),
            point_percent_required: 0.75,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:WcRank100".to_string(),
        MasteryGuildRank {
            id: "MelvorBase:WcRank100".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            display_name: "WC 100%".to_string(),
            point_percent_required: 1.0,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:T1".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:T1".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            category: "MelvorBase:Easy".to_string(),
            custom_description: None,
            goal: Some(
                serde_json::json!({ "Type": "Goal", "Data": { "Id": "g1", "MaxProgress": 100.0 } }),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:T2".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:T2".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            category: "MelvorBase:Easy".to_string(),
            custom_description: None,
            goal: Some(
                serde_json::json!({ "Type": "Goal", "Data": { "Id": "g2", "MaxProgress": 500.0 } }),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: Some("MelvorBase:T1".to_string()),
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:T3".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:T3".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            category: "MelvorBase:Easy".to_string(),
            custom_description: None,
            goal: Some(serde_json::json!({ "Type": "Goal", "Data": { "Id": "g3", "MaxProgress": 1000.0 } })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: Some("MelvorBase:T2".to_string()),
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:T4_Mismatch".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:T4_Mismatch".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            category: "MelvorBase:Easy".to_string(),
            custom_description: None,
            goal: Some(serde_json::json!({ "Type": "Goal", "Data": { "Id": "g4_new", "MaxProgress": 50.0 } })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:HuntRank100".to_string(),
        MasteryGuildRank {
            id: "MelvorBase:HuntRank100".to_string(),
            skill_id: Some("MelvorBase:Hunting".to_string()),
            display_name: "Hunt 100%".to_string(),
            point_percent_required: 1.0,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:HuntRareTask".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:HuntRareTask".to_string(),
            skill_id: Some("MelvorBase:Hunting".to_string()),
            category: "MelvorBase:Easy".to_string(),
            custom_description: None,
            goal: None,
            condition_goal: Some(serde_json::json!({
                "Type": "MelvorBase:HuntingUniqueRareSpeciesFound",
                "Data": { "Count": 4, "IsOr": false }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:RanchRank100".to_string(),
        MasteryGuildRank {
            id: "MelvorBase:RanchRank100".to_string(),
            skill_id: Some("MelvorBase:Ranching".to_string()),
            display_name: "Ranch 100%".to_string(),
            point_percent_required: 1.0,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:RanchStatTask".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:RanchStatTask".to_string(),
            skill_id: Some("MelvorBase:Ranching".to_string()),
            category: "MelvorBase:Easy".to_string(),
            custom_description: None,
            goal: None,
            condition_goal: Some(serde_json::json!({
                "Type": "MelvorBase:RanchingAnimalStatistic",
                "Data": {
                    "Statistic": "MelvorBase:RanchingAnimalTimeSpentAliveStatistic",
                    "Animal": "MelvorBase:Chicken",
                    "Value": 500.0,
                    "IsOr": false
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // Build synthetic v34 save with GP=77_777 in header (no Wallet -> GoldPieces fallback),
    // Ammo + Offhand LitLantern, unarmed Combat::Player with only Ranged stance saved,
    // Empty watered Farming plot with selected_recipe/selected_compost, HuntingJournal rare=4/coll=2,
    // Ranching::Statistics with Chicken time alive = 750.0, and WC MasteryGuild tasks.
    let mut raw = build_synthetic_header(34, "WaveAHero", 10, 77_777);
    let mut entities: Vec<(&str, Vec<u8>)> = Vec::new();

    // 1. Combat (Equipment: Ammo=IronArrow x200, Offhand=LitLantern x30; Player: only Ranged stance)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&2i32.to_le_bytes());

        write_dotnet_string(&mut ent, "Equipment");
        let mut eq = Vec::new();
        eq.extend_from_slice(&2i32.to_le_bytes());
        // Ammo first
        write_dotnet_string(&mut eq, "MelvorBase:Ammo");
        let mut s1 = Vec::new();
        s1.extend_from_slice(&200i32.to_le_bytes());
        s1.push(0u8);
        s1.push(1u8);
        write_dotnet_string(&mut s1, "MelvorBase:IronArrow");
        write_region(&mut eq, &s1);
        // Offhand LitLantern second (would previously overwrite combat_loadout.ammo!)
        write_dotnet_string(&mut eq, "MelvorBase:Offhand");
        let mut s2 = Vec::new();
        s2.extend_from_slice(&30i32.to_le_bytes());
        s2.push(0u8);
        s2.push(1u8);
        write_dotnet_string(&mut s2, "MelvorBase:LitLantern");
        write_region(&mut eq, &s2);
        write_region(&mut ent, &eq);

        write_dotnet_string(&mut ent, "Player");
        let mut pl = Vec::new();
        write_region(&mut pl, &37i32.to_le_bytes()); // GlobalHealth
        write_region(&mut pl, &[]); // Ward
        write_region(&mut pl, &[]); // TurnTimer
        pl.extend_from_slice(&0i32.to_le_bytes()); // TurnKind = Idle
        pl.push(0u8); // isExecuting
        pl.extend_from_slice(&0i32.to_le_bytes()); // lastAttackDmg
        pl.extend_from_slice(&0i64.to_le_bytes()); // currentTick
        pl.extend_from_slice(&0i32.to_le_bytes()); // damagedByStancesCount
        pl.push(0u8); // armourBroken
        pl.extend_from_slice(&1i32.to_le_bytes()); // selectedStances count = 1
        write_dotnet_string(&mut pl, "MelvorBase:Accurate"); // WeaponType (Ranged)
        write_dotnet_string(&mut pl, "MelvorBase:Accurate"); // AttackStance (Ranged)
        write_region(&mut ent, &pl);

        entities.push(("MelvorBase:Combat", ent));
    }

    // 2. Farming (Empty watered plot with selected_recipe & selected_compost, NO current_compost)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Passive");
        let mut passive = Vec::new();
        passive.push(0u8);
        passive.extend_from_slice(&0i64.to_le_bytes());
        passive.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut passive, "MelvorBase:Allotment1");
        let mut p = Vec::new();
        p.push(1u8); // is_watered = true
        p.extend_from_slice(&[1u8, 0u8, 1u8, 0u8]); // auto_plant, auto_harvest, auto_compost, auto_water
        p.push(1u8);
        write_dotnet_string(&mut p, "MelvorBase:Potato"); // selected_recipe
        p.push(1u8);
        write_dotnet_string(&mut p, "MelvorBase:Compost"); // selected_compost
        p.push(0u8); // has_current_compost = false
        p.extend_from_slice(&1i32.to_le_bytes()); // state_kind = 1 (Empty)
        write_region(&mut passive, &p);
        write_region(&mut ent, &passive);
        entities.push(("MelvorBase:Farming", ent));
    }

    // 3. Hunting (Journal trailing rare=4, collectables=2)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Journal");
        let mut j = Vec::new();
        j.extend_from_slice(&0i32.to_le_bytes());
        j.extend_from_slice(&4i32.to_le_bytes()); // unique_rare_species_found
        j.extend_from_slice(&2i32.to_le_bytes()); // unique_collectables_found
        write_region(&mut ent, &j);
        entities.push(("MelvorBase:Hunting", ent));
    }

    // 4. Ranching (Statistics: SimpleStat + RanchingAnimalStatistics)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "Statistics");
        let mut st = Vec::new();
        // SimpleStatistics (1 entry)
        st.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut st, "MelvorBase:TestSimpleStat");
        write_region(&mut st, &42.5f64.to_le_bytes());
        // ItemStatistics (0) + CurrencyStatistics (0)
        st.extend_from_slice(&0i32.to_le_bytes());
        st.extend_from_slice(&0i32.to_le_bytes());
        // RanchingAnimalStatistics (1 stat with 1 entry)
        st.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut st, "MelvorBase:RanchingAnimalTimeSpentAliveStatistic");
        let mut body = Vec::new();
        body.extend_from_slice(&1i32.to_le_bytes());
        body.extend_from_slice(&750.0f64.to_le_bytes());
        write_dotnet_string(&mut body, "MelvorBase:Chicken");
        write_region(&mut st, &body);
        write_region(&mut ent, &st);
        entities.push(("MelvorBase:Ranching", ent));
    }

    // 5. Woodcutting (MasteryGuild: T1 has progress=1200/complete=true -> propagates T1->T2->T3;
    //    T4_Mismatch has mismatched goal_id "g4_old" so resets and stays incomplete!)
    {
        let mut ent = Vec::new();
        ent.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut ent, "MasteryGuild");
        let mut mg = Vec::new();
        mg.push(0u8); // hasSelectedCategory
        mg.extend_from_slice(&2i32.to_le_bytes()); // 2 saved tasks (T1 and T4_Mismatch)
        // T1
        write_dotnet_string(&mut mg, "MelvorBase:T1");
        let mut t1 = Vec::new();
        t1.push(1u8); // has_active_goal
        write_dotnet_string(&mut t1, "g1");
        let mut g1 = Vec::new();
        g1.extend_from_slice(&1200.0f64.to_le_bytes());
        g1.push(1u8); // complete
        g1.push(0u8); // active
        write_region(&mut t1, &g1);
        t1.push(0u8); // trigger_goal_met
        write_region(&mut mg, &t1);
        // T4_Mismatch
        write_dotnet_string(&mut mg, "MelvorBase:T4_Mismatch");
        let mut t4 = Vec::new();
        t4.push(1u8);
        write_dotnet_string(&mut t4, "g4_old"); // mismatch vs "g4_new"!
        let mut g4 = Vec::new();
        g4.extend_from_slice(&999.0f64.to_le_bytes());
        g4.push(1u8); // would be complete if goal_id wasn't checked!
        g4.push(0u8);
        write_region(&mut t4, &g4);
        t4.push(0u8);
        write_region(&mut mg, &t4);
        write_region(&mut ent, &mg);
        entities.push(("MelvorBase:Woodcutting", ent));
    }

    raw.extend_from_slice(&(entities.len() as i32).to_le_bytes());
    for (id, body) in entities {
        write_dotnet_string(&mut raw, id);
        write_region(&mut raw, &body);
    }

    let compressed = brotli_compress(&raw);
    let SaveImportResult { profile, warnings } =
        import_save_bytes(&compressed, &catalog).expect("import Wave A synthetic save");
    assert_eq!(profile.current_hp, Some(37.0));
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

    // Store the fallback once. Readers using either spelling share that balance.
    let wallet = &profile.owned_pool.currencies;
    assert_eq!(wallet.get("MelvorBase:GoldPieces"), Some(&77_777));
    assert!(!wallet.contains_key("MelvorBase:GP"));
    assert_eq!(profile.owned_pool.currency("MelvorBase:GoldPieces"), 77_777);
    assert_eq!(profile.owned_pool.currency("MelvorBase:GP"), 77_777);

    // Offhand LitLantern did NOT clobber IronArrow in combat_loadout.ammo.
    let combat = &profile.skill_loadouts["MelvorBase:Combat"];
    assert_eq!(
        combat.ammo.as_ref().map(|c| c.item_id.as_str()),
        Some("MelvorBase:IronArrow")
    );
    assert_eq!(
        combat
            .extra_consumables
            .get("MelvorBase:Offhand")
            .map(|c| c.item_id.as_str()),
        Some("MelvorBase:LitLantern")
    );
    assert_eq!(
        profile
            .owned_pool
            .consumable_quantity("MelvorBase:IronArrow"),
        200
    );
    assert_eq!(
        profile
            .owned_pool
            .consumable_quantity("MelvorBase:LitLantern"),
        30
    );

    // Unarmed Combat::Player fell back to Melee's first stance (Stab), NOT unrelated Ranged stance.
    assert_eq!(combat.attack_stance.as_deref(), Some("MelvorBase:Stab"));

    // Empty Farming plot keeps recipe_id=None, compost_item_id=None, while preserving
    // selected_recipe_id, selected_compost_item_id, is_watered=true, is_growing=Some(false).
    let plot = &profile.farming.plot_assignments["MelvorBase:Allotment1"];
    assert_eq!(plot.recipe_id, None);
    assert_eq!(plot.compost_item_id, None);
    assert_eq!(
        plot.selected_recipe_id.as_deref(),
        Some("MelvorBase:Potato")
    );
    assert_eq!(
        plot.selected_compost_item_id.as_deref(),
        Some("MelvorBase:Compost")
    );
    assert!(plot.is_watered);
    assert_eq!(plot.is_growing, Some(false));
    assert!(!plot.providing_bonuses);

    // HuntingJournal trailing fields + SimpleStatistics + RanchingAnimalStatistics
    assert_eq!(profile.hunting_unique_rare_species_found, 4);
    assert_eq!(profile.hunting_unique_collectables_found, 2);
    assert_eq!(
        profile.simple_statistic("MelvorBase:TestSimpleStat"),
        Some(42.5)
    );
    assert_eq!(
        profile.ranching_animal_statistic(
            "MelvorBase:RanchingAnimalTimeSpentAliveStatistic",
            "MelvorBase:Chicken"
        ),
        750.0
    );

    // Mastery Guild: T1->T2->T3 propagated (3/4 tasks = 75% -> WcRank75 unlocked),
    // T4_Mismatch reset due to goal_id mismatch (WcRank100 remains locked);
    // Hunting & Ranching ConditionGoal tasks unlocked their 100% ranks!
    let cut = &profile.mastery_guild_task_progress["MelvorBase:Woodcutting"]["MelvorBase:T1"];
    assert!(cut.completed);
    assert!(
        !cut.trigger_met,
        "a non-trigger task never reports a trigger"
    );
    assert!(profile.has_mastery_guild_rank("MelvorBase:Woodcutting", "MelvorBase:WcRank75"));
    assert!(!profile.has_mastery_guild_rank("MelvorBase:Woodcutting", "MelvorBase:WcRank100"));
    assert!(profile.has_mastery_guild_rank("MelvorBase:Hunting", "MelvorBase:HuntRank100"));
    assert!(profile.has_mastery_guild_rank("MelvorBase:Ranching", "MelvorBase:RanchRank100"));
}

#[test]
fn synthetic_ranching_snapshot_is_optional_for_existing_profiles() {
    use mi2_data::profile::RanchingProfileState;
    let ranch: RanchingProfileState = serde_json::from_str("{}").unwrap();
    assert_eq!(ranch.snapshot, None);
    assert!(
        serde_json::to_value(ranch)
            .unwrap()
            .get("snapshot")
            .is_none()
    );
}

#[test]
fn synthetic_ranching_snapshot_preserves_individuals_and_timer_units() {
    fn timer(bytes: &mut Vec<u8>, state: i32, left: i32) {
        bytes.push(1);
        bytes.extend(state.to_le_bytes());
        bytes.extend(7200i32.to_le_bytes());
        bytes.extend(left.to_le_bytes());
    }

    for version in [13, 14, 19, 20, 21, 34] {
        let mut raw = build_synthetic_header(version, "Rancher", 1, 0);
        let mut passive = Vec::new();
        timer(&mut passive, 0, 42);
        timer(&mut passive, 1, 123);
        timer(&mut passive, 2, 1);
        timer(&mut passive, 2, 32);
        passive.extend([0; 9]);
        let queue = 9_007_199_254_740_995i64;
        if version >= 21 {
            passive.extend(queue.to_le_bytes());
        }
        passive.extend(1i32.to_le_bytes());
        write_dotnet_string(&mut passive, "Land");
        let mut land = vec![1, 1];
        write_dotnet_string(&mut land, "Hive");
        let mut enclosure = Vec::new();
        if version >= 21 {
            enclosure.push(1);
            enclosure.extend(2i32.to_le_bytes());
            enclosure.extend(216_000i32.to_le_bytes());
            enclosure.extend((queue + 54_000).to_le_bytes());
            enclosure.extend(0i32.to_le_bytes());
        } else {
            timer(&mut enclosure, 2, 54_000);
        }
        enclosure.extend(0.87f64.to_le_bytes());
        enclosure.extend(2i32.to_le_bytes());
        for index in [0u8, 1] {
            write_dotnet_string(&mut enclosure, "Bee");
            let mut animal = vec![index];
            animal.extend(0.8f64.to_le_bytes());
            animal.extend((-0.2f64).to_le_bytes());
            animal.extend(0.45f64.to_le_bytes());
            animal.push(1);
            animal.extend(7i32.to_le_bytes());
            if version < 14 {
                timer(&mut animal, 2, 3601);
                timer(&mut animal, 0, 0);
                timer(&mut animal, 1, 1800);
            }
            write_dotnet_string(&mut animal, "Base");
            animal.extend(2i32.to_le_bytes());
            animal.push(index);
            write_dotnet_string(&mut animal, "Apple");
            animal.push(1 - index);
            write_dotnet_string(&mut animal, "Berry");
            if version >= 14 {
                for value in [5.0f64, 4.0, -1.0] {
                    animal.extend(value.to_le_bytes());
                }
            }
            write_region(&mut enclosure, &animal);
        }
        enclosure.extend(0i32.to_le_bytes());
        if version >= 21 {
            enclosure.push(1);
            enclosure.extend(2i32.to_le_bytes());
            enclosure.extend(3600i32.to_le_bytes());
            enclosure.extend((queue + 17).to_le_bytes());
            enclosure.extend(0i32.to_le_bytes());
        } else if version >= 14 {
            timer(&mut enclosure, 2, 17);
        }
        if version >= 20 {
            enclosure.extend(1i32.to_le_bytes());
            write_dotnet_string(&mut enclosure, "Upgrade");
        }
        write_region(&mut land, &enclosure);
        write_region(&mut passive, &land);
        passive.extend([0; 8]); // variant log and blacklist
        let mut entity = 1i32.to_le_bytes().to_vec();
        write_dotnet_string(&mut entity, "Passive");
        write_region(&mut entity, &passive);
        raw.extend(1i32.to_le_bytes());
        write_dotnet_string(&mut raw, "MelvorBase:Ranching");
        write_region(&mut raw, &entity);

        let result = import_save_bytes(&brotli_compress(&raw), &GameCatalog::default()).unwrap();
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        let ranch = result.profile.ranching;
        let grouped = &ranch.enclosures["Land"];
        assert_eq!(grouped.animals.len(), 1);
        assert_eq!(grouped.animals[0].count, 2);
        assert_eq!(grouped.active_upgrades.contains("Upgrade"), version >= 20);
        let snapshot = ranch.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.maintenance_ticks, None);
        assert_eq!(snapshot.food_ticks, Some(123));
        assert_eq!(snapshot.product_ticks, Some(1));
        assert_eq!(snapshot.treat_ticks, Some(32));
        let land = &snapshot.lands["Land"];
        assert_eq!(land.enclosure_id, "Hive");
        assert_eq!(land.maintenance, 0.87);
        assert_eq!(land.custom_ticks, (version >= 14).then_some(17));
        assert_eq!(land.breed_ticks, Some(54_000));
        assert_eq!(land.animals.len(), 2);
        for (animal, treat) in land.animals.iter().zip(["Berry", "Apple"]) {
            assert_eq!(animal.animal_id, "Bee");
            assert_eq!(animal.variant_id.as_deref(), Some("Base"));
            assert_eq!(animal.active_treats, [treat.to_owned()].into());
            assert_eq!(animal.is_sick, treat == "Apple");
            assert!(animal.wants_pets);
            assert_eq!(animal.pet_count, 7);
            assert_eq!(
                (animal.hunger, animal.safety, animal.satisfaction),
                (0.8, 0.0, 0.45)
            );
            assert_eq!(
                (
                    animal.lifespan_ticks,
                    animal.variant_ticks,
                    animal.pet_ticks
                ),
                if version >= 14 {
                    (5.0, 4.0, -1.0)
                } else {
                    (2.0, 1.0, 0.0)
                }
            );
        }
        let json = serde_json::to_string(&ranch).unwrap();
        assert_eq!(ranch, serde_json::from_str(&json).unwrap());
    }

    // v34 P2 #9: Paused (`state == 1`) `BreedTimer` and `CustomTickTimer` must decode as `None`
    // because DLL `ActiveRanchingEnclosure.OnSaveLoaded() -> Init()` restarts non-running timers
    // at a full hour / minute rather than resuming their paused remainder.
    for version in [13i32, 14, 21] {
        let mut raw = build_synthetic_header(version, "PausedBreed", 1, 0);
        let mut passive = Vec::new();
        for _ in 0..4 {
            timer(&mut passive, 0, 0);
        }
        passive.extend([0; 9]);
        let queue = 900i64;
        if version >= 21 {
            passive.extend(queue.to_le_bytes());
        }
        passive.extend(1i32.to_le_bytes());
        write_dotnet_string(&mut passive, "Land");
        let mut land = vec![1, 1];
        write_dotnet_string(&mut land, "Hive");
        let mut enclosure = Vec::new();
        if version >= 21 {
            enclosure.push(1); // autoRestart
            enclosure.extend(1i32.to_le_bytes()); // Paused (state == 1)
            enclosure.extend(216_000i32.to_le_bytes()); // waitTicks
            enclosure.extend((queue + 54_000).to_le_bytes()); // scheduledTick
            enclosure.extend(54_000i32.to_le_bytes()); // pausedTicks
        } else {
            timer(&mut enclosure, 1, 54_000); // Paused (state == 1)
        }
        enclosure.extend(1.0f64.to_le_bytes()); // maintenance
        enclosure.extend(0i32.to_le_bytes()); // animals
        enclosure.extend(0i32.to_le_bytes()); // auto_buy
        if version >= 21 {
            enclosure.push(1);
            enclosure.extend(1i32.to_le_bytes()); // Paused
            enclosure.extend(3600i32.to_le_bytes());
            enclosure.extend((queue + 17).to_le_bytes());
            enclosure.extend(17i32.to_le_bytes());
        } else if version >= 14 {
            timer(&mut enclosure, 1, 17); // Paused
        }
        if version >= 20 {
            enclosure.extend(0i32.to_le_bytes()); // upgrades
        }
        write_region(&mut land, &enclosure);
        write_region(&mut passive, &land);
        passive.extend([0; 8]);
        let mut entity = 1i32.to_le_bytes().to_vec();
        write_dotnet_string(&mut entity, "Passive");
        write_region(&mut entity, &passive);
        raw.extend(1i32.to_le_bytes());
        write_dotnet_string(&mut raw, "MelvorBase:Ranching");
        write_region(&mut raw, &entity);

        let result = import_save_bytes(&brotli_compress(&raw), &GameCatalog::default()).unwrap();
        let land_snap = &result.profile.ranching.snapshot.as_ref().unwrap().lands["Land"];
        assert_eq!(
            land_snap.breed_ticks, None,
            "v34 P2 #9 (v{version}): paused BreedTimer must decode as None (restarted to 1h on load)"
        );
        assert_eq!(
            land_snap.custom_ticks, None,
            "v34 P2 #9 (v{version}): paused CustomTickTimer must decode as None (restarted to 1m on load)"
        );
    }
}

#[test]
fn discovers_saves_under_macos_application_support_root() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let app_support = tmp.path().join("Library").join("Application Support");
    let saves_dir = app_support
        .join("Games By Malcs")
        .join("Melvor Idle 2")
        .join("steam")
        .join("76561198000000001")
        .join("saves");
    fs::create_dir_all(&saves_dir).unwrap();
    let sav_path = saves_dir.join("slot1.sav");
    fs::write(&sav_path, b"not-a-real-save").unwrap();

    let found = mi2_save::discover_local_saves_in_roots(&[app_support]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].steam_id, "76561198000000001");
    assert_eq!(found[0].file_name, "slot1.sav");
    assert_eq!(found[0].path, sav_path);
    assert!(!found[0].is_backup);
}

#[test]
fn synthetic_hunting_and_mill_state_survive_import() {
    fn write_running_timer(out: &mut Vec<u8>) {
        out.push(1);
        out.extend(1i32.to_le_bytes());
        out.extend(18000i32.to_le_bytes());
        out.extend(60i32.to_le_bytes());
    }
    let mut raw = build_synthetic_header(34, "Synthetic", 1, 0);
    raw.extend(2i32.to_le_bytes());
    let mut hunting = Vec::new();
    hunting.extend(1i32.to_le_bytes());
    write_dotnet_string(&mut hunting, "Action");
    let mut action = vec![1];
    write_running_timer(&mut action);
    action.extend(0i32.to_le_bytes());
    action.extend([0, 0, 0, 0, 1]); // blocked survey, no selections, auto-swap
    write_region(&mut hunting, &action);
    write_dotnet_string(&mut raw, "MelvorBase:Hunting");
    write_region(&mut raw, &hunting);
    let mut farm = Vec::new();
    farm.extend(2i32.to_le_bytes());
    write_dotnet_string(&mut farm, "GrainMillInventory");
    let mut hopper = vec![0; 14]; // StackableInventory header
    hopper.extend(1i32.to_le_bytes());
    hopper.extend(10i32.to_le_bytes());
    hopper.extend([0, 0]);
    write_dotnet_string(&mut hopper, "MelvorBase:Wheat");
    write_region(&mut farm, &hopper);
    write_dotnet_string(&mut farm, "GrainMill");
    let mut mill = vec![1];
    write_running_timer(&mut mill);
    mill.push(1);
    write_dotnet_string(&mut mill, "MelvorBase:Flour");
    mill.push(0);
    write_region(&mut farm, &mill);
    write_dotnet_string(&mut raw, "MelvorBase:Farming");
    write_region(&mut raw, &farm);
    let result = import_save_bytes(&brotli_compress(&raw), &GameCatalog::default()).unwrap();
    let p = result.profile;
    assert!(p.hunting_auto_swap && p.hunting_survey_blocked);
    let saved = p.farming.grain_mill.unwrap();
    assert_eq!(saved.ticks_left, Some(60));
    assert_eq!(saved.recipe_id.as_deref(), Some("MelvorBase:Flour"));
    assert_eq!(saved.hopper["MelvorBase:Wheat"], 10);
}
