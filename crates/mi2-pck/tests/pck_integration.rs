use std::fs;
use std::path::{Path, PathBuf};

use mi2_pck::ctex::decode_ctex_payload;
use mi2_pck::pck::PckArchive;
use mi2_pck::po::parse_po;
use mi2_pck::steam::{detect_melvor_install, parse_library_folders_vdf};
use mi2_pck::{PckError, extract_game_bundle};

/// Build a synthetic Godot 4 GST2 v1 `.ctex` payload with the exact 56-byte header.
fn make_synthetic_gst2(width: u32, height: u32, data_fmt: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(56 + payload.len());
    out.extend_from_slice(b"GST2"); // magic (0..4)
    out.extend_from_slice(&1u32.to_le_bytes()); // version = 1 (4..8)
    out.extend_from_slice(&width.to_le_bytes()); // width (8..12)
    out.extend_from_slice(&height.to_le_bytes()); // height (12..16)
    out.extend_from_slice(&0x0D00_0000u32.to_le_bytes()); // flags (16..20)
    out.extend_from_slice(&u32::MAX.to_le_bytes()); // mipmap_limit (20..24)
    out.extend_from_slice(&0u32.to_le_bytes()); // reserved[0] (24..28)
    out.extend_from_slice(&0u32.to_le_bytes()); // reserved[1] (28..32)
    out.extend_from_slice(&0u32.to_le_bytes()); // reserved[2] (32..36)
    out.extend_from_slice(&data_fmt.to_le_bytes()); // data_fmt (36..40)
    let packed_wh = ((height & 0xFFFF) << 16) | (width & 0xFFFF);
    out.extend_from_slice(&packed_wh.to_le_bytes()); // packed w/h (40..44)
    out.extend_from_slice(&0u32.to_le_bytes()); // mipmap_count (44..48)
    out.extend_from_slice(&5u32.to_le_bytes()); // image_format RGBA8 (48..52)
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes()); // payload_size (52..56)
    out.extend_from_slice(payload);
    out
}

#[test]
fn test_vdf_parser_extracts_linux_and_windows_library_paths() {
    let vdf = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"label"		""
		"apps"
		{
			"228980"		"123456"
		}
	}
	"1"
	{
		"path"		"D:\\SteamLibrary"
		"label"		"Games"
		"apps"
		{
			"3061630"		"625891920"
		}
	}
	"2"
	{
		"path"		"/mnt/NVME"
		"label"		"LinuxFast"
	}
}
"#;

    let paths = parse_library_folders_vdf(vdf);
    assert_eq!(
        paths,
        vec![
            PathBuf::from(r"C:\Program Files (x86)\Steam"),
            PathBuf::from(r"D:\SteamLibrary"),
            PathBuf::from("/mnt/NVME"),
        ]
    );
}

#[test]
fn test_ctex_gst2_webp_and_png_decoding() {
    // WebP (data_fmt == 2)
    let mut webp_payload = Vec::new();
    webp_payload.extend_from_slice(b"RIFF");
    webp_payload.extend_from_slice(&12u32.to_le_bytes());
    webp_payload.extend_from_slice(b"WEBP");
    webp_payload.extend_from_slice(b"VP8L0123");

    let ctex_webp = make_synthetic_gst2(128, 128, 2, &webp_payload);
    let decoded = decode_ctex_payload(&ctex_webp).expect("valid GST2 WebP should decode");
    assert_eq!(decoded.ext, "webp");
    assert_eq!(decoded.width, 128);
    assert_eq!(decoded.height, 128);
    assert_eq!(decoded.bytes, webp_payload);

    // PNG (data_fmt == 1)
    let mut png_payload = Vec::new();
    png_payload.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png_payload.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);

    let ctex_png = make_synthetic_gst2(64, 64, 1, &png_payload);
    let decoded_png = decode_ctex_payload(&ctex_png).expect("valid GST2 PNG should decode");
    assert_eq!(decoded_png.ext, "png");
    assert_eq!(decoded_png.width, 64);
    assert_eq!(decoded_png.height, 64);
    assert_eq!(decoded_png.bytes, png_payload);

    // Reject invalid magic
    let mut bad_magic = ctex_webp.clone();
    bad_magic[0..4].copy_from_slice(b"NOPE");
    assert!(matches!(
        decode_ctex_payload(&bad_magic),
        Err(PckError::InvalidCtex(_))
    ));

    // Reject truncated header
    assert!(matches!(
        decode_ctex_payload(&ctex_webp[..32]),
        Err(PckError::InvalidCtex(_))
    ));

    // Reject truncated payload
    assert!(matches!(
        decode_ctex_payload(&ctex_webp[..ctex_webp.len() - 4]),
        Err(PckError::InvalidCtex(_))
    ));
}

#[test]
fn test_po_parser_handles_multiline_and_escapes() {
    let po = r#"
# Header entry
msgid ""
msgstr ""
"Project-Id-Version: Melvor2\n"
"Content-Type: text/plain; charset=UTF-8\n"

#: Data/Packages/MelvorBase.json
msgid "Normal Logs"
msgstr "Normal Logs"

#: UI/Tooltip.cs
msgid ""
"Line one with \"quotes\"\n"
"Line two with \\backslash\\"
msgstr ""
"Translated \"quotes\"\n"
"Second line \\ok\\"

msgctxt "PluralName"
msgid "Combat Aurora"
msgid_plural "Combat Auroras"
msgstr[0] "Combat Aurora"
msgstr[1] "Combat Auroras"
"#;

    let map = parse_po(po);
    assert_eq!(
        map.get("Normal Logs").map(String::as_str),
        Some("Normal Logs")
    );
    assert_eq!(
        map.get("Line one with \"quotes\"\nLine two with \\backslash\\")
            .map(String::as_str),
        Some("Translated \"quotes\"\nSecond line \\ok\\")
    );
    assert_eq!(
        map.get("Combat Aurora").map(String::as_str),
        Some("Combat Aurora")
    );
    assert!(!map.contains_key(""));
}

#[test]
fn test_invalid_and_encrypted_pck_returns_typed_error() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // Non-PCK random binary
    let bad_path = tmp.path().join("not_a_pck.bin");
    fs::write(&bad_path, b"not a godot binary at all 1234567890").unwrap();
    assert!(matches!(
        PckArchive::open(&bad_path),
        Err(PckError::InvalidMagic)
    ));

    // Synthetic PCK v4 with PACK_DIR_ENCRYPTED flag (flags & 1 != 0)
    let enc_path = tmp.path().join("encrypted.pck");
    let mut buf = Vec::new();
    buf.extend_from_slice(b"GDPC"); // header magic
    buf.extend_from_slice(&4u32.to_le_bytes()); // format = 4
    buf.extend_from_slice(&4u32.to_le_bytes()); // major
    buf.extend_from_slice(&8u32.to_le_bytes()); // minor
    buf.extend_from_slice(&0u32.to_le_bytes()); // patch
    buf.extend_from_slice(&1u32.to_le_bytes()); // flags = PACK_DIR_ENCRYPTED
    buf.extend_from_slice(&104u64.to_le_bytes()); // file_base
    buf.extend_from_slice(&104u64.to_le_bytes()); // dir_base
    buf.resize(104, 0);
    let pck_size = buf.len() as u64;
    buf.extend_from_slice(&pck_size.to_le_bytes());
    buf.extend_from_slice(b"GDPC");
    fs::write(&enc_path, &buf).unwrap();

    assert!(matches!(
        PckArchive::open(&enc_path),
        Err(PckError::EncryptedArchive)
    ));
}

#[test]
fn test_extract_from_local_steam_install() {
    let steam_dir = Path::new("/home/aaron/.local/share/Steam/steamapps/common/Melvor Idle 2");
    if !steam_dir.exists() {
        eprintln!(
            "Skipping test_extract_from_local_steam_install: {} not present",
            steam_dir.display()
        );
        return;
    }

    let install =
        detect_melvor_install(Some(steam_dir)).expect("should detect local Steam install");
    assert_eq!(install.root_dir, steam_dir);
    assert!(install.binary_path.exists());

    // Also verify automatic Steam library discovery (`custom_dir = None`)
    let auto_install = detect_melvor_install(None).expect("should auto-detect local Steam install");
    assert!(auto_install.binary_path.exists());

    // Verify PckArchive direct reading + fingerprint determinism
    let archive = PckArchive::open(&install.binary_path).expect("should open embedded PCK v4");
    assert!(archive.list_entries().len() > 1_000);
    let fp1 = archive.fingerprint().expect("fingerprint 1");
    let fp2 = archive.fingerprint().expect("fingerprint 2");
    assert_eq!(fp1, fp2, "fingerprint must be deterministic");
    assert_eq!(fp1.melvor_base_md5.len(), 32);

    // Extract full bundle into temp cache dir
    let cache = tempfile::tempdir().expect("tempdir");
    let bundle = extract_game_bundle(&install, cache.path()).expect("should extract bundle");
    assert_eq!(bundle.fingerprint, fp1);

    // 1. MelvorBase.json (>10 MB valid JSON)
    let melvor_bytes = fs::read(&bundle.melvor_base_json).expect("read MelvorBase.json");
    assert!(
        melvor_bytes.len() > 10 * 1024 * 1024,
        "expected MelvorBase.json > 10 MB, got {} bytes",
        melvor_bytes.len()
    );
    let parsed_json: serde_json::Value =
        serde_json::from_slice(&melvor_bytes).expect("MelvorBase.json must be valid JSON");
    assert!(parsed_json.get("Objects").is_some());

    // 2. Locale/en_GB.po (>1,000 parsed entries)
    let po_text = fs::read_to_string(&bundle.en_gb_po).expect("read en_GB.po");
    let po_map = parse_po(&po_text);
    assert!(
        po_map.len() > 1_000,
        "expected > 1,000 parsed .po entries, got {}",
        po_map.len()
    );

    // 3. >= 100 valid decoded .webp/.png icons
    assert!(
        bundle.icon_manifest.len() >= 100,
        "expected >= 100 decoded icons, got {}",
        bundle.icon_manifest.len()
    );
    let mut checked = 0usize;
    for (res_path, disk_path) in &bundle.icon_manifest {
        assert!(
            res_path.starts_with("res://"),
            "icon manifest key must start with res://: {res_path}"
        );
        let bytes = fs::read(disk_path).expect("icon file must exist on disk");
        let is_webp = bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
        let is_png = bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n";
        assert!(
            is_webp || is_png,
            "icon {res_path} ({}) must have valid WebP or PNG magic",
            disk_path.display()
        );
        checked += 1;
        if checked >= 200 {
            break;
        }
    }

    // 4. Verify cache reuse on second extraction (unchanged fingerprint)
    let mtime_before = fs::metadata(&bundle.melvor_base_json)
        .unwrap()
        .modified()
        .unwrap();
    let bundle2 =
        extract_game_bundle(&install, cache.path()).expect("cached extraction should succeed");
    assert_eq!(bundle2.fingerprint, bundle.fingerprint);
    assert_eq!(bundle2.icon_manifest.len(), bundle.icon_manifest.len());
    let mtime_after = fs::metadata(&bundle2.melvor_base_json)
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(
        mtime_before, mtime_after,
        "cached extraction should skip rewriting MelvorBase.json"
    );
}
