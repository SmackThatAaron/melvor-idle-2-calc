use std::fs;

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

/// Build a minimal valid Windows PE32+ executable prefix with 0 sections and no cert table,
/// followed by an appended PCK, its 12-byte `<Q4s` footer, and `trailing_pad` trailing bytes.
fn make_pe_with_trailing_padding(pck_bytes: &[u8], trailing_pad: usize) -> Vec<u8> {
    let e_lfanew: usize = 0x80;
    let opt_hdr_size: u16 = 240;
    let header_end = e_lfanew + 4 + 20 + opt_hdr_size as usize;
    let mut exe = vec![0u8; header_end];

    // DOS header
    exe[0..2].copy_from_slice(b"MZ");
    exe[0x3C..0x40].copy_from_slice(&(e_lfanew as u32).to_le_bytes());

    // PE signature + COFF header
    exe[e_lfanew..e_lfanew + 4].copy_from_slice(b"PE\0\0");
    // NumberOfSections = 0 at coff+2, SizeOfOptionalHeader at coff+16
    exe[e_lfanew + 4 + 16..e_lfanew + 4 + 18].copy_from_slice(&opt_hdr_size.to_le_bytes());

    // Optional header magic (PE32+ = 0x020B)
    let opt_off = e_lfanew + 24;
    exe[opt_off..opt_off + 2].copy_from_slice(&0x020Bu16.to_le_bytes());

    // Appended PCK + `<Q4s` footer + trailing padding
    exe.extend_from_slice(pck_bytes);
    exe.extend_from_slice(&(pck_bytes.len() as u64).to_le_bytes());
    exe.extend_from_slice(b"GDPC");
    exe.resize(exe.len() + trailing_pad, 0xCC);
    exe
}

#[test]
fn test_pck_nested_app_returns_innermost_bundle() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let outer_app = tmp.path().join("OuterLauncher.app");
    let inner_app = outer_app
        .join("Contents")
        .join("Library")
        .join("Melvor Idle 2.app");
    let resources_dir = inner_app.join("Contents").join("Resources");
    fs::create_dir_all(&resources_dir).expect("create nested .app structure");

    let pck_path = resources_dir.join("MelvorIdle2.pck");
    let pck_bytes = make_synthetic_pck_v4(&[("Data/Packages/MelvorBase.json", b"{}", 0)]);
    fs::write(&pck_path, &pck_bytes).expect("write nested pck");

    let from_file = detect_melvor_install(Some(&pck_path)).expect("detect nested pck file");
    assert_eq!(from_file.platform, SteamPlatform::MacOS);
    assert_eq!(
        from_file.root_dir, inner_app,
        "enclosing_macos_app_bundle must return innermost nested .app bundle"
    );
    assert_eq!(from_file.binary_path, pck_path);

    let from_dir =
        detect_melvor_install(Some(&resources_dir)).expect("detect nested resources dir");
    assert_eq!(from_dir.platform, SteamPlatform::MacOS);
    assert_eq!(
        from_dir.root_dir, inner_app,
        "directory detection inside nested .app must resolve innermost .app bundle"
    );
    assert_eq!(from_dir.binary_path, pck_path);
}

#[test]
fn test_data_8_scan_trailing_gdpc_footer_reaches_start_of_64kib_window() {
    let payload = br#"{"Objects":[]}"#;
    let pck_bytes = make_synthetic_pck_v4(&[("Data/Packages/MelvorBase.json", payload, 0)]);
    let tmp = tempfile::tempdir().expect("tempdir");

    // Case 1: `GDPC` magic lands at `pos == 0` of the 64 KiB tail window
    // (`window_start + 0` = start of `GDPC`, followed by 65_532 trailing bytes).
    let exe_pos0 = make_pe_with_trailing_padding(&pck_bytes, 65_536 - 4);
    let path_pos0 = tmp.path().join("footer_pos0.exe");
    fs::write(&path_pos0, &exe_pos0).expect("write pos0 exe");
    let archive_pos0 = PckArchive::open(&path_pos0)
        .expect("scan_trailing_gdpc_footer must find GDPC magic at pos == 0");
    assert_eq!(
        archive_pos0
            .read_entry("Data/Packages/MelvorBase.json")
            .expect("read embedded file"),
        payload
    );

    // Case 2: `GDPC` magic lands at `pos == 5` (previously skipped by `while pos >= 12`).
    let exe_pos5 = make_pe_with_trailing_padding(&pck_bytes, 65_536 - 9);
    let path_pos5 = tmp.path().join("footer_pos5.exe");
    fs::write(&path_pos5, &exe_pos5).expect("write pos5 exe");
    let archive_pos5 = PckArchive::open(&path_pos5)
        .expect("scan_trailing_gdpc_footer must find GDPC magic at pos == 5");
    assert_eq!(
        archive_pos5
            .read_entry("Data/Packages/MelvorBase.json")
            .expect("read embedded file"),
        payload
    );
}
