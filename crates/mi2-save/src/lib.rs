pub mod decoder;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mi2_data::GameCatalog;
use mi2_data::profile::{
    ActiveAstrologyBonusEvent, ActiveRareBonusEvent, AgilityTechniqueProgress,
    AstrologyConstellationState, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment,
    HuntingAnimalConfig, HuntingAnimalProgress, PlayerProfile, RanchingAnimalSlot,
    RanchingEnclosureAssignment, RanchingLandSnapshot, SkillLoadout, SlayerMasterConfig,
};
use mi2_data::raw::RawTypedData;
use mi2_data::requirements::{evaluate_requirements, parse_requirements};
use serde::{Deserialize, Serialize};

pub use crate::decoder::{
    MAX_SUPPORTED_SAVE_VERSION, MIN_SUPPORTED_SAVE_VERSION, SaveError, SaveHeaderPreview,
    decode_save_bytes, decode_save_header,
};

/// Maximum compressed `.sav` file size accepted by [`import_save_file`] (64 MiB).
pub const MAX_COMPRESSED_SAVE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum compressed prefix read per save file during discovery header previews (512 KiB).
const MAX_HEADER_PEEK_BYTES: u64 = 512 * 1024;

/// Result of importing a local Melvor Idle 2 `.sav` file into a [`PlayerProfile`].
#[derive(Debug, Clone)]
pub struct SaveImportResult {
    pub profile: PlayerProfile,
    pub warnings: Vec<String>,
}

/// Metadata for a locally discovered Melvor Idle 2 `.sav` (or fallback `.bak`) file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredSave {
    pub path: PathBuf,
    pub steam_id: String,
    pub file_name: String,
    pub is_backup: bool,
    pub modified_epoch_ms: Option<u64>,
    pub header: Option<SaveHeaderPreview>,
}

/// Discovers local Melvor Idle 2 `.sav` files strictly read-only across platform locations:
/// - Linux: `~/.local/share/Games By Malcs/Melvor Idle 2/steam/<steamId>/saves/*.sav`
/// - macOS: `~/Library/Application Support/Games By Malcs/Melvor Idle 2/steam/<steamId>/saves/*.sav`
///   (plus `~/Library/Application Support/Godot/app_userdata/Melvor Idle 2` fallback)
/// - Windows: `%APPDATA%\Games By Malcs\Melvor Idle 2\steam\<steamId>\saves\*.sav`
///   (plus `%LOCALAPPDATA%` and `Godot\app_userdata\Melvor Idle 2` fallbacks)
pub fn discover_local_saves() -> Vec<DiscoveredSave> {
    let mut roots = Vec::new();
    if let Some(roaming_data) = dirs::data_dir() {
        roots.push(roaming_data);
    }
    if let Some(local_data) = dirs::data_local_dir()
        && !roots.contains(&local_data)
    {
        roots.push(local_data);
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let p = PathBuf::from(appdata);
            if !roots.contains(&p) {
                roots.push(p);
            }
        }
        if let Ok(local_appdata) = std::env::var("LOCALAPPDATA") {
            let p = PathBuf::from(local_appdata);
            if !roots.contains(&p) {
                roots.push(p);
            }
        }
    }
    discover_local_saves_in_roots(&roots)
}

/// Discovers `.sav` (and orphan `.bak` fallback) files under one or more candidate platform
/// data roots (`~/.local/share`, `%APPDATA%`, or direct `Melvor Idle 2` directories).
///
/// Strictly read-only: never creates or mutates any directory or save file.
pub fn discover_local_saves_in_roots(roots: &[PathBuf]) -> Vec<DiscoveredSave> {
    let mut seen_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let mut discovered = Vec::new();

    for root in roots {
        for (steam_id, saves_dir) in resolve_candidate_save_dirs(root) {
            let Ok(save_entries) = fs::read_dir(&saves_dir) else {
                continue;
            };

            let mut sav_stems: BTreeSet<String> = BTreeSet::new();
            let mut candidates: Vec<(PathBuf, String, bool)> = Vec::new();

            for entry in save_entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                    continue;
                };
                let is_sav = ext.eq_ignore_ascii_case("sav");
                let is_bak = ext.eq_ignore_ascii_case("bak");
                if !is_sav && !is_bak {
                    continue;
                }
                let Some(stem) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(ToOwned::to_owned)
                else {
                    continue;
                };
                if is_sav {
                    sav_stems.insert(stem.clone());
                }
                candidates.push((path, stem, is_bak));
            }

            for (path, stem, is_backup) in candidates {
                // Only surface `.bak` files when the corresponding primary `.sav` is absent.
                if is_backup && sav_stems.contains(&stem) {
                    continue;
                }
                if !seen_paths.insert(path.clone()) {
                    continue;
                }
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let modified_epoch_ms = fs::metadata(&path)
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                let header = File::open(&path).ok().and_then(|file| {
                    let mut buf = Vec::new();
                    file.take(MAX_HEADER_PEEK_BYTES)
                        .read_to_end(&mut buf)
                        .ok()?;
                    decode_save_header(&buf).ok()
                });

                discovered.push(DiscoveredSave {
                    path,
                    steam_id: steam_id.clone(),
                    file_name,
                    is_backup,
                    modified_epoch_ms,
                    header,
                });
            }
        }
    }

    // Sort primary `.sav` first, then newest modified timestamp first, then path.
    discovered.sort_by(|a, b| {
        a.is_backup
            .cmp(&b.is_backup)
            .then_with(|| b.modified_epoch_ms.cmp(&a.modified_epoch_ms))
            .then_with(|| a.path.cmp(&b.path))
    });
    discovered
}

fn resolve_candidate_save_dirs(root: &Path) -> Vec<(String, PathBuf)> {
    let mut dirs_out = Vec::new();
    let mut seen_dirs: BTreeSet<PathBuf> = BTreeSet::new();

    let app_bases = [
        root.join("Games By Malcs").join("Melvor Idle 2"),
        root.join("Godot")
            .join("app_userdata")
            .join("Melvor Idle 2"),
        root.to_path_buf(),
    ];

    for base in app_bases {
        let steam_dir = base.join("steam");
        if let Ok(steam_entries) = fs::read_dir(&steam_dir) {
            for steam_entry in steam_entries.flatten() {
                let steam_path = steam_entry.path();
                if !steam_path.is_dir() {
                    continue;
                }
                let steam_id = steam_entry.file_name().to_string_lossy().to_string();
                let saves_dir = steam_path.join("saves");
                if saves_dir.is_dir() && seen_dirs.insert(saves_dir.clone()) {
                    dirs_out.push((steam_id, saves_dir));
                }
            }
        }

        for (label, rel) in [
            ("local", Path::new("local").join("saves")),
            ("local", PathBuf::from("saves")),
        ] {
            let saves_dir = base.join(rel);
            if saves_dir.is_dir() && seen_dirs.insert(saves_dir.clone()) {
                dirs_out.push((label.to_string(), saves_dir));
            }
        }
    }

    dirs_out
}

/// Imports a local Melvor Idle 2 `.sav` file strictly read-only into a [`PlayerProfile`].
pub fn import_save_file(path: &Path, catalog: &GameCatalog) -> Result<SaveImportResult, SaveError> {
    let pre_meta = fs::metadata(path)?;
    if !pre_meta.is_file() {
        return Err(SaveError::CorruptData(format!(
            "save path is not a regular file: {}",
            path.display()
        )));
    }
    if pre_meta.len() > MAX_COMPRESSED_SAVE_BYTES {
        return Err(SaveError::CorruptData(format!(
            "compressed save file exceeds safety limit of {MAX_COMPRESSED_SAVE_BYTES} bytes"
        )));
    }
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(SaveError::CorruptData(format!(
            "save path is not a regular file: {}",
            path.display()
        )));
    }
    if meta.len() > MAX_COMPRESSED_SAVE_BYTES {
        return Err(SaveError::CorruptData(format!(
            "compressed save file exceeds safety limit of {MAX_COMPRESSED_SAVE_BYTES} bytes"
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_COMPRESSED_SAVE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if (bytes.len() as u64) > MAX_COMPRESSED_SAVE_BYTES {
        return Err(SaveError::CorruptData(format!(
            "compressed save file exceeds safety limit of {MAX_COMPRESSED_SAVE_BYTES} bytes"
        )));
    }
    let mut result = import_save_bytes(&bytes, catalog)?;
    result.profile.source_save_path = Some(path.to_string_lossy().to_string());
    Ok(result)
}

/// Imports compressed `.sav` bytes into a [`PlayerProfile`] validated against `catalog`.
pub fn import_save_bytes(
    bytes: &[u8],
    catalog: &GameCatalog,
) -> Result<SaveImportResult, SaveError> {
    let decoded = decode_save_bytes(bytes)?;
    Ok(map_decoded_save_to_profile(decoded, catalog))
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn sanitize_profile_id_from_uuid(uuid: &str, name: &str) -> String {
    let candidate = format!("save_{uuid}");
    let sanitized: String = candidate
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(128)
        .collect();
    if !sanitized.is_empty()
        && sanitized
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return sanitized;
    }
    let fallback: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect();
    if fallback.is_empty() {
        "imported_profile".to_string()
    } else {
        format!("save_{fallback}")
    }
}

fn is_consumable_item(item_id: &str, catalog: &GameCatalog) -> bool {
    let Some(item) = catalog.items.get(item_id) else {
        return false;
    };
    if item.capabilities.food.is_some()
        || item.capabilities.fishing_bait.is_some()
        || item.capabilities.hunting_trap.is_some()
        || item.capabilities.compost.is_some()
        || item.capabilities.bury.is_some()
    {
        return true;
    }
    if let Some(eq) = &item.capabilities.equipment
        && (eq.can_equip_quantity || eq.ammo_type.is_some() || !eq.consumes_on.is_empty())
    {
        return true;
    }
    if let Some(tb) = &item.capabilities.toolbelt
        && (tb.can_equip_quantity || !tb.consumes_on.is_empty())
    {
        return true;
    }
    item.bank_tags.iter().any(|t| {
        t.bank_tag.contains("Potion")
            || t.bank_tag.contains("Rune")
            || t.bank_tag.contains("Food")
            || t.bank_tag.contains("Consumable")
    })
}

fn is_potion_item(item_id: &str, slot_id: &str, catalog: &GameCatalog) -> bool {
    if slot_id.contains("Potion") {
        return true;
    }
    catalog
        .herblore_recipes
        .values()
        .any(|r| r.products.iter().any(|p| p.item_id == item_id))
}

// ShopComponent.ProcessToolRefunds uses the retired tools' original costs.
// The live catalog excludes these 24 IDs, so retain their migration data here.
fn retired_tool_refund(id: &str) -> Option<(&'static str, u64, i64)> {
    let tool = id.strip_prefix("MelvorBase:")?;
    let tier = ["Axe", "Pickaxe", "FishingRod"]
        .iter()
        .find_map(|suffix| tool.strip_suffix(suffix))?;
    Some(match tier {
        "Copper" => ("MelvorBase:CopperBar", 25, 2_000),
        "Iron" => ("MelvorBase:IronBar", 50, 15_000),
        "Steel" => ("MelvorBase:SteelBar", 100, 50_000),
        "Mithril" => ("MelvorBase:MithrilBar", 150, 100_000),
        "Adamant" => ("MelvorBase:AdamantiteBar", 200, 250_000),
        "Rune" => ("MelvorBase:RuniteBar", 350, 500_000),
        "Dawnsteel" => ("MelvorBase:DawnsteelBar", 650, 1_500_000),
        "Dragon" => ("MelvorBase:DragoniteBar", 1_000, 6_000_000),
        _ => return None,
    })
}

fn map_decoded_save_to_profile(
    decoded: decoder::DecodedSave,
    catalog: &GameCatalog,
) -> SaveImportResult {
    let validate = !catalog.skills.is_empty() || !catalog.items.is_empty();
    let mut warnings = decoded.warnings;

    let mut profile = PlayerProfile {
        id: sanitize_profile_id_from_uuid(&decoded.header.uuid, &decoded.header.character_name),
        name: if decoded.header.character_name.is_empty() {
            "Imported Character".to_string()
        } else {
            decoded.header.character_name.clone()
        },
        gamemode: decoded.header.gamemode.clone(),
        updated_at_epoch_ms: now_epoch_ms(),
        source_save_version: Some(decoded.header.version),
        is_demo: decoded.header.is_demo,
        ..PlayerProfile::default()
    };

    // 1. Skills (XP -> Level via StandardExperienceTable.Default; cap 99 matches live ExperienceComponent)
    let skill_level_cap = mi2_data::requirements::MAX_LIVE_SKILL_LEVEL;
    for (skill_id, xp) in &decoded.skill_xp {
        if validate && !catalog.skills.contains_key(skill_id) {
            warnings.push(format!("Ignored unknown skill `{skill_id}` from save"));
            continue;
        }
        let level = decoder::standard_level_from_xp(*xp, skill_level_cap);
        profile.set_skill_progress(skill_id.clone(), level, *xp);
    }

    // HitpointsEntity.OnSaveLoaded restores the level-10 floor, even if
    // the XP record was absent. Preserve all progress above the floor.
    const HP: &str = "MelvorBase:Hitpoints";
    if catalog.skills.contains_key(HP) && profile.skill_level(HP) < 10 {
        profile.set_skill_progress(HP, 10, decoder::standard_xp_for_level(10));
    }

    // 2. Bank inventory & OwnedPool
    profile.bank_placeholders = decoded
        .bank_placeholders
        .iter()
        .filter(|id| !validate || catalog.items.contains_key(*id))
        .cloned()
        .collect::<BTreeSet<String>>()
        .into();
    profile.locked_bank_items = decoded
        .locked_bank_items
        .iter()
        .filter(|id| !validate || catalog.items.contains_key(*id))
        .cloned()
        .collect();
    for (item_id, qty) in &decoded.bank_quantities {
        if *qty == 0 {
            continue;
        }
        if validate && !catalog.items.contains_key(item_id) {
            warnings.push(format!(
                "Skipped bank item `{item_id}` (not present in live Tier-1 catalog)"
            ));
            continue;
        }
        profile.owned_pool.set_bank_quantity(item_id.clone(), *qty);
        profile.owned_pool.mark_owned(item_id.clone());
        profile.discovered_items.insert(item_id.clone());
        if is_consumable_item(item_id, catalog) {
            profile
                .owned_pool
                .set_consumable_quantity(item_id.clone(), *qty);
        }
    }

    // 3. Currencies (Wallet)
    for (currency_id, qty) in &decoded.currencies {
        if validate && !catalog.currencies.contains_key(currency_id) {
            warnings.push(format!(
                "Ignored unknown currency `{currency_id}` from save"
            ));
            continue;
        }
        profile.owned_pool.set_currency(currency_id.clone(), *qty);
    }
    // Ensure GP & SlayerCoins fallback from header if wallet omitted them
    let has_gp = profile
        .owned_pool
        .currencies
        .contains_key("MelvorBase:GoldPieces")
        || profile.owned_pool.currencies.contains_key("MelvorBase:GP");
    if !has_gp && decoded.header.gp != 0 {
        if !validate || catalog.currencies.contains_key("MelvorBase:GoldPieces") {
            profile
                .owned_pool
                .set_currency("MelvorBase:GoldPieces", decoded.header.gp);
        } else if catalog.currencies.contains_key("MelvorBase:GP") {
            profile
                .owned_pool
                .set_currency("MelvorBase:GP", decoded.header.gp);
        }
    }
    if !profile
        .owned_pool
        .currencies
        .contains_key("MelvorBase:SlayerCoins")
        && (!validate || catalog.currencies.contains_key("MelvorBase:SlayerCoins"))
        && decoded.header.slayer_coins != 0
    {
        profile
            .owned_pool
            .set_currency("MelvorBase:SlayerCoins", decoded.header.slayer_coins);
    }

    // 4. Shop purchases
    for (purchase_id, count) in &decoded.shop_purchases {
        let pool = &mut profile.owned_pool;
        let gp = "MelvorBase:GoldPieces";
        // OnSaveLoaded refunds once per ID, regardless of the saved count.
        if let Some((item, bars, refund)) = retired_tool_refund(purchase_id) {
            pool.set_bank_quantity(item, pool.bank_quantity(item).saturating_add(bars));
            pool.mark_owned(item);
            profile.discovered_items.insert(item.into());
            pool.set_currency(gp, pool.currency(gp).saturating_add(refund));
            continue;
        }
        if validate && !catalog.shop_purchases.contains_key(purchase_id) {
            warnings.push(format!(
                "Skipped shop purchase `{purchase_id}` (not present in live Tier-1 catalog)"
            ));
            continue;
        }
        // ReimburseSprinklerGP keeps the unlock and uses fixed historical GP amounts.
        const ALPHA_0_5_3: i32 = 6;
        if decoded.header.version < ALPHA_0_5_3 {
            let refund = match purchase_id.as_str() {
                "MelvorBase:SprinklersI" => 1_000_000,
                "MelvorBase:SprinklersII" => 6_900_000,
                "MelvorBase:SprinklersIII" => 20_000_000,
                "MelvorBase:SprinklersIV" => 100_000_000,
                _ => 0,
            };
            if refund > 0 {
                pool.set_currency(gp, pool.currency(gp).saturating_add(refund));
            }
        }
        profile.set_shop_purchase(purchase_id.clone(), *count);
    }

    // 5. Quests
    for (quest_id, step) in &decoded.active_quest_steps {
        if validate && !catalog.quests.contains_key(quest_id) {
            continue;
        }
        profile.active_quest_steps.insert(quest_id.clone(), *step);
    }
    for quest_id in &decoded.claimable_quests {
        if validate && !catalog.quests.contains_key(quest_id) {
            warnings.push(format!("Skipped unknown/unreleased quest `{quest_id}`"));
            continue;
        }
        profile.active_quest_steps.remove(quest_id);
        profile.active_quest_step_progress.remove(quest_id);
        profile.claimable_quests.insert(quest_id.clone());
    }
    for quest_id in &decoded.completed_quests {
        if validate && !catalog.quests.contains_key(quest_id) {
            warnings.push(format!("Skipped unknown/unreleased quest `{quest_id}`"));
            continue;
        }
        profile.complete_quest(quest_id.clone());
    }

    // 6. Pets
    for pet_id in &decoded.owned_pets {
        if validate && !catalog.pets.contains_key(pet_id) {
            warnings.push(format!("Skipped unknown/unreleased pet `{pet_id}`"));
            continue;
        }
        profile.owned_pets.insert(pet_id.clone());
    }

    // 7. Combat Equipment + Loadouts + Food + Prayers + Magic Spells
    {
        let mut combat_loadout = SkillLoadout::default();
        for (slot_id, eq) in &decoded.combat_equipment {
            if validate && !catalog.equipment_slots.contains_key(slot_id) {
                warnings.push(format!(
                    "Skipped equipment slot `{slot_id}` (disabled or unknown)"
                ));
                continue;
            }
            if validate && !catalog.items.contains_key(&eq.item_id) {
                warnings.push(format!(
                    "Skipped equipped item `{}` (not in live catalog)",
                    eq.item_id
                ));
                continue;
            }
            combat_loadout
                .equipment
                .insert(slot_id.clone(), eq.item_id.clone());
            let entry = profile
                .equipped_items
                .entry(eq.item_id.clone())
                .or_insert(0);
            *entry = entry.saturating_add(eq.quantity);
            profile.owned_pool.mark_owned(eq.item_id.clone());
            profile.discovered_items.insert(eq.item_id.clone());

            // Track equipped ammo / stackable consumables (e.g. Offhand Lit Lanterns) into
            // `consumable_quantities` without clobbering `combat_loadout.ammo` with non-ammo slots.
            let equip_cap = catalog
                .items
                .get(&eq.item_id)
                .and_then(|i| i.capabilities.equipment.as_ref());
            let is_stackable_or_consumable = equip_cap.is_some_and(|e| {
                e.ammo_type.is_some() || e.can_equip_quantity || !e.consumes_on.is_empty()
            });
            let is_ammo =
                equip_cap.is_some_and(|e| e.ammo_type.is_some()) || slot_id == "MelvorBase:Ammo";
            if is_stackable_or_consumable || is_ammo {
                let current_qty = profile.owned_pool.consumable_quantity(&eq.item_id);
                profile.owned_pool.set_consumable_quantity(
                    eq.item_id.clone(),
                    current_qty.saturating_add(u64::from(eq.quantity)),
                );
                let cfg = ConsumableSlotConfig::new(eq.item_id.clone(), DepletionMode::Deplete);
                if is_ammo {
                    combat_loadout.ammo = Some(cfg);
                } else {
                    combat_loadout
                        .extra_consumables
                        .insert(slot_id.clone(), cfg);
                }
            }
        }

        for (slot_id, prayer_id) in &decoded.selected_prayers {
            if validate
                && (!catalog.prayer_slots.contains_key(slot_id)
                    || !catalog.prayers.contains_key(prayer_id))
            {
                continue;
            }
            combat_loadout
                .prayers
                .insert(slot_id.clone(), prayer_id.clone());
        }
        if let Some(spell_id) = &decoded.selected_magic_spell
            && (!validate || catalog.magic_spells.contains_key(spell_id))
        {
            combat_loadout.magic_spell = Some(spell_id.clone());
        }
        if let Some(imb_id) = &decoded.selected_magic_imbuement
            && (!validate || catalog.imbuements.contains_key(imb_id))
        {
            combat_loadout.magic_imbuement = Some(imb_id.clone());
        }

        // Resolve active attack stance from equipped weapon's WeaponType (defaulting to
        // `MelvorBase:Melee` when unarmed, and falling back to the weapon type's first stance
        // rather than an unrelated weapon type's stance).
        let has_combat_state = !combat_loadout.equipment.is_empty()
            || !combat_loadout.prayers.is_empty()
            || combat_loadout.magic_spell.is_some()
            || combat_loadout.magic_imbuement.is_some()
            || decoded.has_combat_player
            || !decoded.selected_stances.is_empty();
        if has_combat_state {
            let equipped_weapon_type = combat_loadout
                .equipment
                .get("MelvorBase:Weapon")
                .and_then(|item_id| catalog.items.get(item_id))
                .and_then(|item| item.capabilities.weapon.as_ref())
                .or_else(|| {
                    combat_loadout.equipment.values().find_map(|item_id| {
                        catalog
                            .items
                            .get(item_id)
                            .and_then(|item| item.capabilities.weapon.as_ref())
                    })
                })
                .map(|w| w.weapon_type.as_str())
                .unwrap_or("MelvorBase:Melee");
            let resolved_stance = decoded
                .selected_stances
                .get(equipped_weapon_type)
                .filter(|stance_id| !validate || catalog.attack_stances.contains_key(*stance_id))
                .or_else(|| {
                    catalog
                        .weapon_types
                        .get(equipped_weapon_type)
                        .and_then(|w| {
                            w.stances
                                .iter()
                                .find(|s| !validate || catalog.attack_stances.contains_key(*s))
                        })
                });
            if let Some(stance_id) = resolved_stance {
                combat_loadout.attack_stance = Some(stance_id.clone());
            }
        }

        if !combat_loadout.equipment.is_empty()
            || !combat_loadout.prayers.is_empty()
            || combat_loadout.magic_spell.is_some()
            || combat_loadout.magic_imbuement.is_some()
            || combat_loadout.attack_stance.is_some()
        {
            profile
                .skill_loadouts
                .insert("MelvorBase:Combat".to_string(), combat_loadout);
        }
    }

    // 8. Per-Skill Toolbelts (including Combat Toolbelt)
    for (entity_id, slots) in &decoded.toolbelts {
        if validate && entity_id != "MelvorBase:Combat" && !catalog.skills.contains_key(entity_id) {
            continue;
        }
        let mut valid_slots = BTreeMap::new();
        let mut potion_cfg: Option<ConsumableSlotConfig> = None;
        let mut extra_consumables: BTreeMap<String, ConsumableSlotConfig> = BTreeMap::new();

        for (slot_id, eq) in slots {
            if validate && !catalog.toolbelt_slots.contains_key(slot_id) {
                warnings.push(format!("Skipped unknown toolbelt slot `{slot_id}`"));
                continue;
            }
            if validate && !catalog.items.contains_key(&eq.item_id) {
                warnings.push(format!(
                    "Skipped toolbelt item `{}` (not in live catalog)",
                    eq.item_id
                ));
                continue;
            }
            valid_slots.insert(slot_id.clone(), eq.item_id.clone());
            let entry = profile
                .equipped_toolbelt_items
                .entry(eq.item_id.clone())
                .or_insert(0);
            *entry = entry.saturating_add(eq.quantity);
            profile.owned_pool.mark_owned(eq.item_id.clone());
            profile.discovered_items.insert(eq.item_id.clone());

            let stackable_tb = catalog
                .items
                .get(&eq.item_id)
                .and_then(|i| i.capabilities.toolbelt.as_ref())
                .is_some_and(|tb| tb.can_equip_quantity || !tb.consumes_on.is_empty());
            if stackable_tb {
                let current_qty = profile.owned_pool.consumable_quantity(&eq.item_id);
                profile.owned_pool.set_consumable_quantity(
                    eq.item_id.clone(),
                    current_qty.saturating_add(u64::from(eq.quantity)),
                );
                if is_potion_item(&eq.item_id, slot_id, catalog) {
                    potion_cfg = Some(ConsumableSlotConfig::new(
                        eq.item_id.clone(),
                        DepletionMode::Deplete,
                    ));
                } else {
                    extra_consumables.insert(
                        slot_id.clone(),
                        ConsumableSlotConfig::new(eq.item_id.clone(), DepletionMode::Deplete),
                    );
                }
            }
        }

        if !valid_slots.is_empty() {
            let loadout = profile.skill_loadouts.entry(entity_id.clone()).or_default();
            loadout.toolbelt.extend(valid_slots);
            if potion_cfg.is_some() {
                loadout.potion = potion_cfg;
            }
            loadout.extra_consumables.extend(extra_consumables);
        }
    }

    // 9. Selected Food (Combat, Agility, Thieving), Fishing Bait & Hunting Trap/Trapless
    for (entity_id, food_item_id) in &decoded.selected_food {
        if validate && !catalog.items.contains_key(food_item_id) {
            continue;
        }
        let loadout = profile.skill_loadouts.entry(entity_id.clone()).or_default();
        loadout.food = Some(ConsumableSlotConfig::new(
            food_item_id.clone(),
            DepletionMode::Deplete,
        ));
    }
    if let Some(bait_id) = &decoded.selected_fishing_bait
        && (!validate || catalog.items.contains_key(bait_id))
    {
        let loadout = profile
            .skill_loadouts
            .entry("MelvorBase:Fishing".to_string())
            .or_default();
        loadout.bait = Some(ConsumableSlotConfig::new(
            bait_id.clone(),
            DepletionMode::Deplete,
        ));
    }
    profile.current_hp = decoded.current_hp.map(f64::from);
    profile.hunting_survey_blocked = decoded.hunting_survey_blocked;
    profile.hunting_auto_swap = decoded.hunting_auto_swap;
    if let Some(sel_animal) = &decoded.hunting_selected_animal
        && (!validate || catalog.hunting_animals.contains_key(sel_animal))
    {
        profile.hunting_selected_animal = Some(sel_animal.clone());
    }
    for (animal_id, cfg) in &decoded.hunting_animal_configs {
        if validate && !catalog.hunting_animals.contains_key(animal_id) {
            continue;
        }
        let selected_trap = cfg
            .selected_trap
            .as_ref()
            .filter(|id| !validate || catalog.items.contains_key(*id))
            .cloned();
        // An empty saved setup explicitly clears the previous animal's trap and bait.
        profile.hunting_animal_configs.insert(
            animal_id.clone(),
            HuntingAnimalConfig {
                selected_trap,
                use_bait: cfg.use_bait,
                trapless_enabled: cfg.trapless_enabled,
            },
        );
    }
    if let Some(sel_animal) = &profile.hunting_selected_animal
        && let Some(cfg) = profile.hunting_animal_configs.get(sel_animal)
    {
        let loadout = profile
            .skill_loadouts
            .entry("MelvorBase:Hunting".to_string())
            .or_default();
        loadout.trapless_enabled = cfg.trapless_enabled;
        if let Some(trap_id) = &cfg.selected_trap {
            loadout.trap = Some(ConsumableSlotConfig::new(
                trap_id.clone(),
                DepletionMode::Deplete,
            ));
        }
        if cfg.use_bait
            && let Some(pref_bait) = catalog
                .hunting_animals
                .get(sel_animal)
                .and_then(|a| a.preferred_bait.as_ref())
        {
            loadout.bait = Some(ConsumableSlotConfig::new(
                pref_bait.clone(),
                DepletionMode::Deplete,
            ));
        }
    }

    for (recipe, effects) in &decoded.woodcutting_overgrowth {
        if !validate {
            for (id, &count) in effects {
                profile
                    .woodcutting_overgrowth
                    .entry(recipe.clone())
                    .or_default()
                    .insert(id.clone(), count);
            }
            continue;
        }
        let Some(tree) = catalog.woodcutting_recipes.get(recipe) else {
            continue;
        };
        for (id, &count) in effects {
            if catalog
                .overgrowth_effects
                .get(id)
                .is_some_and(|effect| tree.category.as_ref() == Some(&effect.applies_to_category))
            {
                profile
                    .woodcutting_overgrowth
                    .entry(recipe.clone())
                    .or_default()
                    .insert(id.clone(), count);
            }
        }
    }

    // 10. Hunting Journal
    profile.hunting_unique_rare_species_found = decoded.hunting_unique_rare_species_found;
    profile.hunting_unique_collectables_found = decoded.hunting_unique_collectables_found;
    for (animal_id, entry) in &decoded.hunting_journal {
        if validate && !catalog.hunting_animals.contains_key(animal_id) {
            warnings.push(format!("Skipped unknown hunting animal `{animal_id}`"));
            continue;
        }
        let cap = catalog
            .hunting_animals
            .get(animal_id)
            .map_or(25, |a| if a.log_to_journal { 25 } else { 1 });
        let journal_level = decoder::hunting_journal_level_from_xp(entry.xp, cap);
        profile.hunting_journal.insert(
            animal_id.clone(),
            HuntingAnimalProgress {
                discovered: entry.discovered,
                journal_level,
                journal_xp: entry.xp,
            },
        );
    }

    // 11. Agility Techniques & Shortcuts
    for (tech_id, xp) in &decoded.agility_technique_xp {
        if validate && !catalog.agility_techniques.contains_key(tech_id) {
            warnings.push(format!("Skipped unknown agility technique `{tech_id}`"));
            continue;
        }
        let cap = catalog
            .agility_techniques
            .get(tech_id)
            .map_or(50, |t| t.level_cap);
        let level = decoder::agility_technique_level_from_xp(*xp, cap);
        profile
            .agility_techniques
            .insert(tech_id.clone(), AgilityTechniqueProgress { level, xp: *xp });
    }
    for obs_id in &decoded.agility_shortcuts {
        if validate && !catalog.agility_obstacles.contains_key(obs_id) {
            continue;
        }
        profile.agility_shortcuts.insert(obs_id.clone());
    }
    if let Some(course_id) = &decoded.active_agility_course
        && (!validate || catalog.agility_courses.contains_key(course_id))
    {
        profile.active_agility_course = Some(course_id.clone());
    }
    if let Some(path_id) = &decoded.active_agility_path
        && (!validate || catalog.agility_course_paths.contains_key(path_id))
    {
        profile.active_agility_path = Some(path_id.clone());
    }

    // 12. Astrology Constellations & Nodes
    for (constellation_id, state) in &decoded.astrology_constellations {
        if validate
            && !catalog
                .astrology_constellations
                .contains_key(constellation_id)
        {
            warnings.push(format!(
                "Skipped unknown astrology constellation `{constellation_id}`"
            ));
            continue;
        }
        let minor: BTreeSet<String> = state
            .unlocked_minor_nodes
            .iter()
            .filter(|id| !validate || catalog.astrology_nodes.contains_key(*id))
            .cloned()
            .collect();
        let major: BTreeSet<String> = state
            .unlocked_major_nodes
            .iter()
            .filter(|id| !validate || catalog.astrology_nodes.contains_key(*id))
            .cloned()
            .collect();
        profile.astrology_constellations.insert(
            constellation_id.clone(),
            AstrologyConstellationState {
                knowledge: state.knowledge,
                unlocked_minor_nodes: minor,
                unlocked_major_nodes: major,
            },
        );
    }

    // 12b. Active Astrology & Rare Bonus Events (Aurora, Blue Moon, Blood Moon, 16 Skill Auroras)
    if let Some(ev) = &decoded.active_astrology_bonus_event {
        if !validate || catalog.astrology_bonuses_events.contains_key(&ev.event_id) {
            profile.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
                event_id: ev.event_id.clone(),
                charges_left: ev.charges_left,
                is_activated: ev.is_activated,
            });
        } else {
            warnings.push(format!(
                "Skipped unknown astrology bonus event `{}`",
                ev.event_id
            ));
        }
    }
    for (skill_id, ev) in &decoded.active_rare_bonus_events {
        if !validate || catalog.rare_bonuses_events.contains_key(&ev.event_id) {
            if let Some(&ticks) = decoded.rare_bonus_timer_ticks.get(skill_id) {
                profile
                    .rare_bonus_timer_ticks
                    .insert(skill_id.clone(), ticks);
            }
            profile.active_rare_bonus_events.insert(
                skill_id.clone(),
                ActiveRareBonusEvent {
                    event_id: ev.event_id.clone(),
                    charges_left: ev.charges_left,
                    is_activated: ev.is_activated,
                },
            );
        } else {
            warnings.push(format!(
                "Skipped unknown rare bonus event `{}` on `{skill_id}`",
                ev.event_id
            ));
        }
    }

    // 13. Slayer Masters & Blocked Enemies
    for (master_id, m) in &decoded.slayer_masters {
        if validate && !catalog.slayer_masters.contains_key(master_id) {
            warnings.push(format!("Skipped unknown slayer master `{master_id}`"));
            continue;
        }
        let blocked_enemies: BTreeSet<String> = m
            .blocked_enemies
            .iter()
            .filter(|id| !validate || catalog.enemies.contains_key(*id))
            .cloned()
            .collect();
        let current_task_enemy = m
            .current_task_enemy
            .as_ref()
            .filter(|id| !validate || catalog.enemies.contains_key(*id))
            .cloned();
        profile.slayer_preferences.masters.insert(
            master_id.clone(),
            SlayerMasterConfig {
                blocked_enemies,
                skipped_enemies: BTreeSet::new(),
                extended_enemies: BTreeSet::new(),
                auto_slayer: m.auto_slayer,
                resume_current_task: false,
                pending_assignment: false,
                current_task_enemy: current_task_enemy.clone(),
                current_task_length: m.task_length,
                current_task_progress: m.task_progress,
            },
        );
        if m.is_extended && current_task_enemy.is_some() {
            profile
                .slayer_current_task_extended
                .insert(master_id.clone());
        }
    }

    // 14. Farming Plots
    let mut mill = decoded.grain_mill.clone();
    if validate {
        mill.hopper.retain(|id, _| catalog.items.contains_key(id));
        mill.ready = mill.ready.filter(|(id, _)| catalog.items.contains_key(id));
        mill.recipe_id = mill
            .recipe_id
            .filter(|id| catalog.grain_mill_recipes.contains_key(id));
    }
    if mill != Default::default() {
        profile.farming.grain_mill = Some(mill);
    }
    for (plot_id, plot) in &decoded.farming_plots {
        if !plot.unlocked {
            continue;
        }
        if validate && !catalog.farming_plots.contains_key(plot_id) {
            warnings.push(format!("Skipped unknown farming plot `{plot_id}`"));
            continue;
        }
        profile.farming.unlocked_plots.insert(plot_id.clone());
        let recipe_id = plot
            .recipe_id
            .as_ref()
            .filter(|id| !validate || catalog.farming_recipes.contains_key(*id))
            .cloned();
        let compost_item_id = plot
            .compost_item_id
            .as_ref()
            .filter(|id| !validate || catalog.items.contains_key(*id))
            .cloned();
        let selected_recipe_id = plot
            .selected_recipe_id
            .as_ref()
            .filter(|id| !validate || catalog.farming_recipes.contains_key(*id))
            .cloned();
        let selected_compost_item_id = plot
            .selected_compost_item_id
            .as_ref()
            .filter(|id| !validate || catalog.items.contains_key(*id))
            .cloned();
        let has_recipe = recipe_id.is_some();
        let crop = if has_recipe {
            plot.crop.clone().filter(|c| match c {
                mi2_data::profile::FarmingCrop::Ready { item_id, .. } => {
                    !validate || catalog.items.contains_key(item_id)
                }
                _ => true,
            })
        } else {
            None
        };
        let is_growing = has_recipe && plot.is_growing;
        let providing_bonuses = has_recipe && plot.providing_bonuses;
        if providing_bonuses && let Some(ticks) = decoded.farming_bonus_ticks.get(plot_id) {
            profile
                .farming
                .bonus_ticks_left
                .insert(plot_id.clone(), *ticks);
        }
        profile.farming.plot_assignments.insert(
            plot_id.clone(),
            FarmingPlotAssignment {
                crop,
                recipe_id,
                is_growing: Some(is_growing),
                is_watered: plot.is_watered,
                providing_bonuses,
                compost_item_id,
                selected_recipe_id,
                selected_compost_item_id,
                auto_plant: plot.auto_plant,
                auto_harvest: plot.auto_harvest,
                auto_compost: plot.auto_compost,
                auto_water: plot.auto_water,
            },
        );
    }

    // 15. Ranching Lands, Enclosures, Upgrades & Active Animals
    profile.ranching.snapshot = decoded.ranching_snapshot;
    for (land_id, land) in &decoded.ranching_lands {
        if validate && !catalog.ranching_lands.contains_key(land_id) {
            warnings.push(format!("Skipped unknown ranching land `{land_id}`"));
            continue;
        }
        if land.purchased {
            profile.ranching.unlocked_lands.insert(land_id.clone());
        }
        if let Some(enclosure_id) = &land.enclosure_id
            && (!validate || catalog.ranching_enclosures.contains_key(enclosure_id))
        {
            let active_upgrades: BTreeSet<String> = land
                .active_upgrades
                .iter()
                .filter(|id| !validate || catalog.ranching_enclosure_upgrades.contains_key(*id))
                .cloned()
                .collect();
            let auto_buy_animals: BTreeSet<String> = land
                .auto_buy_animals
                .iter()
                .filter(|id| !validate || catalog.ranching_animals.contains_key(*id))
                .cloned()
                .collect();
            let mut grouped_animals: BTreeMap<(String, Option<String>), u32> = BTreeMap::new();
            let mut snapshot = RanchingLandSnapshot {
                enclosure_id: enclosure_id.clone(),
                maintenance: land.maintenance,
                custom_ticks: land.custom_ticks,
                breed_ticks: land.breed_ticks,
                ..Default::default()
            };
            for animal in &land.animals {
                if validate && !catalog.ranching_animals.contains_key(&animal.animal_id) {
                    continue;
                }
                let variant_id = animal
                    .variant_id
                    .as_ref()
                    .filter(|id| !validate || catalog.ranching_animal_variants.contains_key(*id))
                    .cloned();
                let mut individual = animal.clone();
                individual.variant_id = variant_id.clone();
                if validate {
                    let recipe = &catalog.ranching_animals[&animal.animal_id];
                    individual.active_treats.retain(|id| {
                        catalog.items.contains_key(id)
                            && recipe.treats.iter().any(|treat| treat.item_id == *id)
                    });
                }
                snapshot.animals.push(individual);
                *grouped_animals
                    .entry((animal.animal_id.clone(), variant_id))
                    .or_insert(0) += 1;
            }
            profile
                .ranching
                .snapshot
                .get_or_insert_default()
                .lands
                .insert(land_id.clone(), snapshot);
            let animals: Vec<RanchingAnimalSlot> = grouped_animals
                .into_iter()
                .map(|((animal_id, variant_id), count)| RanchingAnimalSlot {
                    animal_id,
                    variant_id,
                    count,
                })
                .collect();

            profile.ranching.enclosures.insert(
                land_id.clone(),
                RanchingEnclosureAssignment {
                    enclosure_id: enclosure_id.clone(),
                    active_upgrades,
                    animals,
                    auto_buy_animals,
                },
            );
        }
    }
    for (variant_id, count) in &decoded.ranching_discovered_variants {
        if validate && !catalog.ranching_animal_variants.contains_key(variant_id) {
            continue;
        }
        profile
            .ranching
            .discovered_variants
            .insert(variant_id.clone(), *count);
    }
    for item_id in &decoded.ranching_blacklisted_treats {
        if validate && !catalog.items.contains_key(item_id) {
            continue;
        }
        profile.ranching.blacklisted_treats.insert(item_id.clone());
    }

    profile.sync_unlock_mirrors();

    // 16. Statistics Trackers & Discovered Items
    profile.item_statistics = decoded.item_statistics.into();
    profile.currency_statistics = decoded.currency_statistics.into();
    profile.enemy_statistics = decoded.enemy_statistics.into();
    profile.dungeon_statistics = decoded.dungeon_statistics.into();
    profile.slayer_master_statistics = decoded.slayer_master_statistics.into();
    profile.agility_course_statistics = decoded.agility_course_statistics.into();
    profile.astrology_event_statistics = decoded.astrology_event_statistics.into();
    profile.hunting_animal_statistics = decoded.hunting_animal_statistics.into();
    profile.hunting_species_statistics = decoded.hunting_species_statistics.into();
    profile.farming_recipe_statistics = decoded.farming_recipe_statistics.into();
    profile.ranching_animal_statistics = decoded.ranching_animal_statistics.into();
    profile.simple_statistics = decoded.simple_statistics;

    if let Some(found_map) = profile.item_statistics.get("MelvorBase:BankItemFound") {
        let discovered: Vec<String> = found_map
            .iter()
            .filter(|(_, val)| **val >= 1.0)
            .map(|(id, _)| id.clone())
            .collect();
        for item_id in discovered {
            if !validate || catalog.items.contains_key(&item_id) {
                profile.discovered_items.insert(item_id);
            }
        }
    }

    // 17. Derive Mastery Guild Ranks & Bonuses from saved task progress + catalog definitions
    if validate {
        derive_mastery_guild_unlocks(&decoded.mastery_guild_tasks, catalog, &mut profile);
        derive_thieving_unlocks(catalog, &mut profile);
    }

    SaveImportResult { profile, warnings }
}

fn goal_max_progress(goal_val: &serde_json::Value) -> Option<f64> {
    goal_val
        .get("Data")
        .and_then(|d| d.get("Quantity").or_else(|| d.get("MaxProgress")))
        .and_then(serde_json::Value::as_f64)
}

fn goal_expected_id(goal_val: &serde_json::Value) -> Option<&str> {
    goal_val
        .get("Data")
        .and_then(|d| d.get("Id"))
        .and_then(serde_json::Value::as_str)
}

/// Evaluates `MasteryGuildComponent.OnSaveLoaded()` rank & bonus derivation from decoded tasks.
fn derive_mastery_guild_unlocks(
    saved_tasks: &BTreeMap<String, BTreeMap<String, decoder::DecodedMasteryTask>>,
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
) {
    // Group catalog tasks by skill_id
    let mut tasks_by_skill: HashMap<&str, Vec<&mi2_data::MasteryGuildTask>> = HashMap::new();
    for task in catalog.mastery_guild_tasks.values() {
        if let Some(skill_id) = task.skill_id.as_deref() {
            tasks_by_skill.entry(skill_id).or_default().push(task);
        }
    }

    // Group catalog ranks by skill_id
    let mut ranks_by_skill: HashMap<&str, Vec<&mi2_data::MasteryGuildRank>> = HashMap::new();
    for rank in catalog.mastery_guild_ranks.values() {
        if let Some(skill_id) = rank.skill_id.as_deref() {
            ranks_by_skill.entry(skill_id).or_default().push(rank);
        }
    }

    for (skill_id, tasks) in &tasks_by_skill {
        let saved_for_skill = saved_tasks.get(*skill_id);
        let task_by_id: HashMap<&str, &mi2_data::MasteryGuildTask> =
            tasks.iter().map(|t| (t.id.as_str(), *t)).collect();

        // Seed effective `(progress, complete)` per goal-bearing task, honoring
        // `ActiveMasteryGuildTask.ReadFrom` goal-ID verification and `goal_complete => max_progress`.
        let mut goal_state: HashMap<&str, (f64, bool)> = HashMap::with_capacity(tasks.len());
        for task in tasks {
            let Some(goal_val) = &task.goal else {
                continue;
            };
            let max_p = goal_max_progress(goal_val);
            let expected_id = goal_expected_id(goal_val);
            let saved = saved_for_skill.and_then(|m| m.get(&task.id));
            let (mut progress, mut complete) = match saved {
                Some(s) if s.has_active_goal => {
                    let id_matches = match expected_id {
                        Some(exp) => s.goal_id.as_deref() == Some(exp),
                        None => true,
                    };
                    if id_matches {
                        (s.goal_progress, s.goal_complete)
                    } else {
                        (0.0, false)
                    }
                }
                _ => (0.0, false),
            };
            if complete && let Some(m) = max_p {
                progress = progress.max(m);
            }
            if let Some(m) = max_p
                && m > 0.0
                && progress >= m
            {
                complete = true;
            }
            goal_state.insert(task.id.as_str(), (progress, complete));
        }

        // Propagate `LinkedTask` chains iteratively to fixed point (with cycle guard) mirroring
        // `MasteryGuildComponent.OnSaveLoaded()` + `ActiveMasteryGuildTask.UpdateForLinkedTaskProgress`.
        let max_passes = tasks.len().max(1);
        for _ in 0..max_passes {
            let mut changed = false;
            for task in tasks {
                let Some(linked_id) = task.linked_task.as_deref() else {
                    continue;
                };
                let Some(goal_val) = &task.goal else {
                    continue;
                };
                let Some(&(linked_prog, linked_complete)) = goal_state.get(linked_id) else {
                    continue;
                };
                let effective_linked_prog = if linked_complete {
                    task_by_id
                        .get(linked_id)
                        .and_then(|lt| lt.goal.as_ref())
                        .and_then(goal_max_progress)
                        .map_or(linked_prog, |m| linked_prog.max(m))
                } else {
                    linked_prog
                };
                if let Some((prog, comp)) = goal_state.get_mut(task.id.as_str())
                    && effective_linked_prog > *prog
                {
                    *prog = effective_linked_prog;
                    if let Some(max_p) = goal_max_progress(goal_val)
                        && max_p > 0.0
                        && *prog >= max_p
                    {
                        *comp = true;
                    }
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        let mut total_points: i64 = 0;
        let mut earned_points: i64 = 0;

        for task in tasks {
            let pts = catalog
                .mastery_guild_categories
                .get(&task.category)
                .map_or(0, |c| c.base_points);
            total_points = total_points.saturating_add(pts.max(0));

            let saved = saved_for_skill.and_then(|m| m.get(&task.id));
            let active_goal_ok = if task.goal.is_some() {
                goal_state
                    .get(task.id.as_str())
                    .is_some_and(|&(_, complete)| complete)
            } else {
                true
            };
            let trigger_goal_ok = if task.has_trigger_goal {
                saved.is_some_and(|s| s.trigger_goal_met)
            } else {
                true
            };
            let condition_goal_ok = if let Some(raw_cond) = &task.condition_goal {
                match serde_json::from_value::<RawTypedData>(raw_cond.clone()) {
                    Ok(typed) => {
                        let mut scratch = Vec::new();
                        let reqs = parse_requirements(
                            &[typed],
                            "MasteryGuildTask.ConditionGoal",
                            &mut scratch,
                        );
                        evaluate_requirements(&reqs, profile, catalog).is_unlocked()
                    }
                    Err(_) => false,
                }
            } else {
                true
            };

            let is_completed = active_goal_ok && trigger_goal_ok && condition_goal_ok;
            let current_prog = goal_state.get(task.id.as_str()).map_or(0.0, |&(p, _)| p);
            if is_completed || current_prog > 0.0 || (task.has_trigger_goal && trigger_goal_ok) {
                profile
                    .mastery_guild_task_progress
                    .entry((*skill_id).to_string())
                    .or_default()
                    .insert(
                        task.id.clone(),
                        mi2_data::MasteryTaskProgress {
                            progress: current_prog,
                            completed: is_completed,
                            // Absence of a trigger satisfies that prerequisite,
                            // but is never evidence of the event itself.
                            trigger_met: task.has_trigger_goal && trigger_goal_ok,
                        },
                    );
            }
            if is_completed {
                earned_points = earned_points.saturating_add(pts.max(0));
            }
        }

        if let Some(ranks) = ranks_by_skill.get(skill_id) {
            for rank in ranks {
                if !rank.point_percent_required.is_finite() || rank.point_percent_required < 0.0 {
                    continue;
                }
                let req_pts_f = ((total_points as f64) * rank.point_percent_required).ceil();
                if !req_pts_f.is_finite() || req_pts_f > (i64::MAX as f64) {
                    continue;
                }
                let req_pts = req_pts_f as i64;
                if earned_points >= req_pts {
                    profile.unlock_mastery_guild_rank((*skill_id).to_string(), rank.id.clone());
                }
            }
        }
    }

    // Unlock all MasteryGuildBonuses whose requirements (now including computed ranks) are met
    for bonus in catalog.mastery_guild_bonuses.values() {
        if evaluate_requirements(&bonus.requirements, profile, catalog).is_unlocked() {
            profile.mastery_guild_bonuses.insert(bonus.id.clone());
        }
    }
}

/// Evaluates unlocked Thieving distractions & heist bonuses from live profile requirements.
fn derive_thieving_unlocks(catalog: &GameCatalog, profile: &mut PlayerProfile) {
    for distraction in catalog.thieving_distractions.values() {
        let shop_ok = distraction
            .linked_shop_purchase
            .as_deref()
            .is_none_or(|p| profile.shop_purchase_count(p) > 0);
        if shop_ok
            && evaluate_requirements(&distraction.requirements, profile, catalog).is_unlocked()
        {
            profile.thieving_distractions.insert(distraction.id.clone());
        }
    }
    for heist in catalog.thieving_heist_bonuses.values() {
        if evaluate_requirements(&heist.requirements, profile, catalog).is_unlocked() {
            profile.thieving_heist_bonuses.insert(heist.id.clone());
        }
    }
}
