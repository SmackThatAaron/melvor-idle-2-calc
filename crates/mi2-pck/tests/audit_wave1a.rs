use std::fs;

use mi2_pck::PckError;
use mi2_pck::extract_game_bundle;
use mi2_pck::pck::PckArchive;
use mi2_pck::steam::{SteamPlatform, detect_melvor_install};

/// Build a synthetic Godot 4 PCK v4 archive (without trailing 12-byte embedded footer).
fn make_synthetic_pck_v4(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    const HEADER_LEN: usize = 104;
    let file_base = HEADER_LEN as u64;

    let mut data_section = Vec::new();
    let mut entry_meta = Vec::with_capacity(entries.len());
    for &(path, bytes, flags) in entries {
        let rel_offset = data_section.len() as u64;
        data_section.extend_from_slice(bytes);
        entry_meta.push((path, rel_offset, bytes.len() as u64, flags));
    }

    let dir_base = file_base + data_section.len() as u64;

    let mut out = Vec::new();
    out.extend_from_slice(b"GDPC");
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes()); // PACK_REL_FILEBASE
    out.extend_from_slice(&file_base.to_le_bytes());
    out.extend_from_slice(&dir_base.to_le_bytes());
    out.resize(HEADER_LEN, 0);
    out.extend_from_slice(&data_section);

    out.extend_from_slice(&(entry_meta.len() as u32).to_le_bytes());
    for (path, rel_offset, size, flags) in entry_meta {
        let path_bytes = path.as_bytes();
        let padded_len = ((path_bytes.len() + 3) & !3).max(4);
        out.extend_from_slice(&(padded_len as u32).to_le_bytes());
        out.extend_from_slice(path_bytes);
        out.resize(out.len() + (padded_len - path_bytes.len()), 0);
        out.extend_from_slice(&rel_offset.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&[0u8; 16]);
        out.extend_from_slice(&flags.to_le_bytes());
    }

    out
}

/// Build an executable stub with an appended Godot 4 PCK + 12-byte `<Q4s` footer.
fn make_embedded_exe(pck_bytes: &[u8]) -> Vec<u8> {
    let mut exe = vec![0x90u8; 512];
    exe[0..2].copy_from_slice(b"MZ");
    exe.extend_from_slice(pck_bytes);
    exe.extend_from_slice(&(pck_bytes.len() as u64).to_le_bytes());
    exe.extend_from_slice(b"GDPC");
    exe
}

#[test]
fn test_aud_data_06_corrupt_sibling_pcks_do_not_hijack_embedded_executable() {
    let pck_bytes = make_synthetic_pck_v4(&[("Data/Packages/MelvorBase.json", b"{}", 0)]);
    let exe_bytes = make_embedded_exe(&pck_bytes);

    let dir = tempfile::tempdir().expect("tempdir");
    let exe_path = dir.path().join("MelvorIdle2.exe");
    let corrupt_stem_pck = dir.path().join("MelvorIdle2.pck");
    let corrupt_named_pck = dir.path().join("Melvor Idle 2.pck");
    let corrupt_stray_pck = dir.path().join("z_corrupt_large.pck");

    fs::write(&exe_path, &exe_bytes).expect("write embedded exe");
    fs::write(&corrupt_stem_pck, b"corrupt-stem-pck").expect("write corrupt stem pck");
    fs::write(&corrupt_named_pck, b"corrupt-named-pck").expect("write corrupt named pck");
    fs::write(&corrupt_stray_pck, vec![0xAAu8; 4096]).expect("write corrupt stray pck");

    // Directory detection must skip all corrupt .pck files and select the valid embedded exe
    let from_dir = detect_melvor_install(Some(dir.path())).expect("detect from dir");
    assert_eq!(from_dir.platform, SteamPlatform::Windows);
    assert_eq!(from_dir.binary_path, exe_path);
    assert!(PckArchive::open(&from_dir.binary_path).is_ok());

    // Direct exe detection must NOT redirect to a corrupt sibling {stem}.pck
    let from_exe = detect_melvor_install(Some(&exe_path)).expect("detect from exe");
    assert_eq!(from_exe.platform, SteamPlatform::Windows);
    assert_eq!(from_exe.binary_path, exe_path);
    assert!(PckArchive::open(&from_exe.binary_path).is_ok());
}

#[test]
fn test_aud_data_06_corrupt_stem_pck_falls_back_to_valid_pck_and_rejects_corrupt_only_dir() {
    let pck_bytes = make_synthetic_pck_v4(&[("Data/Packages/MelvorBase.json", b"{}", 0)]);

    // 1. Corrupt MelvorIdle2.pck + valid backup.pck next to stub exe -> selects valid backup.pck
    let dir_valid = tempfile::tempdir().expect("tempdir");
    let stub_exe = dir_valid.path().join("MelvorIdle2.exe");
    let corrupt_pck = dir_valid.path().join("MelvorIdle2.pck");
    let valid_pck = dir_valid.path().join("backup.pck");
    fs::write(&stub_exe, b"MZstub").expect("write stub exe");
    fs::write(&corrupt_pck, b"corrupt-pck-bytes").expect("write corrupt pck");
    fs::write(&valid_pck, &pck_bytes).expect("write valid pck");

    let detected = detect_melvor_install(Some(dir_valid.path())).expect("detect valid fallback");
    assert_eq!(detected.binary_path, valid_pck);
    assert!(PckArchive::open(&detected.binary_path).is_ok());

    // 2. Directory containing ONLY a corrupt .pck returns InstallNotFound
    let dir_corrupt_only = tempfile::tempdir().expect("tempdir");
    fs::write(dir_corrupt_only.path().join("stray.pck"), b"not-a-pck").expect("write stray");
    let err = detect_melvor_install(Some(dir_corrupt_only.path())).unwrap_err();
    assert!(matches!(err, PckError::InstallNotFound(_)));
}

fn make_synthetic_gst2_png(width: u32, height: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"GST2");
    out.extend_from_slice(&1u32.to_le_bytes()); // version
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // data_flags
    out.extend_from_slice(&0u32.to_le_bytes()); // mipmap_limit
    out.extend_from_slice(&[0u8; 12]); // reserved
    out.extend_from_slice(&1u32.to_le_bytes()); // DATA_FORMAT_PNG
    out.extend_from_slice(&((height << 16) | width).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // mipmaps
    out.extend_from_slice(&0u32.to_le_bytes()); // image_format
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

#[test]
fn test_bundle_schema_version_content_hash_and_orphan_pruning() {
    let base_json = br#"{"Objects":[{"Icon":"res://Assets/Icons/Sword.png"}]}"#;
    let po_bytes = b"msgid \"Sword\"\nmsgstr \"Sword\"\n";
    let import_bytes = b"[deps]\npath=\"res://.godot/imported/sword.ctex\"\n";

    let png_v1 = [b"\x89PNG\r\n\x1a\n".as_slice(), b"VERSION1_BYTES"].concat();
    let png_v2 = [b"\x89PNG\r\n\x1a\n".as_slice(), b"VERSION2_UPDATED_BYTES"].concat();
    let ctex_v1 = make_synthetic_gst2_png(16, 16, &png_v1);
    let ctex_v2 = make_synthetic_gst2_png(16, 16, &png_v2);

    let tmp = tempfile::tempdir().expect("tempdir");
    let pck_path = tmp.path().join("MelvorIdle2.pck");
    let cache = tempfile::tempdir().expect("cache");
    let icons_dir = cache.path().join("icons");
    let manifest_path = cache.path().join("bundle_manifest.json");

    // 1. Initial extraction writes schema_version = 2 and content-addressed filename.
    fs::write(
        &pck_path,
        make_synthetic_pck_v4(&[
            ("Data/Packages/MelvorBase.json", base_json, 0),
            ("Locale/en_GB.po", po_bytes, 0),
            ("Assets/Icons/Sword.png.import", import_bytes, 0),
            (".godot/imported/sword.ctex", &ctex_v1, 0),
        ]),
    )
    .unwrap();
    let install = detect_melvor_install(Some(&pck_path)).expect("detect pck v1");
    let bundle_1 = extract_game_bundle(&install, cache.path()).expect("extract v1");
    let icon_1 = bundle_1
        .icon_manifest
        .get("res://Assets/Icons/Sword.png")
        .expect("sword icon v1")
        .clone();
    assert!(icon_1.is_file());
    let manifest_1: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest_1["schema_version"], 2);

    // 2. Legacy manifest without schema_version (plus an orphaned file) triggers re-extraction
    //    and prunes orphaned icon files while preserving active icons.
    let orphan_path = icons_dir.join("00000000000000000000000000000000.png");
    fs::write(&orphan_path, b"stale-orphan").unwrap();
    let mut legacy_manifest = manifest_1.clone();
    legacy_manifest
        .as_object_mut()
        .unwrap()
        .remove("schema_version");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&legacy_manifest).unwrap(),
    )
    .unwrap();

    let bundle_re = extract_game_bundle(&install, cache.path()).expect("re-extract legacy schema");
    let icon_re = bundle_re
        .icon_manifest
        .get("res://Assets/Icons/Sword.png")
        .expect("sword icon re-extracted");
    assert_eq!(icon_re, &icon_1);
    assert!(icon_1.is_file(), "active icon must remain");
    assert!(!orphan_path.exists(), "orphan icon must be pruned");
    let manifest_re: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest_re["schema_version"], 2);

    // 3. Updated texture bytes for the same res:// path produce a new content-hashed filename
    //    and prune the previous icon file.
    fs::write(
        &pck_path,
        make_synthetic_pck_v4(&[
            ("Data/Packages/MelvorBase.json", base_json, 0),
            ("Locale/en_GB.po", po_bytes, 0),
            ("Assets/Icons/Sword.png.import", import_bytes, 0),
            (".godot/imported/sword.ctex", &ctex_v2, 0),
        ]),
    )
    .unwrap();
    let install_2 = detect_melvor_install(Some(&pck_path)).expect("detect pck v2");
    let bundle_2 = extract_game_bundle(&install_2, cache.path()).expect("extract v2");
    let icon_2 = bundle_2
        .icon_manifest
        .get("res://Assets/Icons/Sword.png")
        .expect("sword icon v2")
        .clone();
    assert_ne!(
        icon_1.file_name(),
        icon_2.file_name(),
        "changing texture bytes must change content-addressed filename"
    );
    assert!(icon_2.is_file(), "new icon must exist");
    assert!(!icon_1.exists(), "previous superseded icon must be pruned");
}
