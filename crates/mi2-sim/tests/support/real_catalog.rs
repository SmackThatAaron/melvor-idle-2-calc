//! Shared fixture for simulation tests. These tests read rules and localized
//! names. Icon extraction and the disk cache have their own PCK tests.
use std::sync::OnceLock;

use mi2_data::{GameCatalog, load_catalog_from_str};
use mi2_pck::pck::{EN_GB_PO_ENTRY_PATH, MELVOR_BASE_ENTRY_PATH, PckArchive};
use mi2_pck::steam::detect_melvor_install;

pub fn real_catalog() -> Option<&'static GameCatalog> {
    static CATALOG: OnceLock<Option<GameCatalog>> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            let install = detect_melvor_install(None).ok()?;
            let archive = PckArchive::open(&install.binary_path).expect("read installed game");
            let read = |path| {
                let bytes = archive
                    .read_entry(path)
                    .expect("read installed catalog entry");
                String::from_utf8(bytes).expect("UTF-8 catalog entry")
            };
            Some(
                load_catalog_from_str(
                    &read(MELVOR_BASE_ENTRY_PATH),
                    &read(EN_GB_PO_ENTRY_PATH),
                    Default::default(),
                )
                .expect("load installed simulation rules"),
            )
        })
        .as_ref()
}
