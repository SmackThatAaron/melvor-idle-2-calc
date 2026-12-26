use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use mi2_pck::ctex::decode_ctex_payload;
use mi2_pck::pck::{EN_GB_PO_ENTRY_PATH, MAX_ENTRY_READ_BYTES, MELVOR_BASE_ENTRY_PATH, PckArchive};
use mi2_pck::steam::{MelvorInstall, SteamPlatform};
use mi2_pck::{PckError, extract_game_bundle};
use proptest::prelude::*;
use tempfile::{NamedTempFile, tempdir};

fn build_standalone_pck_v4(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut dir_bytes = Vec::new();
    dir_bytes.extend_from_slice(&(entries.len() as u32).to_le_bytes());

    let mut rel_offset: u64 = 0;
    for (path, payload) in entries {
        let path_bytes = path.as_bytes();
        dir_bytes.extend_from_slice(&(path_bytes.len() as u32).to_le_bytes());
        dir_bytes.extend_from_slice(path_bytes);
        dir_bytes.extend_from_slice(&rel_offset.to_le_bytes());
        dir_bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        dir_bytes.extend_from_slice(&[0u8; 16]);
        dir_bytes.extend_from_slice(&0u32.to_le_bytes());
        rel_offset += payload.len() as u64;
    }

    let dir_base: u64 = 40;
    let file_base: u64 = dir_base + dir_bytes.len() as u64;

    let mut out = Vec::with_capacity(file_base as usize + rel_offset as usize);
    out.extend_from_slice(b"GDPC");
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&file_base.to_le_bytes());
    out.extend_from_slice(&dir_base.to_le_bytes());
    out.extend_from_slice(&dir_bytes);
    for (_, payload) in entries {
        out.extend_from_slice(payload);
    }
    out
}

fn build_valid_png_ctex(width: u32, height: u32, png_payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(56 + png_payload.len());
    out.extend_from_slice(b"GST2");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // DATA_FORMAT_PNG
    let packed_wh = (height << 16) | (width & 0xFFFF);
    out.extend_from_slice(&packed_wh.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(png_payload.len() as u32).to_le_bytes());
    out.extend_from_slice(png_payload);
    out
}

fn write_temp_file(bytes: &[u8]) -> NamedTempFile {
    let mut tmp = NamedTempFile::new().expect("create tempfile");
    tmp.write_all(bytes).expect("write tempfile");
    tmp.flush().expect("flush tempfile");
    tmp
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn fuzz_pck_archive_open_arbitrary_bytes_never_panics(
        bytes in proptest::collection::vec(any::<u8>(), 0..=2048),
        wrap_gdpc in any::<bool>(),
    ) {
        let mut buf = bytes;
        if wrap_gdpc {
            let mut framed = Vec::with_capacity(buf.len() + 20);
            framed.extend_from_slice(b"GDPC");
            framed.extend_from_slice(&4u32.to_le_bytes());
            framed.extend_from_slice(&buf);
            framed.extend_from_slice(&(buf.len() as u64).to_le_bytes());
            framed.extend_from_slice(b"GDPC");
            buf = framed;
        }
        let tmp = write_temp_file(&buf);
        if let Ok(archive) = PckArchive::open(tmp.path()) {
            for entry in archive.list_entries().iter().take(4) {
                let _ = archive.read_entry(&entry.path);
            }
        }
    }

    #[test]
    fn fuzz_decode_ctex_payload_never_panics(
        bytes in proptest::collection::vec(any::<u8>(), 0..=2048),
        prefix_gst2 in any::<bool>(),
    ) {
        let buf = if prefix_gst2 {
            let mut framed = Vec::with_capacity(bytes.len() + 8);
            framed.extend_from_slice(b"GST2");
            framed.extend_from_slice(&1u32.to_le_bytes());
            framed.extend_from_slice(&bytes);
            framed
        } else {
            bytes
        };
        if let Ok(icon) = decode_ctex_payload(&buf) {
            prop_assert!(icon.ext == "png" || icon.ext == "webp");
            prop_assert!(!icon.bytes.is_empty());
        }
    }
}

#[test]
fn oversized_sparse_pck_entry_rejected_without_unbounded_allocation() {
    let oversized = MAX_ENTRY_READ_BYTES + 1;
    let entry_path = "oversized.bin";
    let mut dir_bytes = Vec::new();
    dir_bytes.extend_from_slice(&1u32.to_le_bytes());
    dir_bytes.extend_from_slice(&(entry_path.len() as u32).to_le_bytes());
    dir_bytes.extend_from_slice(entry_path.as_bytes());
    dir_bytes.extend_from_slice(&0u64.to_le_bytes()); // rel_offset
    dir_bytes.extend_from_slice(&oversized.to_le_bytes());
    dir_bytes.extend_from_slice(&[0u8; 16]);
    dir_bytes.extend_from_slice(&0u32.to_le_bytes());

    let dir_base: u64 = 40;
    let file_base: u64 = dir_base + dir_bytes.len() as u64;

    let mut header_and_dir = Vec::with_capacity(file_base as usize);
    header_and_dir.extend_from_slice(b"GDPC");
    header_and_dir.extend_from_slice(&4u32.to_le_bytes());
    header_and_dir.extend_from_slice(&4u32.to_le_bytes());
    header_and_dir.extend_from_slice(&3u32.to_le_bytes());
    header_and_dir.extend_from_slice(&0u32.to_le_bytes());
    header_and_dir.extend_from_slice(&0u32.to_le_bytes());
    header_and_dir.extend_from_slice(&file_base.to_le_bytes());
    header_and_dir.extend_from_slice(&dir_base.to_le_bytes());
    header_and_dir.extend_from_slice(&dir_bytes);

    let dir = tempdir().expect("tempdir");
    let pck_path = dir.path().join("sparse_oversized.pck");
    {
        let mut f = File::create(&pck_path).expect("create sparse pck");
        f.write_all(&header_and_dir).expect("write header");
        f.set_len(file_base + oversized)
            .expect("set sparse length > MAX_ENTRY_READ_BYTES");
    }

    let archive = PckArchive::open(&pck_path).expect("header/dir valid for sparse archive");
    let err = archive
        .read_entry(entry_path)
        .expect_err("entry exceeding MAX_ENTRY_READ_BYTES must fail");
    match err {
        PckError::CorruptArchive(msg) => {
            assert!(
                msg.contains("exceeds safety limit"),
                "expected safety limit error, got: {msg}"
            );
        }
        other => panic!("expected CorruptArchive, got: {other:?}"),
    }
}

#[test]
fn false_positive_trailing_gdpc_on_valid_standalone_pck_still_opens_at_offset_0() {
    let payload = b"melvor-idle-2-hardening-payload";
    let base_pck = build_standalone_pck_v4(&[("hello.txt", payload)]);

    // Case 1: trailing bogus footer whose declared pck_size exceeds total file length.
    let mut with_oversized_footer = base_pck.clone();
    with_oversized_footer.extend_from_slice(&(u64::MAX / 2).to_le_bytes());
    with_oversized_footer.extend_from_slice(b"GDPC");
    let tmp1 = write_temp_file(&with_oversized_footer);
    let archive1 =
        PckArchive::open(tmp1.path()).expect("standalone PCK with oversized trailing GDPC opens");
    assert_eq!(
        archive1.read_entry("hello.txt").expect("read hello.txt"),
        payload
    );

    // Case 2: trailing bogus footer with in-bounds size that points at non-GDPC bytes.
    let mut with_bad_pointer_footer = base_pck;
    with_bad_pointer_footer.extend_from_slice(&16u64.to_le_bytes());
    with_bad_pointer_footer.extend_from_slice(b"GDPC");
    let tmp2 = write_temp_file(&with_bad_pointer_footer);
    let archive2 =
        PckArchive::open(tmp2.path()).expect("standalone PCK with invalid trailing pointer opens");
    assert_eq!(
        archive2.read_entry("hello.txt").expect("read hello.txt"),
        payload
    );
}

#[cfg(unix)]
#[test]
fn symlink_in_icon_cache_rejected_by_extract_game_bundle() {
    use std::os::unix::fs::symlink;

    let png_payload = b"\x89PNG\r\n\x1a\nFAKE_PNG_DATA_FOR_HARDENING_TEST";
    let ctex_bytes = build_valid_png_ctex(16, 16, png_payload);
    let melvor_json = br#"{"Namespace":"MelvorBase","Icon":"res://Assets/Icons/test.png"}"#;
    let en_gb_po = b"msgid \"Hello\"\nmsgstr \"Hello\"\n";
    let import_txt = b"[remap]\npath=\"res://.godot/imported/test.ctex\"\n";

    let pck_bytes = build_standalone_pck_v4(&[
        (MELVOR_BASE_ENTRY_PATH, melvor_json),
        (EN_GB_PO_ENTRY_PATH, en_gb_po),
        ("Assets/Icons/test.png.import", import_txt),
        (".godot/imported/test.ctex", &ctex_bytes),
    ]);

    let root = tempdir().expect("tempdir");
    let pck_path = root.path().join("MelvorIdle2.pck");
    fs::write(&pck_path, &pck_bytes).expect("write standalone pck");

    let cache_dir = root.path().join("cache");
    let decoy_icon = root.path().join("decoy_icon.png");
    let decoy_json = root.path().join("decoy_melvor.json");
    fs::write(&decoy_icon, b"DECOY_ICON_SECRET").expect("write decoy icon");
    fs::write(&decoy_json, b"DECOY_JSON_SECRET").expect("write decoy json");

    let install = MelvorInstall {
        root_dir: root.path().to_path_buf(),
        binary_path: pck_path,
        platform: SteamPlatform::Linux,
    };

    let first = extract_game_bundle(&install, &cache_dir).expect("initial bundle extraction");
    let icon_key = "res://Assets/Icons/test.png";
    let cached_icon_path = first
        .icon_manifest
        .get(icon_key)
        .expect("icon extracted")
        .clone();
    assert_regular_file_with_bytes(&cached_icon_path, png_payload);

    // Replace cached icon with a symlink to a decoy outside the cache.
    fs::remove_file(&cached_icon_path).expect("remove cached icon");
    symlink(&decoy_icon, &cached_icon_path).expect("symlink cached icon");
    assert!(
        fs::symlink_metadata(&cached_icon_path)
            .expect("symlink metadata")
            .file_type()
            .is_symlink()
    );

    // `try_load_cached_bundle` must reject the symlink and force clean re-extraction.
    let second = extract_game_bundle(&install, &cache_dir).expect("re-extract after icon symlink");
    let refreshed_icon = second
        .icon_manifest
        .get(icon_key)
        .expect("icon re-extracted");
    assert_regular_file_with_bytes(refreshed_icon, png_payload);
    assert_eq!(
        fs::read(&decoy_icon).expect("read decoy icon"),
        b"DECOY_ICON_SECRET",
        "symlink target must never be overwritten"
    );

    // Also verify replacing MelvorBase.json with a symlink is rejected cleanly.
    fs::remove_file(&second.melvor_base_json).expect("remove MelvorBase.json");
    symlink(&decoy_json, &second.melvor_base_json).expect("symlink MelvorBase.json");
    let third = extract_game_bundle(&install, &cache_dir).expect("re-extract after json symlink");
    assert_regular_file_with_bytes(&third.melvor_base_json, melvor_json);
    assert_eq!(
        fs::read(&decoy_json).expect("read decoy json"),
        b"DECOY_JSON_SECRET",
        "MelvorBase.json symlink target must never be overwritten"
    );

    // Replacing bundle_manifest.json with a symlink must force clean re-extraction without touching decoy.
    let manifest_path = cache_dir.join("bundle_manifest.json");
    let decoy_manifest = root.path().join("decoy_manifest.json");
    let original_manifest = fs::read(&manifest_path).expect("read manifest");
    fs::write(&decoy_manifest, &original_manifest).expect("write decoy manifest");
    fs::remove_file(&manifest_path).expect("remove manifest");
    symlink(&decoy_manifest, &manifest_path).expect("symlink manifest");
    let fourth =
        extract_game_bundle(&install, &cache_dir).expect("re-extract after manifest symlink");
    assert_regular_file_with_bytes(&manifest_path, &original_manifest);
    assert_eq!(
        fs::read(&decoy_manifest).expect("read decoy manifest"),
        original_manifest,
        "manifest symlink target must never be overwritten"
    );
    assert!(fourth.icon_manifest.contains_key(icon_key));

    // Replacing icons/ with a symlink to an external directory must reject cache hit, replace with a
    // real directory, re-extract into cache_dir/icons/, and leave external directory files untouched.
    let icons_dir = cache_dir.join("icons");
    let external_icons = root.path().join("external_icons");
    fs::create_dir_all(&external_icons).expect("create external_icons");
    let keep_me = external_icons.join("keep_me.txt");
    fs::write(&keep_me, b"EXTERNAL_KEEP_ME").expect("write keep_me.txt");
    let icon_name = refreshed_icon.file_name().expect("icon file name");
    let external_icon_copy = external_icons.join(icon_name);
    fs::write(&external_icon_copy, png_payload).expect("write external icon copy");
    fs::remove_dir_all(&icons_dir).expect("remove icons dir");
    symlink(&external_icons, &icons_dir).expect("symlink icons dir");
    assert!(
        fs::symlink_metadata(&icons_dir)
            .expect("icons symlink metadata")
            .file_type()
            .is_symlink()
    );

    let fifth =
        extract_game_bundle(&install, &cache_dir).expect("re-extract after icons dir symlink");
    let icons_meta = fs::symlink_metadata(&icons_dir).expect("icons dir metadata");
    assert!(
        icons_meta.file_type().is_dir() && !icons_meta.file_type().is_symlink(),
        "icons/ must be recreated as a real directory, got {:?}",
        icons_meta.file_type()
    );
    let fifth_icon = fifth
        .icon_manifest
        .get(icon_key)
        .expect("icon re-extracted into real dir");
    assert_regular_file_with_bytes(fifth_icon, png_payload);
    assert_eq!(
        fs::read(&keep_me).expect("read keep_me.txt"),
        b"EXTERNAL_KEEP_ME",
        "external directory files must never be pruned or modified"
    );

    // Replacing icons/ with a regular file must reject cache hit and recreate a real directory.
    fs::remove_dir_all(&icons_dir).expect("remove icons dir");
    fs::write(&icons_dir, b"NOT_A_DIR").expect("write regular file at icons/");
    let sixth =
        extract_game_bundle(&install, &cache_dir).expect("re-extract after icons regular file");
    let sixth_meta = fs::symlink_metadata(&icons_dir).expect("icons dir metadata");
    assert!(
        sixth_meta.file_type().is_dir() && !sixth_meta.file_type().is_symlink(),
        "icons/ must be recreated as a real directory after regular file replacement"
    );
    let sixth_icon = sixth
        .icon_manifest
        .get(icon_key)
        .expect("icon re-extracted into real dir");
    assert_regular_file_with_bytes(sixth_icon, png_payload);
}

#[cfg(unix)]
fn assert_regular_file_with_bytes(path: &Path, expected: &[u8]) {
    let meta = fs::symlink_metadata(path).expect("symlink_metadata");
    assert!(
        meta.file_type().is_file() && !meta.file_type().is_symlink(),
        "expected regular file at {}, got {:?}",
        path.display(),
        meta.file_type()
    );
    assert_eq!(fs::read(path).expect("read file"), expected);
}
