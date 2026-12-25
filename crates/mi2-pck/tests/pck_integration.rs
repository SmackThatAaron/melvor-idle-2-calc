use std::fs;
use std::path::PathBuf;

use mi2_pck::ctex::decode_ctex_payload;
use mi2_pck::pck::PckArchive;
use mi2_pck::po::parse_po;
use mi2_pck::steam::{SteamPlatform, detect_melvor_install, parse_library_folders_vdf};
use mi2_pck::{PckError, extract_game_bundle};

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
    out.extend_from_slice(b"GDPC"); // magic (0..4)
    out.extend_from_slice(&4u32.to_le_bytes()); // format = 4 (4..8)
    out.extend_from_slice(&4u32.to_le_bytes()); // major (8..12)
    out.extend_from_slice(&8u32.to_le_bytes()); // minor (12..16)
    out.extend_from_slice(&0u32.to_le_bytes()); // patch (16..20)
    out.extend_from_slice(&2u32.to_le_bytes()); // flags = PACK_REL_FILEBASE (20..24)
    out.extend_from_slice(&file_base.to_le_bytes()); // file_base (24..32)
    out.extend_from_slice(&dir_base.to_le_bytes()); // dir_base (32..40)
    out.resize(HEADER_LEN, 0); // reserved (40..104)
    out.extend_from_slice(&data_section);

    // Directory table at pck_start + dir_base
    out.extend_from_slice(&(entry_meta.len() as u32).to_le_bytes());
    for (path, rel_offset, size, flags) in entry_meta {
        let path_bytes = path.as_bytes();
        let padded_len = (path_bytes.len() + 3) & !3;
        let padded_len = padded_len.max(4);
        out.extend_from_slice(&(padded_len as u32).to_le_bytes());
        out.extend_from_slice(path_bytes);
        out.resize(out.len() + (padded_len - path_bytes.len()), 0);
        out.extend_from_slice(&rel_offset.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&[0u8; 16]); // md5 (computed dynamically on fingerprint)
        out.extend_from_slice(&flags.to_le_bytes());
    }

    out
}

/// Build a synthetic Windows PE32+ executable with an optional `"pck"` COFF section and/or
/// Authenticode Certificate Table (`DataDirectory[4]`).
fn make_synthetic_pe32_plus(
    pck_section_payload: Option<&[u8]>,
    appended_pck_with_footer: Option<&[u8]>,
    authenticode_trailer: Option<&[u8]>,
    record_cert_table: bool,
) -> Vec<u8> {
    let e_lfanew: usize = 0x80;
    let opt_hdr_size: usize = 240; // Standard PE32+ Optional Header with 16 DataDirectories
    let num_sections: u16 = if pck_section_payload.is_some() { 2 } else { 1 };

    let mut exe = vec![0u8; 512];
    // DOS header
    exe[0..2].copy_from_slice(b"MZ");
    exe[0x3C..0x40].copy_from_slice(&(e_lfanew as u32).to_le_bytes());

    // PE signature + COFF header (24 bytes)
    exe[e_lfanew..e_lfanew + 4].copy_from_slice(b"PE\0\0");
    exe[e_lfanew + 4..e_lfanew + 6].copy_from_slice(&0x8664u16.to_le_bytes()); // Machine: AMD64
    exe[e_lfanew + 6..e_lfanew + 8].copy_from_slice(&num_sections.to_le_bytes());
    exe[e_lfanew + 20..e_lfanew + 22].copy_from_slice(&(opt_hdr_size as u16).to_le_bytes());

    // Optional Header (PE32+ magic = 0x020B, NumberOfRvaAndSizes = 16 at offset +108)
    let opt_off = e_lfanew + 24;
    exe[opt_off..opt_off + 2].copy_from_slice(&0x020Bu16.to_le_bytes());
    exe[opt_off + 108..opt_off + 112].copy_from_slice(&16u32.to_le_bytes());

    // Section table immediately follows Optional Header
    let sec_table_off = opt_off + opt_hdr_size;
    assert!(sec_table_off + (num_sections as usize) * 40 <= 512);

    // Section 0: `.text` at file offset 512, raw size 512
    exe[sec_table_off..sec_table_off + 5].copy_from_slice(b".text");
    exe[sec_table_off + 16..sec_table_off + 20].copy_from_slice(&512u32.to_le_bytes());
    exe[sec_table_off + 20..sec_table_off + 24].copy_from_slice(&512u32.to_le_bytes());
    // Append `.text` raw body (512 bytes)
    exe.extend_from_slice(&[0x90u8; 512]);

    // Optional Section 1: `pck` at file offset 1024, padded to 512-byte FileAlignment
    if let Some(pck_bytes) = pck_section_payload {
        let raw_ptr = exe.len() as u32;
        let aligned_len = pck_bytes.len().div_ceil(512) * 512;
        let sec1_off = sec_table_off + 40;
        exe[sec1_off..sec1_off + 3].copy_from_slice(b"pck");
        exe[sec1_off + 8..sec1_off + 12].copy_from_slice(&(pck_bytes.len() as u32).to_le_bytes());
        exe[sec1_off + 16..sec1_off + 20].copy_from_slice(&(aligned_len as u32).to_le_bytes());
        exe[sec1_off + 20..sec1_off + 24].copy_from_slice(&raw_ptr.to_le_bytes());

        exe.extend_from_slice(pck_bytes);
        exe.resize(raw_ptr as usize + aligned_len, 0);
    }

    // Optional appended PCK + 12-byte `<Q4s` footer
    if let Some(pck_bytes) = appended_pck_with_footer {
        exe.extend_from_slice(pck_bytes);
        exe.extend_from_slice(&(pck_bytes.len() as u64).to_le_bytes());
        exe.extend_from_slice(b"GDPC");
    }

    // Optional trailing Authenticode signature blob
    if let Some(sig) = authenticode_trailer {
        if record_cert_table {
            // Simulate signtool 8-byte alignment padding before WIN_CERTIFICATE
            let pad = (8 - (exe.len() % 8)) % 8;
            exe.resize(exe.len() + pad, 0);
            let cert_offset = exe.len() as u32;
            let cert_size = sig.len() as u32;
            // DataDirectory[4] (Certificate Table) is at opt_off + 144 in PE32+
            exe[opt_off + 144..opt_off + 148].copy_from_slice(&cert_offset.to_le_bytes());
            exe[opt_off + 148..opt_off + 152].copy_from_slice(&cert_size.to_le_bytes());
        }
        exe.extend_from_slice(sig);
    }

    exe
}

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

    // Reject truncated compressed header (between 40 and 56 bytes for WebP/PNG)
    assert!(matches!(
        decode_ctex_payload(&ctex_webp[..48]),
        Err(PckError::InvalidCtex(_))
    ));

    // Reject truncated payload
    assert!(matches!(
        decode_ctex_payload(&ctex_webp[..ctex_webp.len() - 4]),
        Err(PckError::InvalidCtex(_))
    ));

    // Raw GST2 texture (data_fmt == 0) has no 4-byte payload_len at offset 52..56:
    // must return UnsupportedCtexFormat(0) even when total length < 56 or bytes 52..56 are 0xFFFFFFFF.
    let mut raw_short = ctex_webp[..52].to_vec();
    raw_short[36..40].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        decode_ctex_payload(&raw_short),
        Err(PckError::UnsupportedCtexFormat(0))
    ));

    let mut raw_with_pixels = raw_short.clone();
    raw_with_pixels.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0x11, 0x22, 0x33, 0x44]);
    assert!(matches!(
        decode_ctex_payload(&raw_with_pixels),
        Err(PckError::UnsupportedCtexFormat(0))
    ));

    // Basis Universal (data_fmt == 3) with only the 40-byte common header -> UnsupportedCtexFormat(3)
    let mut basis_hdr = ctex_webp[..40].to_vec();
    basis_hdr[36..40].copy_from_slice(&3u32.to_le_bytes());
    assert!(matches!(
        decode_ctex_payload(&basis_hdr),
        Err(PckError::UnsupportedCtexFormat(3))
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
fn test_extract_game_bundle_propagates_non_missing_icon_read_errors() {
    let base_json = br#"{"Objects":[{"Icon":"res://Assets/Icons/test.png"}]}"#;
    let po_bytes = b"msgid \"Test\"\nmsgstr \"Test\"\n";
    let import_bytes = b"[deps]\npath=\"res://.godot/imported/test.ctex\"\n";

    // Case 1: Encrypted `.import` entry must propagate `EncryptedArchive`, not be silently skipped.
    let tmp1 = tempfile::tempdir().expect("tempdir");
    let pck1_path = tmp1.path().join("MelvorIdle2.pck");
    let pck1 = make_synthetic_pck_v4(&[
        ("Data/Packages/MelvorBase.json", base_json, 0),
        ("Locale/en_GB.po", po_bytes, 0),
        ("Assets/Icons/test.png.import", import_bytes, 1), // ENTRY_FLAG_ENCRYPTED
    ]);
    fs::write(&pck1_path, &pck1).unwrap();
    let install1 = detect_melvor_install(Some(&pck1_path)).expect("detect synthetic pck");
    let cache1 = tempfile::tempdir().expect("cache1");
    assert!(matches!(
        extract_game_bundle(&install1, cache1.path()),
        Err(PckError::EncryptedArchive)
    ));

    // Case 2: Encrypted `.ctex` entry referenced by a valid `.import` must propagate `EncryptedArchive`.
    let tmp2 = tempfile::tempdir().expect("tempdir");
    let pck2_path = tmp2.path().join("MelvorIdle2.pck");
    let pck2 = make_synthetic_pck_v4(&[
        ("Data/Packages/MelvorBase.json", base_json, 0),
        ("Locale/en_GB.po", po_bytes, 0),
        ("Assets/Icons/test.png.import", import_bytes, 0),
        (".godot/imported/test.ctex", b"GST2encryptedpayload", 1), // ENTRY_FLAG_ENCRYPTED
    ]);
    fs::write(&pck2_path, &pck2).unwrap();
    let install2 = detect_melvor_install(Some(&pck2_path)).expect("detect synthetic pck");
    let cache2 = tempfile::tempdir().expect("cache2");
    assert!(matches!(
        extract_game_bundle(&install2, cache2.path()),
        Err(PckError::EncryptedArchive)
    ));

    // Case 3: Genuinely absent `.import` (`EntryNotFound`) is still skipped cleanly.
    let tmp3 = tempfile::tempdir().expect("tempdir");
    let pck3_path = tmp3.path().join("MelvorIdle2.pck");
    let pck3 = make_synthetic_pck_v4(&[
        ("Data/Packages/MelvorBase.json", base_json, 0),
        ("Locale/en_GB.po", po_bytes, 0),
    ]);
    fs::write(&pck3_path, &pck3).unwrap();
    let install3 = detect_melvor_install(Some(&pck3_path)).expect("detect synthetic pck");
    let cache3 = tempfile::tempdir().expect("cache3");
    let bundle3 = extract_game_bundle(&install3, cache3.path()).expect("missing import skips ok");
    assert!(bundle3.icon_manifest.is_empty());
}

#[test]
fn test_windows_pe_embedded_pck_section_and_authenticode_signed_exe() {
    let base_json = br#"{"Objects":[{"Id":"MelvorBase:Test"}]}"#;
    let po_bytes = b"msgid \"Sword\"\nmsgstr \"Sword\"\n";
    let pck_bytes = make_synthetic_pck_v4(&[
        ("Data/Packages/MelvorBase.json", base_json, 0),
        ("Locale/en_GB.po", po_bytes, 0),
    ]);
    let fake_authenticode = vec![0x30u8; 137]; // Non-GDPC trailing Authenticode PKCS#7 bytes

    // 1. PE32+ `.exe` with a 512-byte FileAlignment `"pck"` section AND trailing Authenticode bytes.
    let tmp_sec = tempfile::tempdir().expect("tempdir");
    let exe_sec_path = tmp_sec.path().join("MelvorIdle2.exe");
    let pe_sec = make_synthetic_pe32_plus(Some(&pck_bytes), None, Some(&fake_authenticode), true);
    assert_ne!(&pe_sec[pe_sec.len() - 4..], b"GDPC");
    fs::write(&exe_sec_path, &pe_sec).unwrap();

    let install = detect_melvor_install(Some(tmp_sec.path())).expect("detect Windows exe dir");
    assert_eq!(install.platform, SteamPlatform::Windows);
    assert_eq!(install.binary_path, exe_sec_path);

    let archive = PckArchive::open(&exe_sec_path).expect("should open PE pck section");
    assert_eq!(archive.list_entries().len(), 2);
    assert_eq!(
        archive
            .read_entry("Data/Packages/MelvorBase.json")
            .expect("read MelvorBase.json"),
        base_json
    );
    let fp = archive.fingerprint().expect("fingerprint");
    assert_eq!(fp.pck_entry_count, 2);
    assert_eq!(fp.melvor_base_md5.len(), 32);

    // 2. PE32+ `.exe` with an appended PCK + `<Q4s` trailer followed by 8-byte aligned
    //    Authenticode Certificate Table (`DataDirectory[4]`).
    let tmp_app = tempfile::tempdir().expect("tempdir");
    let exe_app_path = tmp_app.path().join("MelvorIdle2.exe");
    // Make PCK length intentionally non-8-byte-aligned via an odd-sized extra entry to exercise
    // the 0..7 zero alignment padding before `cert_offset`.
    let odd_pck = make_synthetic_pck_v4(&[
        ("Data/Packages/MelvorBase.json", base_json, 0),
        ("Locale/en_GB.po", b"msgid \"X\"\nmsgstr \"Y\"", 0),
    ]);
    let pe_app = make_synthetic_pe32_plus(None, Some(&odd_pck), Some(&fake_authenticode), true);
    assert_ne!(&pe_app[pe_app.len() - 4..], b"GDPC");
    fs::write(&exe_app_path, &pe_app).unwrap();

    let archive_app =
        PckArchive::open(&exe_app_path).expect("should open signed appended-PCK PE exe");
    assert_eq!(
        archive_app
            .read_entry("Data/Packages/MelvorBase.json")
            .expect("read MelvorBase.json"),
        base_json
    );

    // 3. Sibling `MelvorIdle2.pck` next to `MelvorIdle2.exe` is preferred by `detect_melvor_install`.
    let tmp_sib = tempfile::tempdir().expect("tempdir");
    let sib_exe = tmp_sib.path().join("MelvorIdle2.exe");
    let sib_pck = tmp_sib.path().join("MelvorIdle2.pck");
    fs::write(&sib_exe, b"MZstub-without-embedded-pck").unwrap();
    fs::write(&sib_pck, &pck_bytes).unwrap();

    let install_from_dir =
        detect_melvor_install(Some(tmp_sib.path())).expect("detect dir with sibling pck");
    assert_eq!(install_from_dir.platform, SteamPlatform::Windows);
    assert_eq!(install_from_dir.binary_path, sib_pck);

    let install_from_exe =
        detect_melvor_install(Some(&sib_exe)).expect("detect exe redirecting to sibling pck");
    assert_eq!(install_from_exe.platform, SteamPlatform::Windows);
    assert_eq!(install_from_exe.binary_path, sib_pck);

    let archive_sib = PckArchive::open(&install_from_dir.binary_path).expect("open sibling pck");
    assert_eq!(
        archive_sib
            .read_entry("Locale/en_GB.po")
            .expect("read en_GB.po"),
        po_bytes
    );
}

#[test]
fn test_extract_from_local_steam_install() {
    let steam_dir = std::env::var_os("MI2_STEAM_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|d| d.join("Steam/steamapps/common/Melvor Idle 2")))
        .unwrap_or_default();
    if !steam_dir.exists() {
        eprintln!(
            "Skipping test_extract_from_local_steam_install: {} not present",
            steam_dir.display()
        );
        return;
    }

    let install =
        detect_melvor_install(Some(&steam_dir)).expect("should detect local Steam install");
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

    // 3. >= 100 valid decoded .webp/.png icons, including GoldPieces.svg -> .ctex
    assert!(
        bundle.icon_manifest.len() >= 100,
        "expected >= 100 decoded icons, got {}",
        bundle.icon_manifest.len()
    );
    assert!(
        bundle
            .icon_manifest
            .keys()
            .any(|k| k.ends_with("GoldPieces.svg")),
        "expected GoldPieces.svg currency icon to be extracted into icon_manifest"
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

#[test]
fn test_pck_v4_oom_guard_rel_filebase_and_removed_flag() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. Corrupt PCK with entry_count exceeding remaining bytes must fail fast without OOM.
    let oom_path = tmp.path().join("oom.pck");
    let mut oom_buf = Vec::new();
    oom_buf.extend_from_slice(b"GDPC");
    oom_buf.extend_from_slice(&4u32.to_le_bytes()); // format = 4
    oom_buf.extend_from_slice(&4u32.to_le_bytes());
    oom_buf.extend_from_slice(&8u32.to_le_bytes());
    oom_buf.extend_from_slice(&0u32.to_le_bytes());
    oom_buf.extend_from_slice(&0u32.to_le_bytes()); // flags = 0
    oom_buf.extend_from_slice(&104u64.to_le_bytes()); // file_base
    oom_buf.extend_from_slice(&104u64.to_le_bytes()); // dir_base
    oom_buf.resize(104, 0);
    oom_buf.extend_from_slice(&1_500_000u32.to_le_bytes()); // bogus entry_count
    fs::write(&oom_path, &oom_buf).unwrap();
    assert!(matches!(
        PckArchive::open(&oom_path),
        Err(PckError::CorruptArchive(_))
    ));

    // 2. Embedded PCK v4 with flags == 0 (PACK_REL_FILEBASE unset) still resolves file_base
    //    relative to pck_start, and PACK_FILE_REMOVED (1 << 1) skips/removes entries.
    let mut pck = make_synthetic_pck_v4(&[
        ("Data/Packages/MelvorBase.json", b"{}", 0),
        ("Assets/Old.png", b"old_bytes", 0),
        ("Assets/Old.png", b"", 1 << 1),   // removes previous entry
        ("Assets/Ghost.png", b"", 1 << 1), // skipped standalone removed entry
        ("Locale/en_GB.po", b"msgid \"A\"\nmsgstr \"B\"\n", 0),
    ]);
    // Clear PACK_REL_FILEBASE flag (offset 20..24) to 0.
    pck[20..24].copy_from_slice(&0u32.to_le_bytes());

    let embedded_path = tmp.path().join("embedded_no_rel_flag.bin");
    let mut embedded = vec![0x7Fu8; 256]; // non-zero pck_start = 256
    embedded.extend_from_slice(&pck);
    embedded.extend_from_slice(&(pck.len() as u64).to_le_bytes());
    embedded.extend_from_slice(b"GDPC");
    fs::write(&embedded_path, &embedded).unwrap();

    let archive = PckArchive::open(&embedded_path).expect("v4 embedded with flags=0 must open");
    assert!(archive.has_entry("Data/Packages/MelvorBase.json"));
    assert!(archive.has_entry("Locale/en_GB.po"));
    assert!(!archive.has_entry("Assets/Old.png"));
    assert!(!archive.has_entry("Assets/Ghost.png"));
    assert_eq!(archive.list_entries().len(), 2);
    assert_eq!(
        archive
            .read_entry("Data/Packages/MelvorBase.json")
            .expect("read json"),
        b"{}"
    );
}

#[test]
fn test_po_parser_skips_fuzzy_resets_on_blank_and_strips_bom() {
    let po = "\u{FEFF}msgid \"First\"\nmsgstr \"FirstVal\"\n\n\
        #, fuzzy\n\
        msgid \"FuzzyOne\"\n\
        msgstr \"WrongTranslation\"\n\n\
        #, c-format, fuzzy\n\
        msgctxt \"Ctx\"\n\
        msgid \"FuzzyCtx\"\n\
        msgstr \"WrongCtx\"\n\n\
        #, fuzzy\n\n\
        msgid \"AfterOrphanFuzzy\"\n\
        msgstr \"GoodAfterBlank\"\n\n\
        msgctxt \"OrphanCtx\"\n\n\
        msgid \"AfterOrphanCtx\"\n\
        msgstr \"GoodPlain\"\n\n\
        #, not-fuzzy\n\
        msgid \"NotFuzzy\"\n\
        msgstr \"Kept\"\n";

    let map = parse_po(po);
    assert_eq!(map.get("First").map(String::as_str), Some("FirstVal"));
    assert!(!map.contains_key("FuzzyOne"));
    assert!(!map.contains_key("FuzzyCtx"));
    assert_eq!(
        map.get("AfterOrphanFuzzy").map(String::as_str),
        Some("GoodAfterBlank")
    );
    assert_eq!(
        map.get("AfterOrphanCtx").map(String::as_str),
        Some("GoodPlain")
    );
    assert_eq!(map.get("NotFuzzy").map(String::as_str), Some("Kept"));
}

#[test]
fn test_svg_icon_extraction_and_manifest_path_validation() {
    let base_json = br#"{"Objects":[{"Icon":"res://Assets/Icons/GoldPieces.svg"}]}"#;
    let po_bytes = b"msgid \"GP\"\nmsgstr \"GP\"\n";
    let import_bytes = b"[deps]\npath=\"res://.godot/imported/gold.ctex\"\n";
    let mut png_payload = Vec::new();
    png_payload.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png_payload.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
    let ctex = make_synthetic_gst2(32, 32, 1, &png_payload);

    let tmp = tempfile::tempdir().expect("tempdir");
    let pck_path = tmp.path().join("MelvorIdle2.pck");
    let pck = make_synthetic_pck_v4(&[
        ("Data/Packages/MelvorBase.json", base_json, 0),
        ("Locale/en_GB.po", po_bytes, 0),
        ("Assets/Icons/GoldPieces.svg.import", import_bytes, 0),
        (".godot/imported/gold.ctex", &ctex, 0),
    ]);
    fs::write(&pck_path, &pck).unwrap();

    let install = detect_melvor_install(Some(&pck_path)).expect("detect synthetic pck");
    let cache = tempfile::tempdir().expect("cache");
    let bundle = extract_game_bundle(&install, cache.path()).expect("extract bundle");
    let gold_path = bundle
        .icon_manifest
        .get("res://Assets/Icons/GoldPieces.svg")
        .expect("GoldPieces.svg should be extracted");
    assert!(gold_path.is_file());

    // Tamper cached manifest with a path traversal icon filename; cache loader must reject and re-extract.
    let manifest_path = cache.path().join("bundle_manifest.json");
    let mut manifest_val: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest_val["icons"]["res://Assets/Icons/GoldPieces.svg"] =
        serde_json::json!("../MelvorBase.json");
    fs::write(&manifest_path, serde_json::to_vec(&manifest_val).unwrap()).unwrap();

    let bundle_reextracted =
        extract_game_bundle(&install, cache.path()).expect("invalid manifest should re-extract");
    let fixed_gold = bundle_reextracted
        .icon_manifest
        .get("res://Assets/Icons/GoldPieces.svg")
        .expect("re-extracted GoldPieces.svg");
    assert!(fixed_gold.starts_with(cache.path().join("icons")));
}

#[test]
fn test_windows_steam_root_appmanifest_and_dynamic_exe_detection() {
    let base_json = br#"{"Objects":[{"Id":"MelvorBase:Test"}]}"#;
    let po_bytes = b"msgid \"Test\"\nmsgstr \"Test\"\n";
    let pck_bytes = make_synthetic_pck_v4(&[
        ("Data/Packages/MelvorBase.json", base_json, 0),
        ("Locale/en_GB.po", po_bytes, 0),
    ]);

    // Build an appended-PCK fake Windows `.exe` with a non-default name (`GamesByMalcs.Melvor2.exe`)
    let mut fake_exe = vec![b'M', b'Z'];
    fake_exe.resize(512, 0);
    fake_exe.extend_from_slice(&pck_bytes);
    fake_exe.extend_from_slice(&(pck_bytes.len() as u64).to_le_bytes());
    fake_exe.extend_from_slice(b"GDPC");

    let steam_root = tempfile::tempdir().expect("steam_root");
    let steamapps = steam_root.path().join("steamapps");
    let custom_dir = steamapps.join("common").join("Melvor Idle 2 Custom");
    fs::create_dir_all(&custom_dir).unwrap();
    fs::write(
        steamapps.join("appmanifest_3218350.acf"),
        "\"AppState\"\n{\n\t\"appid\"\t\t\"3218350\"\n\t\"installdir\"\t\t\"Melvor Idle 2 Custom\"\n}\n",
    )
    .unwrap();
    let exe_path = custom_dir.join("GamesByMalcs.Melvor2.exe");
    fs::write(&exe_path, &fake_exe).unwrap();

    // Selecting the Steam root folder itself resolves via appmanifest_3218350.acf + dynamic PCK scan
    let install = detect_melvor_install(Some(steam_root.path())).expect("detect via Steam root");
    assert_eq!(install.binary_path, exe_path);
    assert_eq!(install.platform, mi2_pck::steam::SteamPlatform::Windows);

    // Selecting the game folder directly also works for `Melvor Idle 2.exe` (with spaces)
    let dir2 = tempfile::tempdir().expect("dir2");
    let spaced_exe = dir2.path().join("Melvor Idle 2.exe");
    fs::write(&spaced_exe, &fake_exe).unwrap();
    let install2 = detect_melvor_install(Some(dir2.path())).expect("detect spaced exe");
    assert_eq!(install2.binary_path, spaced_exe);
    assert_eq!(install2.platform, mi2_pck::steam::SteamPlatform::Windows);
}

#[test]
fn test_detect_macos_app_bundle_and_steam_library() {
    let pck_bytes = make_synthetic_pck_v4(&[("res://test.txt", b"hello-macos", 0)]);

    // 1. Direct `.app` bundle with `Contents/Resources/MelvorIdle2.pck`
    let direct_root = tempfile::tempdir().expect("direct_root");
    let app_bundle = direct_root.path().join("Melvor Idle 2.app");
    let resources_dir = app_bundle.join("Contents").join("Resources");
    fs::create_dir_all(&resources_dir).unwrap();
    let pck_path = resources_dir.join("MelvorIdle2.pck");
    fs::write(&pck_path, &pck_bytes).unwrap();

    let from_app = detect_melvor_install(Some(&app_bundle)).expect("detect direct .app");
    assert_eq!(from_app.root_dir, app_bundle);
    assert_eq!(from_app.binary_path, pck_path);
    assert_eq!(from_app.platform, SteamPlatform::MacOS);

    // 2. Game folder containing `Melvor Idle 2.app`
    let from_game_dir = detect_melvor_install(Some(direct_root.path())).expect("detect game dir");
    assert_eq!(from_game_dir.root_dir, app_bundle);
    assert_eq!(from_game_dir.binary_path, pck_path);
    assert_eq!(from_game_dir.platform, SteamPlatform::MacOS);

    // 3. Steam root with `libraryfolders.vdf` + `appmanifest_3218350.acf` + `.app` bundle
    let steam_root = tempfile::tempdir().expect("steam_root");
    let ext_lib = tempfile::tempdir().expect("ext_lib");
    let steamapps = ext_lib.path().join("steamapps");
    let lib_app = steamapps
        .join("common")
        .join("Melvor Idle 2")
        .join("Melvor Idle 2.app");
    let lib_resources = lib_app.join("Contents").join("Resources");
    fs::create_dir_all(&lib_resources).unwrap();
    let lib_pck = lib_resources.join("MelvorIdle2.pck");
    fs::write(&lib_pck, &pck_bytes).unwrap();
    fs::write(
        steamapps.join("appmanifest_3218350.acf"),
        "\"AppState\"\n{\n\t\"appid\"\t\t\"3218350\"\n\t\"installdir\"\t\t\"Melvor Idle 2\"\n}\n",
    )
    .unwrap();
    fs::create_dir_all(steam_root.path().join("steamapps")).unwrap();
    fs::write(
        steam_root
            .path()
            .join("steamapps")
            .join("libraryfolders.vdf"),
        format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
            ext_lib.path().display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();

    let from_vdf = detect_melvor_install(Some(steam_root.path())).expect("detect via macOS VDF");
    assert_eq!(from_vdf.root_dir, lib_app);
    assert_eq!(from_vdf.binary_path, lib_pck);
    assert_eq!(from_vdf.platform, SteamPlatform::MacOS);

    // 4. Embedded PCK fallback inside `Contents/MacOS/MelvorIdle2`
    let emb_root = tempfile::tempdir().expect("emb_root");
    let emb_app = emb_root.path().join("MelvorIdle2.app");
    let emb_macos = emb_app.join("Contents").join("MacOS");
    fs::create_dir_all(&emb_macos).unwrap();
    let mut fake_macho = b"\xcf\xfa\xed\xfe".to_vec();
    fake_macho.resize(512, 0);
    fake_macho.extend_from_slice(&pck_bytes);
    fake_macho.extend_from_slice(&(pck_bytes.len() as u64).to_le_bytes());
    fake_macho.extend_from_slice(b"GDPC");
    let emb_bin = emb_macos.join("MelvorIdle2");
    fs::write(&emb_bin, &fake_macho).unwrap();

    let from_emb = detect_melvor_install(Some(&emb_app)).expect("detect embedded macOS binary");
    assert_eq!(from_emb.root_dir, emb_app);
    assert_eq!(from_emb.binary_path, emb_bin);
    assert_eq!(from_emb.platform, SteamPlatform::MacOS);

    let from_bin = detect_melvor_install(Some(&emb_bin)).expect("detect picked macOS binary");
    assert_eq!(from_bin.root_dir, emb_app);
    assert_eq!(from_bin.binary_path, emb_bin);
    assert_eq!(from_bin.platform, SteamPlatform::MacOS);

    // 5. Direct `.pck` file & `Contents/Resources` directory normalize `root_dir` to `.app`
    let from_pck = detect_melvor_install(Some(&pck_path)).expect("detect direct macOS .pck");
    assert_eq!(from_pck.root_dir, app_bundle);
    assert_eq!(from_pck.binary_path, pck_path);
    assert_eq!(from_pck.platform, SteamPlatform::MacOS);

    let from_resources =
        detect_melvor_install(Some(&resources_dir)).expect("detect macOS Contents/Resources dir");
    assert_eq!(from_resources.root_dir, app_bundle);
    assert_eq!(from_resources.binary_path, pck_path);
    assert_eq!(from_resources.platform, SteamPlatform::MacOS);

    // 6. Non-macOS Windows install under a `*.app` ancestor folder is not misclassified as macOS
    let win_root = tempfile::tempdir().expect("win_root");
    let win_dir = win_root.path().join("wrapper.app").join("game");
    fs::create_dir_all(&win_dir).unwrap();
    fs::write(win_dir.join("MelvorIdle2.exe"), b"MZ").unwrap();
    let win_pck = win_dir.join("MelvorIdle2.pck");
    fs::write(&win_pck, &pck_bytes).unwrap();
    let from_win_dir =
        detect_melvor_install(Some(&win_dir)).expect("detect Windows install under .app ancestor");
    assert_eq!(from_win_dir.root_dir, win_dir);
    assert_eq!(from_win_dir.binary_path, win_pck);
    assert_eq!(from_win_dir.platform, SteamPlatform::Windows);
}
