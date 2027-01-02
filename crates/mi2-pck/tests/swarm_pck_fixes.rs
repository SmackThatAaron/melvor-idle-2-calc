use std::fs::{self, File};

use mi2_pck::pck::PckArchive;
use mi2_pck::steam::{SteamPlatform, detect_melvor_install, parse_appmanifest_installdir};
use mi2_pck::{PckError, extract_game_bundle};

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
    out.extend_from_slice(&2u32.to_le_bytes());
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

fn make_synthetic_pck_raw_path(raw_path_bytes: &[u8]) -> Vec<u8> {
    const HEADER_LEN: usize = 104;
    let file_base = HEADER_LEN as u64;
    let data = b"{}";
    let dir_base = file_base + data.len() as u64;

    let mut out = Vec::new();
    out.extend_from_slice(b"GDPC");
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&file_base.to_le_bytes());
    out.extend_from_slice(&dir_base.to_le_bytes());
    out.resize(HEADER_LEN, 0);
    out.extend_from_slice(data);

    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(raw_path_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(raw_path_bytes);
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&(data.len() as u64).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

fn make_embedded_exe(pck_bytes: &[u8]) -> Vec<u8> {
    let mut exe = vec![0x90u8; 512];
    exe[0..2].copy_from_slice(b"MZ");
    exe.extend_from_slice(pck_bytes);
    exe.extend_from_slice(&(pck_bytes.len() as u64).to_le_bytes());
    exe.extend_from_slice(b"GDPC");
    exe
}

#[test]
fn r01_f1_stub_known_exe_and_corrupt_direct_file_do_not_abort_detection() {
    let pck_bytes = make_synthetic_pck_v4(&[("Data/Packages/MelvorBase.json", b"{}", 0)]);
    let valid_exe_bytes = make_embedded_exe(&pck_bytes);

    // 1. Stub MelvorIdle2.exe alongside valid dynamically-named .exe must not abort dynamic scan.
    let dir_dynamic = tempfile::tempdir().expect("tempdir");
    let stub_exe = dir_dynamic.path().join("MelvorIdle2.exe");
    let real_exe = dir_dynamic.path().join("GamesByMalcs.Melvor2.exe");
    fs::write(&stub_exe, b"MZstub-without-pck").unwrap();
    fs::write(&real_exe, &valid_exe_bytes).unwrap();

    let found_dynamic =
        detect_melvor_install(Some(dir_dynamic.path())).expect("should fall back to dynamic exe");
    assert_eq!(found_dynamic.binary_path, real_exe);
    assert_eq!(found_dynamic.platform, SteamPlatform::Windows);

    // 2. Stub MelvorIdle2.x86_64 alongside valid MelvorIdle2.exe must skip the stub.
    let dir_cross = tempfile::tempdir().expect("tempdir");
    let stub_linux = dir_cross.path().join("MelvorIdle2.x86_64");
    let real_win = dir_cross.path().join("MelvorIdle2.exe");
    fs::write(&stub_linux, b"\x7fELFstub").unwrap();
    fs::write(&real_win, &valid_exe_bytes).unwrap();

    let found_cross =
        detect_melvor_install(Some(dir_cross.path())).expect("should skip stub linux bin");
    assert_eq!(found_cross.binary_path, real_win);
    assert_eq!(found_cross.platform, SteamPlatform::Windows);

    // 3. Direct selection of corrupt .pck or stub .exe (without valid sibling .pck) must fail.
    let dir_corrupt = tempfile::tempdir().expect("tempdir");
    let corrupt_pck = dir_corrupt.path().join("MelvorIdle2.pck");
    let corrupt_exe = dir_corrupt.path().join("MelvorIdle2.exe");
    fs::write(&corrupt_pck, b"not-a-valid-pck").unwrap();
    fs::write(&corrupt_exe, b"MZnot-a-valid-pck").unwrap();
    assert!(matches!(
        detect_melvor_install(Some(&corrupt_pck)),
        Err(PckError::InstallNotFound(_))
    ));
    assert!(matches!(
        detect_melvor_install(Some(&corrupt_exe)),
        Err(PckError::InstallNotFound(_))
    ));

    // 4. Multi-library Steam root: library 1 has only a stub exe, library 2 has the real install.
    let steam_root = tempfile::tempdir().expect("steam_root");
    let lib1_game = steam_root
        .path()
        .join("steamapps")
        .join("common")
        .join("Melvor Idle 2");
    fs::create_dir_all(&lib1_game).unwrap();
    fs::write(lib1_game.join("MelvorIdle2.exe"), b"MZstub").unwrap();

    let lib2_root = tempfile::tempdir().expect("lib2_root");
    let lib2_game = lib2_root
        .path()
        .join("steamapps")
        .join("common")
        .join("Melvor Idle 2");
    fs::create_dir_all(&lib2_game).unwrap();
    let lib2_exe = lib2_game.join("MelvorIdle2.exe");
    fs::write(&lib2_exe, &valid_exe_bytes).unwrap();

    let lib2_vdf_path = lib2_root.path().to_string_lossy().replace('\\', "\\\\");
    fs::write(
        steam_root
            .path()
            .join("steamapps")
            .join("libraryfolders.vdf"),
        format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{lib2_vdf_path}\"\n\t}}\n}}\n"
        ),
    )
    .unwrap();

    let found_lib2 =
        detect_melvor_install(Some(steam_root.path())).expect("should skip lib1 stub to lib2");
    assert_eq!(found_lib2.binary_path, lib2_exe);
}

#[test]
fn r01_f2_appmanifest_installdir_rejects_traversal_and_absolute_paths() {
    let valid_acf = "\"AppState\"\n{\n\t\"installdir\"\t\t\"Melvor Idle 2 Custom\"\n}\n";
    assert_eq!(
        parse_appmanifest_installdir(valid_acf).as_deref(),
        Some("Melvor Idle 2 Custom")
    );

    for bad in [
        "",
        ".",
        "..",
        "../outside",
        "..\\outside",
        "sub/dir",
        "sub\\dir",
        "/etc/passwd",
        "C:\\Games\\Melvor",
        "C:Melvor",
        "Melvor\0Idle2",
    ] {
        let escaped = bad.replace('\\', "\\\\");
        let acf = format!("\"AppState\"\n{{\n\t\"installdir\"\t\t\"{escaped}\"\n}}\n");
        assert_eq!(
            parse_appmanifest_installdir(&acf),
            None,
            "must reject unsafe installdir `{bad}`"
        );
    }

    // End-to-end: traversal in appmanifest_3218350.acf must never escape steamapps/common.
    let base = tempfile::tempdir().expect("base");
    let escaped_target = base.path().join("outside_game");
    fs::create_dir_all(&escaped_target).unwrap();
    let pck_bytes = make_synthetic_pck_v4(&[("Data/Packages/MelvorBase.json", b"{}", 0)]);
    fs::write(escaped_target.join("MelvorIdle2.pck"), &pck_bytes).unwrap();

    let steam_root = base.path().join("steam");
    let steamapps = steam_root.join("steamapps");
    fs::create_dir_all(steamapps.join("common")).unwrap();
    fs::write(
        steamapps.join("appmanifest_3218350.acf"),
        "\"AppState\"\n{\n\t\"installdir\"\t\t\"../../../outside_game\"\n}\n",
    )
    .unwrap();

    assert!(matches!(
        detect_melvor_install(Some(&steam_root)),
        Err(PckError::InstallNotFound(_))
    ));
}

#[test]
fn r01_f9_pck_rejects_empty_and_interior_nul_paths_and_caps_manifest_read() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. All-NUL path bytes -> CorruptArchive
    let all_nul = tmp.path().join("all_nul.pck");
    fs::write(&all_nul, make_synthetic_pck_raw_path(&[0, 0, 0, 0])).unwrap();
    assert!(matches!(
        PckArchive::open(&all_nul),
        Err(PckError::CorruptArchive(_))
    ));

    // 2. Interior NUL byte -> CorruptArchive
    let interior_nul = tmp.path().join("interior_nul.pck");
    fs::write(
        &interior_nul,
        make_synthetic_pck_raw_path(b"Data\0Packages/MelvorBase.json\0\0\0"),
    )
    .unwrap();
    assert!(matches!(
        PckArchive::open(&interior_nul),
        Err(PckError::CorruptArchive(_))
    ));

    // 3. Path that becomes empty after stripping `res://` -> CorruptArchive
    let empty_after_res = tmp.path().join("empty_res.pck");
    fs::write(&empty_after_res, make_synthetic_pck_raw_path(b"res://\0\0")).unwrap();
    assert!(matches!(
        PckArchive::open(&empty_after_res),
        Err(PckError::CorruptArchive(_))
    ));

    // 4. Oversized cached bundle_manifest.json (> 16 MiB) is ignored and cleanly re-extracted.
    let valid_pck_path = tmp.path().join("MelvorIdle2.pck");
    let valid_pck = make_synthetic_pck_v4(&[
        ("Data/Packages/MelvorBase.json", b"{\"Objects\":[]}", 0),
        ("Locale/en_GB.po", b"msgid \"A\"\nmsgstr \"A\"\n", 0),
    ]);
    fs::write(&valid_pck_path, &valid_pck).unwrap();
    let install = detect_melvor_install(Some(&valid_pck_path)).expect("detect valid pck");
    let cache = tempfile::tempdir().expect("cache");
    let manifest_path = cache.path().join("bundle_manifest.json");
    let huge = File::create(&manifest_path).expect("create huge manifest");
    huge.set_len(20 * 1024 * 1024).expect("set sparse len");
    drop(huge);

    let bundle = extract_game_bundle(&install, cache.path())
        .expect("oversized manifest should be ignored and cleanly re-extracted");
    assert!(bundle.melvor_base_json.is_file());
    assert!(fs::metadata(&manifest_path).unwrap().len() < 1024);
}
