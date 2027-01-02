use std::collections::{BTreeMap, BTreeSet, HashMap};

use brotli_decompressor::{BrotliDecompressStream, BrotliResult, BrotliState, StandardAlloc};
use mi2_data::profile::{FarmingCrop, RanchingSnapshot};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Minimum supported Melvor Idle 2 `SaveVersion` (`SaveVersion.Initial = 0`).
pub const MIN_SUPPORTED_SAVE_VERSION: i32 = 0;

/// Maximum supported Melvor Idle 2 `SaveVersion` (`SaveVersion.Alpha0_11_9 = 34`).
pub const MAX_SUPPORTED_SAVE_VERSION: i32 = 34;

/// Safety cap on decompressed `.sav` payload size (128 MiB; typical live saves are ~3 MiB).
const MAX_DECOMPRESSED_BYTES: usize = 128 * 1024 * 1024;
/// Safety cap on a single decoded .NET string length (1 MiB).
const MAX_STRING_BYTES: usize = 1024 * 1024;
/// Safety cap on any single collection count in a binary region.
const MAX_COLLECTION_LEN: usize = 1_000_000;

/// Named `SaveVersion` integer thresholds extracted from `GamesByMalcs.Melvor2.Saves.SaveVersion`.
#[allow(dead_code)]
mod save_version {
    pub const ALPHA_0_4_4: i32 = 1;
    pub const ALPHA_0_4_5: i32 = 2;
    pub const ALPHA_0_5_0: i32 = 4;
    pub const ALPHA_0_6_0: i32 = 7;
    pub const LOCALIZATION: i32 = 9;
    pub const ALPHA_0_7_0: i32 = 10;
    pub const ALPHA_0_7_4: i32 = 11;
    pub const ALPHA_0_8_0: i32 = 13;
    pub const ALPHA_0_8_2: i32 = 14;
    pub const ALPHA_0_8_3: i32 = 15;
    pub const ALPHA_0_9_0: i32 = 16;
    pub const ALPHA_0_9_5: i32 = 20;
    pub const ALPHA_0_10_0: i32 = 21;
    pub const ALPHA_0_10_4: i32 = 23;
    pub const ALPHA_0_11_0: i32 = 24;
    pub const ALPHA_0_11_1: i32 = 25;
    pub const ALPHA_0_11_5: i32 = 29;
    pub const ALPHA_0_11_7: i32 = 32;
    pub const ALPHA_0_11_9: i32 = 34;
}

/// Typed errors returned while decompressing or decoding a local Melvor Idle 2 `.sav` file.
#[derive(Debug, Error)]
pub enum SaveError {
    #[error("I/O error reading save file: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to decompress Brotli save stream: {0}")]
    Decompression(String),
    #[error(
        "unsupported save version {found} (supported range: {min_supported}..={max_supported})"
    )]
    UnsupportedVersion {
        found: i32,
        min_supported: i32,
        max_supported: i32,
    },
    #[error("corrupted or truncated save data: {0}")]
    CorruptData(String),
}

mod timestamp_binary_serde {
    use std::fmt;

    use serde::{Deserializer, Serializer, de};

    pub fn serialize<S>(value: &i64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<i64, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct I64OrStringVisitor;

        impl de::Visitor<'_> for I64OrStringVisitor {
            type Value = i64;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an i64 or a base-10 string representing an i64")
            }

            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(v)
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                i64::try_from(v).map_err(|_| E::custom(format!("i64 out of range: {v}")))
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                v.parse::<i64>().map_err(E::custom)
            }
        }

        deserializer.deserialize_any(I64OrStringVisitor)
    }
}

/// Decoded `SaveHeader` metadata from the head of a `.sav` stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveHeaderPreview {
    pub version: i32,
    pub uuid: String,
    pub character_name: String,
    pub gamemode: String,
    #[serde(with = "timestamp_binary_serde")]
    pub timestamp_binary: i64,
    pub active_entity_name: String,
    pub active_action_name: String,
    pub total_level: i32,
    pub gp: i64,
    pub slayer_coins: i64,
    pub is_demo: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DecodedEquippedSlot {
    pub item_id: String,
    pub quantity: u32,
}

#[derive(Debug, Clone, Default)]
pub struct DecodedHuntingJournalEntry {
    pub discovered: bool,
    pub xp: f64,
}

#[derive(Debug, Clone, Default)]
pub struct DecodedHuntingAnimalConfig {
    pub selected_trap: Option<String>,
    pub use_bait: bool,
    pub trapless_enabled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DecodedAstrologyConstellation {
    pub knowledge: f64,
    pub unlocked_minor_nodes: BTreeSet<String>,
    pub unlocked_major_nodes: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedBonusEvent {
    pub event_id: String,
    pub is_activated: bool,
    pub charges_left: i64,
}

#[derive(Debug, Clone, Default)]
pub struct DecodedSlayerMaster {
    pub current_task_enemy: Option<String>,
    pub task_length: u32,
    pub task_progress: u32,
    pub is_extended: bool,
    pub auto_slayer: bool,
    pub blocked_enemies: BTreeSet<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DecodedFarmingPlot {
    pub crop: Option<FarmingCrop>,
    pub unlocked: bool,
    pub recipe_id: Option<String>,
    pub is_growing: bool,
    pub is_watered: bool,
    pub providing_bonuses: bool,
    pub compost_item_id: Option<String>,
    pub selected_recipe_id: Option<String>,
    pub selected_compost_item_id: Option<String>,
    pub auto_plant: bool,
    pub auto_harvest: bool,
    pub auto_compost: bool,
    pub auto_water: bool,
}

pub use mi2_data::profile::RanchingAnimalSnapshot as DecodedRanchingAnimal;

#[derive(Debug, Clone, Default)]
pub struct DecodedRanchingLand {
    pub purchased: bool,
    pub enclosure_id: Option<String>,
    pub active_upgrades: BTreeSet<String>,
    pub auto_buy_animals: BTreeSet<String>,
    pub animals: Vec<DecodedRanchingAnimal>,
    pub maintenance: f64,
    pub custom_ticks: Option<u32>,
    pub breed_ticks: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct DecodedMasteryTask {
    pub has_active_goal: bool,
    pub goal_id: Option<String>,
    pub goal_progress: f64,
    pub goal_complete: bool,
    pub trigger_goal_met: bool,
}

/// Complete raw structured data decoded from a `.sav` binary before catalog normalization.
#[derive(Debug, Clone)]
pub struct DecodedSave {
    pub farming_bonus_ticks: BTreeMap<String, u32>,
    pub grain_mill: mi2_data::profile::SavedGrainMill,
    pub current_hp: Option<i32>,
    pub bank_placeholders: BTreeSet<String>,
    pub hunting_survey_blocked: bool,
    pub hunting_auto_swap: bool,
    pub header: SaveHeaderPreview,
    pub entity_count: usize,
    pub woodcutting_overgrowth: mi2_data::profile::OvergrowthStacks,
    pub skill_xp: BTreeMap<String, f64>,
    pub locked_bank_items: BTreeSet<String>,
    pub bank_quantities: BTreeMap<String, u64>,
    pub currencies: BTreeMap<String, i64>,
    pub shop_purchases: BTreeMap<String, u32>,
    pub completed_quests: BTreeSet<String>,
    pub claimable_quests: BTreeSet<String>,
    pub active_quest_steps: BTreeMap<String, u32>,
    pub owned_pets: BTreeSet<String>,
    /// Entity ID -> (ToolbeltSlot ID -> equipped item + qty)
    pub toolbelts: BTreeMap<String, BTreeMap<String, DecodedEquippedSlot>>,
    /// EquipmentSlot ID -> equipped item + qty
    pub combat_equipment: BTreeMap<String, DecodedEquippedSlot>,
    /// Entity ID (`Combat`, `Agility`, `Thieving`) -> selected food item ID
    pub selected_food: BTreeMap<String, String>,
    /// PrayerSlot ID -> selected prayer ID
    pub selected_prayers: BTreeMap<String, String>,
    /// WeaponType ID -> selected AttackStance ID (from `Combat::Player`).
    pub selected_stances: BTreeMap<String, String>,
    pub has_combat_player: bool,
    pub selected_magic_spell: Option<String>,
    pub selected_magic_imbuement: Option<String>,
    pub selected_fishing_bait: Option<String>,
    pub hunting_journal: BTreeMap<String, DecodedHuntingJournalEntry>,
    pub hunting_unique_rare_species_found: u32,
    pub hunting_unique_collectables_found: u32,
    pub hunting_selected_animal: Option<String>,
    pub hunting_animal_configs: BTreeMap<String, DecodedHuntingAnimalConfig>,
    pub agility_technique_xp: BTreeMap<String, f64>,
    pub agility_shortcuts: BTreeSet<String>,
    pub active_agility_course: Option<String>,
    pub active_agility_path: Option<String>,
    pub astrology_constellations: BTreeMap<String, DecodedAstrologyConstellation>,
    pub active_astrology_bonus_event: Option<DecodedBonusEvent>,
    /// Skill entity ID -> decoded `RareEventsComponent.ActiveBonuses`
    pub active_rare_bonus_events: BTreeMap<String, DecodedBonusEvent>,
    pub rare_bonus_timer_ticks: BTreeMap<String, u32>,
    pub slayer_masters: BTreeMap<String, DecodedSlayerMaster>,
    pub farming_plots: BTreeMap<String, DecodedFarmingPlot>,
    pub ranching_snapshot: Option<RanchingSnapshot>,
    pub ranching_lands: BTreeMap<String, DecodedRanchingLand>,
    pub ranching_discovered_variants: BTreeMap<String, u32>,
    pub ranching_blacklisted_treats: BTreeSet<String>,
    /// Skill entity ID -> (Task ID -> decoded completion flags)
    pub mastery_guild_tasks: BTreeMap<String, BTreeMap<String, DecodedMasteryTask>>,
    /// Statistics trackers (`statistic_id -> target_id -> value`)
    pub item_statistics: HashMap<String, HashMap<String, f64>>,
    pub currency_statistics: HashMap<String, HashMap<String, f64>>,
    pub enemy_statistics: HashMap<String, HashMap<String, f64>>,
    pub dungeon_statistics: HashMap<String, HashMap<String, f64>>,
    pub slayer_master_statistics: HashMap<String, HashMap<String, f64>>,
    pub agility_course_statistics: HashMap<String, HashMap<String, f64>>,
    pub astrology_event_statistics: HashMap<String, HashMap<String, f64>>,
    pub hunting_animal_statistics: HashMap<String, HashMap<String, f64>>,
    pub hunting_species_statistics: HashMap<String, HashMap<String, f64>>,
    pub farming_recipe_statistics: HashMap<String, HashMap<String, f64>>,
    pub ranching_animal_statistics: HashMap<String, HashMap<String, f64>>,
    pub simple_statistics: HashMap<String, f64>,
    pub warnings: Vec<String>,
}

// ==================== Brotli Decompression (Flushed Without ISLAST Quirk) ====================

/// Decompresses a Melvor Idle 2 `.sav` raw Brotli stream.
///
/// Melvor Idle 2's `LocalSaveSource.WriteSaveToId` calls `BrotliStream.Flush()` and copies
/// `MemoryStream.ToArray()` *before* `BrotliStream.Dispose()`, so valid `.sav` files on disk
/// omit the terminating Brotli `ISLAST` EOF meta-block. This streaming decoder drains all
/// decompressed bytes cleanly on `NeedsMoreInput` once compressed input is exhausted, while
/// rejecting invalid bitstreams or empty output.
pub fn decompress_save_bytes(compressed: &[u8]) -> Result<Vec<u8>, SaveError> {
    decompress_brotli_capped(compressed, MAX_DECOMPRESSED_BYTES, false)
}

/// Decompresses up to `max_bytes` from a `.sav` stream for lightweight header previews.
pub fn decompress_save_prefix(compressed: &[u8], max_bytes: usize) -> Result<Vec<u8>, SaveError> {
    decompress_brotli_capped(compressed, max_bytes, true)
}

fn decompress_brotli_capped(
    compressed: &[u8],
    max_bytes: usize,
    stop_at_cap: bool,
) -> Result<Vec<u8>, SaveError> {
    if compressed.is_empty() {
        return Err(SaveError::Decompression("empty save payload".to_string()));
    }

    let mut state = BrotliState::new(
        StandardAlloc::default(),
        StandardAlloc::default(),
        StandardAlloc::default(),
    );

    let mut output = Vec::new();
    let mut out_chunk = vec![0u8; 64 * 1024];
    let mut available_in = compressed.len();
    let mut input_offset = 0usize;
    let mut total_out = 0usize;

    loop {
        let mut available_out = out_chunk.len();
        let mut output_offset = 0usize;

        let res = BrotliDecompressStream(
            &mut available_in,
            &mut input_offset,
            compressed,
            &mut available_out,
            &mut output_offset,
            &mut out_chunk,
            &mut total_out,
            &mut state,
        );

        if output_offset > 0 {
            let remaining_cap = max_bytes.saturating_sub(output.len());
            if output_offset > remaining_cap {
                if stop_at_cap {
                    output.extend_from_slice(&out_chunk[..remaining_cap]);
                    break;
                }
                return Err(SaveError::Decompression(format!(
                    "decompressed save exceeds safety limit of {max_bytes} bytes"
                )));
            }
            output.extend_from_slice(&out_chunk[..output_offset]);
            if stop_at_cap && output.len() >= max_bytes {
                break;
            }
        }

        match res {
            BrotliResult::ResultSuccess => break,
            BrotliResult::NeedsMoreOutput => continue,
            BrotliResult::NeedsMoreInput => {
                if output_offset > 0 {
                    // Drain any remaining bytes buffered in Brotli's internal ringbuffer
                    // before declaring EOF on a flushed stream without an ISLAST trailer.
                    continue;
                }
                if available_in == 0 && !output.is_empty() {
                    // Valid flushed Brotli stream without ISLAST trailer — ringbuffer fully drained.
                    break;
                }
                return Err(SaveError::Decompression(
                    "truncated or incomplete Brotli stream".to_string(),
                ));
            }
            BrotliResult::ResultFailure => {
                return Err(SaveError::Decompression(
                    "invalid Brotli bitstream".to_string(),
                ));
            }
        }
    }

    if output.is_empty() {
        return Err(SaveError::Decompression(
            "Brotli stream produced zero bytes".to_string(),
        ));
    }

    Ok(output)
}

// ==================== Bounds-Checked .NET BinaryReader Cursor ====================

struct BinCursor<'a> {
    data: &'a [u8],
    pos: usize,
    version: i32,
}

impl<'a> BinCursor<'a> {
    fn new(data: &'a [u8], version: i32) -> Self {
        Self {
            data,
            pos: 0,
            version,
        }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize, ctx: &str) -> Result<&'a [u8], SaveError> {
        let end = self.pos.checked_add(len).ok_or_else(|| {
            SaveError::CorruptData(format!("integer overflow reading {ctx} ({len} bytes)"))
        })?;
        if end > self.data.len() {
            return Err(SaveError::CorruptData(format!(
                "unexpected EOF reading {ctx}: needed {len} bytes at offset {}, only {} left",
                self.pos,
                self.remaining()
            )));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self, ctx: &str) -> Result<u8, SaveError> {
        Ok(self.read_bytes(1, ctx)?[0])
    }

    fn read_bool(&mut self, ctx: &str) -> Result<bool, SaveError> {
        Ok(self.read_u8(ctx)? != 0)
    }

    fn read_i32(&mut self, ctx: &str) -> Result<i32, SaveError> {
        let b = self.read_bytes(4, ctx)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i64(&mut self, ctx: &str) -> Result<i64, SaveError> {
        let b = self.read_bytes(8, ctx)?;
        Ok(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_f64(&mut self, ctx: &str) -> Result<f64, SaveError> {
        let b = self.read_bytes(8, ctx)?;
        Ok(f64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_count(&mut self, ctx: &str) -> Result<usize, SaveError> {
        let raw = self.read_i32(ctx)?;
        if raw < 0 {
            return Err(SaveError::CorruptData(format!(
                "negative count {raw} for {ctx}"
            )));
        }
        let count = raw as usize;
        if count > MAX_COLLECTION_LEN {
            return Err(SaveError::CorruptData(format!(
                "count {count} exceeds safety limit for {ctx}"
            )));
        }
        Ok(count)
    }

    /// Reads a .NET `BinaryReader.Read7BitEncodedInt` unsigned length prefix.
    fn read_7bit_len(&mut self, ctx: &str) -> Result<usize, SaveError> {
        let mut result: u32 = 0;
        let mut shift: u32 = 0;
        for _ in 0..5 {
            let byte = self.read_u8(ctx)?;
            if shift == 28 && (byte & 0xF0) != 0 {
                return Err(SaveError::CorruptData(format!(
                    "overflow in 7-bit string length for {ctx}"
                )));
            }
            result |= u32::from(byte & 0x7F) << shift;
            if (byte & 0x80) == 0 {
                return Ok(result as usize);
            }
            shift += 7;
        }
        Err(SaveError::CorruptData(format!(
            "unterminated 7-bit length encoding for {ctx}"
        )))
    }

    fn read_string(&mut self, ctx: &str) -> Result<String, SaveError> {
        let len = self.read_7bit_len(ctx)?;
        if len > MAX_STRING_BYTES {
            return Err(SaveError::CorruptData(format!(
                "string length {len} exceeds safety limit for {ctx}"
            )));
        }
        let bytes = self.read_bytes(len, ctx)?;
        std::str::from_utf8(bytes)
            .map(ToOwned::to_owned)
            .map_err(|e| SaveError::CorruptData(format!("invalid UTF-8 string in {ctx}: {e}")))
    }

    fn read_region(&mut self, tag: &str) -> Result<BinCursor<'a>, SaveError> {
        let raw_len = self.read_i32(tag)?;
        if raw_len < 0 {
            return Err(SaveError::CorruptData(format!(
                "negative region byte length {raw_len} in {tag}"
            )));
        }
        let slice = self.read_bytes(raw_len as usize, tag)?;
        Ok(BinCursor::new(slice, self.version))
    }

    fn skip_region(&mut self, tag: &str) -> Result<(), SaveError> {
        let _ = self.read_region(tag)?;
        Ok(())
    }

    /// Reads `BaseExperience.ReadFrom` (`f64 xp` + two independent legacy `i32` version guards).
    fn read_base_experience(&mut self, ctx: &str) -> Result<f64, SaveError> {
        let mut xp = self.read_f64(ctx)?;
        if !xp.is_finite() || xp < 0.0 {
            xp = 0.0;
        }
        if self.version < save_version::ALPHA_0_11_1 {
            let _ = self.read_i32("BaseExperience.legacy1")?;
        }
        if self.version < save_version::ALPHA_0_11_5 {
            let _ = self.read_i32("BaseExperience.legacy2")?;
        }
        Ok(xp)
    }

    /// Skips a serialized `TickTimer` (`bool autoRestart`, `i32 state`, `i32 waitTicks`, `i32 ticksLeft`).
    fn skip_tick_timer(&mut self, ctx: &str) -> Result<(), SaveError> {
        let _ = self.read_bytes(13, ctx)?;
        Ok(())
    }

    fn tick_timer(&mut self, ctx: &str) -> Result<(i32, i32), SaveError> {
        let _restart = self.read_bool(ctx)?;
        let state = self.read_i32(ctx)?;
        let _wait = self.read_i32(ctx)?;
        Ok((state, self.read_i32(ctx)?))
    }

    fn remaining_ticks(&mut self, ctx: &str) -> Result<Option<u32>, SaveError> {
        let (state, left) = self.tick_timer(ctx)?;
        Ok((matches!(state, 1 | 2) && left > 0).then_some(left as u32))
    }

    // QueuedTimer.ReadFromTickTimer uses a relative count in older saves.
    fn queued_ticks(&mut self, queue: i64, ctx: &str) -> Result<Option<u32>, SaveError> {
        let _restart = self.read_bool(ctx)?;
        let state = self.read_i32(ctx)?;
        let _wait = self.read_i32(ctx)?;
        let left = if self.version < save_version::ALPHA_0_10_0 {
            i64::from(self.read_i32(ctx)?)
        } else {
            let scheduled = self.read_i64(ctx)?;
            let paused = self.read_i32(ctx)?;
            if state == 1 {
                i64::from(paused)
            } else {
                scheduled.saturating_sub(queue)
            }
        };
        // TimerQueue.Tick increments before dispatching even overdue timers.
        Ok(matches!(state, 1 | 2).then(|| left.clamp(1, i32::MAX as i64) as u32))
    }

    // Per DLL `ActiveRanchingEnclosure.OnSaveLoaded() -> Init()`: non-running (`!IsRunning`,
    // including `Paused` state 1) `BreedTimer` and `AnimalCustomTickTimer` are restarted at a
    // full interval, so only `Running` (`state == 2`) timers preserve their saved phase.
    fn running_queued_ticks(&mut self, queue: i64, ctx: &str) -> Result<Option<u32>, SaveError> {
        let _restart = self.read_bool(ctx)?;
        let state = self.read_i32(ctx)?;
        let _wait = self.read_i32(ctx)?;
        let left = if self.version < save_version::ALPHA_0_10_0 {
            i64::from(self.read_i32(ctx)?)
        } else {
            let scheduled = self.read_i64(ctx)?;
            let _paused = self.read_i32(ctx)?;
            scheduled.saturating_sub(queue)
        };
        Ok((state == 2).then(|| left.clamp(1, i32::MAX as i64) as u32))
    }
}

/// Formats a 16-byte .NET `Guid.ToByteArray()` mixed-endian buffer as lowercase hyphenated UUID.
fn format_dotnet_guid(bytes: &[u8]) -> String {
    let a = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let b = u16::from_le_bytes([bytes[4], bytes[5]]);
    let c = u16::from_le_bytes([bytes[6], bytes[7]]);
    format!(
        "{a:08x}-{b:04x}-{c:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

// ==================== Header & Full Save Decoding ====================

fn parse_version_and_header(cursor: &mut BinCursor<'_>) -> Result<SaveHeaderPreview, SaveError> {
    let version = cursor.read_i32("SaveVersion")?;
    if !(MIN_SUPPORTED_SAVE_VERSION..=MAX_SUPPORTED_SAVE_VERSION).contains(&version) {
        return Err(SaveError::UnsupportedVersion {
            found: version,
            min_supported: MIN_SUPPORTED_SAVE_VERSION,
            max_supported: MAX_SUPPORTED_SAVE_VERSION,
        });
    }
    cursor.version = version;

    let uuid_bytes = cursor.read_bytes(16, "SaveHeader.UUID")?;
    let uuid = format_dotnet_guid(uuid_bytes);
    let character_name = cursor.read_string("SaveHeader.CharacterName")?;
    let gamemode = cursor.read_string("SaveHeader.Gamemode")?;
    let timestamp_binary = cursor.read_i64("SaveHeader.Timestamp")?;

    let (active_entity_name, active_action_name) = if version < save_version::LOCALIZATION {
        let legacy = cursor.read_string("SaveHeader.LegacyActiveAction")?;
        (String::new(), legacy)
    } else {
        let ent_name = cursor.read_string("SaveHeader.ActiveEntityName")?;
        let _ent_icon = cursor.read_string("SaveHeader.ActiveEntityIcon")?;
        let act_name = cursor.read_string("SaveHeader.ActiveActionName")?;
        let _act_icon = cursor.read_string("SaveHeader.ActiveActionIcon")?;
        (ent_name, act_name)
    };

    let total_level = cursor.read_i32("SaveHeader.TotalLevel")?;
    let gp = cursor.read_i64("SaveHeader.GP")?;
    let slayer_coins = cursor.read_i64("SaveHeader.SlayerCoins")?;
    let is_demo = if version >= save_version::ALPHA_0_11_0 {
        cursor.read_bool("SaveHeader.IsDemo")?
    } else {
        false
    };

    Ok(SaveHeaderPreview {
        version,
        uuid,
        character_name,
        gamemode,
        timestamp_binary,
        active_entity_name,
        active_action_name,
        total_level,
        gp,
        slayer_coins,
        is_demo,
    })
}

/// Decodes only the `SaveHeader` from a compressed `.sav` payload (for fast save discovery).
pub fn decode_save_header(compressed: &[u8]) -> Result<SaveHeaderPreview, SaveError> {
    let prefix = decompress_save_prefix(compressed, 16 * 1024)?;
    let mut cursor = BinCursor::new(&prefix, 0);
    parse_version_and_header(&mut cursor)
}

/// Decompresses and decodes a full Melvor Idle 2 `.sav` binary into [`DecodedSave`].
pub fn decode_save_bytes(compressed: &[u8]) -> Result<DecodedSave, SaveError> {
    let raw = decompress_save_bytes(compressed)?;
    decode_uncompressed_save(&raw)
}

/// Decodes an already-decompressed Melvor Idle 2 `.sav` stream.
pub fn decode_uncompressed_save(raw: &[u8]) -> Result<DecodedSave, SaveError> {
    let mut cursor = BinCursor::new(raw, 0);
    let header = parse_version_and_header(&mut cursor)?;
    let entity_count = cursor.read_count("Game.EntityCount")?;

    let mut out = DecodedSave {
        farming_bonus_ticks: BTreeMap::new(),
        grain_mill: Default::default(),
        current_hp: None,
        bank_placeholders: BTreeSet::new(),
        hunting_survey_blocked: false,
        hunting_auto_swap: false,
        header,
        entity_count,
        skill_xp: BTreeMap::new(),
        locked_bank_items: BTreeSet::new(),
        bank_quantities: BTreeMap::new(),
        currencies: BTreeMap::new(),
        shop_purchases: BTreeMap::new(),
        completed_quests: BTreeSet::new(),
        claimable_quests: BTreeSet::new(),
        active_quest_steps: BTreeMap::new(),
        owned_pets: BTreeSet::new(),
        toolbelts: BTreeMap::new(),
        combat_equipment: BTreeMap::new(),
        selected_food: BTreeMap::new(),
        selected_prayers: BTreeMap::new(),
        selected_stances: BTreeMap::new(),
        has_combat_player: false,
        selected_magic_spell: None,
        selected_magic_imbuement: None,
        selected_fishing_bait: None,
        woodcutting_overgrowth: BTreeMap::new(),
        hunting_journal: BTreeMap::new(),
        hunting_unique_rare_species_found: 0,
        hunting_unique_collectables_found: 0,
        hunting_selected_animal: None,
        hunting_animal_configs: BTreeMap::new(),
        agility_technique_xp: BTreeMap::new(),
        agility_shortcuts: BTreeSet::new(),
        active_agility_course: None,
        active_agility_path: None,
        astrology_constellations: BTreeMap::new(),
        active_astrology_bonus_event: None,
        active_rare_bonus_events: BTreeMap::new(),
        rare_bonus_timer_ticks: BTreeMap::new(),
        slayer_masters: BTreeMap::new(),
        farming_plots: BTreeMap::new(),
        ranching_snapshot: None,
        ranching_lands: BTreeMap::new(),
        ranching_discovered_variants: BTreeMap::new(),
        ranching_blacklisted_treats: BTreeSet::new(),
        mastery_guild_tasks: BTreeMap::new(),
        item_statistics: HashMap::new(),
        currency_statistics: HashMap::new(),
        enemy_statistics: HashMap::new(),
        dungeon_statistics: HashMap::new(),
        slayer_master_statistics: HashMap::new(),
        agility_course_statistics: HashMap::new(),
        astrology_event_statistics: HashMap::new(),
        hunting_animal_statistics: HashMap::new(),
        hunting_species_statistics: HashMap::new(),
        farming_recipe_statistics: HashMap::new(),
        ranching_animal_statistics: HashMap::new(),
        simple_statistics: HashMap::new(),
        warnings: Vec::new(),
    };

    for idx in 0..entity_count {
        let entity_id = cursor.read_string(&format!("Game.Entity[{idx}].Id"))?;
        let mut entity_cursor = cursor.read_region(&format!("Game.Entity[{entity_id}]"))?;
        if let Err(err) = decode_entity(&entity_id, &mut entity_cursor, &mut out) {
            out.warnings.push(format!(
                "Skipped entity `{entity_id}` due to decode error: {err}"
            ));
        }
    }

    Ok(out)
}

fn decode_entity(
    entity_id: &str,
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let comp_count = cursor.read_count(&format!("{entity_id}.ComponentCount"))?;
    for idx in 0..comp_count {
        let comp_id = cursor.read_string(&format!("{entity_id}.Component[{idx}].Id"))?;
        let mut comp_cursor = cursor.read_region(&format!("{entity_id}::{comp_id}"))?;
        if let Err(err) = decode_component(entity_id, &comp_id, &mut comp_cursor, out) {
            out.warnings.push(format!(
                "Skipped component `{entity_id}::{comp_id}` due to decode error: {err}"
            ));
        }
    }
    Ok(())
}

fn decode_component(
    entity_id: &str,
    comp_id: &str,
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    match (entity_id, comp_id) {
        (_, "Experience") => {
            let xp = cursor.read_base_experience("ExperienceComponent")?;
            out.skill_xp.insert(entity_id.to_string(), xp);
        }
        ("MelvorBase:Bank", "Inventory") => decode_bank_inventory(cursor, out)?,
        ("MelvorBase:Bank", "Wallet") => decode_wallet(cursor, out)?,
        ("MelvorBase:Shop", "Shop") => decode_shop(cursor, out)?,
        ("MelvorBase:Quests", "Quests") => decode_quests(cursor, out)?,
        (_, "Pets") => decode_pets(cursor, out)?,
        (_, "Toolbelt") => decode_toolbelt(entity_id, cursor, out)?,
        ("MelvorBase:Combat", "Equipment") => decode_combat_equipment(cursor, out)?,
        (_, "Food") => decode_food(entity_id, cursor, out)?,
        ("MelvorBase:Combat", "Prayer") => decode_prayers(cursor, out)?,
        ("MelvorBase:Combat", "Player") => decode_combat_player(cursor, out)?,
        ("MelvorBase:Combat", "MagicSpells") => decode_magic_spells(cursor, out)?,
        ("MelvorBase:Fishing", "BaitComponent") => decode_fishing_bait(cursor, out)?,
        ("MelvorBase:Woodcutting", "Action") if cursor.version >= save_version::ALPHA_0_10_0 => {
            out.woodcutting_overgrowth = decode_woodcutting(cursor)?;
        }
        ("MelvorBase:Hunting", "Journal") => decode_hunting_journal(cursor, out)?,
        ("MelvorBase:Hunting", "Action") => decode_hunting_action(cursor, out)?,
        ("MelvorBase:Agility", "Techniques") => decode_agility_techniques(cursor, out)?,
        ("MelvorBase:Agility", "Action") => decode_agility_action(cursor, out)?,
        ("MelvorBase:Astrology", "Action") => decode_astrology_action(cursor, out)?,
        (_, "RareEvents") => decode_rare_events(entity_id, cursor, out)?,
        ("MelvorBase:Slayer", "Tasks") => decode_slayer_tasks(cursor, out)?,
        ("MelvorBase:Farming", "Passive") => decode_farming_passive(cursor, out)?,
        ("MelvorBase:Farming", "GrainMill") => decode_grain_mill(cursor, out)?,
        ("MelvorBase:Farming", "GrainMillInventory") => decode_mill_inventory(cursor, out)?,
        ("MelvorBase:Ranching", "Passive") => decode_ranching_passive(cursor, out)?,
        (_, "MasteryGuild") => decode_mastery_guild(entity_id, cursor, out)?,
        (_, "Statistics") => decode_statistics(entity_id, cursor, out)?,
        _ => {
            // Unneeded UI/tracker/event-log components are cleanly skipped because
            // each component lives inside its own length-prefixed Region.
        }
    }
    Ok(())
}

// ==================== Individual Component Decoders ====================

fn decode_bank_inventory(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let _default_new_item_tab = cursor.read_i32("BankInventory.DefaultNewItemTab")?;
    let tab_count = cursor.read_count("BankInventory.TabCount")?;

    for tab_idx in 0..tab_count {
        // StackableInventory base
        let _max_stacks = cursor.read_i32("StackableInventory.MaxStacks")?;
        let _min_stack_qty = cursor.read_i32("StackableInventory.MinStackQty")?;
        let _max_stack_qty = cursor.read_i32("StackableInventory.MaxStackQty")?;
        let _allow_combining = cursor.read_bool("StackableInventory.AllowCombining")?;
        let _allow_same_item = cursor.read_bool("StackableInventory.AllowSameItem")?;
        let stack_count = cursor.read_count(&format!("BankTab[{tab_idx}].StackCount"))?;

        for stack_idx in 0..stack_count {
            let quantity =
                cursor.read_i32(&format!("BankTab[{tab_idx}].Stack[{stack_idx}].Qty"))?;
            let is_placeholder = cursor.read_bool(&format!(
                "BankTab[{tab_idx}].Stack[{stack_idx}].Placeholder"
            ))?;
            let is_locked = cursor.version >= save_version::ALPHA_0_4_4
                && cursor.read_bool(&format!("BankTab[{tab_idx}].Stack[{stack_idx}].Locked"))?;
            let item_id =
                cursor.read_string(&format!("BankTab[{tab_idx}].Stack[{stack_idx}].Item"))?;
            // Any locked stack protects the item, even before a placeholder is filled.
            if is_locked {
                out.locked_bank_items.insert(item_id.clone());
            }
            if is_placeholder {
                out.bank_placeholders.insert(item_id.clone());
            }
            if quantity > 0 {
                let entry = out.bank_quantities.entry(item_id).or_insert(0);
                *entry = entry.saturating_add(quantity as u64);
            }
        }

        // BankTabInventory trailing fields
        let _label = cursor.read_string(&format!("BankTab[{tab_idx}].Label"))?;
        if cursor.version >= save_version::ALPHA_0_8_0 {
            let tag_count = cursor.read_count(&format!("BankTab[{tab_idx}].TagCount"))?;
            for _ in 0..tag_count {
                let _is_prod = cursor.read_bool("BankTab.Tag.IsProd")?;
                let _is_ingr = cursor.read_bool("BankTab.Tag.IsIngr")?;
                let _tag_id = cursor.read_string("BankTab.Tag.Id")?;
            }
        }
        if cursor.version >= save_version::ALPHA_0_11_7 && cursor.read_bool("BankTab.HasIcon")? {
            let _icon_item = cursor.read_string("BankTab.IconItem")?;
        }
    }

    Ok(())
}

fn decode_wallet(cursor: &mut BinCursor<'_>, out: &mut DecodedSave) -> Result<(), SaveError> {
    let count = cursor.read_count("Wallet.Count")?;
    for _ in 0..count {
        let qty = cursor.read_i64("Wallet.Qty")?;
        let currency_id = cursor.read_string("Wallet.CurrencyId")?;
        out.currencies.insert(currency_id, qty);
    }
    Ok(())
}

fn decode_shop(cursor: &mut BinCursor<'_>, out: &mut DecodedSave) -> Result<(), SaveError> {
    let _show_purchased = cursor.read_bool("Shop.ShowPurchased")?;
    let _show_locked = cursor.read_bool("Shop.ShowLocked")?;
    let _hold_to_buy = cursor.read_bool("Shop.HoldToBuy")?;
    let _custom_qty = cursor.read_i32("Shop.CustomQuantity")?;
    let _purchase_mode = cursor.read_i32("Shop.PurchaseMode")?;
    let count = cursor.read_count("Shop.Count")?;
    for _ in 0..count {
        let purchase_count = cursor.read_i32("Shop.PurchaseCount")?;
        let purchase_id = cursor.read_string("Shop.PurchaseId")?;
        if purchase_count > 0 {
            out.shop_purchases
                .insert(purchase_id, purchase_count as u32);
        }
    }
    Ok(())
}

fn decode_quests(cursor: &mut BinCursor<'_>, out: &mut DecodedSave) -> Result<(), SaveError> {
    let count = cursor.read_count("Quests.Count")?;
    for _ in 0..count {
        let quest_id = cursor.read_string("Quests.QuestId")?;
        let mut q_cursor = cursor.read_region("ActiveQuest")?;
        let state = q_cursor.read_i32("ActiveQuest.State")?;
        let step_count = q_cursor.read_count("ActiveQuest.StepCount")?;
        let mut active_step_idx: Option<u32> = None;
        let mut completed_steps: u32 = 0;

        for idx in 0..step_count {
            let _step_id = q_cursor.read_string("ActiveQuest.StepId")?;
            let mut step_cursor = q_cursor.read_region("ActiveQuestStep")?;
            let task_count = step_cursor.read_count("ActiveQuestStep.TaskCount")?;
            for _ in 0..task_count {
                let _task_id = step_cursor.read_string("ActiveQuestStep.TaskId")?;
                // Deferred pending DLL / live `.sav` verification of `ActiveQuestTask.Serialize`
                // binary layout and `SaveVersion` guards (prevents silent flag inversion).
                step_cursor.skip_region("ActiveQuestTask")?;
            }
            let _visible = step_cursor.read_bool("ActiveQuestStep.Visible")?;
            let step_state = step_cursor.read_i32("ActiveQuestStep.State")?;
            // QuestStepState: 0 = Inactive, 1 = Active, 2 = Complete
            if step_state == 1 && active_step_idx.is_none() {
                active_step_idx = Some(idx as u32);
            } else if step_state == 2 {
                completed_steps += 1;
            }
        }

        // QuestState: 0 = Unstarted, 1 = InProgress, 2 = Completed, 3 = Claimed
        if state == 3 {
            out.completed_quests.insert(quest_id);
        } else if state == 2 {
            out.claimable_quests.insert(quest_id);
        } else if state == 1 {
            out.active_quest_steps
                .insert(quest_id, active_step_idx.unwrap_or(completed_steps));
        }
    }
    Ok(())
}

fn decode_pets(cursor: &mut BinCursor<'_>, out: &mut DecodedSave) -> Result<(), SaveError> {
    let count = cursor.read_count("Pets.Count")?;
    for _ in 0..count {
        let pet_id = cursor.read_string("Pets.PetId")?;
        let mut pet_cursor = cursor.read_region("ActivePet")?;
        let mut is_unlocked = pet_cursor.read_bool("ActivePet.IsUnlocked")?;
        if pet_cursor.read_bool("ActivePet.HasActiveGoal")? {
            let _goal_id = pet_cursor.read_string("ActivePet.GoalId")?;
            let mut goal_cursor = pet_cursor.read_region("ActivePet.Goal")?;
            let _progress = goal_cursor.read_f64("ActiveGoal.Progress")?;
            let goal_complete = goal_cursor.read_bool("ActiveGoal.IsComplete")?;
            let _is_active = goal_cursor.read_bool("ActiveGoal.IsActive")?;
            is_unlocked = is_unlocked && goal_complete;
        }
        if is_unlocked {
            out.owned_pets.insert(pet_id);
        }
    }
    Ok(())
}

fn decode_toolbelt(
    entity_id: &str,
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let slot_count = cursor.read_count("Toolbelt.SlotCount")?;
    let skill_slots = out.toolbelts.entry(entity_id.to_string()).or_default();
    for _ in 0..slot_count {
        let slot_id = cursor.read_string("Toolbelt.SlotId")?;
        let mut slot_cursor = cursor.read_region("ActiveToolbeltSlot")?;
        let quantity = slot_cursor.read_i32("ActiveToolbeltSlot.Quantity")?;
        let has_equipped = slot_cursor.read_bool("ActiveToolbeltSlot.HasEquipped")?;
        if has_equipped {
            let item_id = slot_cursor.read_string("ActiveToolbeltSlot.ItemId")?;
            skill_slots.insert(
                slot_id,
                DecodedEquippedSlot {
                    item_id,
                    quantity: quantity.max(1) as u32,
                },
            );
        }
    }
    Ok(())
}

fn decode_combat_equipment(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let slot_count = cursor.read_count("Equipment.SlotCount")?;
    for _ in 0..slot_count {
        let slot_id = cursor.read_string("Equipment.SlotId")?;
        let mut slot_cursor = cursor.read_region("ActiveEquipmentSlot")?;
        let quantity = slot_cursor.read_i32("ActiveEquipmentSlot.Quantity")?;
        let is_occupied = slot_cursor.read_bool("ActiveEquipmentSlot.IsOccupied")?;
        let has_equipped = slot_cursor.read_bool("ActiveEquipmentSlot.HasEquipped")?;
        if has_equipped {
            let item_id = slot_cursor.read_string("ActiveEquipmentSlot.ItemId")?;
            if !is_occupied {
                out.combat_equipment.insert(
                    slot_id,
                    DecodedEquippedSlot {
                        item_id,
                        quantity: quantity.max(1) as u32,
                    },
                );
            }
        }
    }
    Ok(())
}

fn decode_food(
    entity_id: &str,
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    if cursor.read_bool("Food.HasSelected")? {
        let item_id = cursor.read_string("Food.SelectedItem")?;
        out.selected_food.insert(entity_id.to_string(), item_id);
    }
    Ok(())
}

fn decode_prayers(cursor: &mut BinCursor<'_>, out: &mut DecodedSave) -> Result<(), SaveError> {
    let slot_count = cursor.read_count("Prayer.SlotCount")?;
    for _ in 0..slot_count {
        let slot_id = cursor.read_string("Prayer.SlotId")?;
        let mut slot_cursor = cursor.read_region("ActivePrayerSlot")?;
        if slot_cursor.read_bool("ActivePrayerSlot.HasSelected")? {
            let prayer_id = slot_cursor.read_string("ActivePrayerSlot.SelectedPrayer")?;
            out.selected_prayers.insert(slot_id, prayer_id);
        }
    }
    Ok(())
}

fn decode_combat_player(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let mut health = cursor.read_region("Player.GlobalHealth")?;
    if health.remaining() > 0 {
        out.current_hp = Some(health.read_i32("Player.CurrentHealth")?.max(0));
    }
    // CharacterComponent base
    cursor.skip_region("Character.Ward")?;
    cursor.skip_region("Character.TurnTimer")?;
    // TurnAction
    let turn_kind = cursor.read_i32("Character.TurnKind")?;
    let _is_executing = cursor.read_bool("Character.Turn.IsExecuting")?;
    match turn_kind {
        0 => {} // IdleAction
        1 => {
            // AttackAction
            let _attack = cursor.read_string("Character.Turn.Attack")?;
            cursor.skip_tick_timer("Character.Turn.HitTimer")?;
            let _ = cursor.read_bytes(16, "Character.Turn.AttackCounters")?;
        }
        2 => {
            // StunnedAction
            let _effect = cursor.read_string("Character.Turn.StunEffect")?;
            let _turns_left = cursor.read_i32("Character.Turn.TurnsLeft")?;
        }
        other => {
            return Err(SaveError::CorruptData(format!(
                "unknown Character.TurnKind {other}"
            )));
        }
    }
    let _last_attack_dmg = cursor.read_i32("Character.LastAttackDamageDealt")?;
    let _current_tick = cursor.read_i64("Character.CurrentTick")?;
    if cursor.version >= save_version::ALPHA_0_9_5 && cursor.version < save_version::ALPHA_0_10_0 {
        cursor.skip_region("Character.LegacyRegion")?;
    }
    if cursor.version >= save_version::ALPHA_0_10_0 {
        let damaged_count = cursor.read_count("Character.DamagedByStancesCount")?;
        for _ in 0..damaged_count {
            let _stance = cursor.read_string("Character.DamagedByStance")?;
        }
        let _armour_broken = cursor.read_bool("Character.ArmourBroken")?;
    }

    // PlayerComponent selected stances per WeaponType
    out.has_combat_player = true;
    let stance_count = cursor.read_count("Player.SelectedStancesCount")?;
    for _ in 0..stance_count {
        let weapon_type = cursor.read_string("Player.SelectedStance.WeaponType")?;
        let stance_id = cursor.read_string("Player.SelectedStance.AttackStance")?;
        out.selected_stances.insert(weapon_type, stance_id);
    }
    Ok(())
}

fn decode_magic_spells(cursor: &mut BinCursor<'_>, out: &mut DecodedSave) -> Result<(), SaveError> {
    if cursor.read_bool("MagicSpells.HasSelectedSpell")? {
        out.selected_magic_spell = Some(cursor.read_string("MagicSpells.SelectedSpell")?);
    }
    if cursor.read_bool("MagicSpells.HasSelectedImbuement")? {
        out.selected_magic_imbuement = Some(cursor.read_string("MagicSpells.SelectedImbuement")?);
    }
    Ok(())
}

fn decode_fishing_bait(cursor: &mut BinCursor<'_>, out: &mut DecodedSave) -> Result<(), SaveError> {
    if cursor.read_bool("FishingBait.HasSelected")? {
        out.selected_fishing_bait = Some(cursor.read_string("FishingBait.SelectedBait")?);
    }
    Ok(())
}

fn decode_hunting_journal(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let count = cursor.read_count("HuntingJournal.EntryCount")?;
    for _ in 0..count {
        let animal_id = cursor.read_string("HuntingJournal.AnimalId")?;
        let mut entry_cursor = cursor.read_region("HuntingAnimalJournalEntry")?;
        let discovered = entry_cursor.read_bool("HuntingJournalEntry.Discovered")?;
        let xp = entry_cursor.read_base_experience("HuntingJournalEntry.Experience")?;
        // Absence creates a discovered entry in the game. Preserve a saved
        // false value even at zero XP, as it changes tracking time.
        out.hunting_journal
            .insert(animal_id, DecodedHuntingJournalEntry { discovered, xp });
    }
    if cursor.remaining() >= 8 {
        let unique_rare = cursor.read_i32("HuntingJournal.UniqueRareSpeciesFound")?;
        let unique_collectables = cursor.read_i32("HuntingJournal.UniqueCollectablesFound")?;
        out.hunting_unique_rare_species_found = unique_rare.max(0) as u32;
        out.hunting_unique_collectables_found = unique_collectables.max(0) as u32;
    }
    Ok(())
}

fn decode_woodcutting(
    cursor: &mut BinCursor<'_>,
) -> Result<mi2_data::profile::OvergrowthStacks, SaveError> {
    let mut stacks = mi2_data::profile::OvergrowthStacks::new();
    cursor.read_bool("Woodcutting.IsStarted")?;
    cursor.skip_tick_timer("Woodcutting.Timer")?;
    if cursor.read_bool("Woodcutting.HasTree")? {
        cursor.read_string("Woodcutting.CurrentTree")?;
    }
    for _ in 0..cursor.read_count("Woodcutting.TreeCount")? {
        let recipe = cursor.read_string("Woodcutting.Tree")?;
        let mut tree = cursor.read_region("WoodcuttingTree")?;
        tree.read_i32("Woodcutting.Health")?;
        for _ in 0..tree.read_count("Woodcutting.EffectCount")? {
            let effect = tree.read_string("Woodcutting.Effect")?;
            let mut region = tree.read_region("ActiveOvergrowthEffect")?;
            let left = region.read_i32("Overgrowth.StacksLeft")?;
            if left > 0 {
                stacks
                    .entry(recipe.clone())
                    .or_default()
                    .insert(effect, left as u32);
            }
        }
        // Any trailing fields (including IsHidden) are local to this region.
    }
    Ok(stacks)
}

fn decode_hunting_action(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let _is_started = cursor.read_bool("HuntingAction.IsStarted")?;
    cursor.skip_tick_timer("HuntingAction.Timer")?;
    let count = cursor.read_count("HuntingAction.AnimalCount")?;
    for _ in 0..count {
        let animal_id = cursor.read_string("HuntingAction.AnimalId")?;
        let mut a_cursor = cursor.read_region("ActiveHuntingAnimal")?;
        let _tracks = a_cursor.read_i32("ActiveHuntingAnimal.Tracks")?;
        let _cur_step = a_cursor.read_i32("ActiveHuntingAnimal.CurrentStep")?;
        let _req_step = a_cursor.read_i32("ActiveHuntingAnimal.RequiredSteps")?;
        let selected_trap = if a_cursor.read_bool("ActiveHuntingAnimal.HasTrap")? {
            Some(a_cursor.read_string("ActiveHuntingAnimal.SelectedTrap")?)
        } else {
            None
        };
        let _species_set = a_cursor.read_bool("ActiveHuntingAnimal.SpeciesSet")?;
        if a_cursor.read_bool("ActiveHuntingAnimal.HasSpecies")? {
            let _species_id = a_cursor.read_string("ActiveHuntingAnimal.SpeciesId")?;
        }
        let _state = a_cursor.read_i32("ActiveHuntingAnimal.State")?;
        let use_bait = a_cursor.read_bool("ActiveHuntingAnimal.UseBait")?;
        let _survey_fails = a_cursor.read_i32("ActiveHuntingAnimal.SurveyFails")?;
        if a_cursor.version >= save_version::ALPHA_0_8_3 {
            let _bait_consumed = a_cursor.read_bool("ActiveHuntingAnimal.BaitConsumed")?;
        }
        let trapless_enabled = if a_cursor.version >= save_version::ALPHA_0_9_0 {
            let _trap_fail_count = a_cursor.read_i32("ActiveHuntingAnimal.TrapFailCount")?;
            a_cursor.read_bool("ActiveHuntingAnimal.TraplessEnabled")?
        } else {
            false
        };
        // An empty saved setup explicitly clears the previous animal's trap and bait.
        out.hunting_animal_configs.insert(
            animal_id,
            DecodedHuntingAnimalConfig {
                selected_trap,
                use_bait,
                trapless_enabled,
            },
        );
    }
    out.hunting_survey_blocked = !cursor.read_bool("HuntingAction.AllowSurveying")?;
    if cursor.read_bool("HuntingAction.HasSelectedAnimal")? {
        out.hunting_selected_animal = Some(cursor.read_string("HuntingAction.SelectedAnimal")?);
    }
    out.hunting_auto_swap = cursor.version < save_version::ALPHA_0_9_0;
    if cursor.remaining() > 0 {
        if cursor.read_bool("HuntingAction.HasCurrentAnimal")? {
            cursor.read_string("HuntingAction.CurrentAnimal")?;
        }
        if cursor.read_bool("HuntingAction.HasSelectedLocation")? {
            cursor.read_string("HuntingAction.SelectedLocation")?;
        }
        if cursor.version >= save_version::ALPHA_0_9_0 {
            out.hunting_auto_swap = cursor.read_bool("HuntingAction.AutoSwapToNextTrap")?;
        }
    }
    Ok(())
}

fn decode_agility_techniques(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let count = cursor.read_count("AgilityTechniques.Count")?;
    for _ in 0..count {
        let tech_id = cursor.read_string("AgilityTechniques.TechniqueId")?;
        let mut t_cursor = cursor.read_region("ActiveAgilityTechnique")?;
        let xp = t_cursor.read_base_experience("ActiveAgilityTechnique.Experience")?;
        out.agility_technique_xp.insert(tech_id, xp);
    }
    Ok(())
}

fn decode_agility_action(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let _is_started = cursor.read_bool("AgilityAction.IsStarted")?;
    if cursor.read_bool("AgilityAction.HasSelectedLocation")? {
        let _loc = cursor.read_string("AgilityAction.SelectedLocation")?;
    }
    if cursor.read_bool("AgilityAction.HasCurrentCourse")? {
        let course_id = cursor.read_string("AgilityAction.CurrentCourse")?;
        out.active_agility_course = Some(course_id);
        if cursor.read_bool("AgilityAction.HasCurrentPath")? {
            let path_id = cursor.read_string("AgilityAction.CurrentPath")?;
            out.active_agility_path = Some(path_id);
        }
    }
    let course_count = cursor.read_count("AgilityAction.CourseCount")?;
    for _ in 0..course_count {
        let _course_id = cursor.read_string("AgilityAction.CourseId")?;
        let mut c_cursor = cursor.read_region("ActiveAgilityCourse")?;
        let path_count = c_cursor.read_count("ActiveAgilityCourse.PathCount")?;
        for _ in 0..path_count {
            let _path_id = c_cursor.read_string("ActiveAgilityCourse.PathId")?;
            let mut p_cursor = c_cursor.read_region("ActiveAgilityCoursePath")?;
            let _is_active = p_cursor.read_bool("ActiveAgilityCoursePath.IsActive")?;
            if p_cursor.read_bool("ActiveAgilityCoursePath.HasCurrentObstacle")? {
                let _obs = p_cursor.read_string("ActiveAgilityCoursePath.CurrentObstacle")?;
            }
            let obs_count = p_cursor.read_count("ActiveAgilityCoursePath.ObstacleCount")?;
            for _ in 0..obs_count {
                let obs_id = p_cursor.read_string("ActiveAgilityCoursePath.ObstacleId")?;
                let mut o_cursor = p_cursor.read_region("ActiveAgilityObstacle")?;
                if o_cursor.version < save_version::ALPHA_0_10_4 {
                    o_cursor.skip_tick_timer("ActiveAgilityObstacle.LegacyTimer")?;
                }
                if o_cursor.read_bool("ActiveAgilityObstacle.ShortcutCreated")? {
                    out.agility_shortcuts.insert(obs_id);
                }
            }
        }
    }
    Ok(())
}

fn decode_astrology_action(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let _is_started = cursor.read_bool("AstrologyAction.IsStarted")?;
    cursor.skip_tick_timer("AstrologyAction.Timer")?;
    let _show_image = cursor.read_bool("AstrologyAction.ShowImage")?;
    let _show_lines = cursor.read_bool("AstrologyAction.ShowLines")?;
    let count = cursor.read_count("AstrologyAction.ConstellationCount")?;
    for _ in 0..count {
        let constellation_id = cursor.read_string("AstrologyAction.ConstellationId")?;
        let mut c_cursor = cursor.read_region("ActiveAstrologyConstellation")?;
        let knowledge = c_cursor.read_f64("ActiveAstrologyConstellation.Knowledge")?;
        let minor_count = c_cursor.read_count("ActiveAstrologyConstellation.MinorCount")?;
        let mut unlocked_minor_nodes = BTreeSet::new();
        for _ in 0..minor_count {
            unlocked_minor_nodes.insert(c_cursor.read_string("Astrology.MinorNode")?);
        }
        let major_count = c_cursor.read_count("ActiveAstrologyConstellation.MajorCount")?;
        let mut unlocked_major_nodes = BTreeSet::new();
        for _ in 0..major_count {
            unlocked_major_nodes.insert(c_cursor.read_string("Astrology.MajorNode")?);
        }
        if knowledge > 0.0 || !unlocked_minor_nodes.is_empty() || !unlocked_major_nodes.is_empty() {
            out.astrology_constellations.insert(
                constellation_id,
                DecodedAstrologyConstellation {
                    knowledge: if knowledge.is_finite() && knowledge > 0.0 {
                        knowledge
                    } else {
                        0.0
                    },
                    unlocked_minor_nodes,
                    unlocked_major_nodes,
                },
            );
        }
    }
    // Tail of `AstrologyActionComponent.WriteTo`: SelectedConstellation, StudiedConstellation, ActiveBonuses
    if cursor.remaining() > 0 && cursor.read_bool("AstrologyAction.HasSelectedConstellation")? {
        let _selected = cursor.read_string("AstrologyAction.SelectedConstellation")?;
    }
    if cursor.remaining() > 0 && cursor.read_bool("AstrologyAction.HasStudiedConstellation")? {
        let _studied = cursor.read_string("AstrologyAction.StudiedConstellation")?;
    }
    if cursor.remaining() > 0 && cursor.read_bool("AstrologyAction.HasActiveBonuses")? {
        let event_id = cursor.read_string("AstrologyAction.ActiveBonuses.Event")?;
        let mut b_cursor = cursor.read_region("ActiveBonusesEvent")?;
        let is_activated = b_cursor.read_bool("ActiveBonusesEvent.IsActivated")?;
        let charges_left = i64::from(b_cursor.read_i32("ActiveBonusesEvent.ChargesLeft")?);
        if charges_left > 0 {
            out.active_astrology_bonus_event = Some(DecodedBonusEvent {
                event_id,
                is_activated,
                charges_left,
            });
        }
    }
    Ok(())
}

fn decode_rare_events(
    entity_id: &str,
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let remaining = cursor.remaining_ticks("RareEvents.TimedEventTimer")?;
    if cursor.remaining() > 0 && cursor.read_bool("RareEvents.HasActiveBonuses")? {
        let event_id = cursor.read_string("RareEvents.ActiveBonuses.Event")?;
        let mut b_cursor = cursor.read_region("ActiveRareBonusesEvent")?;
        let is_activated = b_cursor.read_bool("ActiveRareBonusesEvent.IsActivated")?;
        let charges_left = i64::from(b_cursor.read_i32("ActiveRareBonusesEvent.ChargesLeft")?);
        if charges_left > 0 {
            if let Some(left @ 1..=3599) = remaining {
                out.rare_bonus_timer_ticks
                    .insert(entity_id.to_owned(), 3600 - left);
            }
            out.active_rare_bonus_events.insert(
                entity_id.to_string(),
                DecodedBonusEvent {
                    event_id,
                    is_activated,
                    charges_left,
                },
            );
        }
    }
    Ok(())
}

fn decode_slayer_tasks(cursor: &mut BinCursor<'_>, out: &mut DecodedSave) -> Result<(), SaveError> {
    let master_count = cursor.read_count("SlayerTasks.MasterCount")?;
    for _ in 0..master_count {
        let master_id = cursor.read_string("SlayerTasks.MasterId")?;
        let mut m_cursor = cursor.read_region("ActiveSlayerMaster")?;
        let current_task_enemy = if m_cursor.read_bool("ActiveSlayerMaster.HasCurrentTask")? {
            Some(m_cursor.read_string("ActiveSlayerMaster.CurrentTask")?)
        } else {
            None
        };
        let task_length = m_cursor.read_i32("ActiveSlayerMaster.TaskLength")?.max(0) as u32;
        let task_progress = m_cursor.read_i32("ActiveSlayerMaster.TaskProgress")?.max(0) as u32;
        let is_extended = m_cursor.read_bool("ActiveSlayerMaster.IsExtended")?;
        let auto_slayer = m_cursor.read_bool("ActiveSlayerMaster.AutoSlayer")?;
        let block_count = m_cursor.read_count("ActiveSlayerMaster.BlockSlotCount")?;
        let mut blocked_enemies = BTreeSet::new();
        for _ in 0..block_count {
            let _slot_id = m_cursor.read_string("ActiveSlayerMaster.BlockSlotId")?;
            let mut b_cursor = m_cursor.read_region("ActiveEnemyBlockSlot")?;
            let _is_unlocked = b_cursor.read_bool("ActiveEnemyBlockSlot.IsUnlocked")?;
            if b_cursor.read_bool("ActiveEnemyBlockSlot.HasBlockedEnemy")? {
                blocked_enemies.insert(b_cursor.read_string("ActiveEnemyBlockSlot.Enemy")?);
            }
        }
        if current_task_enemy.is_some() || auto_slayer || !blocked_enemies.is_empty() {
            out.slayer_masters.insert(
                master_id,
                DecodedSlayerMaster {
                    current_task_enemy,
                    task_length,
                    task_progress,
                    is_extended,
                    auto_slayer,
                    blocked_enemies,
                },
            );
        }
    }
    Ok(())
}

fn decode_grain_mill(cursor: &mut BinCursor<'_>, out: &mut DecodedSave) -> Result<(), SaveError> {
    let active = cursor.read_bool("GrainMill.Active")?;
    let remaining = cursor.remaining_ticks("GrainMill.Timer")?;
    let recipe = cursor
        .read_bool("GrainMill.HasRecipe")?
        .then(|| cursor.read_string("GrainMill.Recipe"))
        .transpose()?;
    let ready = if cursor.read_bool("GrainMill.HasReady")? {
        let qty = cursor.read_i32("GrainMill.Quantity")?.max(0) as u64;
        Some((cursor.read_string("GrainMill.Product")?, qty))
    } else {
        None
    };
    out.grain_mill.recipe_id = recipe;
    out.grain_mill.ticks_left = remaining.filter(|_| active);
    out.grain_mill.ready = ready;
    Ok(())
}

fn decode_mill_inventory(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    // Same StackableInventory header as a bank tab, without the tab wrapper.
    cursor.read_bytes(3 * 4 + 2, "GrainMillInventory.Header")?;
    let count = cursor.read_count("GrainMillInventory.StackCount")?;
    let mut hopper = BTreeMap::new();
    for _ in 0..count {
        let qty = cursor.read_i32("GrainMillInventory.Quantity")?;
        cursor.read_bool("GrainMillInventory.Placeholder")?;
        if cursor.version >= save_version::ALPHA_0_4_4 {
            cursor.read_bool("GrainMillInventory.Locked")?;
        }
        let id = cursor.read_string("GrainMillInventory.Item")?;
        if qty > 0 {
            let entry = hopper.entry(id).or_insert(0u64);
            *entry = entry.saturating_add(qty as u64);
        }
    }
    out.grain_mill.hopper = hopper;
    Ok(())
}

fn decode_farming_passive(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    if cursor.read_bool("FarmingPassive.HasSelectedCategory")? {
        let _cat = cursor.read_string("FarmingPassive.SelectedCategory")?;
    }
    let queue = if cursor.version >= save_version::ALPHA_0_10_0 {
        cursor.read_i64("FarmingPassive.PlotTimerQueue")?
    } else {
        0
    };
    let plot_count = cursor.read_count("FarmingPassive.PlotCount")?;
    for _ in 0..plot_count {
        let plot_id = cursor.read_string("FarmingPassive.PlotId")?;
        let mut p_cursor = cursor.read_region("ActiveFarmingPlot")?;
        let is_watered = p_cursor.read_bool("ActiveFarmingPlot.IsWatered")?;
        let auto_plant = p_cursor.read_bool("ActiveFarmingPlot.AutoPlant")?;
        let auto_harvest = p_cursor.read_bool("ActiveFarmingPlot.AutoHarvest")?;
        let auto_compost = p_cursor.read_bool("ActiveFarmingPlot.AutoCompost")?;
        let auto_water = p_cursor.read_bool("ActiveFarmingPlot.AutoWater")?;
        let selected_recipe = if p_cursor.read_bool("ActiveFarmingPlot.HasSelectedRecipe")? {
            Some(p_cursor.read_string("ActiveFarmingPlot.SelectedRecipe")?)
        } else {
            None
        };
        let selected_compost = if p_cursor.read_bool("ActiveFarmingPlot.HasSelectedCompost")? {
            Some(p_cursor.read_string("ActiveFarmingPlot.SelectedCompost")?)
        } else {
            None
        };
        let current_compost = if p_cursor.read_bool("ActiveFarmingPlot.HasCurrentCompost")? {
            Some(p_cursor.read_string("ActiveFarmingPlot.CurrentCompost")?)
        } else {
            None
        };

        // FarmingPlotState: 0=Locked, 1=Empty, 2=Growing, 3=Grown, 4=Regrowing, 5=ProvidingBonus
        let state_kind = p_cursor.read_i32("ActiveFarmingPlot.StateKind")?;
        let unlocked = state_kind != 0;
        let is_growing = state_kind == 2;
        let mut crop = None;
        let (planted_recipe, providing_bonuses) = match state_kind {
            0 | 1 => (None, false),
            2 => {
                let recipe = p_cursor.read_string("FarmingGrowing.Recipe")?;
                crop = p_cursor
                    .queued_ticks(queue, "FarmingGrowing.Timer")?
                    .map(|ticks_left| FarmingCrop::Growing { ticks_left });
                (Some(recipe), false)
            }
            3 => {
                // FarmingPlotState::Grown — harvestable crop ready for harvest; does NOT provide bonuses.
                let recipe = p_cursor.read_string("FarmingGrown.Recipe")?;
                let quantity = p_cursor.read_i32("FarmingGrown.ProductQty")?;
                let item_id = p_cursor.read_string("FarmingGrown.ProductItem")?;
                let regrows_remaining = p_cursor.read_i32("FarmingGrown.Regrows")?.max(0) as u32;
                crop = Some(FarmingCrop::Ready {
                    item_id,
                    quantity: quantity.max(0) as u32,
                    regrows_remaining,
                });
                (Some(recipe), false)
            }
            4 => {
                let recipe = p_cursor.read_string("FarmingRegrowing.Recipe")?;
                let ticks = p_cursor.queued_ticks(queue, "FarmingRegrowing.Timer")?;
                let regrows_remaining =
                    p_cursor.read_i32("FarmingRegrowing.Regrows")?.max(0) as u32;
                crop = ticks.map(|ticks_left| FarmingCrop::Regrowing {
                    ticks_left,
                    regrows_remaining,
                });
                (Some(recipe), false)
            }
            5 => {
                let recipe = p_cursor.read_string("FarmingProvidingBonus.Recipe")?;
                if let Some(ticks) = p_cursor.queued_ticks(queue, "FarmingProvidingBonus.Timer")? {
                    out.farming_bonus_ticks.insert(plot_id.clone(), ticks);
                }
                (Some(recipe), true)
            }
            other => {
                return Err(SaveError::CorruptData(format!(
                    "unknown ActiveFarmingPlot.StateKind {other}"
                )));
            }
        };

        if unlocked {
            out.farming_plots.insert(
                plot_id,
                DecodedFarmingPlot {
                    crop,
                    unlocked: true,
                    recipe_id: planted_recipe,
                    is_growing,
                    is_watered,
                    providing_bonuses,
                    compost_item_id: current_compost,
                    selected_recipe_id: selected_recipe,
                    selected_compost_item_id: selected_compost,
                    auto_plant,
                    auto_harvest,
                    auto_compost,
                    auto_water,
                },
            );
        }
    }
    Ok(())
}

fn sanitize_finite_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

fn sanitize_non_negative_f64(v: f64) -> f64 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

fn decode_ranching_animal(
    cursor: &mut BinCursor<'_>,
    animal_id: String,
) -> Result<DecodedRanchingAnimal, SaveError> {
    let mut animal = DecodedRanchingAnimal {
        animal_id,
        is_sick: cursor.read_bool("ActiveRanchingAnimal.IsSick")?,
        hunger: sanitize_non_negative_f64(cursor.read_f64("ActiveRanchingAnimal.Hunger")?),
        safety: sanitize_non_negative_f64(cursor.read_f64("ActiveRanchingAnimal.Safety")?),
        satisfaction: sanitize_finite_f64(cursor.read_f64("ActiveRanchingAnimal.Satisfaction")?),
        wants_pets: cursor.read_bool("ActiveRanchingAnimal.WantsPets")?,
        pet_count: cursor.read_i32("ActiveRanchingAnimal.PetCount")?,
        ..Default::default()
    };
    if cursor.version < save_version::ALPHA_0_8_2 {
        // ActiveRanchingAnimal.ReadFrom converts raw TicksLeft even for stopped timers.
        let mut minutes = |ctx| -> Result<f64, SaveError> {
            let (_, left) = cursor.tick_timer(ctx)?;
            Ok((f64::from(left) * (1000.0 / 60.0) / 1000.0 / 60.0).ceil())
        };
        animal.lifespan_ticks = minutes("ActiveRanchingAnimal.LegacyLifespan")?;
        animal.pet_ticks = minutes("ActiveRanchingAnimal.LegacyPet")?;
        animal.variant_ticks = minutes("ActiveRanchingAnimal.LegacyVariant")?;
    }
    let variant = cursor.read_string("ActiveRanchingAnimal.VariantId")?;
    animal.variant_id = (!variant.is_empty()).then_some(variant);
    for _ in 0..cursor.read_count("ActiveRanchingAnimal.TreatCount")? {
        let active = cursor.read_bool("ActiveRanchingAnimal.TreatActive")?;
        let item = cursor.read_string("ActiveRanchingAnimal.TreatItem")?;
        if active {
            animal.active_treats.insert(item);
        } else {
            animal.active_treats.remove(&item);
        }
    }
    if cursor.version >= save_version::ALPHA_0_8_2 {
        animal.lifespan_ticks =
            sanitize_finite_f64(cursor.read_f64("ActiveRanchingAnimal.LifespanTicks")?);
        animal.variant_ticks =
            sanitize_finite_f64(cursor.read_f64("ActiveRanchingAnimal.VariantTicks")?);
        animal.pet_ticks = sanitize_finite_f64(cursor.read_f64("ActiveRanchingAnimal.PetTicks")?);
    }
    Ok(animal)
}

fn decode_ranching_passive(
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    let timers = RanchingSnapshot {
        maintenance_ticks: cursor.remaining_ticks("Ranching.MaintenanceTimer")?,
        food_ticks: cursor.remaining_ticks("Ranching.FoodConsumptionTimer")?,
        product_ticks: cursor.remaining_ticks("Ranching.ProductTimer")?,
        treat_ticks: cursor.remaining_ticks("Ranching.TreatTimer")?,
        ..Default::default()
    };
    if timers != RanchingSnapshot::default() {
        out.ranching_snapshot = Some(timers);
    }
    // 9 tutorial booleans
    let _tutorials = cursor.read_bytes(9, "Ranching.Tutorials")?;
    let queue = if cursor.version >= save_version::ALPHA_0_10_0 {
        cursor.read_i64("Ranching.LandTimerQueue")?
    } else {
        0
    };
    let land_count = cursor.read_count("Ranching.LandCount")?;
    for _ in 0..land_count {
        let land_id = cursor.read_string("Ranching.LandId")?;
        let mut l_cursor = cursor.read_region("ActiveRanchingLand")?;
        let purchased = l_cursor.read_bool("ActiveRanchingLand.IsPurchased")?;
        let mut decoded_land = DecodedRanchingLand {
            purchased,
            ..DecodedRanchingLand::default()
        };

        if l_cursor.read_bool("ActiveRanchingLand.HasEnclosure")? {
            let enclosure_id = l_cursor.read_string("ActiveRanchingLand.EnclosureId")?;
            decoded_land.enclosure_id = Some(enclosure_id);
            let mut e_cursor = l_cursor.read_region("ActiveRanchingEnclosure")?;
            decoded_land.breed_ticks =
                e_cursor.running_queued_ticks(queue, "ActiveRanchingEnclosure.BreedTimer")?;
            decoded_land.maintenance = sanitize_non_negative_f64(
                e_cursor.read_f64("ActiveRanchingEnclosure.Maintenance")?,
            );
            let animal_count = e_cursor.read_count("ActiveRanchingEnclosure.AnimalCount")?;
            for _ in 0..animal_count {
                let animal_id = e_cursor.read_string("ActiveRanchingEnclosure.AnimalId")?;
                let mut a_cursor = e_cursor.read_region("ActiveRanchingAnimal")?;
                decoded_land
                    .animals
                    .push(decode_ranching_animal(&mut a_cursor, animal_id)?);
            }
            let auto_buy_count = e_cursor.read_count("ActiveRanchingEnclosure.AutoBuyCount")?;
            for _ in 0..auto_buy_count {
                decoded_land
                    .auto_buy_animals
                    .insert(e_cursor.read_string("ActiveRanchingEnclosure.AutoBuyAnimal")?);
            }
            if e_cursor.version >= save_version::ALPHA_0_8_2 {
                decoded_land.custom_ticks = e_cursor
                    .running_queued_ticks(queue, "ActiveRanchingEnclosure.CustomTickTimer")?;
            }
            if e_cursor.version >= save_version::ALPHA_0_9_5 {
                let upgrade_count = e_cursor.read_count("ActiveRanchingEnclosure.UpgradeCount")?;
                for _ in 0..upgrade_count {
                    decoded_land
                        .active_upgrades
                        .insert(e_cursor.read_string("ActiveRanchingEnclosure.UpgradeId")?);
                }
            }
        }

        if decoded_land.purchased || decoded_land.enclosure_id.is_some() {
            out.ranching_lands.insert(land_id, decoded_land);
        }
    }

    let variant_log_count = cursor.read_count("Ranching.VariantLogCount")?;
    for _ in 0..variant_log_count {
        let count = cursor.read_i32("Ranching.VariantLog.Count")?;
        let variant_id = cursor.read_string("Ranching.VariantLog.VariantId")?;
        if count > 0 {
            out.ranching_discovered_variants
                .insert(variant_id, count as u32);
        }
    }

    if cursor.version >= save_version::ALPHA_0_7_4 {
        let treat_count = cursor.read_count("Ranching.BlacklistedTreatCount")?;
        for _ in 0..treat_count {
            out.ranching_blacklisted_treats
                .insert(cursor.read_string("Ranching.BlacklistedTreat")?);
        }
    }

    Ok(())
}

fn decode_mastery_guild(
    entity_id: &str,
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    if cursor.read_bool("MasteryGuild.HasSelectedCategory")? {
        let _cat = cursor.read_string("MasteryGuild.SelectedCategory")?;
    }
    let task_count = cursor.read_count("MasteryGuild.TaskCount")?;
    let skill_tasks = out
        .mastery_guild_tasks
        .entry(entity_id.to_string())
        .or_default();

    for _ in 0..task_count {
        let task_id = cursor.read_string("MasteryGuild.TaskId")?;
        if cursor.version < save_version::ALPHA_0_7_0 {
            cursor.skip_region("MasteryGuild.LegacyTask")?;
            continue;
        }
        let mut t_cursor = cursor.read_region("ActiveMasteryGuildTask")?;
        let has_active_goal = t_cursor.read_bool("ActiveMasteryGuildTask.HasActiveGoal")?;
        let mut goal_id = None;
        let mut goal_progress = 0.0;
        let mut goal_complete = true;
        if has_active_goal {
            goal_id = Some(t_cursor.read_string("ActiveMasteryGuildTask.GoalId")?);
            let mut g_cursor = t_cursor.read_region("ActiveMasteryGuildTask.ActiveGoal")?;
            goal_progress = g_cursor.read_f64("ActiveGoal.Progress")?;
            goal_complete = g_cursor.read_bool("ActiveGoal.IsComplete")?;
            let _is_active = g_cursor.read_bool("ActiveGoal.IsActive")?;
        }
        let trigger_goal_met = t_cursor.read_bool("ActiveMasteryGuildTask.TriggerGoalMet")?;
        skill_tasks.insert(
            task_id,
            DecodedMasteryTask {
                has_active_goal,
                goal_id,
                goal_progress: sanitize_non_negative_f64(goal_progress),
                goal_complete,
                trigger_goal_met,
            },
        );
    }

    Ok(())
}

fn read_dictionary_stat_list(
    cursor: &mut BinCursor<'_>,
    dst: Option<&mut HashMap<String, HashMap<String, f64>>>,
    ctx: &str,
) -> Result<(), SaveError> {
    let stat_count = cursor.read_count(ctx)?;
    match dst {
        Some(target_map) => {
            for _ in 0..stat_count {
                let stat_id = cursor.read_string("DictionaryStat.StatId")?;
                let mut s_cursor = cursor.read_region("DictionaryStat.Body")?;
                let entry_count = s_cursor.read_count("DictionaryStat.EntryCount")?;
                let stat_entries = target_map.entry(stat_id).or_default();
                for _ in 0..entry_count {
                    let val = s_cursor.read_f64("DictionaryStat.Value")?;
                    let key_id = s_cursor.read_string("DictionaryStat.KeyId")?;
                    if val.is_finite() && val != 0.0 {
                        stat_entries.insert(key_id, val);
                    }
                }
            }
        }
        None => {
            for _ in 0..stat_count {
                let _stat_id = cursor.read_string("SkippedDictionaryStat.StatId")?;
                cursor.skip_region("SkippedDictionaryStat.Body")?;
            }
        }
    }
    Ok(())
}

fn decode_statistics(
    entity_id: &str,
    cursor: &mut BinCursor<'_>,
    out: &mut DecodedSave,
) -> Result<(), SaveError> {
    // Base StatisticsComponent: SimpleStatistics, ItemStatistics, CurrencyStatistics
    let simple_count = cursor.read_count("Statistics.SimpleCount")?;
    for _ in 0..simple_count {
        let stat_id = cursor.read_string("Statistics.SimpleId")?;
        let mut val_cursor = cursor.read_region("Statistics.SimpleValue")?;
        if val_cursor.remaining() >= 8 {
            let val = val_cursor.read_f64("Statistics.SimpleValue.F64")?;
            if val.is_finite() {
                out.simple_statistics.insert(stat_id, val);
            }
        }
    }
    read_dictionary_stat_list(
        cursor,
        Some(&mut out.item_statistics),
        "Statistics.ItemStats",
    )?;
    read_dictionary_stat_list(
        cursor,
        Some(&mut out.currency_statistics),
        "Statistics.CurrencyStats",
    )?;

    // Subclass trailing dictionary statistics in exact DLL serialization order
    match entity_id {
        "MelvorBase:Combat" => {
            read_dictionary_stat_list(
                cursor,
                Some(&mut out.enemy_statistics),
                "CombatStats.Enemy",
            )?;
            read_dictionary_stat_list(
                cursor,
                Some(&mut out.dungeon_statistics),
                "CombatStats.Dungeon",
            )?;
            read_dictionary_stat_list(cursor, None, "CombatStats.CombatStyle")?;
            read_dictionary_stat_list(cursor, None, "CombatStats.CombatEffect")?;
            read_dictionary_stat_list(cursor, None, "CombatStats.Prayer")?;
        }
        "MelvorBase:Slayer" => {
            read_dictionary_stat_list(
                cursor,
                Some(&mut out.slayer_master_statistics),
                "SlayerStats.Master",
            )?;
            read_dictionary_stat_list(
                cursor,
                Some(&mut out.enemy_statistics),
                "SlayerStats.Enemy",
            )?;
        }
        "MelvorBase:Agility" => {
            read_dictionary_stat_list(
                cursor,
                Some(&mut out.agility_course_statistics),
                "AgilityStats.Course",
            )?;
        }
        "MelvorBase:Astrology" => {
            read_dictionary_stat_list(cursor, None, "AstrologyStats.Constellation")?;
            read_dictionary_stat_list(
                cursor,
                Some(&mut out.astrology_event_statistics),
                "AstrologyStats.Event",
            )?;
        }
        "MelvorBase:Hunting" => {
            read_dictionary_stat_list(
                cursor,
                Some(&mut out.hunting_animal_statistics),
                "HuntingStats.Animal",
            )?;
            read_dictionary_stat_list(
                cursor,
                Some(&mut out.hunting_species_statistics),
                "HuntingStats.Species",
            )?;
        }
        "MelvorBase:Farming" => {
            if cursor.version >= save_version::ALPHA_0_7_0 {
                read_dictionary_stat_list(cursor, None, "FarmingStats.Category")?;
            }
            if cursor.version >= save_version::ALPHA_0_9_0 {
                read_dictionary_stat_list(
                    cursor,
                    Some(&mut out.farming_recipe_statistics),
                    "FarmingStats.Recipe",
                )?;
            }
        }
        "MelvorBase:Ranching" if cursor.version >= save_version::ALPHA_0_7_0 => {
            read_dictionary_stat_list(
                cursor,
                Some(&mut out.ranching_animal_statistics),
                "RanchingStats.Animal",
            )?;
        }
        _ => {}
    }

    Ok(())
}

// ==================== Calibrated Experience Curves (docs/formula-spec.md §3) ====================

/// Computes exact standard skill XP threshold for `level` (`StandardExperienceTable.Default`).
pub fn standard_xp_for_level(level: u32) -> f64 {
    if level <= 1 {
        return 0.0;
    }
    let base = 2.0_f64.powf(1.0 / 7.0);
    let mut xp_sum = 0.0_f64;
    let mut threshold = 0.0_f64;
    for i in 1..level {
        let Ok(exp) = i32::try_from(i) else {
            return f64::INFINITY;
        };
        xp_sum += (f64::from(i) + 300.0 * base.powi(exp)).floor();
        threshold = (0.25 * xp_sum).floor();
        if !threshold.is_finite() {
            return f64::INFINITY;
        }
    }
    threshold
}

/// Converts standard skill XP to level (`1..=level_cap`) per `StandardExperienceTable.Default`.
pub fn standard_level_from_xp(xp: f64, level_cap: u32) -> u32 {
    if !xp.is_finite() || xp <= 0.0 || level_cap <= 1 {
        return 1;
    }
    let base = 2.0_f64.powf(1.0 / 7.0);
    let mut xp_sum = 0.0_f64;
    let mut level = 1u32;
    for i in 1..level_cap {
        let Ok(exp) = i32::try_from(i) else {
            break;
        };
        xp_sum += (f64::from(i) + 300.0 * base.powi(exp)).floor();
        let next_threshold = (0.25 * xp_sum).floor();
        if !next_threshold.is_finite() {
            break;
        }
        if xp >= next_threshold {
            level = i + 1;
        } else {
            break;
        }
    }
    level
}

/// Computes exact Hunting Journal XP threshold (`HuntingAnimalExperienceTable`).
pub fn hunting_journal_xp_for_level(level: u32) -> f64 {
    if level <= 1 {
        return 0.0;
    }
    let l = f64::from(level);
    let base = 2.0_f64.powf(1.0 / 7.0);
    ((1.0 / 12.0) * (l * l - l + 100.0 * ((2.0_f64.powf(l / 3.5) - base) / (base - 1.0)))).floor()
}

/// Converts Hunting Journal XP to level (`1..=level_cap`, default cap 25).
pub fn hunting_journal_level_from_xp(xp: f64, level_cap: u32) -> u32 {
    if !xp.is_finite() || xp <= 0.0 || level_cap <= 1 {
        return 1;
    }
    let mut level = 1u32;
    for candidate in 2..=level_cap {
        if xp >= hunting_journal_xp_for_level(candidate) {
            level = candidate;
        } else {
            break;
        }
    }
    level
}

/// Computes exact Agility Technique XP threshold (`AgilityTechniqueExperienceTable`).
pub fn agility_technique_xp_for_level(level: u32) -> f64 {
    if level <= 1 {
        return 0.0;
    }
    let l = f64::from(level);
    let c = 1.0 / 3.25;
    let two_c = 2.0_f64.powf(c);
    ((1.0 / 6.0) * (l * l - l + 600.0 * ((2.0_f64.powf(l / 3.25) - two_c) / (two_c - 1.0)))).floor()
}

/// Converts Agility Technique XP to level (`1..=level_cap`).
pub fn agility_technique_level_from_xp(xp: f64, level_cap: u32) -> u32 {
    if !xp.is_finite() || xp <= 0.0 || level_cap <= 1 {
        return 1;
    }
    let mut level = 1u32;
    for candidate in 2..=level_cap {
        if xp >= agility_technique_xp_for_level(candidate) {
            level = candidate;
        } else {
            break;
        }
    }
    level
}

#[cfg(test)]
#[test]
fn woodcutting_keeps_only_live_stacks_and_checks_nested_lengths() {
    let mut bytes = vec![0; 14]; // started flag and TickTimer
    bytes.extend_from_slice(b"\x01\x04tree");
    bytes.extend_from_slice(&1_i32.to_le_bytes());
    bytes.extend_from_slice(b"\x04bush");
    let mut tree = 3_i32.to_le_bytes().to_vec(); // health
    tree.extend_from_slice(&2_i32.to_le_bytes());
    for (effect, stacks) in [(b'a', 5_i32), (b'b', 0_i32)] {
        tree.extend_from_slice(&[1, effect]);
        tree.extend_from_slice(&4_i32.to_le_bytes());
        tree.extend_from_slice(&stacks.to_le_bytes());
    }
    tree.push(0); // IsHidden
    bytes.extend_from_slice(&(tree.len() as i32).to_le_bytes());
    let offset = bytes.len();
    bytes.extend_from_slice(&tree);
    let decoded = decode_woodcutting(&mut BinCursor::new(&bytes, 34)).unwrap();
    assert_eq!(decoded["bush"], BTreeMap::from([("a".into(), 5)]));
    bytes[offset + 10] = 3; // truncated first stack within a valid tree
    assert!(decode_woodcutting(&mut BinCursor::new(&bytes, 34)).is_err());
}

#[cfg(test)]
#[test]
fn crop_timer_legacy_and_queue_states() {
    for (version, state, scheduled, expected) in [
        (20, 2, 0i64, Some(45)),
        (34, 1, 999, Some(45)),
        (34, 2, 99, Some(1)),
        (34, 2, 100, Some(1)),
        (34, 0, 999, None),
    ] {
        let mut bytes = vec![0];
        bytes.extend_from_slice(&i32::to_le_bytes(state));
        bytes.extend_from_slice(&1000i32.to_le_bytes());
        if version >= save_version::ALPHA_0_10_0 {
            bytes.extend_from_slice(&scheduled.to_le_bytes());
        }
        bytes.extend_from_slice(&45i32.to_le_bytes());
        let mut cursor = BinCursor::new(&bytes, version);
        assert_eq!(cursor.queued_ticks(100, "test").unwrap(), expected);
    }
}

#[cfg(test)]
mod xp_curve_tests {
    use super::*;

    #[test]
    fn test_standard_xp_checkpoints_match_formula_spec() {
        assert_eq!(standard_xp_for_level(1), 0.0);
        assert_eq!(standard_xp_for_level(2), 83.0);
        assert_eq!(standard_xp_for_level(10), 1_154.0);
        assert_eq!(standard_xp_for_level(50), 101_331.0);
        assert_eq!(standard_xp_for_level(99), 13_034_427.0);
        assert_eq!(standard_xp_for_level(120), 104_273_162.0);
        assert_eq!(standard_level_from_xp(13_034_426.9, 99), 98);
        assert_eq!(standard_level_from_xp(13_034_427.0, 99), 99);
    }

    #[test]
    fn test_hunting_and_agility_xp_checkpoints_match_formula_spec() {
        assert_eq!(hunting_journal_xp_for_level(1), 0.0);
        assert_eq!(hunting_journal_xp_for_level(2), 30.0);
        assert_eq!(hunting_journal_xp_for_level(10), 499.0);
        assert_eq!(hunting_journal_xp_for_level(25), 11_275.0);
        assert_eq!(hunting_journal_level_from_xp(499.0, 25), 10);

        assert_eq!(agility_technique_xp_for_level(1), 0.0);
        assert_eq!(agility_technique_xp_for_level(2), 124.0);
        assert_eq!(agility_technique_xp_for_level(10), 3_043.0);
        assert_eq!(agility_technique_xp_for_level(50), 17_994_955.0);
        assert_eq!(agility_technique_level_from_xp(3_043.0, 50), 10);
    }

    #[test]
    fn save_header_timestamp_binary_roundtrips_as_lossless_json_string_and_accepts_legacy_int() {
        let sample = |ts: i64| SaveHeaderPreview {
            version: 34,
            uuid: "uuid-1".to_string(),
            character_name: "Hero".to_string(),
            gamemode: "Standard".to_string(),
            timestamp_binary: ts,
            active_entity_name: "Woodcutting".to_string(),
            active_action_name: "Oak Tree".to_string(),
            total_level: 100,
            gp: 5000,
            slayer_coins: 250,
            is_demo: false,
        };

        // Full 64-bit .NET DateTime.ToBinary() values exceed JS Number.MAX_SAFE_INTEGER (2^53 - 1)
        // and include negative values (DateTimeKind.Local sets bit 63).
        for ts in [
            0_i64,
            9_007_199_254_740_993_i64, // Number.MAX_SAFE_INTEGER + 2
            -8_584_512_345_678_901_234_i64,
            i64::MAX,
            i64::MIN,
        ] {
            let header = sample(ts);
            let value = serde_json::to_value(&header).expect("serialize header");
            assert_eq!(
                value["timestamp_binary"],
                serde_json::Value::String(ts.to_string()),
                "timestamp_binary must serialize as exact base-10 JSON string"
            );
            let roundtripped: SaveHeaderPreview =
                serde_json::from_value(value).expect("deserialize string timestamp_binary");
            assert_eq!(roundtripped, header);
        }

        // Backwards compatibility: legacy JSON integer values (positive, zero, negative) still deserialize.
        for legacy_ts in [0_i64, 123_456_789_i64, i64::MAX, i64::MIN] {
            let mut value = serde_json::to_value(sample(0)).expect("serialize template");
            value["timestamp_binary"] = serde_json::json!(legacy_ts);
            let decoded: SaveHeaderPreview =
                serde_json::from_value(value).expect("deserialize legacy integer timestamp_binary");
            assert_eq!(decoded.timestamp_binary, legacy_ts);
        }
    }
}
