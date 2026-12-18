use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, RwLock};

use mi2_data::GameCatalog;
use mi2_data::profile::{DepletionMode, PlayerProfile, SkillLoadout, TimeWeatherConfig};
use rand_core::{Rng, SeedableRng};
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::combat::CombatSimConfig;
use crate::combat::dungeon::run_dungeon_clear;
use crate::combat::tick::{
    ActiveConsumableMask, CombatSessionState, EncounterSample, FightStaticSnapshot,
    run_enemy_encounter, summarize_snapshot,
};
use crate::skills::ProgressionMode;

pub const DEFAULT_BRACKET_SAMPLE_COUNT: usize = 64;
const WARMUP_ENCOUNTERS: usize = 4;

/// Exact combat-level bracket key so ANY combat skill level-up immediately transitions
/// to a fresh [`MicroBracketCache`] entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CombatLevelBracket {
    pub attack: u32,
    pub strength: u32,
    pub defence: u32,
    pub hitpoints: u32,
    pub ranged: u32,
    pub magic: u32,
    pub prayer: u32,
    pub slayer: u32,
}

impl CombatLevelBracket {
    pub fn from_profile(profile: &PlayerProfile) -> Self {
        Self {
            attack: profile.skill_level("MelvorBase:Attack"),
            strength: profile.skill_level("MelvorBase:Strength"),
            defence: profile.skill_level("MelvorBase:Defence"),
            hitpoints: profile.skill_level("MelvorBase:Hitpoints"),
            ranged: profile.skill_level("MelvorBase:Ranged"),
            magic: profile.skill_level("MelvorBase:Magic"),
            prayer: profile.skill_level("MelvorBase:Prayer"),
            slayer: profile.skill_level("MelvorBase:Slayer"),
        }
    }
}

/// Canonical cache key `(target_id, loadout_hash, level_bracket, env_hash)` for [`MicroBracketCache`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MicroBracketKey {
    pub target_id: String,
    pub area_id: Option<String>,
    pub is_dungeon: bool,
    pub fighting_slayer_task: bool,
    pub slayer_master_id: Option<String>,
    pub loadout_hash: u64,
    pub level_bracket: CombatLevelBracket,
    pub env_hash: u64,
}

/// Literal tick-simulated encounter sample vector for one stationary combat bracket.
#[derive(Debug, Clone)]
pub struct MicroBracketEntry {
    pub samples: Vec<EncounterSample>,
    pub snapshot: Option<FightStaticSnapshot>,
    pub max_sample_ticks: u64,
    pub max_food_consumed: u64,
    pub max_prayer_consumed: u64,
    pub max_ammo_consumed: u64,
    pub max_runes_consumed: BTreeMap<String, u64>,
    pub max_consumables_consumed: BTreeMap<String, u64>,
    pub has_any_deaths: bool,
    pub enemy_worst_case_hit: i64,
    pub auto_eat_safe_max_hit: f64,
}

impl MicroBracketEntry {
    pub fn from_samples(
        samples: Vec<EncounterSample>,
        snapshot: Option<FightStaticSnapshot>,
        enemy_worst_case_hit: i64,
        auto_eat_safe_max_hit: f64,
    ) -> Self {
        let mut max_sample_ticks = 0u64;
        let mut max_food_consumed = 0u64;
        let mut max_prayer_consumed = 0u64;
        let mut max_ammo_consumed = 0u64;
        let mut max_runes_consumed: BTreeMap<String, u64> = BTreeMap::new();
        let mut max_consumables_consumed: BTreeMap<String, u64> = BTreeMap::new();
        let mut has_any_deaths = false;

        for s in &samples {
            max_sample_ticks = max_sample_ticks.max(s.elapsed_ticks);
            max_food_consumed = max_food_consumed.max(s.food_consumed);
            max_prayer_consumed = max_prayer_consumed.max(s.prayer_points_consumed);
            max_ammo_consumed = max_ammo_consumed.max(s.ammo_consumed);
            if !s.survived {
                has_any_deaths = true;
            }
            for (k, &v) in &s.runes_consumed {
                let entry = max_runes_consumed.entry(k.clone()).or_insert(0);
                *entry = (*entry).max(v);
            }
            for (k, &v) in &s.consumables_consumed {
                let entry = max_consumables_consumed.entry(k.clone()).or_insert(0);
                *entry = (*entry).max(v);
            }
        }

        Self {
            samples,
            snapshot,
            max_sample_ticks,
            max_food_consumed,
            max_prayer_consumed,
            max_ammo_consumed,
            max_runes_consumed,
            max_consumables_consumed,
            has_any_deaths,
            enemy_worst_case_hit,
            auto_eat_safe_max_hit,
        }
    }

    /// Draws one bootstrapped [`EncounterSample`] uniformly with replacement.
    pub fn draw_sample(&self, rng: &mut Xoshiro256PlusPlus) -> Option<&EncounterSample> {
        if self.samples.is_empty() {
            return None;
        }
        let idx = (rng.next_u64() as usize) % self.samples.len();
        Some(&self.samples[idx])
    }
}

/// Thread-safe (`RwLock`-backed) cache of literal tick-simulated combat encounter samples keyed
/// by `(target_id, loadout_hash, level_bracket, env_hash)`.
///
/// Designed for safe sharing (`&MicroBracketCache` / `Arc<MicroBracketCache>`) across Rayon
/// Monte Carlo threads in Stage-1 previews and Stage-2 full simulations while preserving
/// exact boundary drops to literal tick simulation on dynamic level-ups and finite depletion.
#[derive(Debug)]
pub struct MicroBracketCache {
    sample_count: usize,
    entries: RwLock<HashMap<MicroBracketKey, Arc<MicroBracketEntry>>>,
}

impl Default for MicroBracketCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MicroBracketCache {
    pub fn new() -> Self {
        Self::with_sample_count(DEFAULT_BRACKET_SAMPLE_COUNT)
    }

    pub fn with_sample_count(sample_count: usize) -> Self {
        Self {
            sample_count: sample_count.max(8),
            entries: RwLock::new(HashMap::new()),
        }
    }

    pub fn sample_count(&self) -> usize {
        self.sample_count
    }

    pub fn len(&self) -> usize {
        self.entries.read().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.entries.write() {
            guard.clear();
        }
    }

    /// Looks up or populates the stationary bracket entry for `(session, target_id, area_id, is_dungeon, cfg)`.
    #[allow(clippy::too_many_arguments)]
    pub fn get_or_populate(
        &self,
        catalog: &GameCatalog,
        session: &CombatSessionState,
        target_id: &str,
        area_id: Option<&str>,
        is_dungeon: bool,
        cfg: &CombatSimConfig,
    ) -> Option<Arc<MicroBracketEntry>> {
        // Never populate or consult the stationary bracket cache when charge-draining bonus events,
        // lingering player combat effects, or inactive food are present (prevents cache poisoning!).
        if session.active_astrology_bonus_event.is_some()
            || session.active_rare_bonus_event.is_some()
            || !session.player_effects.player.is_empty()
            || !session.mask.food_active
        {
            return None;
        }

        let key = build_bracket_key(
            &session.profile,
            &session.base_loadout,
            &session.mask,
            target_id,
            area_id,
            is_dungeon,
            cfg,
        );

        if let Ok(guard) = self.entries.read()
            && let Some(existing) = guard.get(&key)
        {
            return Some(Arc::clone(existing));
        }

        // Populate outside write lock so parallel threads don't block readers
        let entry = Arc::new(populate_bracket(
            catalog,
            &session.profile,
            &session.base_loadout,
            &session.mask,
            target_id,
            area_id,
            is_dungeon,
            cfg,
            self.sample_count,
            key_seed(&key),
        )?);

        if let Ok(mut guard) = self.entries.write() {
            let stored = guard.entry(key).or_insert_with(|| Arc::clone(&entry));
            return Some(Arc::clone(stored));
        }
        Some(entry)
    }
}

/// Returns `true` iff it is mathematically safe to bootstrap the next encounter from `entry`
/// without crossing any death, non-stationary HP drain, or finite consumable depletion boundary
/// (food, ammo, runes, prayer points, potions, toolbelt/equipment charges). When `false`, the
/// caller drops down to literal 60 Hz tick simulation for exact depletion & death fidelity.
pub fn can_safely_bootstrap_next(session: &CombatSessionState, entry: &MicroBracketEntry) -> bool {
    if entry.samples.is_empty() || entry.has_any_deaths {
        return false;
    }

    // Active timed or charge-draining bonus events (`BlueMoon`, `BloodMoon`, `CombatAurora`),
    // lingering player combat effects, or inactive food are non-stationary -> run exact 60 Hz ticks!
    if session.active_astrology_bonus_event.is_some()
        || session.active_rare_bonus_event.is_some()
        || !session.player_effects.player.is_empty()
        || !session.mask.food_active
    {
        return false;
    }

    // If the bracket's analytical worst-case enemy hit exceeds Auto-Eat safe max hit,
    // a rare lethal crit/max-roll can kill the player -> run exact 60 Hz ticks!
    if (entry.enemy_worst_case_hit as f64) > entry.auto_eat_safe_max_hit {
        return false;
    }

    // Without enabled food, Player HP monotonically drains with no Auto-Eat equilibrium -> drop to direct tick!
    let Some(food) = session.base_loadout.food.as_ref().filter(|f| f.enabled) else {
        return false;
    };

    // Check finite food depletion margin
    if food.depletion_mode == DepletionMode::Deplete {
        let margin = entry.max_food_consumed.saturating_mul(2).max(1);
        if session.auto_eat.food_remaining <= margin {
            return false;
        }
    }

    // Check finite prayer points margin
    if session.base_loadout.prayer_depletion_mode == DepletionMode::Deplete
        && !session.mask.active_prayer_slots.is_empty()
    {
        let margin = entry.max_prayer_consumed.saturating_mul(2).max(1);
        if session.prayer_points_remaining <= margin {
            return false;
        }
    }

    // Guard 0-ammo / 0-rune start under `Deplete` EVEN when preservation chance == 1.0!
    if let Some(snap) = &entry.snapshot {
        if snap.player_required_ammo_type.is_some()
            && snap.player_ammo_depletion_mode == DepletionMode::Deplete
        {
            match snap.player_ammo_item_id.as_deref() {
                Some(ammo_id) if session.stock_of(ammo_id) > 0 => {}
                _ => return false,
            }
        }
        if session.base_loadout.rune_depletion_mode == DepletionMode::Deplete {
            for rc in &snap.player_spell_rune_costs {
                if session.stock_of(&rc.item_id) < rc.quantity.max(1) as u64 {
                    return false;
                }
            }
            if snap.player_imbuement_id.is_some() {
                for rc in &snap.player_imbuement_rune_costs {
                    if session.stock_of(&rc.item_id) < rc.quantity.max(1) as u64 {
                        return false;
                    }
                }
            }
        }
    }

    // Check finite ammo margin (supports both `loadout.ammo` and `equipment["MelvorBase:Ammo"]`-only)
    let active_ammo: Option<(&str, DepletionMode)> = entry
        .snapshot
        .as_ref()
        .and_then(|snap| {
            snap.player_ammo_item_id
                .as_deref()
                .map(|id| (id, snap.player_ammo_depletion_mode))
        })
        .or_else(|| {
            session
                .base_loadout
                .ammo
                .as_ref()
                .filter(|a| a.enabled)
                .map(|a| (a.item_id.as_str(), a.depletion_mode))
        });
    if let Some((ammo_id, ammo_mode)) = active_ammo
        && ammo_mode == DepletionMode::Deplete
        && session.mask.ammo_active
    {
        let margin = entry.max_ammo_consumed.saturating_mul(2).max(1);
        if session.stock_of(ammo_id) <= margin {
            return false;
        }
    }

    // Check finite runes margin (spell + imbuement)
    if session.base_loadout.rune_depletion_mode == DepletionMode::Deplete {
        for (rune_id, &max_burn) in &entry.max_runes_consumed {
            let margin = max_burn.saturating_mul(2).max(1);
            if session.stock_of(rune_id) <= margin {
                return false;
            }
        }
    }

    // Check finite potions / toolbelt / equipment charge margins
    for (item_id, &max_burn) in &entry.max_consumables_consumed {
        let is_deplete = session
            .base_loadout
            .potion
            .as_ref()
            .filter(|p| &p.item_id == item_id)
            .map(|p| p.depletion_mode == DepletionMode::Deplete)
            .or_else(|| {
                session
                    .base_loadout
                    .extra_consumables
                    .values()
                    .find(|c| &c.item_id == item_id)
                    .map(|c| c.depletion_mode == DepletionMode::Deplete)
            })
            .unwrap_or(true);
        if is_deplete {
            let margin = max_burn.saturating_mul(2).max(1);
            if session.stock_of(item_id) <= margin {
                return false;
            }
        }
    }

    true
}

/// Applies one bootstrapped [`EncounterSample`] to mutable `session` (updating elapsed ticks,
/// finite stocks, prayer points, food stock, and dynamic combat XP / level-ups).
pub fn apply_bootstrapped_sample_to_session(
    session: &mut CombatSessionState,
    sample: &EncounterSample,
    snapshot: Option<&FightStaticSnapshot>,
    cfg: &CombatSimConfig,
) {
    session.elapsed_ticks += sample.elapsed_ticks;
    session.kills_so_far += sample.kills;

    // Deduct finite food stock (syncing authoritative item_stocks & bank_quantities too)
    if sample.food_consumed > 0
        && let Some(food_id) = session
            .base_loadout
            .food
            .as_ref()
            .filter(|f| f.depletion_mode == DepletionMode::Deplete)
            .map(|f| f.item_id.clone())
    {
        session.auto_eat.food_remaining = session
            .auto_eat
            .food_remaining
            .saturating_sub(sample.food_consumed);
        session.sync_pool_stock(&food_id, session.auto_eat.food_remaining);
    }

    // Deduct finite prayer points
    if sample.prayer_points_consumed > 0
        && session.base_loadout.prayer_depletion_mode == DepletionMode::Deplete
    {
        session.prayer_points_remaining = session
            .prayer_points_remaining
            .saturating_sub(sample.prayer_points_consumed);
        session.profile.owned_pool.set_currency(
            "MelvorBase:PrayerPoints",
            session.prayer_points_remaining as i64,
        );
    }

    // Deduct finite ammo (supports both `loadout.ammo` and `equipment["MelvorBase:Ammo"]`-only)
    if sample.ammo_consumed > 0 {
        let ammo_opt: Option<(String, DepletionMode)> = snapshot
            .and_then(|snap| {
                snap.player_ammo_item_id
                    .as_ref()
                    .map(|id| (id.clone(), snap.player_ammo_depletion_mode))
            })
            .or_else(|| {
                session
                    .base_loadout
                    .ammo
                    .as_ref()
                    .map(|a| (a.item_id.clone(), a.depletion_mode))
            })
            .or_else(|| {
                session
                    .base_loadout
                    .equipment
                    .get("MelvorBase:Ammo")
                    .map(|id| (id.clone(), DepletionMode::Deplete))
            });
        if let Some((ammo_id, ammo_mode)) = ammo_opt
            && ammo_mode == DepletionMode::Deplete
        {
            session.consume_stock(&ammo_id, sample.ammo_consumed, DepletionMode::Deplete);
        }
    }

    // Deduct finite runes
    if session.base_loadout.rune_depletion_mode == DepletionMode::Deplete {
        for (rune_id, &qty) in &sample.runes_consumed {
            session.consume_stock(rune_id, qty, DepletionMode::Deplete);
        }
    }

    // Deduct finite potions / toolbelt / equipment charges
    for (item_id, &qty) in &sample.consumables_consumed {
        let mode = session
            .base_loadout
            .potion
            .as_ref()
            .filter(|p| &p.item_id == item_id)
            .map(|p| p.depletion_mode)
            .or_else(|| {
                session
                    .base_loadout
                    .extra_consumables
                    .values()
                    .find(|c| &c.item_id == item_id)
                    .map(|c| c.depletion_mode)
            })
            .unwrap_or(DepletionMode::Deplete);
        session.consume_stock(item_id, qty, mode);
    }

    // Apply Combat & Prayer XP (may cross level thresholds in Dynamic mode -> new bracket!)
    for (skill_id, &xp) in &sample.xp_gained {
        session.award_skill_xp(skill_id, xp, cfg);
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_bracket(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    base_loadout: &SkillLoadout,
    mask: &ActiveConsumableMask,
    target_id: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    cfg: &CombatSimConfig,
    sample_count: usize,
    seed: u64,
) -> Option<MicroBracketEntry> {
    // Build a stationary loadout where every active consumable in `mask` runs in Infinite mode
    // so the stationary sample distribution reflects the exact active-buff bracket without
    // depleting mid-sampling.
    let mut stationary_loadout = mask.effective_loadout(base_loadout);
    if let Some(f) = &mut stationary_loadout.food {
        f.depletion_mode = DepletionMode::Infinite;
    }
    if let Some(p) = &mut stationary_loadout.potion {
        p.depletion_mode = DepletionMode::Infinite;
    }
    if let Some(a) = &mut stationary_loadout.ammo {
        a.depletion_mode = DepletionMode::Infinite;
    }
    for c in stationary_loadout.extra_consumables.values_mut() {
        c.depletion_mode = DepletionMode::Infinite;
    }
    stationary_loadout.rune_depletion_mode = DepletionMode::Infinite;
    stationary_loadout.prayer_depletion_mode = DepletionMode::Infinite;

    let stationary_cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        stop_on_death: false,
        ..cfg.clone()
    };

    let init_hp = i64::from(profile.skill_level("MelvorBase:Hitpoints")) * 10;
    let mut sample_session = CombatSessionState::new(
        catalog,
        profile,
        &stationary_loadout,
        init_hp.max(10),
        &stationary_cfg,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
    let mut last_snap: Option<FightStaticSnapshot> = None;

    let summarize_bracket_safety = |snaps: &BTreeMap<(String, String), FightStaticSnapshot>,
                                    fallback: Option<&FightStaticSnapshot>|
     -> (i64, f64) {
        let mut worst_hit = 0i64;
        let mut min_safe = f64::INFINITY;
        let mut saw_any = false;
        for s in snaps.values() {
            let sum = summarize_snapshot(catalog, s);
            worst_hit = worst_hit.max(sum.enemy_worst_case_hit);
            min_safe = min_safe.min(sum.auto_eat_safe_max_hit);
            saw_any = true;
        }
        if !saw_any && let Some(s) = fallback {
            let sum = summarize_snapshot(catalog, s);
            worst_hit = sum.enemy_worst_case_hit;
            min_safe = sum.auto_eat_safe_max_hit;
            saw_any = true;
        }
        if saw_any {
            (worst_hit, min_safe)
        } else {
            (0, 0.0)
        }
    };

    if is_dungeon {
        let dungeon = catalog.dungeons.get(target_id)?;
        // Warmup so Auto-Eat HP reaches steady-state equilibrium
        for _ in 0..WARMUP_ENCOUNTERS.min(2) {
            let (_, s) = run_dungeon_clear(
                catalog,
                &mut sample_session,
                dungeon,
                &stationary_cfg,
                None,
                None,
                &mut rng,
            );
            if s.is_some() {
                last_snap = s;
            }
        }
        let mut samples = Vec::with_capacity(sample_count);
        for _ in 0..sample_count {
            let (sample, s) = run_dungeon_clear(
                catalog,
                &mut sample_session,
                dungeon,
                &stationary_cfg,
                None,
                None,
                &mut rng,
            );
            if s.is_some() {
                last_snap = s;
            }
            samples.push(sample);
        }
        let (worst_hit, min_safe) =
            summarize_bracket_safety(&sample_session.snapshot_cache, last_snap.as_ref());
        Some(MicroBracketEntry::from_samples(
            samples, last_snap, worst_hit, min_safe,
        ))
    } else {
        let enemy = catalog.enemies.get(target_id)?;
        // Warmup sequential fights with continuous HP carryover so Auto-Eat triggers match steady state!
        for _ in 0..WARMUP_ENCOUNTERS {
            let (_, s) = run_enemy_encounter(
                catalog,
                &mut sample_session,
                enemy,
                area_id,
                false,
                true,
                &stationary_cfg,
                None,
                &mut rng,
            );
            last_snap = Some(s);
        }
        let mut samples = Vec::with_capacity(sample_count);
        for _ in 0..sample_count {
            let (sample, s) = run_enemy_encounter(
                catalog,
                &mut sample_session,
                enemy,
                area_id,
                false,
                true,
                &stationary_cfg,
                None,
                &mut rng,
            );
            last_snap = Some(s);
            samples.push(sample);
        }
        let (worst_hit, min_safe) =
            summarize_bracket_safety(&sample_session.snapshot_cache, last_snap.as_ref());
        Some(MicroBracketEntry::from_samples(
            samples, last_snap, worst_hit, min_safe,
        ))
    }
}

// ==================== Deterministic FNV-1a Hashing for Keys ====================

struct FnvHasher(u64);

impl FnvHasher {
    fn new() -> Self {
        Self(0xCBF2_9CE4_8422_2325)
    }
}

impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
}

pub fn build_bracket_key(
    profile: &PlayerProfile,
    base_loadout: &SkillLoadout,
    mask: &ActiveConsumableMask,
    target_id: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    cfg: &CombatSimConfig,
) -> MicroBracketKey {
    let eff = mask.effective_loadout(base_loadout);
    let loadout_hash = hash_loadout(&eff, mask);
    let env_hash = hash_env(profile, cfg);
    MicroBracketKey {
        target_id: target_id.to_string(),
        area_id: area_id.map(String::from),
        is_dungeon,
        fighting_slayer_task: cfg.fighting_slayer_task,
        slayer_master_id: cfg.slayer_master_id.clone(),
        loadout_hash,
        level_bracket: CombatLevelBracket::from_profile(profile),
        env_hash,
    }
}

fn hash_skill_loadout_fields(loadout: &SkillLoadout, h: &mut FnvHasher) {
    for (k, v) in &loadout.equipment {
        k.hash(h);
        v.hash(h);
    }
    0xFFu8.hash(h);
    for (k, v) in &loadout.toolbelt {
        k.hash(h);
        v.hash(h);
    }
    0xFEu8.hash(h);
    if let Some(f) = &loadout.food {
        f.item_id.hash(h);
        f.enabled.hash(h);
    }
    if let Some(p) = &loadout.potion {
        p.item_id.hash(h);
        p.enabled.hash(h);
    }
    if let Some(a) = &loadout.ammo {
        a.item_id.hash(h);
        a.enabled.hash(h);
    }
    0xFDu8.hash(h);
    for (slot_id, c) in &loadout.extra_consumables {
        slot_id.hash(h);
        c.item_id.hash(h);
        c.enabled.hash(h);
    }
    loadout.attack_stance.hash(h);
    loadout.magic_spell.hash(h);
    loadout.magic_imbuement.hash(h);
    for (k, v) in &loadout.prayers {
        k.hash(h);
        v.hash(h);
    }
}

fn hash_loadout(loadout: &SkillLoadout, mask: &ActiveConsumableMask) -> u64 {
    let mut h = FnvHasher::new();
    hash_skill_loadout_fields(loadout, &mut h);
    mask.hash(&mut h);
    h.finish()
}

fn hash_f64_bits(v: f64, h: &mut FnvHasher) {
    let bits = if v == 0.0 { 0u64 } else { v.to_bits() };
    bits.hash(h);
}

fn hash_f64_map(map: &HashMap<String, f64>, h: &mut FnvHasher) {
    let mut entries: Vec<(&String, f64)> = map.iter().map(|(k, &v)| (k, v)).collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    entries.len().hash(h);
    for (k, v) in entries {
        k.hash(h);
        hash_f64_bits(v, h);
    }
}

fn hash_nested_f64_map(map: &HashMap<String, HashMap<String, f64>>, h: &mut FnvHasher) {
    let mut outer: Vec<(&String, &HashMap<String, f64>)> = map.iter().collect();
    outer.sort_by(|a, b| a.0.cmp(b.0));
    outer.len().hash(h);
    for (k, inner) in outer {
        k.hash(h);
        hash_f64_map(inner, h);
    }
}

fn hash_env(profile: &PlayerProfile, cfg: &CombatSimConfig) -> u64 {
    let mut h = FnvHasher::new();
    profile.is_demo.hash(&mut h);
    cfg.ignore_unlock_requirements.hash(&mut h);

    // Hash ALL skill levels (non-combat levels can unlock equipment/prayers/toolbelt/conditions!)
    let mut skills: Vec<(&String, u32)> =
        profile.skills.iter().map(|(k, v)| (k, v.level)).collect();
    skills.sort_by(|a, b| a.0.cmp(b.0));
    for (sid, lvl) in skills {
        sid.hash(&mut h);
        lvl.hash(&mut h);
    }

    // Deterministic sorted order for HashMap fields on PlayerProfile
    let mut shops: Vec<(&String, &u32)> = profile.shop_purchases.iter().collect();
    shops.sort_by(|a, b| a.0.cmp(b.0));
    for (k, v) in shops {
        k.hash(&mut h);
        v.hash(&mut h);
    }
    for q in &profile.completed_quests {
        q.hash(&mut h);
    }
    let mut q_steps: Vec<(&String, &u32)> = profile.active_quest_steps.iter().collect();
    q_steps.sort_by(|a, b| a.0.cmp(b.0));
    for (k, v) in q_steps {
        k.hash(&mut h);
        v.hash(&mut h);
    }
    for p in &profile.owned_pets {
        p.hash(&mut h);
    }
    for b in &profile.mastery_guild_bonuses {
        b.hash(&mut h);
    }
    let mut mg_ranks: Vec<(&String, _)> = profile.mastery_guild_ranks.iter().collect();
    mg_ranks.sort_by(|a, b| a.0.cmp(b.0));
    for (sk, ranks) in mg_ranks {
        sk.hash(&mut h);
        for r in ranks {
            r.hash(&mut h);
        }
    }
    let mut astro: Vec<(&String, _)> = profile.astrology_constellations.iter().collect();
    astro.sort_by(|a, b| a.0.cmp(b.0));
    for (cid, st) in astro {
        cid.hash(&mut h);
        for mn in &st.unlocked_minor_nodes {
            mn.hash(&mut h);
        }
        for mj in &st.unlocked_major_nodes {
            mj.hash(&mut h);
        }
    }

    // Active Astrology & Rare bonus events on profile
    if let Some(ev) = &profile.active_astrology_bonus_event {
        1u8.hash(&mut h);
        ev.event_id.hash(&mut h);
        ev.is_activated.hash(&mut h);
        (ev.charges_left > 0).hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    profile.active_rare_bonus_events.len().hash(&mut h);
    for (sk, ev) in &profile.active_rare_bonus_events {
        sk.hash(&mut h);
        ev.event_id.hash(&mut h);
        ev.is_activated.hash(&mut h);
        (ev.charges_left > 0).hash(&mut h);
    }

    // Agility, Thieving, Hunting, Discovered items, Ranching enclosures, and ALL statistic maps
    let mut agi_techs: Vec<(&String, u32)> = profile
        .agility_techniques
        .iter()
        .map(|(k, v)| (k, v.level))
        .collect();
    agi_techs.sort_by(|a, b| a.0.cmp(b.0));
    for (tid, lvl) in agi_techs {
        tid.hash(&mut h);
        lvl.hash(&mut h);
    }
    for s in &profile.agility_shortcuts {
        s.hash(&mut h);
    }
    for d in &profile.thieving_distractions {
        d.hash(&mut h);
    }
    for hb in &profile.thieving_heist_bonuses {
        hb.hash(&mut h);
    }
    let mut encs: Vec<(&String, &String)> = profile.unlocked_ranching_enclosures.iter().collect();
    encs.sort_by(|a, b| a.0.cmp(b.0));
    for (land, enc) in encs {
        land.hash(&mut h);
        enc.hash(&mut h);
    }
    for item_id in &profile.discovered_items {
        item_id.hash(&mut h);
    }
    let mut hj: Vec<(&String, bool, u32)> = profile
        .hunting_journal
        .iter()
        .map(|(k, v)| (k, v.discovered, v.journal_level))
        .collect();
    hj.sort_by(|a, b| a.0.cmp(b.0));
    for (aid, disc, lvl) in hj {
        aid.hash(&mut h);
        disc.hash(&mut h);
        lvl.hash(&mut h);
    }
    profile.hunting_unique_rare_species_found.hash(&mut h);
    profile.hunting_unique_collectables_found.hash(&mut h);

    hash_nested_f64_map(&profile.item_statistics, &mut h);
    hash_nested_f64_map(&profile.enemy_statistics, &mut h);
    hash_nested_f64_map(&profile.dungeon_statistics, &mut h);
    hash_nested_f64_map(&profile.slayer_master_statistics, &mut h);
    hash_nested_f64_map(&profile.agility_course_statistics, &mut h);
    hash_nested_f64_map(&profile.astrology_event_statistics, &mut h);
    hash_nested_f64_map(&profile.hunting_animal_statistics, &mut h);
    hash_nested_f64_map(&profile.hunting_species_statistics, &mut h);
    hash_nested_f64_map(&profile.farming_recipe_statistics, &mut h);
    hash_nested_f64_map(&profile.currency_statistics, &mut h);
    hash_nested_f64_map(&profile.ranching_animal_statistics, &mut h);
    hash_f64_map(&profile.simple_statistics, &mut h);

    // Farming global buffs (plots, assignments, compost, auto_water, is_watered, is_growing, Farming skill loadout)
    profile.farming.displace_global_buffs.hash(&mut h);
    profile.farming.default_compost_item.hash(&mut h);
    profile.farming.default_water_plots.hash(&mut h);
    for pid in &profile.farming.unlocked_plots {
        pid.hash(&mut h);
    }
    for pid in &profile.unlocked_farming_plots {
        pid.hash(&mut h);
    }
    for (pid, a) in &profile.farming.plot_assignments {
        pid.hash(&mut h);
        a.recipe_id.hash(&mut h);
        a.is_growing.hash(&mut h);
        a.is_watered.hash(&mut h);
        a.providing_bonuses.hash(&mut h);
        a.compost_item_id.hash(&mut h);
        a.auto_water.hash(&mut h);
    }
    if let Some(farm_loadout) = profile.skill_loadouts.get("MelvorBase:Farming") {
        1u8.hash(&mut h);
        hash_skill_loadout_fields(farm_loadout, &mut h);
    } else {
        0u8.hash(&mut h);
    }

    // Ranching global buffs (unlocked lands, enclosures, upgrades, animals)
    profile.ranching.displace_global_buffs.hash(&mut h);
    for lid in &profile.ranching.unlocked_lands {
        lid.hash(&mut h);
    }
    for lid in &profile.unlocked_ranching_lands {
        lid.hash(&mut h);
    }
    for (lid, enc) in &profile.ranching.enclosures {
        lid.hash(&mut h);
        enc.enclosure_id.hash(&mut h);
        for upg in &enc.active_upgrades {
            upg.hash(&mut h);
        }
        for slot in &enc.animals {
            slot.animal_id.hash(&mut h);
            slot.variant_id.hash(&mut h);
            slot.count.hash(&mut h);
        }
    }

    let tw = cfg.time_weather.as_ref().unwrap_or(&profile.time_weather);
    match tw {
        TimeWeatherConfig::AverageFullCycle => 0u8.hash(&mut h),
        TimeWeatherConfig::Pinned {
            day_segment,
            weather_type,
        } => {
            1u8.hash(&mut h);
            day_segment.hash(&mut h);
            weather_type.hash(&mut h);
        }
    }
    h.finish()
}

fn key_seed(key: &MicroBracketKey) -> u64 {
    let mut h = FnvHasher::new();
    key.hash(&mut h);
    h.finish() ^ 0x517C_C1B7_2722_0A95
}
