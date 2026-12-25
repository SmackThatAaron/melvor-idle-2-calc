use std::fs::{self, File};
use std::io::Write;

use mi2_data::{GameCatalog, MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask, Skill};
use mi2_save::{
    MAX_COMPRESSED_SAVE_BYTES, MAX_SUPPORTED_SAVE_VERSION, SaveError, decode_save_bytes,
    decode_save_header, discover_local_saves_in_roots, import_save_bytes, import_save_file,
};
use proptest::prelude::*;
use tempfile::tempdir;

fn write_7bit_encoded_int(out: &mut Vec<u8>, mut value: usize) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn write_dotnet_string(out: &mut Vec<u8>, s: &str) {
    write_7bit_encoded_int(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

fn brotli_compress(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut writer = brotli::CompressorWriter::new(&mut out, 4096, 4, 22);
        writer.write_all(raw).expect("brotli write");
    }
    out
}

fn build_minimal_v34_save_bytes(character_name: &str) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(&MAX_SUPPORTED_SAVE_VERSION.to_le_bytes());
    raw.extend_from_slice(&[0x42u8; 16]); // UUID
    write_dotnet_string(&mut raw, character_name);
    write_dotnet_string(&mut raw, "MelvorBase:Standard");
    raw.extend_from_slice(&1_700_000_000_000i64.to_le_bytes()); // timestamp
    write_dotnet_string(&mut raw, "");
    write_dotnet_string(&mut raw, "");
    write_dotnet_string(&mut raw, "");
    write_dotnet_string(&mut raw, "");
    raw.extend_from_slice(&25i32.to_le_bytes()); // total_level
    raw.extend_from_slice(&1000i64.to_le_bytes()); // gp
    raw.extend_from_slice(&0i64.to_le_bytes()); // slayer_coins
    raw.push(0u8); // is_demo
    raw.extend_from_slice(&0i32.to_le_bytes()); // entity_count
    brotli_compress(&raw)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn fuzz_decode_save_bytes_and_header_raw_never_panic(
        bytes in proptest::collection::vec(any::<u8>(), 0..=2048),
    ) {
        let _ = decode_save_bytes(&bytes);
        let _ = decode_save_header(&bytes);
    }

    #[test]
    fn fuzz_decode_save_bytes_and_header_brotli_never_panic(
        raw_payload in proptest::collection::vec(any::<u8>(), 0..=1024),
        prepend_valid_version in any::<bool>(),
    ) {
        let payload = if prepend_valid_version {
            let mut buf = Vec::with_capacity(raw_payload.len() + 4);
            buf.extend_from_slice(&MAX_SUPPORTED_SAVE_VERSION.to_le_bytes());
            buf.extend_from_slice(&raw_payload);
            buf
        } else {
            raw_payload
        };
        let compressed = brotli_compress(&payload);
        let _ = decode_save_bytes(&compressed);
        let _ = decode_save_header(&compressed);
    }
}

#[test]
fn oversized_sparse_sav_file_rejected_cleanly() {
    let dir = tempdir().expect("tempdir");
    let sav_path = dir.path().join("oversized.sav");
    {
        let f = File::create(&sav_path).expect("create sparse sav");
        f.set_len(MAX_COMPRESSED_SAVE_BYTES + 1)
            .expect("set sparse length > MAX_COMPRESSED_SAVE_BYTES");
    }

    let err = import_save_file(&sav_path, &GameCatalog::default())
        .expect_err("oversized .sav must be rejected");
    match err {
        SaveError::CorruptData(msg) => {
            assert!(
                msg.contains("exceeds safety limit"),
                "expected safety limit error, got: {msg}"
            );
        }
        other => panic!("expected SaveError::CorruptData, got: {other:?}"),
    }
}

#[test]
fn discover_local_saves_in_roots_bounds_header_peek() {
    let root = tempdir().expect("tempdir");
    let saves_dir = root
        .path()
        .join("Games By Malcs")
        .join("Melvor Idle 2")
        .join("steam")
        .join("76561198000000001")
        .join("saves");
    fs::create_dir_all(&saves_dir).expect("create saves dir");

    // 1. Valid compressed header padded sparsely past MAX_COMPRESSED_SAVE_BYTES:
    //    discovery reads only the bounded prefix and still decodes the header preview cleanly.
    let valid_padded_path = saves_dir.join("valid_padded.sav");
    {
        let valid_bytes = build_minimal_v34_save_bytes("BoundedHero");
        let mut f = File::create(&valid_padded_path).expect("create valid_padded.sav");
        f.write_all(&valid_bytes).expect("write valid header");
        f.set_len(MAX_COMPRESSED_SAVE_BYTES + 1024 * 1024)
            .expect("pad valid_padded.sav sparsely");
    }

    // 2. Huge sparse corrupt file: bounded header peek avoids reading 128 MiB into RAM.
    let huge_corrupt_path = saves_dir.join("huge_corrupt.sav");
    {
        let f = File::create(&huge_corrupt_path).expect("create huge_corrupt.sav");
        f.set_len(128 * 1024 * 1024)
            .expect("pad huge_corrupt.sav sparsely");
    }

    let discovered = discover_local_saves_in_roots(&[root.path().to_path_buf()]);
    assert_eq!(discovered.len(), 2, "expected both .sav files discovered");

    let valid_entry = discovered
        .iter()
        .find(|d| d.file_name == "valid_padded.sav")
        .expect("valid_padded.sav discovered");
    let header = valid_entry
        .header
        .as_ref()
        .expect("bounded header peek should decode valid_padded.sav");
    assert_eq!(header.character_name, "BoundedHero");

    let corrupt_entry = discovered
        .iter()
        .find(|d| d.file_name == "huge_corrupt.sav")
        .expect("huge_corrupt.sav discovered");
    assert!(
        corrupt_entry.header.is_none(),
        "corrupt sparse file must yield None header"
    );
}

#[test]
fn nan_and_negative_mastery_rank_thresholds_never_unlock_and_points_saturate() {
    let sav = build_minimal_v34_save_bytes("MasteryCheck");
    let skill_id = "MelvorBase:Woodcutting".to_string();

    // Case 1: saturating point sum across two tasks with huge base_points (`> i64::MAX` if added naively)
    // plus NaN, negative, and infinite rank thresholds.
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        skill_id.clone(),
        Skill {
            id: skill_id.clone(),
            display_name: "Woodcutting".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    let huge_cat_id = "MelvorBase:HugeCat".to_string();
    catalog.mastery_guild_categories.insert(
        huge_cat_id.clone(),
        MasteryGuildCategory {
            id: huge_cat_id.clone(),
            display_name: "Huge".into(),
            icon: String::new(),
            base_points: (i64::MAX / 2) + 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for idx in 1..=2 {
        let tid = format!("MelvorBase:Task{idx}");
        catalog.mastery_guild_tasks.insert(
            tid.clone(),
            MasteryGuildTask {
                id: tid,
                skill_id: Some(skill_id.clone()),
                category: huge_cat_id.clone(),
                custom_description: None,
                goal: None,
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }

    for (id, pct) in [
        ("MelvorBase:RankNan", f64::NAN),
        ("MelvorBase:RankNeg", -0.5),
        ("MelvorBase:RankPosInf", f64::INFINITY),
        ("MelvorBase:RankNegInf", f64::NEG_INFINITY),
        ("MelvorBase:RankValid", 0.5),
    ] {
        catalog.mastery_guild_ranks.insert(
            id.into(),
            MasteryGuildRank {
                id: id.into(),
                skill_id: Some(skill_id.clone()),
                display_name: id.into(),
                point_percent_required: pct,
            },
        );
    }

    let imported = import_save_bytes(&sav, &catalog).expect("import valid v34 save");
    let unlocked = imported
        .profile
        .mastery_guild_ranks
        .get(&skill_id)
        .cloned()
        .unwrap_or_default();
    assert!(
        unlocked.contains("MelvorBase:RankValid"),
        "saturating point sum must unlock valid 50% rank instead of wrapping negative; got {unlocked:?}"
    );
    for invalid in [
        "MelvorBase:RankNan",
        "MelvorBase:RankNeg",
        "MelvorBase:RankPosInf",
        "MelvorBase:RankNegInf",
    ] {
        assert!(
            !unlocked.contains(invalid),
            "invalid threshold rank {invalid} must never unlock; got {unlocked:?}"
        );
    }

    // Case 2: 0 earned points (`has_trigger_goal: true`) must still never unlock NaN/negative ranks.
    let mut zero_earned_catalog = GameCatalog {
        skills: catalog.skills.clone(),
        ..GameCatalog::default()
    };
    zero_earned_catalog.mastery_guild_categories.insert(
        "MelvorBase:NormalCat".into(),
        MasteryGuildCategory {
            id: "MelvorBase:NormalCat".into(),
            display_name: "Normal".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    zero_earned_catalog.mastery_guild_tasks.insert(
        "MelvorBase:IncompleteTask".into(),
        MasteryGuildTask {
            id: "MelvorBase:IncompleteTask".into(),
            skill_id: Some(skill_id.clone()),
            category: "MelvorBase:NormalCat".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: true,
            linked_task: None,
        },
    );
    zero_earned_catalog.mastery_guild_ranks = catalog.mastery_guild_ranks.clone();

    let imported_zero =
        import_save_bytes(&sav, &zero_earned_catalog).expect("import valid v34 save (zero earned)");
    let unlocked_zero = imported_zero
        .profile
        .mastery_guild_ranks
        .get(&skill_id)
        .cloned()
        .unwrap_or_default();
    assert!(
        unlocked_zero.is_empty(),
        "with 0 earned points, neither NaN/negative nor 50% ranks may unlock; got {unlocked_zero:?}"
    );
}
