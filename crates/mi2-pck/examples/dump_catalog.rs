use std::path::PathBuf;

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .expect("usage: dump_catalog <output-dir>");
    std::fs::create_dir_all(&out_dir).expect("create output directory");
    let install =
        mi2_pck::steam::detect_melvor_install(None).expect("detect Melvor Idle 2 install");
    let archive = mi2_pck::pck::PckArchive::open(&install.binary_path).expect("open game PCK");
    let base = archive
        .read_entry(mi2_pck::pck::MELVOR_BASE_ENTRY_PATH)
        .expect("read MelvorBase.json");
    let po = archive
        .read_entry(mi2_pck::pck::EN_GB_PO_ENTRY_PATH)
        .expect("read en_GB.po");
    let base_path = out_dir.join("MelvorBase.json");
    let po_path = out_dir.join("en_GB.po");
    std::fs::write(&base_path, base).expect("write MelvorBase.json");
    std::fs::write(&po_path, po).expect("write en_GB.po");
    println!("{}", base_path.display());
}
