use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::profile::{
    ActiveAstrologyBonusEvent, ActiveRareBonusEvent, ConsumableSlotConfig, DepletionMode,
    PlayerProfile, SkillLoadout,
};
use mi2_data::requirements::evaluate_requirements;
use mi2_data::{
    Attack, AttackChance, CombatStatsBlock, DropPool, Enemy, GameCatalog, ItemQty, LevelRatio,
    TypedData,
};
use rand_xoshiro::Xoshiro256PlusPlus;
use serde::{Deserialize, Serialize};

use crate::combat::effects::{
    ActiveEffectState, AttackEffectSpec, CachedDynamicCharMods, CombatEffectConditionContext,
    CombatEffectModifierBinding, CombatEffectTriggerKind, CombatEffectsStore, CombatSide,
    ConfiguredEffectSpec, DynamicCharMods, EffectKind, EffectTickEvent, FastDynamicCharModsRef,
    FormulaRollInput, ParsedDamageEntry, RelativeTarget, collect_combat_effect_modifiers,
    compute_dynamic_char_mods, compute_dynamic_char_mods_fast, local_ctx_str, lookup_combat_effect,
    matches_char_context, matches_on_attack_trigger, matches_when_attacked_trigger,
    max_damage_entry, roll_damage_entry,
};
use crate::combat::{
    CombatCharacterSnapshot, CombatEncounterSummary, CombatSimConfig, CombatStopCondition,
    CombatStopReason, CombatTarget, CombatTrialOutcome,
};
use crate::skills::{
    LevelMilestone, MilestoneKind, ProgressionMode, next_double, next_inclusive_i64, roll_chance,
    standard_level_from_xp, standard_xp_for_level,
};
use crate::stats::{
    AggregatedStats, AutoEatConfig, AutoEatState, COMBAT_MIN_INTERVAL_MS, CombatQueries,
    ModifierContext, RARE_EVENT_TIMER_TICKS, TICKS_PER_SECOND, component_values, ms_to_ticks,
    populate_profile_bonus_events,
};

pub const BASE_SPAWN_INTERVAL_MS: f64 = 3000.0;
pub const DEFAULT_WEAPON_ATTACK_INTERVAL_MS: f64 = 4000.0;
pub const DEFAULT_DAMAGE_TYPE: &str = "MelvorBase:Normal";
pub const DEFAULT_ELEMENT: &str = "MelvorBase:Neutral";
pub const DEFAULT_ATTACK_ID: &str = "MelvorBase:Normal";
const DISABLED_SLOT_IDS: &[&str] = &["MelvorBase:RingSlot2", "MelvorBase:UniqueCombatSlot"];
const MAX_STALLED_TURNS: u32 = 4;
const MAX_IMMUNE_STALLED_TURNS: u32 = 30;

// ==================== Calibrated Melvor Idle 2 Combat Math (§7.1–§7.6) ====================

/// Computes Combat Level for `style_id` (`max(1, floor(Σ level[r.Level] * r.Ratio))`).
pub fn compute_combat_level(
    catalog: &GameCatalog,
    levels: &BTreeMap<String, u32>,
    style_id: &str,
) -> u32 {
    let ratios: Vec<(&str, f64)> = if let Some(style) = catalog.combat_styles.get(style_id)
        && !style.combat_level_ratios.is_empty()
    {
        style
            .combat_level_ratios
            .iter()
            .map(|r| (r.level_id.as_str(), r.ratio))
            .collect()
    } else {
        match style_id {
            "MelvorBase:Ranged" => {
                vec![("MelvorBase:Ranged", 0.4875), ("MelvorBase:Defence", 0.25)]
            }
            "MelvorBase:Magic" => vec![("MelvorBase:Magic", 0.4875), ("MelvorBase:Defence", 0.25)],
            _ => vec![
                ("MelvorBase:Attack", 0.325),
                ("MelvorBase:Strength", 0.325),
                ("MelvorBase:Defence", 0.25),
            ],
        }
    };
    let sum: f64 = ratios
        .iter()
        .map(|&(lvl_id, ratio)| f64::from(levels.get(lvl_id).copied().unwrap_or(1)) * ratio)
        .sum();
    (sum.floor() as i64).max(1) as u32
}

/// The enemy level is the maximum across its available stance styles.
pub fn compute_enemy_combat_level(catalog: &GameCatalog, enemy: &Enemy) -> u32 {
    if let Some(level) = enemy
        .stances
        .iter()
        .filter_map(|s| catalog.attack_stances.get(&s.stance_id))
        .map(|s| compute_combat_level(catalog, &enemy.levels, &s.combat_style))
        .max()
    {
        return level;
    }
    // Synthetic catalogs may leave stance definitions out.
    if catalog.combat_styles.is_empty() {
        return ["MelvorBase:Melee", "MelvorBase:Ranged", "MelvorBase:Magic"]
            .into_iter()
            .map(|s| compute_combat_level(catalog, &enemy.levels, s))
            .max()
            .unwrap_or(1);
    }
    catalog
        .combat_styles
        .keys()
        .map(|s| compute_combat_level(catalog, &enemy.levels, s))
        .max()
        .unwrap_or(1)
}

/// Computes `CharacterStats.CombatLevelStats.ComputeModifiedLevel`.
pub fn compute_modified_combat_level(base_level: i64, flat_level: f64) -> i64 {
    ((base_level as f64) + flat_level) as i64
}

/// Computes `CharacterStats.PowerRatingStats.ModifyPowerRating`.
pub fn modify_power_rating(base_power: f64, flat: f64, pct: f64) -> i64 {
    (((base_power + flat) * (1.0 + pct)) as i64).max(1)
}

/// Computes `CharacterStats.ProtectionRatingStats.ModifyPowerRating`.
pub fn modify_protection_rating(base_prot: f64, flat: f64, pct: f64) -> i64 {
    (((base_prot + flat) * (1.0 + pct)) as i64).max(0)
}

/// Computes `CharacterStats.ModifyAccuracyRating` from a precomputed base rating.
pub fn modify_accuracy_rating(base_acc: i64, pct_acc: f64, darkness_penalty: i64) -> i64 {
    let dark_mult = 1.0 - 0.05 * (darkness_penalty.clamp(0, 20) as f64);
    ((((base_acc as f64) * (1.0 + pct_acc)).floor() * dark_mult) as i64).max(1)
}

/// Computes `CharacterStats.AccuracyRating` (`docs/formula-spec.md` §7.2):
/// ```text
/// baseAcc = floor((effAccLevel + 9) * (accStat + 64))
/// Acc     = max((int)(floor(baseAcc * (1 + pctAcc)) * (1 - 0.05 * clamp(darkness, 0, 20))), 1)
/// ```
pub fn compute_accuracy_rating(
    eff_level: f64,
    acc_stat: f64,
    pct_acc: f64,
    darkness_penalty: i64,
) -> i64 {
    let base_acc = ((eff_level + 9.0) * (acc_stat + 64.0)).floor() as i64;
    modify_accuracy_rating(base_acc, pct_acc, darkness_penalty)
}

/// Computes `CharacterStats.ModifyEvasionRating` from a precomputed base rating.
pub fn modify_evasion_rating(
    base_eva: i64,
    flat_eva: f64,
    pct_eva: f64,
    darkness_penalty: i64,
) -> i64 {
    let dark_mult = 1.0 - 0.05 * (darkness_penalty.clamp(0, 20) as f64);
    ((((base_eva as f64) * (1.0 + pct_eva) + flat_eva).floor() * dark_mult) as i64).max(1)
}

/// Computes `CharacterStats.EvasionRating` (`docs/formula-spec.md` §7.2):
/// ```text
/// baseEva = floor((effEvaLevel + 9) * (evaStat + 64))
/// Eva     = max((int)(floor(baseEva * (1 + pctEva) + flatEva) * (1 - 0.05 * clamp(darkness, 0, 20))), 1)
/// ```
pub fn compute_evasion_rating(
    eff_level: f64,
    eva_stat: f64,
    flat_eva: f64,
    pct_eva: f64,
    darkness_penalty: i64,
) -> i64 {
    let base_eva = ((eff_level + 9.0) * (eva_stat + 64.0)).floor() as i64;
    modify_evasion_rating(base_eva, flat_eva, pct_eva, darkness_penalty)
}

/// Computes `CharacterStats.ComputeDarknessPenalty`.
pub fn compute_darkness_penalty(
    area_darkness: i64,
    flat_darkness: f64,
    pct_darkness: f64,
    flat_light: f64,
) -> i64 {
    ((area_darkness as f64) * (1.0 + pct_darkness) + flat_darkness - flat_light) as i64
}

/// Computes `CharacterStats.ComputeCriticalHitChance`.
pub fn compute_crit_chance(flat_crit_chance: f64) -> f64 {
    flat_crit_chance.clamp(0.0, 1.0)
}

/// Computes `CharacterStats.ComputeCriticalHitMultiplier`.
pub fn compute_crit_multiplier(flat_crit_multiplier: f64) -> f64 {
    (1.5 + flat_crit_multiplier).max(1.0)
}

/// Computes `TargetCharacterStats.ComputeHitChance` (`docs/formula-spec.md` §7.2).
pub fn compute_hit_chance(acc: i64, eva: i64, flat_hit_chance: f64) -> f64 {
    let acc_f = acc.max(1) as f64;
    let eva_f = eva.max(1) as f64;
    let raw = if acc >= eva {
        1.0 - (eva_f / 2.0) / acc_f
    } else {
        (acc_f / 2.0) / eva_f
    };
    (raw + flat_hit_chance).clamp(0.0, 1.0)
}

/// Computes `StrengthBonusMaxHitFormula` (`docs/formula-spec.md` §7.3).
pub fn compute_strength_base_max_hit(eff_level: f64, strength_bonus: f64) -> i64 {
    (22.0 + eff_level + (eff_level + 17.0) * strength_bonus / 64.0).floor() as i64
}

/// Computes `DamageBonusMaxHitFormula` (`docs/formula-spec.md` §7.3).
pub fn compute_magic_base_max_hit(
    spell_max_hit: f64,
    magic_damage_bonus: f64,
    magic_level: f64,
) -> i64 {
    (spell_max_hit * (1.0 + magic_damage_bonus) * (1.0 + (magic_level + 1.0) / 200.0)).floor()
        as i64
}

/// Computes `CharacterStats.ModifyMaxHit` (`docs/formula-spec.md` §7.3).
pub fn compute_final_max_hit(
    base_max_hit: i64,
    flat_max_hit: f64,
    pct_max_hit: f64,
    triangle_mult: f64,
) -> i64 {
    ((((base_max_hit as f64) * (1.0 + pct_max_hit) + flat_max_hit) * (1.0 + triangle_mult)).floor()
        as i64)
        .max(1)
}

/// Computes `CharacterStats.ComputeMinHit` (`docs/formula-spec.md` §7.3).
pub fn compute_min_hit(max_hit: i64, flat_min_hit: f64, min_hit_based_on_max_hit: f64) -> i64 {
    let mh = max_hit.max(1);
    ((1.0 + flat_min_hit + (mh as f64) * min_hit_based_on_max_hit).floor() as i64).clamp(1, mh)
}

/// Computes `TargetCharacterStats.ComputeResistance` (`docs/formula-spec.md` §7.4):
/// ```text
/// baseRes   = prot / (power + prot)
/// cappedRes = clamp((baseRes + flatRes) * (1 + pctRes), 0.0, 0.70)
/// Res       = clamp(cappedRes * (1 + triangleRes), 0.0, 1.0)
/// ```
pub fn compute_resistance(
    attacker_power: i64,
    defender_protection: i64,
    flat_res: f64,
    pct_res: f64,
    triangle_res: f64,
) -> f64 {
    let denom = (attacker_power + defender_protection).max(1) as f64;
    let base_res = (defender_protection.max(0) as f64) / denom;
    let capped = ((base_res + flat_res) * (1.0 + pct_res)).clamp(0.0, 0.70);
    (capped * (1.0 + triangle_res)).clamp(0.0, 1.0)
}

/// Computes `CharacterStats.ModifyAttackInterval` with the 250 ms hard floor (`docs/formula-spec.md` §1.1).
pub fn compute_attack_interval_ms(base_ms: i64, flat_ms: f64, pct_ms: f64) -> f64 {
    ((base_ms as f64) * (1.0 + pct_ms) + flat_ms)
        .floor()
        .max(COMBAT_MIN_INTERVAL_MS)
}

/// Computes `CombatActionStats.ModifySpawnInterval` (250 ms hard floor).
pub fn modify_spawn_interval_ms(base_ms: f64, flat_ms: f64, pct_ms: f64) -> f64 {
    (((base_ms * (1.0 + pct_ms) + flat_ms) as i64) as f64).max(COMBAT_MIN_INTERVAL_MS)
}

/// Computes `CombatActionStats.ModifySpawnInterval` (base 3000 ms, 250 ms hard floor).
pub fn compute_spawn_interval_ms(flat_ms: f64, pct_ms: f64) -> f64 {
    modify_spawn_interval_ms(BASE_SPAWN_INTERVAL_MS, flat_ms, pct_ms)
}

/// Computes `PrayerExperienceStats.ComputeBaseExperience` (`sqrt(3 + 0.2 * dmg * sumBaseCost)`).
pub fn compute_prayer_base_xp(health_damage: i64, sum_active_base_prayer_cost: i64) -> f64 {
    let inner =
        3.0 + 0.2 * (health_damage.max(0) as f64) * (sum_active_base_prayer_cost.max(0) as f64);
    let val = inner.sqrt();
    if val.is_nan() { 0.0 } else { val }
}

// ==================== TickTimer ====================

#[derive(Debug, Clone, Copy, Default)]
pub struct CombatTickTimer {
    wait_ticks: u64,
    ticks_left: u64,
    running: bool,
}

impl CombatTickTimer {
    pub fn start_with_interval(&mut self, interval_ms: f64) {
        self.wait_ticks = ms_to_ticks(interval_ms);
        self.ticks_left = self.wait_ticks;
        self.running = true;
    }

    pub fn stop(&mut self) {
        self.ticks_left = 0;
        self.running = false;
    }

    fn ticks_before_fire(&self) -> u64 {
        if self.running {
            self.ticks_left.saturating_sub(1)
        } else {
            u64::MAX
        }
    }

    fn skip_idle_ticks(&mut self, ticks: u64) {
        if self.running {
            self.ticks_left -= ticks;
        }
    }

    pub fn tick(&mut self) -> bool {
        if !self.running {
            return false;
        }
        self.ticks_left = self.ticks_left.saturating_sub(1);
        if self.ticks_left == 0 {
            self.running = false;
            true
        } else {
            false
        }
    }
}

// ==================== Parsed Attacks & Consumables ====================

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedAttackHit {
    pub count: u32,
    pub interval_ms: f64,
    pub damage: Vec<ParsedDamageEntry>,
}

#[derive(Debug, Clone)]
pub struct ParsedAttack {
    pub id: String,
    pub damage_type: Option<String>,
    pub hits: Vec<ParsedAttackHit>,
    pub is_avoidable: bool,
    pub pre_hit_effects: Vec<AttackEffectSpec>,
    pub on_hit_effects: Vec<AttackEffectSpec>,
}

impl ParsedAttack {
    pub fn from_catalog(catalog: &GameCatalog, attack_id: &str) -> Self {
        if let Some(atk) = catalog.attacks.get(attack_id) {
            Self::from_def(catalog, atk)
        } else {
            Self::default_normal()
        }
    }

    pub fn from_def(catalog: &GameCatalog, atk: &Attack) -> Self {
        let mut hits = Vec::new();
        for h in &atk.hits {
            let count = h
                .get("Count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1)
                .max(1) as u32;
            let interval_ms = h
                .get("Interval")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(1.0);
            let mut damage = Vec::new();
            if let Some(arr) = h.get("Damage").and_then(serde_json::Value::as_array) {
                for d in arr {
                    if let Some(parsed) = ParsedDamageEntry::from_json(d) {
                        damage.push(parsed);
                    }
                }
            }
            hits.push(ParsedAttackHit {
                count,
                interval_ms,
                damage,
            });
        }
        if hits.is_empty() {
            hits.push(ParsedAttackHit {
                count: 1,
                interval_ms: 1.0,
                damage: vec![ParsedDamageEntry {
                    subject: crate::combat::effects::FormulaSubject::Source,
                    formula: crate::combat::effects::ParsedDamageFormula::NormalDamage {
                        percent: 1.0,
                    },
                }],
            });
        }
        let pre_hit_effects = atk
            .pre_hit_effects
            .iter()
            .filter_map(|v| AttackEffectSpec::from_json(v, catalog))
            .collect();
        let on_hit_effects = atk
            .on_hit_effects
            .iter()
            .filter_map(|v| AttackEffectSpec::from_json(v, catalog))
            .collect();
        Self {
            id: atk.id.clone(),
            damage_type: atk.damage_type.clone(),
            hits,
            is_avoidable: atk.is_avoidable,
            pre_hit_effects,
            on_hit_effects,
        }
    }

    pub fn default_normal() -> Self {
        Self {
            id: DEFAULT_ATTACK_ID.to_string(),
            damage_type: None,
            hits: vec![ParsedAttackHit {
                count: 1,
                interval_ms: 1.0,
                damage: vec![ParsedDamageEntry {
                    subject: crate::combat::effects::FormulaSubject::Source,
                    formula: crate::combat::effects::ParsedDamageFormula::NormalDamage {
                        percent: 1.0,
                    },
                }],
            }],
            is_avoidable: true,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        }
    }
}

// Every ordinary swing survives a potential snapshot replacement in the middle of
// a turn. Share the canonical definition without incrementing its reference count
// across all workers. A catalog can override Normal, so compare *all* fields once
// during setup, never assume its ID alone implies the default mechanics.
static NORMAL_ATTACK: std::sync::LazyLock<Arc<ParsedAttack>> =
    std::sync::LazyLock::new(|| Arc::new(ParsedAttack::default_normal()));

fn shared_attack(catalog: &GameCatalog, id: &str) -> Arc<ParsedAttack> {
    let parsed = ParsedAttack::from_catalog(catalog, id);
    if parsed.id == DEFAULT_ATTACK_ID
        && parsed.damage_type.is_none()
        && parsed.is_avoidable
        && parsed.pre_hit_effects.is_empty()
        && parsed.on_hit_effects.is_empty()
        && parsed.hits == NORMAL_ATTACK.hits
    {
        Arc::clone(&NORMAL_ATTACK)
    } else {
        Arc::new(parsed)
    }
}

#[derive(Clone, Debug)]
enum TurnAttack {
    Normal,
    Custom(Arc<ParsedAttack>),
}

impl TurnAttack {
    fn new(attack: &Arc<ParsedAttack>) -> Self {
        if Arc::ptr_eq(attack, &NORMAL_ATTACK) {
            Self::Normal
        } else {
            Self::Custom(Arc::clone(attack))
        }
    }
}

impl std::ops::Deref for TurnAttack {
    type Target = ParsedAttack;
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Normal => &NORMAL_ATTACK,
            Self::Custom(attack) => attack,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NormalizedAttackEntry {
    pub attack: Arc<ParsedAttack>,
    pub chance: f64,
}

fn normalize_attacks(catalog: &GameCatalog, raw: &[AttackChance]) -> Vec<NormalizedAttackEntry> {
    let mut grouped: BTreeMap<String, f64> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut total = 0.0;
    for ac in raw {
        if ac.chance <= 0.0 {
            continue;
        }
        total += ac.chance;
        if !grouped.contains_key(&ac.attack_id) {
            order.push(ac.attack_id.clone());
        }
        *grouped.entry(ac.attack_id.clone()).or_insert(0.0) += ac.chance;
    }

    let mut out = Vec::new();
    if total < 1.0 {
        out.push(NormalizedAttackEntry {
            attack: shared_attack(catalog, DEFAULT_ATTACK_ID),
            chance: (1.0 - total).max(0.0),
        });
        for id in order {
            let ch = grouped[&id];
            out.push(NormalizedAttackEntry {
                attack: shared_attack(catalog, &id),
                chance: ch,
            });
        }
    } else {
        for id in order {
            let ch = grouped[&id] / total;
            out.push(NormalizedAttackEntry {
                attack: shared_attack(catalog, &id),
                chance: ch,
            });
        }
    }
    if out.is_empty() {
        out.push(NormalizedAttackEntry {
            attack: shared_attack(catalog, DEFAULT_ATTACK_ID),
            chance: 1.0,
        });
    }
    out
}

fn roll_next_attack(attacks: &[NormalizedAttackEntry], rng: &mut Xoshiro256PlusPlus) -> TurnAttack {
    let roll = next_double(rng);
    let mut acc = 0.0;
    for entry in attacks {
        acc += entry.chance;
        if roll < acc {
            return TurnAttack::new(&entry.attack);
        }
    }
    TurnAttack::new(&attacks[0].attack)
}

// ==================== Static Character Modifier Block & Snapshots ====================

#[derive(Debug, Clone, Default)]
pub struct StaticCharMods {
    pub flat_max_hit: f64,
    pub percent_max_hit: f64,
    pub max_hit_combat_triangle: f64,
    pub flat_min_hit: f64,
    pub min_hit_based_on_max_hit: f64,
    pub flat_darkness: f64,
    pub percent_darkness: f64,
    pub flat_light: f64,
    pub percent_accuracy_rating: f64,
    pub flat_evasion_rating: f64,
    pub percent_evasion_rating: f64,
    pub flat_attack_interval: f64,
    pub percent_attack_interval: f64,
    pub flat_max_hitpoints: f64,
    pub percent_max_hitpoints: f64,
    pub disable_lifesteal: f64,
    pub percent_damage_taken: f64,
    pub percent_damage_dealt: f64,
    pub attack_damage_negation_chance: f64,
    pub double_ward_damage_chance: f64,
    pub flat_crit_chance: f64,
    pub flat_crit_multiplier: f64,
    pub percent_attack_reflect: f64,
    pub flat_power_ratings: BTreeMap<String, f64>,
    pub percent_power_ratings: BTreeMap<String, f64>,
    pub flat_protection_ratings: BTreeMap<String, f64>,
    pub percent_protection_ratings: BTreeMap<String, f64>,
    pub flat_hit_chance: f64,
    pub flat_resistances: BTreeMap<String, f64>,
    pub percent_resistances: BTreeMap<String, f64>,
    pub resistance_combat_triangles: BTreeMap<String, f64>,
    pub percent_damage_taken_from: f64,
    pub percent_damage_taken_from_attacks: f64,
    pub immunity_from: f64,
    pub effect_avoidance_base: f64,
    pub effect_avoidance_by_id: BTreeMap<String, f64>,
    pub effect_damage_taken_base: f64,
    pub effect_damage_taken_by_id: BTreeMap<String, f64>,
    pub effect_lifesteal_base: f64,
    pub effect_lifesteal_by_id: BTreeMap<String, f64>,
    pub flat_combat_stats: BTreeMap<String, f64>,
    pub percent_combat_stats: BTreeMap<String, f64>,
    pub flat_combat_levels: BTreeMap<String, f64>,
}

impl StaticCharMods {
    pub fn static_effect_avoidance(&self, effect_id: &str) -> f64 {
        self.effect_avoidance_by_id
            .get(effect_id)
            .copied()
            .unwrap_or(self.effect_avoidance_base)
    }

    pub fn static_effect_damage_taken(&self, effect_id: &str) -> f64 {
        self.effect_damage_taken_by_id
            .get(effect_id)
            .copied()
            .unwrap_or(self.effect_damage_taken_base)
    }

    pub fn static_effect_lifesteal(&self, effect_id: &str) -> f64 {
        self.effect_lifesteal_by_id
            .get(effect_id)
            .copied()
            .unwrap_or(self.effect_lifesteal_base)
    }
}

#[derive(Debug, Clone)]
pub struct ActivePrayerRuntime {
    pub prayer_id: String,
    pub base_cost: i64,
    pub modified_cost: u64,
    pub preservation_chance: f64,
    pub consumes_on_enemy: bool,
    pub active: bool,
    pub buffered: bool,
}

#[derive(Debug, Clone)]
enum DynamicTriggerCond {
    PrayerActive(Option<String>),
    CharacterHasWard {
        is_player: bool,
        min_ward: Option<i64>,
        max_ward: Option<i64>,
    },
}

#[derive(Debug, Clone)]
enum CompiledTriggerConditions {
    AlwaysTrue,
    Dynamic(Vec<Vec<DynamicTriggerCond>>),
}

impl CompiledTriggerConditions {
    #[inline]
    fn matches(
        &self,
        snap: &FightStaticSnapshot,
        player_base_max_ward: i64,
        enemy_base_max_ward: i64,
    ) -> bool {
        let Self::Dynamic(groups) = self else {
            return true;
        };
        groups.iter().all(|group| {
            group.iter().any(|cond| match cond {
                DynamicTriggerCond::PrayerActive(None) => {
                    snap.player_prayers.iter().any(|p| p.active)
                }
                DynamicTriggerCond::PrayerActive(Some(pid)) => snap
                    .player_prayers
                    .iter()
                    .any(|p| p.active && p.prayer_id == *pid),
                DynamicTriggerCond::CharacterHasWard {
                    is_player,
                    min_ward,
                    max_ward,
                } => {
                    let ward = if *is_player {
                        player_base_max_ward
                    } else {
                        enemy_base_max_ward
                    };
                    if let Some(lo) = min_ward
                        && ward < *lo
                    {
                        return false;
                    }
                    if let Some(hi) = max_ward
                        && ward > *hi
                    {
                        return false;
                    }
                    if min_ward.is_none() && max_ward.is_none() {
                        ward > 0
                    } else {
                        true
                    }
                }
            })
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CompiledConsumableTrigger {
    kind: String,
    chance: f64,
    req_enemy: Option<String>,
    xp_matches_combat: bool,
    was_hit: Option<bool>,
    total_attack_count: Option<u32>,
    total_hit_count: Option<u32>,
    total_miss_count: Option<u32>,
    conditions: CompiledTriggerConditions,
}

#[derive(Debug, Clone)]
pub struct ConsumableTriggerItem {
    pub item_id: String,
    pub is_equipment: bool,
    pub depletion_mode: DepletionMode,
    /// Per-item `ToolbeltStats.PreservationChance` (evaluated with `item_id` + `SlotCategory`,
    /// e.g. `+8%` from `QimicanMajor2` for `MelvorBase:Potion`).
    pub toolbelt_preservation_chance: f64,
    pub consumes_on: Vec<TypedData>,
    pub(crate) compiled_triggers: Vec<CompiledConsumableTrigger>,
}

/// Resolved static combat snapshot for one stationary `(player_loadout, levels, enemy, enemy_stance, area)`
/// configuration. Rebuilt only on enemy/stance change, level-up, or consumable/prayer/imbuement depletion.
#[derive(Debug, Clone)]
pub struct FightStaticSnapshot {
    pub(crate) shared: Arc<FightSnapshotShared>,
    // Buffers and active flags are local to the encounter, even on a cache hit.
    pub player_prayers: Vec<ActivePrayerRuntime>,
}

impl std::ops::Deref for FightStaticSnapshot {
    type Target = FightSnapshotShared;

    fn deref(&self) -> &Self::Target {
        &self.shared
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ConfiguredFoodSupply {
    pub item_id: String,
    pub has_healing: bool,
    pub has_passive_bonuses: bool,
    pub affects_spawn_interval: bool,
    pub affects_slayer_kill_rewards: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfiguredAmmoSupply {
    pub item_id: String,
    pub consumes_on_attack: bool,
    pub has_passive_non_attack_bonuses: bool,
    pub affects_spawn_interval: bool,
    pub affects_slayer_kill_rewards: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfiguredImbuementSupply {
    pub initial_rune_costs: Vec<(String, u64)>,
    pub turn_rune_costs: Vec<(String, u64)>,
    pub affects_spawn_interval: bool,
    pub affects_slayer_kill_rewards: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfiguredPrayerSupply {
    pub prayer_id: String,
    pub modified_cost: u64,
    pub affects_spawn_interval: bool,
    pub affects_slayer_kill_rewards: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfiguredConsumableSupply {
    pub item_id: String,
    pub consumes_on: Vec<TypedData>,
    pub compiled_triggers: Vec<CompiledConsumableTrigger>,
    pub affects_spawn_interval: bool,
    pub affects_slayer_kill_rewards: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ConfiguredSupplyExpectations {
    pub food: Option<ConfiguredFoodSupply>,
    pub ammo: Option<ConfiguredAmmoSupply>,
    pub imbuement: Option<ConfiguredImbuementSupply>,
    pub prayers: Vec<ConfiguredPrayerSupply>,
    pub consumables: Vec<ConfiguredConsumableSupply>,
}

static NEXT_FIGHT_SNAP_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Immutable stat breakdowns, attacks and modifiers can be shared across kills.
/// The analytical bound is computed once for this exact configuration.
#[derive(Debug, Clone)]
pub struct FightSnapshotShared {
    pub(crate) snap_id: u64,
    pub(crate) has_stat_provenance: bool,
    analytical_lethal_warning: std::sync::OnceLock<bool>,
    /// Counterpart snapshot with ONLY `mask.food_active = true`, built when finite healing food
    /// with passive bonuses is currently inactive so food depletion can be distinguished from
    /// inherent one-hit danger.
    food_restored_snapshot: Option<Arc<FightSnapshotShared>>,
    pub(crate) mask: ActiveConsumableMask,
    pub(crate) configured_supplies: ConfiguredSupplyExpectations,
    pub enemy_id: String,
    pub area_id: Option<String>,
    pub area_category_id: Option<String>,
    pub is_dungeon: bool,
    pub fighting_slayer_task: bool,
    pub area_darkness: i64,
    pub area_effect_magnitude: i32,
    pub active_passives: Vec<String>,
    pub active_equip_slots: Vec<String>,
    pub no_death_penalty: bool,

    pub player_style: String,
    pub player_stance: String,
    pub player_element: String,
    pub player_damage_type: String,
    pub player_uses_spells: bool,
    pub player_required_ammo_type: Option<String>,
    pub player_ammo_item_id: Option<String>,
    pub player_ammo_depletion_mode: DepletionMode,
    pub player_spell_id: Option<String>,
    pub player_spell_rune_costs: Vec<ItemQty>,
    pub player_spell_rune_preservation: f64,
    pub player_imbuement_id: Option<String>,
    pub player_imbuement_rune_costs: Vec<ItemQty>,
    pub player_imbuement_rune_preservation: f64,
    pub player_ammo_preservation: f64,
    pub player_toolbelt_preservation: f64,
    pub player_base_levels: BTreeMap<String, u32>,
    pub player_base_stats: CombatStatsBlock,
    pub player_static_mods: StaticCharMods,
    pub player_attacks: Vec<NormalizedAttackEntry>,
    /// Per stance damage skill: `(skill_id, base_per_damage, flat_xp_gained, percent_xp_gained)`.
    pub player_damage_xp_rates: Vec<(String, f64, f64, f64)>,
    pub player_prayer_xp_flat: f64,
    pub player_prayer_xp_pct: f64,
    pub player_slayer_xp_flat: f64,
    pub player_slayer_xp_pct: f64,
    pub player_loot_item_double: f64,
    pub player_loot_buriable_double: f64,
    pub player_loot_currency_double: f64,
    pub player_consumable_triggers: Vec<ConsumableTriggerItem>,
    pub(crate) has_compiled_player_triggers: bool,
    pub(crate) has_compiled_configured_triggers: bool,
    base_player_attack: BaseAttack,
    base_enemy_attack: BaseAttack,
    pub base_player_live: Arc<LiveCombatantStats>,
    pub base_enemy_live: Arc<LiveCombatantStats>,

    pub enemy_style: String,
    pub enemy_stance: String,
    pub enemy_element: String,
    pub enemy_damage_type: String,
    pub enemy_base_levels: BTreeMap<String, u32>,
    pub enemy_base_stats: CombatStatsBlock,
    pub enemy_static_mods: StaticCharMods,
    pub enemy_attacks: Vec<NormalizedAttackEntry>,

    pub relevant_damage_types: Vec<String>,
    pub spawn_interval_ms: f64,
    pub auto_eat_cfg: AutoEatConfig,
    pub combat_effect_triggers: Vec<CombatEffectModifierBinding>,
    pub combat_triangle_active: bool,
    pub elemental_bonus_active: bool,
    pub player_aggregated_stats: AggregatedStats,
}

/// Live derived stats for one combatant combining `StaticCharMods` + active `DynamicCharMods`.
#[derive(Debug, Clone)]
pub struct LiveCombatantStats {
    pub combat_level: u32,
    pub base_max_hitpoints: i64,
    pub max_hitpoints: i64,
    pub base_max_ward: i64,
    pub max_ward: i64,
    pub base_armour: i64,
    pub armour: i64,
    pub attack_interval_ms: f64,
    pub base_max_hit: i64,
    pub max_hit: i64,
    pub min_hit: i64,
    pub accuracy_rating: i64,
    pub evasion_against_opp: i64,
    pub power_ratings: BTreeMap<String, i64>,
    pub protection_ratings: BTreeMap<String, i64>,
    pub lifesteal: f64,
    pub disable_lifesteal: bool,
    pub crit_chance: f64,
    pub crit_multiplier: f64,
    pub percent_damage_dealt: f64,
    pub percent_damage_taken: f64,
    pub attack_damage_negation_chance: f64,
    pub double_ward_damage_chance: f64,
    pub percent_attack_reflect: f64,
    pub flat_hit_chance: f64,
    pub flat_resistances: BTreeMap<String, f64>,
    pub percent_resistances: BTreeMap<String, f64>,
    pub resistance_combat_triangles: BTreeMap<String, f64>,
    pub percent_damage_taken_from: f64,
    pub percent_damage_taken_from_attacks: f64,
    pub immunity_from: f64,
    pub darkness_penalty: i64,
}

/// Statistics for the snapshot's two ordinary attack directions. A special
/// attack may override the damage type and effects can replace either actor.
#[derive(Debug, Clone, Copy)]
struct BaseAttack {
    hit_chance: f64,
    defender_resistance: f64,
}

impl BaseAttack {
    fn new(
        attacker: &LiveCombatantStats,
        defender: &LiveCombatantStats,
        damage_type: &str,
    ) -> Self {
        Self {
            hit_chance: compute_hit_chance(
                attacker.accuracy_rating,
                defender.evasion_against_opp,
                attacker.flat_hit_chance,
            ),
            defender_resistance: defender.resistance_against(attacker, damage_type),
        }
    }
}

impl LiveCombatantStats {
    pub fn power_rating_for(&self, damage_type: &str) -> i64 {
        self.power_ratings.get(damage_type).copied().unwrap_or(1)
    }

    pub fn protection_rating_for(&self, damage_type: &str) -> i64 {
        self.protection_ratings
            .get(damage_type)
            .copied()
            .unwrap_or(0)
    }

    pub fn resistance_against(&self, attacker: &Self, damage_type: &str) -> f64 {
        let atk_power = attacker.power_rating_for(damage_type);
        let def_prot = self.protection_rating_for(damage_type);
        let flat_res = self
            .flat_resistances
            .get(damage_type)
            .copied()
            .unwrap_or(0.0);
        let pct_res = self
            .percent_resistances
            .get(damage_type)
            .copied()
            .unwrap_or(0.0);
        let tri_res = self
            .resistance_combat_triangles
            .get(damage_type)
            .copied()
            .unwrap_or(0.0);
        compute_resistance(atk_power, def_prot, flat_res, pct_res, tri_res)
    }
}

struct CombatModLevels([i64; 6]);

impl CombatModLevels {
    #[inline]
    fn get(&self, id: &str) -> i64 {
        self.get_or(id, 1)
    }

    #[inline]
    fn get_or(&self, id: &str, default: i64) -> i64 {
        match id {
            "MelvorBase:Attack" => self.0[0],
            "MelvorBase:Strength" => self.0[1],
            "MelvorBase:Defence" => self.0[2],
            "MelvorBase:Hitpoints" => self.0[3],
            "MelvorBase:Ranged" => self.0[4],
            "MelvorBase:Magic" => self.0[5],
            _ => default,
        }
    }
}

/// The same fallback must drive both a real hit and a supply exclusion
/// check when a saved stance does not belong to the equipped weapon.
pub(crate) fn resolved_player_stance<'a>(
    catalog: &'a GameCatalog,
    weapon_type_id: &str,
    loadout: &'a SkillLoadout,
) -> &'a str {
    let allowed_stances = catalog
        .weapon_types
        .get(weapon_type_id)
        .map(|wt| wt.stances.as_slice())
        .filter(|s| !s.is_empty());
    match (loadout.attack_stance.as_deref(), allowed_stances) {
        (Some(req), Some(allowed)) if allowed.iter().any(|a| a == req) => req,
        (Some(req), None) if catalog.attack_stances.contains_key(req) => req,
        (_, Some(allowed)) => allowed[0].as_str(),
        _ => "MelvorBase:Stab",
    }
}

fn effective_level_from_ratios(
    ratios: &[LevelRatio],
    mod_levels: &CombatModLevels,
    fallback: &[(&str, f64)],
) -> f64 {
    if !ratios.is_empty() {
        ratios
            .iter()
            .map(|r| (mod_levels.get(r.level_id.as_str()) as f64) * r.ratio)
            .sum()
    } else {
        fallback
            .iter()
            .map(|&(id, ratio)| (mod_levels.get(id) as f64) * ratio)
            .sum()
    }
}

fn modified_combat_stat(
    catalog: &GameCatalog,
    base_stats: &CombatStatsBlock,
    s_mods: &StaticCharMods,
    d_mods: &DynamicCharMods,
    stat_id: &str,
) -> f64 {
    let base = base_stats.stats.get(stat_id).copied().unwrap_or(0.0);
    let flat = s_mods
        .flat_combat_stats
        .get(stat_id)
        .copied()
        .unwrap_or(0.0)
        + d_mods
            .flat_combat_stats
            .get(stat_id)
            .copied()
            .unwrap_or(0.0);
    let pct = s_mods
        .percent_combat_stats
        .get(stat_id)
        .copied()
        .unwrap_or(0.0)
        + d_mods
            .percent_combat_stats
            .get(stat_id)
            .copied()
            .unwrap_or(0.0);
    let mut val = (base + flat) * (1.0 + pct);
    let (is_percent, allow_negative) = catalog.combat_stats.get(stat_id).map_or_else(
        || {
            (
                stat_id.contains("Lifesteal") || stat_id.contains("MagicDamageBonus"),
                false,
            )
        },
        |d| (d.is_percent, d.allow_negative),
    );
    if !is_percent {
        val = val.round_ties_even();
    }
    if !allow_negative {
        val = val.max(0.0);
    }
    val
}

#[allow(clippy::too_many_arguments)]
pub fn compute_live_stats(
    catalog: &GameCatalog,
    base_levels: &BTreeMap<String, u32>,
    base_stats: &CombatStatsBlock,
    s_mods: &StaticCharMods,
    d_mods: &DynamicCharMods,
    style_id: &str,
    stance_id: &str,
    opp_stance_id: &str,
    damage_types: &[String],
    area_darkness: i64,
    is_enemy: bool,
) -> LiveCombatantStats {
    let mut mod_levels_arr = [1i64; 6];
    for (slot, lvl_id) in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Ranged",
        "MelvorBase:Magic",
    ]
    .into_iter()
    .enumerate()
    {
        let base_l = i64::from(base_levels.get(lvl_id).copied().unwrap_or(1));
        let flat_l = s_mods
            .flat_combat_levels
            .get(lvl_id)
            .copied()
            .unwrap_or(0.0)
            + d_mods
                .flat_combat_levels
                .get(lvl_id)
                .copied()
                .unwrap_or(0.0);
        mod_levels_arr[slot] = compute_modified_combat_level(base_l, flat_l);
    }
    let mod_levels = CombatModLevels(mod_levels_arr);

    let style_def = catalog.combat_styles.get(style_id);
    let stance_def = catalog.attack_stances.get(stance_id);
    let opp_stance_def = catalog.attack_stances.get(opp_stance_id);
    let opp_style_id = opp_stance_def
        .map(|s| s.combat_style.as_str())
        .unwrap_or("MelvorBase:Melee");
    let opp_style_def = catalog.combat_styles.get(opp_style_id);

    // Darkness penalty only affects Player (`PlayerComponent.UpdateAreaDarkness`; Enemy has AreaDarkness = 0)
    let darkness_penalty = if is_enemy {
        0
    } else {
        compute_darkness_penalty(
            area_darkness,
            s_mods.flat_darkness,
            s_mods.percent_darkness,
            s_mods.flat_light,
        )
    };

    // Hitpoints
    let hp_level_id = style_def
        .map(|s| s.max_hitpoints_level.as_str())
        .unwrap_or("MelvorBase:Hitpoints");
    let hp_level = mod_levels.get_or(hp_level_id, 10);
    let base_max_hp = hp_level * 10;
    let max_hp = crate::stats::compute_max_hitpoints_from_values(
        u32::try_from(hp_level.max(0)).unwrap_or(u32::MAX),
        s_mods.flat_max_hitpoints + d_mods.flat_max_hitpoints,
        s_mods.percent_max_hitpoints + d_mods.percent_max_hitpoints,
    );

    // Ward & Armour
    let ward_stat_id = style_def
        .map(|s| s.max_ward_stat.as_str())
        .unwrap_or("MelvorBase:MaximumWard");
    let armour_stat_id = style_def
        .map(|s| s.armour_stat.as_str())
        .unwrap_or("MelvorBase:Armour");
    let lifesteal_stat_id = style_def
        .map(|s| s.lifesteal_stat.as_str())
        .unwrap_or("MelvorBase:Lifesteal");
    let atk_int_stat_id = style_def
        .map(|s| s.attack_interval_stat.as_str())
        .unwrap_or("MelvorBase:AttackInterval");

    let base_max_ward = (base_stats.stats.get(ward_stat_id).copied().unwrap_or(0.0) as i64).max(0);
    let max_ward =
        (modified_combat_stat(catalog, base_stats, s_mods, d_mods, ward_stat_id) as i64).max(0);

    let base_armour = (base_stats.stats.get(armour_stat_id).copied().unwrap_or(0.0) as i64).max(0);
    let armour =
        (modified_combat_stat(catalog, base_stats, s_mods, d_mods, armour_stat_id) as i64).max(0);

    let disable_ls = s_mods.disable_lifesteal + d_mods.disable_lifesteal;
    let lifesteal = if disable_ls > 0.0 {
        0.0
    } else {
        modified_combat_stat(catalog, base_stats, s_mods, d_mods, lifesteal_stat_id).max(0.0)
    };

    // Attack Interval (250 ms hard floor)
    let raw_atk_int =
        modified_combat_stat(catalog, base_stats, s_mods, d_mods, atk_int_stat_id) as i64;
    let base_atk_int = if raw_atk_int > 0 {
        raw_atk_int
    } else {
        DEFAULT_WEAPON_ATTACK_INTERVAL_MS as i64
    };
    let attack_interval_ms = compute_attack_interval_ms(
        base_atk_int,
        s_mods.flat_attack_interval + d_mods.flat_attack_interval,
        s_mods.percent_attack_interval + d_mods.percent_attack_interval,
    );

    // Accuracy Rating
    let acc_stat_id = stance_def
        .map(|s| s.accuracy_stat.as_str())
        .unwrap_or("MelvorBase:StabAttackBonus");
    let acc_fallback: &[(&str, f64)] = match style_id {
        "MelvorBase:Ranged" => &[("MelvorBase:Ranged", 1.0)],
        "MelvorBase:Magic" => &[("MelvorBase:Magic", 1.0)],
        _ => &[("MelvorBase:Attack", 1.0)],
    };
    let eff_acc_lvl = effective_level_from_ratios(
        style_def.map_or(&[], |s| s.accuracy_rating_levels.as_slice()),
        &mod_levels,
        acc_fallback,
    );
    let acc_stat_val = modified_combat_stat(catalog, base_stats, s_mods, d_mods, acc_stat_id);
    let accuracy_rating = compute_accuracy_rating(
        eff_acc_lvl,
        acc_stat_val,
        s_mods.percent_accuracy_rating + d_mods.percent_accuracy_rating,
        darkness_penalty,
    );

    // Evasion Rating against opponent's active stance
    let eva_stat_id = opp_stance_def
        .map(|s| s.evasion_stat.as_str())
        .unwrap_or("MelvorBase:StabDefenceBonus");
    let eva_fallback: &[(&str, f64)] = match opp_style_id {
        "MelvorBase:Magic" => &[("MelvorBase:Defence", 0.3), ("MelvorBase:Magic", 0.7)],
        _ => &[("MelvorBase:Defence", 1.0)],
    };
    let eff_eva_lvl = effective_level_from_ratios(
        opp_style_def.map_or(&[], |s| s.evasion_levels.as_slice()),
        &mod_levels,
        eva_fallback,
    );
    let eva_stat_val = modified_combat_stat(catalog, base_stats, s_mods, d_mods, eva_stat_id);
    let evasion_against_opp = compute_evasion_rating(
        eff_eva_lvl,
        eva_stat_val,
        s_mods.flat_evasion_rating + d_mods.flat_evasion_rating,
        s_mods.percent_evasion_rating + d_mods.percent_evasion_rating,
        darkness_penalty,
    );

    // Base Max Hit (StrengthBonus vs DamageBonus)
    let base_max_hit = compute_style_base_max_hit(
        catalog,
        style_id,
        style_def.and_then(|s| s.max_hit_formula.as_ref()),
        base_stats,
        s_mods,
        d_mods,
        &mod_levels,
    );
    let max_hit = compute_final_max_hit(
        base_max_hit,
        s_mods.flat_max_hit + d_mods.flat_max_hit,
        s_mods.percent_max_hit + d_mods.percent_max_hit,
        s_mods.max_hit_combat_triangle,
    );
    let min_hit = compute_min_hit(
        max_hit,
        s_mods.flat_min_hit + d_mods.flat_min_hit,
        s_mods.min_hit_based_on_max_hit + d_mods.min_hit_based_on_max_hit,
    );

    // Power, Protection & Resistance Ratings per DamageType (`docs/formula-spec.md` §7.4)
    let mut power_ratings = BTreeMap::new();
    let mut protection_ratings = BTreeMap::new();
    let mut flat_resistances = BTreeMap::new();
    let mut percent_resistances = BTreeMap::new();
    let mut resistance_combat_triangles = BTreeMap::new();
    for dt in damage_types {
        let base_power = base_stats.power_ratings.get(dt).copied().unwrap_or(0.0);
        let flat_pwr = s_mods.flat_power_ratings.get(dt).copied().unwrap_or(0.0)
            + d_mods.flat_power_ratings.get(dt).copied().unwrap_or(0.0);
        let pct_pwr = s_mods.percent_power_ratings.get(dt).copied().unwrap_or(0.0)
            + d_mods.percent_power_ratings.get(dt).copied().unwrap_or(0.0);
        let pwr = modify_power_rating(base_power, flat_pwr, pct_pwr);
        power_ratings.insert(dt.clone(), pwr);

        let base_prot = base_stats
            .protection_ratings
            .get(dt)
            .copied()
            .unwrap_or(0.0);
        let flat_prt = s_mods
            .flat_protection_ratings
            .get(dt)
            .copied()
            .unwrap_or(0.0)
            + d_mods
                .flat_protection_ratings
                .get(dt)
                .copied()
                .unwrap_or(0.0);
        let pct_prt = s_mods
            .percent_protection_ratings
            .get(dt)
            .copied()
            .unwrap_or(0.0)
            + d_mods
                .percent_protection_ratings
                .get(dt)
                .copied()
                .unwrap_or(0.0);
        let prot = modify_protection_rating(base_prot, flat_prt, pct_prt);
        protection_ratings.insert(dt.clone(), prot);

        flat_resistances.insert(
            dt.clone(),
            s_mods.flat_resistances.get(dt).copied().unwrap_or(0.0)
                + d_mods.flat_resistances.get(dt).copied().unwrap_or(0.0),
        );
        percent_resistances.insert(
            dt.clone(),
            s_mods.percent_resistances.get(dt).copied().unwrap_or(0.0)
                + d_mods.percent_resistances.get(dt).copied().unwrap_or(0.0),
        );
        resistance_combat_triangles.insert(
            dt.clone(),
            s_mods
                .resistance_combat_triangles
                .get(dt)
                .copied()
                .unwrap_or(0.0),
        );
    }

    let crit_chance = compute_crit_chance(s_mods.flat_crit_chance + d_mods.flat_crit_chance);
    let crit_multiplier =
        compute_crit_multiplier(s_mods.flat_crit_multiplier + d_mods.flat_crit_multiplier);
    let combat_level = compute_combat_level(catalog, base_levels, style_id);

    LiveCombatantStats {
        combat_level,
        base_max_hitpoints: base_max_hp,
        max_hitpoints: max_hp,
        base_max_ward,
        max_ward,
        base_armour,
        armour,
        attack_interval_ms,
        base_max_hit,
        max_hit,
        min_hit,
        accuracy_rating,
        evasion_against_opp,
        power_ratings,
        protection_ratings,
        lifesteal,
        disable_lifesteal: disable_ls > 0.0,
        crit_chance,
        crit_multiplier,
        percent_damage_dealt: s_mods.percent_damage_dealt + d_mods.percent_damage_dealt,
        percent_damage_taken: s_mods.percent_damage_taken + d_mods.percent_damage_taken,
        attack_damage_negation_chance: (s_mods.attack_damage_negation_chance
            + d_mods.attack_damage_negation_chance)
            .clamp(0.0, 1.0),
        double_ward_damage_chance: (s_mods.double_ward_damage_chance
            + d_mods.double_ward_damage_chance)
            .clamp(0.0, 1.0),
        percent_attack_reflect: (s_mods.percent_attack_reflect + d_mods.percent_attack_reflect)
            .max(0.0),
        flat_hit_chance: s_mods.flat_hit_chance + d_mods.flat_hit_chance,
        flat_resistances,
        percent_resistances,
        resistance_combat_triangles,
        percent_damage_taken_from: s_mods.percent_damage_taken_from
            + d_mods.percent_damage_taken_from,
        percent_damage_taken_from_attacks: s_mods.percent_damage_taken_from_attacks
            + d_mods.percent_damage_taken_from_attacks,
        immunity_from: s_mods.immunity_from + d_mods.immunity_from,
        darkness_penalty,
    }
}

fn compute_style_base_max_hit(
    catalog: &GameCatalog,
    style_id: &str,
    formula: Option<&TypedData>,
    base_stats: &CombatStatsBlock,
    s_mods: &StaticCharMods,
    d_mods: &DynamicCharMods,
    mod_levels: &CombatModLevels,
) -> i64 {
    if let Some(f) = formula {
        match f.kind.as_str() {
            "MelvorBase:StrengthBonus" => {
                let stat_id = f
                    .data
                    .get("StrengthBonusStat")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("MelvorBase:MeleeStrengthBonus");
                let mut eff = 0.0;
                if let Some(arr) = f.data.get("Levels").and_then(serde_json::Value::as_array) {
                    for item in arr {
                        if let (Some(lid), Some(ratio)) = (
                            item.get("Level").and_then(serde_json::Value::as_str),
                            item.get("Ratio").and_then(serde_json::Value::as_f64),
                        ) {
                            eff += (mod_levels.get(lid) as f64) * ratio;
                        }
                    }
                } else {
                    eff = mod_levels.get("MelvorBase:Strength") as f64;
                }
                let str_bonus = modified_combat_stat(catalog, base_stats, s_mods, d_mods, stat_id);
                return compute_strength_base_max_hit(eff, str_bonus);
            }
            "MelvorBase:DamageBonus" => {
                let mh_stat = f
                    .data
                    .get("MaxHitStat")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("MelvorBase:SpellMaxHit");
                let dmg_stat = f
                    .data
                    .get("DamageBonusStat")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("MelvorBase:MagicDamageBonus");
                let mut eff = 0.0;
                if let Some(arr) = f.data.get("Levels").and_then(serde_json::Value::as_array) {
                    for item in arr {
                        if let (Some(lid), Some(ratio)) = (
                            item.get("Level").and_then(serde_json::Value::as_str),
                            item.get("Ratio").and_then(serde_json::Value::as_f64),
                        ) {
                            eff += (mod_levels.get(lid) as f64) * ratio;
                        }
                    }
                } else {
                    eff = mod_levels.get("MelvorBase:Magic") as f64;
                }
                let spell_mh = modified_combat_stat(catalog, base_stats, s_mods, d_mods, mh_stat);
                let dmg_bonus = modified_combat_stat(catalog, base_stats, s_mods, d_mods, dmg_stat);
                return compute_magic_base_max_hit(spell_mh, dmg_bonus, eff);
            }
            _ => {}
        }
    }

    match style_id {
        "MelvorBase:Ranged" => {
            let eff = mod_levels.get("MelvorBase:Ranged") as f64;
            let sb = modified_combat_stat(
                catalog,
                base_stats,
                s_mods,
                d_mods,
                "MelvorBase:RangedStrengthBonus",
            );
            compute_strength_base_max_hit(eff, sb)
        }
        "MelvorBase:Magic" => {
            let eff = mod_levels.get("MelvorBase:Magic") as f64;
            let sm = modified_combat_stat(
                catalog,
                base_stats,
                s_mods,
                d_mods,
                "MelvorBase:SpellMaxHit",
            );
            let db = modified_combat_stat(
                catalog,
                base_stats,
                s_mods,
                d_mods,
                "MelvorBase:MagicDamageBonus",
            );
            compute_magic_base_max_hit(sm, db, eff)
        }
        _ => {
            let eff = mod_levels.get("MelvorBase:Strength") as f64;
            let sb = modified_combat_stat(
                catalog,
                base_stats,
                s_mods,
                d_mods,
                "MelvorBase:MeleeStrengthBonus",
            );
            compute_strength_base_max_hit(eff, sb)
        }
    }
}

// ==================== Snapshot Builder ====================

fn prayer_cost_and_preservation(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    mut ctx: ModifierContext,
    prayer: &mi2_data::Prayer,
) -> (u64, f64) {
    ctx.prayer_id = Some(prayer.id.clone());
    ctx.slot_type = Some(prayer.fits_in_slot.clone());
    ctx.currency_id = Some(prayer.cost.currency_id.clone());
    let [pct, flat, preservation] = component_values(
        catalog,
        profile,
        loadout,
        &ctx,
        "MelvorBase:Prayer",
        [
            "PercentPrayerCost",
            "FlatPrayerCost",
            "CostPreservationChance",
        ],
    );
    let cost = ((prayer.cost.quantity as f64 * (1.0 + pct) + flat) as i64).max(1) as u64;
    (cost, preservation)
}

/// Tracks which optional consumables/prayers/imbuements are currently active during a fight.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ActiveConsumableMask {
    pub food_active: bool,
    pub ammo_active: bool,
    pub potion_active: bool,
    pub imbuement_active: bool,
    pub active_prayer_slots: BTreeSet<String>,
    pub depleted_items: BTreeSet<String>,
}

impl ActiveConsumableMask {
    pub fn initial(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        cfg: &CombatSimConfig,
    ) -> Self {
        let mut item_stocks = BTreeMap::new();
        if let Some(f) = &loadout.food
            && let Some(ov) = f.quantity_override
        {
            item_stocks.insert(f.item_id.clone(), ov);
        }
        if let Some(a) = &loadout.ammo
            && let Some(ov) = a.quantity_override
        {
            item_stocks.insert(a.item_id.clone(), ov);
        }
        if let Some(p) = &loadout.potion
            && let Some(ov) = p.quantity_override
        {
            item_stocks.insert(p.item_id.clone(), ov);
        }
        for c in loadout.extra_consumables.values() {
            if let Some(ov) = c.quantity_override {
                item_stocks.insert(c.item_id.clone(), ov);
            }
        }
        let prayer_pts = profile
            .owned_pool
            .currency("MelvorBase:PrayerPoints")
            .max(0) as u64;
        Self::initial_from_stocks(catalog, profile, loadout, &item_stocks, prayer_pts, cfg)
    }

    pub fn initial_from_stocks(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        item_stocks: &BTreeMap<String, u64>,
        prayer_pts: u64,
        cfg: &CombatSimConfig,
    ) -> Self {
        let stock_of = |id: &str| -> u64 {
            item_stocks
                .get(id)
                .copied()
                .unwrap_or_else(|| profile.owned_pool.consumable_quantity(id))
        };
        let check_stock = |c: &ConsumableSlotConfig| -> bool {
            if !c.enabled {
                return false;
            }
            if c.depletion_mode == DepletionMode::Deplete {
                stock_of(&c.item_id) > 0
            } else {
                c.quantity_override != Some(0)
            }
        };

        let mut depleted_items = BTreeSet::new();
        let food_active = loadout.food.as_ref().is_some_and(check_stock);
        let resolved_ammo = resolved_loadout_ammo_id(catalog, loadout);
        let ammo_active = match &loadout.ammo {
            Some(ammo_cfg)
                if resolved_ammo.is_none()
                    || resolved_ammo.as_deref() == Some(ammo_cfg.item_id.as_str()) =>
            {
                check_stock(ammo_cfg)
            }
            _ => match resolved_ammo.as_deref() {
                Some(ammo_id) if resolved_loadout_ammo_depletes(catalog, loadout, ammo_id) => {
                    if stock_of(ammo_id) > 0 {
                        true
                    } else {
                        depleted_items.insert(ammo_id.to_string());
                        false
                    }
                }
                _ => true,
            },
        };
        let potion_active = loadout.potion.as_ref().is_some_and(check_stock);

        let mut selected = BTreeSet::new();
        let synced_profile = profile_with_combat_loadout(profile, loadout, None);
        let active_prayer_slots = loadout
            .prayers
            .iter()
            .filter(|(slot, id)| {
                crate::stats::prayer_is_eligible(
                    catalog,
                    synced_profile.as_ref(),
                    slot,
                    id,
                    cfg.ignore_unlock_requirements,
                ) && selected.insert(id.as_str())
            })
            .map(|(slot, _)| slot.clone())
            .collect();

        // Imbuement active if present, unlocked, and affordable
        let imbuement_active = loadout
            .magic_imbuement
            .as_ref()
            .and_then(|id| catalog.imbuements.get(id))
            .is_some_and(|imb| {
                let unlocked = cfg.ignore_unlock_requirements
                    || imb.unlock_requirements.is_empty()
                    || evaluate_requirements(
                        &imb.unlock_requirements,
                        synced_profile.as_ref(),
                        catalog,
                    )
                    .is_unlocked();
                unlocked
                    && (loadout.rune_depletion_mode != DepletionMode::Deplete
                        || imb
                            .rune_costs
                            .iter()
                            .all(|rc| stock_of(&rc.item_id) >= rc.quantity.max(1) as u64))
            });

        // Check toolbelt/extra consumables and consuming equipment (e.g. Lit Lanterns) with Deplete mode
        for c in loadout.extra_consumables.values() {
            if !check_stock(c) {
                depleted_items.insert(c.item_id.clone());
            }
        }
        let potion_item_id = loadout.potion.as_ref().map(|p| p.item_id.as_str());
        for (slot_id, item_id) in &loadout.toolbelt {
            if potion_item_id == Some(item_id.as_str()) {
                continue;
            }
            if let Some(item) = catalog.items.get(item_id)
                && let Some(tb) = &item.capabilities.toolbelt
                && !tb.consumes_on.is_empty()
            {
                let mode = loadout
                    .extra_consumables
                    .get(slot_id)
                    .filter(|c| c.enabled)
                    .or_else(|| {
                        loadout
                            .extra_consumables
                            .values()
                            .find(|c| c.enabled && c.item_id == *item_id)
                    })
                    .map(|c| c.depletion_mode)
                    .unwrap_or(DepletionMode::Deplete);
                if mode == DepletionMode::Deplete && stock_of(item_id) == 0 {
                    depleted_items.insert(item_id.clone());
                }
            }
        }
        for (slot_id, item_id) in &loadout.equipment {
            if DISABLED_SLOT_IDS.contains(&slot_id.as_str()) {
                continue;
            }
            if let Some(item) = catalog.items.get(item_id)
                && let Some(eq) = &item.capabilities.equipment
                && !eq.consumes_on.is_empty()
            {
                let mode = loadout
                    .extra_consumables
                    .get(slot_id)
                    .filter(|c| c.enabled)
                    .or_else(|| {
                        loadout
                            .extra_consumables
                            .values()
                            .find(|c| c.enabled && c.item_id == *item_id)
                    })
                    .map(|c| c.depletion_mode)
                    .unwrap_or(DepletionMode::Deplete);
                if mode == DepletionMode::Deplete && stock_of(item_id) == 0 {
                    depleted_items.insert(item_id.clone());
                }
            }
        }

        let mut mask = Self {
            food_active,
            ammo_active,
            potion_active,
            imbuement_active,
            active_prayer_slots,
            depleted_items,
        };
        if loadout.prayer_depletion_mode == DepletionMode::Deplete
            && !mask.active_prayer_slots.is_empty()
        {
            // Discounts can make the last turn affordable below the catalog base cost.
            let effective = mask.effective_loadout(loadout);
            let eff_profile = profile_with_combat_loadout(profile, &effective, None);
            let mut ctx = ModifierContext::for_combat();
            ctx.ignore_unlock_requirements = cfg.ignore_unlock_requirements;
            ctx.time_weather = Some(
                cfg.time_weather
                    .clone()
                    .unwrap_or_else(|| eff_profile.time_weather.clone()),
            );
            populate_profile_bonus_events(
                &mut ctx,
                eff_profile.as_ref(),
                Some("MelvorBase:Combat"),
            );
            mask.active_prayer_slots.retain(|slot| {
                let prayer = &catalog.prayers[&effective.prayers[slot]];
                prayer_pts
                    >= prayer_cost_and_preservation(
                        catalog,
                        eff_profile.as_ref(),
                        &effective,
                        ctx.clone(),
                        prayer,
                    )
                    .0
            });
        }
        mask
    }

    pub fn effective_loadout(&self, base: &SkillLoadout) -> SkillLoadout {
        let mut out = base.clone();
        if !self.food_active {
            out.food = None;
        } else if let Some(food) = &mut out.food
            && food.depletion_mode == DepletionMode::Deplete
        {
            // Live stock in `session.profile.owned_pool` tracks deposits and
            // debits; keeping an initial `Some(0)` override would suppress
            // passive food bonuses after a kill replenishes the stack.
            food.quantity_override = None;
        }
        if !self.ammo_active {
            if let Some(ammo_cfg) = &out.ammo {
                let ammo_id = ammo_cfg.item_id.clone();
                out.equipment.retain(|_, v| v != &ammo_id);
                out.ammo = None;
            }
            out.equipment.remove("MelvorBase:Ammo");
        }
        if !self.potion_active {
            if let Some(pot) = &out.potion {
                let pot_id = pot.item_id.clone();
                out.toolbelt.retain(|_, v| v != &pot_id);
            }
            out.potion = None;
        }
        if !self.imbuement_active {
            out.magic_imbuement = None;
        }
        out.prayers
            .retain(|slot, _| self.active_prayer_slots.contains(slot));
        if !self.depleted_items.is_empty() {
            out.equipment
                .retain(|_, v| !self.depleted_items.contains(v));
            out.toolbelt.retain(|_, v| !self.depleted_items.contains(v));
            out.extra_consumables
                .retain(|_, c| !self.depleted_items.contains(&c.item_id));
        }
        out
    }
}

pub(crate) fn resolved_loadout_ammo_id(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
) -> Option<String> {
    if let Some(weapon_cap) = loadout
        .equipment
        .get("MelvorBase:Weapon")
        .and_then(|id| catalog.items.get(id))
        .and_then(|item| item.capabilities.weapon.as_ref())
    {
        let req_ammo = weapon_cap.required_ammo_type.as_deref()?;
        let matches = |id: &str| {
            catalog
                .items
                .get(id)
                .and_then(|it| it.capabilities.equipment.as_ref())
                .and_then(|eq| eq.ammo_type.as_deref())
                == Some(req_ammo)
        };
        for slot in ["MelvorBase:Weapon", "MelvorBase:Ammo"] {
            if let Some(id) = loadout.equipment.get(slot)
                && matches(id)
            {
                return Some(id.clone());
            }
        }
        if let Some(id) = loadout.equipment.values().find(|id| matches(id)) {
            return Some(id.clone());
        }
        if !loadout.equipment.contains_key("MelvorBase:Ammo")
            && let Some(ammo_cfg) = loadout.ammo.as_ref().filter(|a| a.enabled)
            && matches(&ammo_cfg.item_id)
        {
            return Some(ammo_cfg.item_id.clone());
        }
        return None;
    }
    if let Some(ammo_cfg) = loadout.ammo.as_ref().filter(|a| a.enabled) {
        return Some(ammo_cfg.item_id.clone());
    }
    loadout.equipment.get("MelvorBase:Ammo").and_then(|eid| {
        if catalog
            .items
            .get(eid)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_none_or(|eq| eq.ammo_type.is_some() || !eq.consumes_on.is_empty())
        {
            Some(eid.clone())
        } else {
            None
        }
    })
}

pub(crate) fn resolved_loadout_ammo_depletes(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    item_id: &str,
) -> bool {
    if let Some(ammo_cfg) = &loadout.ammo
        && ammo_cfg.enabled
        && ammo_cfg.item_id == item_id
    {
        return ammo_cfg.depletion_mode == DepletionMode::Deplete;
    }
    if let Some(extra_cfg) = loadout
        .extra_consumables
        .values()
        .find(|c| c.enabled && c.item_id == item_id)
    {
        return extra_cfg.depletion_mode == DepletionMode::Deplete;
    }
    resolved_loadout_ammo_id(catalog, loadout).as_deref() == Some(item_id)
}

pub(crate) fn profile_with_combat_loadout<'a>(
    profile: &'a PlayerProfile,
    loadout: &SkillLoadout,
    resolved_stance: Option<&str>,
) -> Cow<'a, PlayerProfile> {
    let needs_stance =
        resolved_stance.is_some_and(|st| loadout.attack_stance.as_deref() != Some(st));
    if !needs_stance && profile.skill_loadouts.get("MelvorBase:Combat") == Some(loadout) {
        return Cow::Borrowed(profile);
    }
    let mut synced = profile.clone();
    let mut combat_loadout = loadout.clone();
    if let Some(st) = resolved_stance {
        combat_loadout.attack_stance = Some(st.to_string());
    }
    synced
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), combat_loadout);
    Cow::Owned(synced)
}

fn resolve_spell_id(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    player_stance: &str,
    weapon_elements: &[String],
    player_uses_spells: bool,
    ignore_unlock_requirements: bool,
) -> Option<String> {
    if !player_uses_spells {
        return None;
    }
    let synced_profile = (!ignore_unlock_requirements)
        .then_some(profile)
        .flatten()
        .map(|p| profile_with_combat_loadout(p, loadout, Some(player_stance)));
    let req_unlocked = |sp: &mi2_data::MagicSpell| {
        if ignore_unlock_requirements {
            return true;
        }
        let Some(p) = synced_profile.as_deref() else {
            return true;
        };
        let reqs = catalog.effective_magic_spell_requirements(sp);
        reqs.is_empty() || evaluate_requirements(&reqs, p, catalog).is_unlocked()
    };
    loadout
        .magic_spell
        .as_ref()
        .and_then(|sid| catalog.magic_spells.get(sid))
        .filter(|sp| {
            let el_ok =
                weapon_elements.is_empty() || weapon_elements.iter().any(|el| el == &sp.element);
            el_ok && req_unlocked(sp)
        })
        .map(|sp| sp.id.clone())
        .or_else(|| {
            let first_el = weapon_elements
                .first()
                .map(String::as_str)
                .unwrap_or(DEFAULT_ELEMENT);
            catalog
                .magic_spells
                .values()
                .find(|sp| sp.element == first_el && req_unlocked(sp))
                .map(|sp| sp.id.clone())
        })
}

pub(crate) fn resolved_loadout_spell_id(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    ignore_unlock_requirements: bool,
) -> Option<String> {
    let weapon_item_id = loadout
        .equipment
        .get("MelvorBase:Weapon")
        .filter(|id| {
            catalog
                .items
                .get(*id)
                .is_some_and(|i| i.capabilities.weapon.is_some())
        })
        .or_else(|| {
            loadout.equipment.values().find(|id| {
                catalog
                    .items
                    .get(*id)
                    .is_some_and(|i| i.capabilities.weapon.is_some())
            })
        });
    let (weapon_type_id, weapon_elements) = if let Some(wcap) = weapon_item_id
        .and_then(|wid| catalog.items.get(wid))
        .and_then(|i| i.capabilities.weapon.as_ref())
    {
        (wcap.weapon_type.as_str(), wcap.elements.as_slice())
    } else {
        ("MelvorBase:Melee", &[DEFAULT_ELEMENT.to_string()][..])
    };
    let player_stance = resolved_player_stance(catalog, weapon_type_id, loadout);
    let player_style = catalog
        .attack_stances
        .get(player_stance)
        .map(|s| s.combat_style.as_str())
        .unwrap_or("MelvorBase:Melee");
    let player_uses_spells = catalog
        .combat_styles
        .get(player_style)
        .map(|s| s.uses_spells)
        .unwrap_or(player_style == "MelvorBase:Magic");
    resolve_spell_id(
        catalog,
        profile,
        loadout,
        player_stance,
        weapon_elements,
        player_uses_spells,
        ignore_unlock_requirements || profile.is_none(),
    )
}

pub fn find_enemy_area<'a>(catalog: &'a GameCatalog, enemy_id: &str) -> Option<&'a str> {
    catalog
        .combat_areas
        .values()
        .find(|area| area.enemies.iter().any(|e| e == enemy_id))
        .map(|area| area.id.as_str())
}

#[allow(clippy::too_many_arguments)]
pub fn build_fight_snapshot(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    base_loadout: &SkillLoadout,
    mask: &ActiveConsumableMask,
    enemy: &Enemy,
    enemy_stance_id: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    cfg: &CombatSimConfig,
) -> FightStaticSnapshot {
    let mut loadout = mask.effective_loadout(base_loadout);
    let tw = cfg
        .time_weather
        .clone()
        .unwrap_or_else(|| profile.time_weather.clone());

    // 1. Collect active unique equipped items (respecting Tier-1 disabled slots & 2H multi-slot)
    let pre_synced_profile = profile_with_combat_loadout(profile, &loadout, None);
    let mut active_equip_items: Vec<String> = Vec::new();
    let mut active_equip_slots: Vec<String> = Vec::new();
    let mut seen_equip: BTreeSet<String> = BTreeSet::new();
    let mut weapon_item_id: Option<String> = None;

    let mut rejected_equip_slots: Vec<String> = Vec::new();
    let had_ammo_slot = loadout.equipment.contains_key("MelvorBase:Ammo");

    for (slot_id, item_id) in &loadout.equipment {
        if DISABLED_SLOT_IDS.contains(&slot_id.as_str()) {
            rejected_equip_slots.push(slot_id.clone());
            continue;
        }
        if let Some(slot_def) = catalog.equipment_slots.get(slot_id)
            && !cfg.ignore_unlock_requirements
            && !slot_def.unlock_requirements.is_empty()
            && !evaluate_requirements(
                &slot_def.unlock_requirements,
                pre_synced_profile.as_ref(),
                catalog,
            )
            .is_unlocked()
        {
            rejected_equip_slots.push(slot_id.clone());
            continue;
        }
        if !cfg.ignore_unlock_requirements
            && let Some(eq_cap) = catalog
                .items
                .get(item_id)
                .and_then(|it| it.capabilities.equipment.as_ref())
            && !eq_cap.requirements.is_empty()
            && !evaluate_requirements(&eq_cap.requirements, pre_synced_profile.as_ref(), catalog)
                .is_unlocked()
        {
            rejected_equip_slots.push(slot_id.clone());
            continue;
        }
        if !active_equip_slots.contains(slot_id) {
            active_equip_slots.push(slot_id.clone());
        }
        if seen_equip.insert(item_id.clone()) {
            active_equip_items.push(item_id.clone());
            if let Some(item) = catalog.items.get(item_id)
                && item.capabilities.weapon.is_some()
                && (slot_id == "MelvorBase:Weapon" || weapon_item_id.is_none())
            {
                weapon_item_id = Some(item_id.clone());
            }
        }
    }
    for slot_id in &rejected_equip_slots {
        loadout.equipment.remove(slot_id);
    }

    // Fall back to `loadout.ammo` (when enabled) if `"MelvorBase:Ammo"` equipment slot is unset
    if let Some(ammo_cfg) = loadout.ammo.as_ref().filter(|a| a.enabled) {
        let ammo_slot_unlocked =
            catalog
                .equipment_slots
                .get("MelvorBase:Ammo")
                .is_none_or(|slot_def| {
                    cfg.ignore_unlock_requirements
                        || slot_def.unlock_requirements.is_empty()
                        || evaluate_requirements(
                            &slot_def.unlock_requirements,
                            pre_synced_profile.as_ref(),
                            catalog,
                        )
                        .is_unlocked()
                });
        let ammo_item_unlocked = catalog
            .items
            .get(&ammo_cfg.item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_none_or(|eq_cap| {
                cfg.ignore_unlock_requirements
                    || eq_cap.requirements.is_empty()
                    || evaluate_requirements(
                        &eq_cap.requirements,
                        pre_synced_profile.as_ref(),
                        catalog,
                    )
                    .is_unlocked()
            });
        if ammo_slot_unlocked && ammo_item_unlocked {
            if !had_ammo_slot && seen_equip.insert(ammo_cfg.item_id.clone()) {
                active_equip_items.push(ammo_cfg.item_id.clone());
                if !active_equip_slots.iter().any(|s| s == "MelvorBase:Ammo") {
                    active_equip_slots.push("MelvorBase:Ammo".to_string());
                }
            }
        } else {
            loadout.ammo = None;
        }
    }

    // Remove secondary slots occupied only by a 2H weapon so `EquipmentSlotEquipped(Offhand)`
    // matches `stats.rs` (`occupied_only_equipment_slots`).
    let mut occupied_only_slots: BTreeSet<String> = BTreeSet::new();
    for (slot_id, item_id) in &loadout.equipment {
        if let Some(item) = catalog.items.get(item_id)
            && let Some(eq) = &item.capabilities.equipment
            && !eq.occupies_slots.is_empty()
        {
            for occ in &eq.occupies_slots {
                if occ != slot_id {
                    occupied_only_slots.insert(occ.clone());
                }
            }
        }
    }
    active_equip_slots.retain(|s| !occupied_only_slots.contains(s));

    // 2. Resolve weapon capability (fallback to DefaultWeapon: 4000ms Melee Neutral Normal)
    let (weapon_type_id, player_damage_type, weapon_elements, player_required_ammo_type) =
        if let Some(wid) = weapon_item_id.as_deref()
            && let Some(wcap) = catalog
                .items
                .get(wid)
                .and_then(|i| i.capabilities.weapon.as_ref())
        {
            (
                wcap.weapon_type.clone(),
                wcap.damage_type.clone(),
                wcap.elements.clone(),
                wcap.required_ammo_type.clone(),
            )
        } else {
            (
                "MelvorBase:Melee".to_string(),
                DEFAULT_DAMAGE_TYPE.to_string(),
                vec![DEFAULT_ELEMENT.to_string()],
                None,
            )
        };

    // 3. Resolve Player AttackStance & CombatStyle using promoted `GameCatalog.weapon_types`
    let player_stance = resolved_player_stance(catalog, &weapon_type_id, &loadout).to_owned();
    let player_style = catalog
        .attack_stances
        .get(&player_stance)
        .map(|s| s.combat_style.clone())
        .unwrap_or_else(|| "MelvorBase:Melee".to_string());
    let player_uses_spells = catalog
        .combat_styles
        .get(&player_style)
        .map(|s| s.uses_spells)
        .unwrap_or(player_style == "MelvorBase:Magic");

    // 4. Resolve active MagicSpell & Element (validating weapon_elements & effective unlock + spell book requirements)
    let raw_profile = profile;
    let synced_profile = profile_with_combat_loadout(profile, &loadout, Some(&player_stance));
    let profile = synced_profile.as_ref();
    let player_spell_id = resolve_spell_id(
        catalog,
        Some(profile),
        &loadout,
        &player_stance,
        &weapon_elements,
        player_uses_spells,
        cfg.ignore_unlock_requirements,
    );
    loadout.magic_spell = player_spell_id.clone();

    let player_element = if player_uses_spells {
        player_spell_id
            .as_deref()
            .and_then(|sid| catalog.magic_spells.get(sid))
            .map(|sp| sp.element.clone())
            .unwrap_or_else(|| DEFAULT_ELEMENT.to_string())
    } else {
        weapon_elements
            .first()
            .cloned()
            .unwrap_or_else(|| DEFAULT_ELEMENT.to_string())
    };

    // Resolve Imbuement (element must be available on weapon unless weapon has no elements,
    // and unlock_requirements must be met unless ignored). Clear rejected imbuements on `loadout`
    // BEFORE `aggregate_stats` so mismatched/locked imbuements never grant free stat bonuses!
    let player_imbuement_id = loadout
        .magic_imbuement
        .as_ref()
        .and_then(|id| catalog.imbuements.get(id))
        .filter(|imb| {
            let el_ok =
                weapon_elements.is_empty() || weapon_elements.iter().any(|el| el == &imb.element);
            let req_ok = cfg.ignore_unlock_requirements
                || imb.unlock_requirements.is_empty()
                || evaluate_requirements(&imb.unlock_requirements, profile, catalog).is_unlocked();
            el_ok && req_ok
        })
        .map(|imb| imb.id.clone());
    if player_imbuement_id.is_none() {
        loadout.magic_imbuement = None;
    }

    let mut selected = BTreeSet::new();
    loadout.prayers.retain(|slot, id| {
        crate::stats::prayer_is_eligible(catalog, profile, slot, id, cfg.ignore_unlock_requirements)
            && selected.insert(id.clone())
    });

    // Resolve Ammo item matching `required_ammo_type`
    let (player_ammo_item_id, player_ammo_depletion_mode) =
        if let Some(req_ammo) = player_required_ammo_type.as_deref() {
            let equipped_ammo = active_equip_items.iter().find(|id| {
                catalog
                    .items
                    .get(*id)
                    .and_then(|it| it.capabilities.equipment.as_ref())
                    .and_then(|eq| eq.ammo_type.as_deref())
                    == Some(req_ammo)
            });
            let mode = loadout
                .ammo
                .as_ref()
                .filter(|a| a.enabled && equipped_ammo == Some(&a.item_id))
                .or_else(|| {
                    loadout
                        .extra_consumables
                        .values()
                        .find(|c| c.enabled && equipped_ammo == Some(&c.item_id))
                })
                .map(|a| a.depletion_mode)
                .unwrap_or(DepletionMode::Deplete);
            (equipped_ammo.cloned(), mode)
        } else {
            (None, DepletionMode::Infinite)
        };

    // 5. Sum base CombatStatsBlock from all active equipment (+ DefaultWeapon if unarmed) + Spell
    let mut player_base_stats = CombatStatsBlock::default();
    let mut raw_player_attacks: Vec<AttackChance> = Vec::new();
    for item_id in &active_equip_items {
        if let Some(item) = catalog.items.get(item_id)
            && let Some(eq) = &item.capabilities.equipment
        {
            add_combat_stats_block(&mut player_base_stats, &eq.stats);
            raw_player_attacks.extend(eq.attacks.iter().cloned());
        }
    }
    if weapon_item_id.is_none() {
        *player_base_stats
            .stats
            .entry("MelvorBase:AttackInterval".to_string())
            .or_insert(0.0) += DEFAULT_WEAPON_ATTACK_INTERVAL_MS;
    }
    if let Some(sid) = player_spell_id.as_deref()
        && let Some(spell) = catalog.magic_spells.get(sid)
    {
        add_combat_stats_block(&mut player_base_stats, &spell.stats);
        if let Some(atk_ov) = &spell.attack_override {
            raw_player_attacks = vec![AttackChance {
                attack_id: atk_ov.clone(),
                chance: 1.0,
            }];
        }
    }
    let player_attacks = normalize_attacks(catalog, &raw_player_attacks);

    // 6. Enemy style, element, damage type, passives, area darkness
    let enemy_stance = enemy_stance_id.to_string();
    let enemy_style = catalog
        .attack_stances
        .get(&enemy_stance)
        .map(|s| s.combat_style.clone())
        .unwrap_or_else(|| "MelvorBase:Melee".to_string());
    let enemy_element = enemy
        .element
        .clone()
        .unwrap_or_else(|| DEFAULT_ELEMENT.to_string());
    let enemy_damage_type = enemy
        .damage_type
        .clone()
        .unwrap_or_else(|| DEFAULT_DAMAGE_TYPE.to_string());

    let (area_darkness, area_passives, area_eff_base_mag, area_category_id) =
        if let Some(aid) = area_id {
            if let Some(d) = catalog.dungeons.get(aid) {
                (
                    d.darkness,
                    d.passives.clone(),
                    d.effect.as_ref().map_or(0, |e| e.magnitude),
                    Some(d.category.clone()),
                )
            } else if let Some(a) = catalog.combat_areas.get(aid) {
                (
                    a.darkness,
                    a.passives.clone(),
                    a.effect.as_ref().map_or(0, |e| e.magnitude),
                    Some(a.category.clone()),
                )
            } else {
                (0, Vec::new(), 0, None)
            }
        } else {
            (0, Vec::new(), 0, None)
        };

    let mut active_passives: Vec<String> = enemy.passives.clone();
    for p in area_passives {
        if !active_passives.contains(&p) {
            active_passives.push(p);
        }
    }

    let enemy_attacks = normalize_attacks(catalog, &enemy.attacks);

    // Collect all relevant DamageTypes for this fight (default types, attack overrides, gear ratings)
    let mut dt_set: BTreeSet<String> = BTreeSet::new();
    dt_set.insert(DEFAULT_DAMAGE_TYPE.to_string());
    dt_set.insert(player_damage_type.clone());
    dt_set.insert(enemy_damage_type.clone());
    for a in &player_attacks {
        if let Some(dt) = &a.attack.damage_type {
            dt_set.insert(dt.clone());
        }
    }
    for a in &enemy_attacks {
        if let Some(dt) = &a.attack.damage_type {
            dt_set.insert(dt.clone());
        }
    }
    for dt in player_base_stats
        .power_ratings
        .keys()
        .chain(player_base_stats.protection_ratings.keys())
        .chain(enemy.stats.power_ratings.keys())
        .chain(enemy.stats.protection_ratings.keys())
    {
        dt_set.insert(dt.clone());
    }
    let relevant_damage_types: Vec<String> = dt_set.into_iter().collect();

    // 7. Query `aggregate_stats` for Player & Enemy
    let mut player_ctx = ModifierContext::for_combat();
    player_ctx.combat_style = Some(player_style.clone());
    player_ctx.attack_stance = Some(player_stance.clone());
    player_ctx.player_combat_style = Some(player_style.clone());
    player_ctx.player_attack_stance = Some(player_stance.clone());
    player_ctx.enemy_combat_style = Some(enemy_style.clone());
    player_ctx.enemy_attack_stance = Some(enemy_stance.clone());
    player_ctx.element = Some(player_element.clone());
    player_ctx.damage_type = Some(player_damage_type.clone());
    player_ctx.ammo_type = player_required_ammo_type.clone();
    player_ctx.spell_id = player_spell_id.clone();
    player_ctx.combat_area_id = area_id.map(String::from);
    player_ctx.enemy_id = Some(enemy.id.clone());
    player_ctx.enemy_style = Some(enemy_style.clone());
    player_ctx.enemy_element = Some(enemy_element.clone());
    let fighting_slayer_task = cfg.fighting_slayer_task;
    let slayer_master_id = fighting_slayer_task
        .then(|| cfg.slayer_master_id.clone())
        .flatten();
    player_ctx.fighting_slayer_task = fighting_slayer_task;
    player_ctx.slayer_master_id = slayer_master_id.clone();
    player_ctx.active_combat_passives = active_passives.clone();
    player_ctx.time_weather = Some(tw.clone());
    player_ctx.ignore_unlock_requirements = cfg.ignore_unlock_requirements;
    populate_profile_bonus_events(&mut player_ctx, profile, Some("MelvorBase:Combat"));

    let player_queries = CombatQueries::new_with_provenance(
        catalog,
        profile,
        &loadout,
        &player_ctx,
        cfg.collect_stat_provenance,
    );
    let player_agg = &player_queries.base;
    let no_death_penalty =
        player_agg.component_value("MelvorBase:CombatAction", "NoDeathPenalty") > 0.0;

    let area_effect_magnitude = if area_eff_base_mag > 0
        && player_agg.component_value("MelvorBase:CombatAreas", "DisableAreaEffect") <= 0.0
    {
        let flat_mag =
            player_agg.component_value("MelvorBase:CombatAreas", "FlatAreaEffectMagnitude");
        ((flat_mag * 100.0).trunc() as i32 + area_eff_base_mag).max(0)
    } else {
        0
    };

    let mut player_static_mods = snapshot_char_mods_from_queries(
        &player_queries,
        &enemy_style,
        &enemy_stance,
        &enemy_element,
    );

    // Enemy base context (populate Player style/stance for cross-component conditions like `StrengthRank4`)
    let mut enemy_ctx = ModifierContext::for_enemy();
    enemy_ctx.combat_style = Some(enemy_style.clone());
    enemy_ctx.attack_stance = Some(enemy_stance.clone());
    enemy_ctx.player_combat_style = Some(player_style.clone());
    enemy_ctx.player_attack_stance = Some(player_stance.clone());
    enemy_ctx.enemy_combat_style = Some(enemy_style.clone());
    enemy_ctx.enemy_attack_stance = Some(enemy_stance.clone());
    enemy_ctx.element = Some(enemy_element.clone());
    enemy_ctx.damage_type = Some(enemy_damage_type.clone());
    enemy_ctx.combat_area_id = area_id.map(String::from);
    enemy_ctx.enemy_id = Some(enemy.id.clone());
    enemy_ctx.enemy_style = Some(enemy_style.clone());
    enemy_ctx.enemy_element = Some(enemy_element.clone());
    enemy_ctx.fighting_slayer_task = fighting_slayer_task;
    enemy_ctx.slayer_master_id = slayer_master_id.clone();
    enemy_ctx.active_combat_passives = active_passives.clone();
    enemy_ctx.time_weather = Some(tw.clone());
    enemy_ctx.ignore_unlock_requirements = cfg.ignore_unlock_requirements;

    let enemy_queries = CombatQueries::new(catalog, profile, &loadout, &enemy_ctx);

    let mut enemy_static_mods = snapshot_char_mods_from_queries(
        &enemy_queries,
        &player_style,
        &player_stance,
        &player_element,
    );

    // Populate per-DamageType PowerRating, ProtectionRating, and Resistance modifiers
    // (`TargetCharacterStats.ResistanceStats[damageType]` & `CharacterStats.PowerRatings/ProtectionRatings`)
    for dt in &relevant_damage_types {
        for (queries, mods) in [
            (&player_queries, &mut player_static_mods),
            (&enemy_queries, &mut enemy_static_mods),
        ] {
            populate_damage_type_mods_values(mods, dt, queries.damage_type(dt));
        }
    }

    // Populate targeted `CombatStat` & `CombatLevel` modifiers for active combat stats/levels
    let player_relevant_stats =
        relevant_combat_stats(catalog, &player_style, &player_stance, &enemy_stance);
    for stat_id in &player_relevant_stats {
        let [flat, pct] = player_queries.stat(stat_id);
        if flat != 0.0 {
            player_static_mods
                .flat_combat_stats
                .insert(stat_id.clone(), flat);
        }
        if pct != 0.0 {
            player_static_mods
                .percent_combat_stats
                .insert(stat_id.clone(), pct);
        }
    }
    let enemy_relevant_stats =
        relevant_combat_stats(catalog, &enemy_style, &enemy_stance, &player_stance);
    for stat_id in &enemy_relevant_stats {
        let [flat, pct] = enemy_queries.stat(stat_id);
        if flat != 0.0 {
            enemy_static_mods
                .flat_combat_stats
                .insert(stat_id.clone(), flat);
        }
        if pct != 0.0 {
            enemy_static_mods
                .percent_combat_stats
                .insert(stat_id.clone(), pct);
        }
    }
    for lvl_id in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Ranged",
        "MelvorBase:Magic",
    ] {
        let fp = player_queries.level(lvl_id);
        if fp != 0.0 {
            player_static_mods
                .flat_combat_levels
                .insert(lvl_id.to_string(), fp);
        }
        let fe = enemy_queries.level(lvl_id);
        if fe != 0.0 {
            enemy_static_mods
                .flat_combat_levels
                .insert(lvl_id.to_string(), fe);
        }
    }

    // 8. Spell & Imbuement rune costs + preservation
    let (player_spell_rune_costs, player_spell_rune_preservation) = if let Some(sid) =
        player_spell_id.as_deref()
        && let Some(spell) = catalog.magic_spells.get(sid)
    {
        // The base context already contains this resolved spell and its element.
        let pres = player_agg.component_value("MelvorBase:MagicSpell", "RunePreservationChance");
        let costs = spell
            .rune_costs
            .iter()
            .map(|rc| {
                let mut rc_ctx = player_ctx.clone();
                rc_ctx.rune_id = Some(rc.item_id.clone());
                let [flat] = component_values(
                    catalog,
                    profile,
                    &loadout,
                    &rc_ctx,
                    "MelvorBase:MagicSpell",
                    ["FlatRuneCost"],
                );
                let qty = (rc.quantity + (flat as i64)).max(1);
                ItemQty {
                    item_id: rc.item_id.clone(),
                    quantity: qty,
                }
            })
            .collect();
        (costs, pres)
    } else {
        (Vec::new(), 0.0)
    };

    let (player_imbuement_rune_costs, player_imbuement_rune_preservation) = if let Some(iid) =
        player_imbuement_id.as_deref()
        && let Some(imb) = catalog.imbuements.get(iid)
    {
        let mut im_ctx = player_ctx.clone();
        im_ctx.spell_id = Some(iid.to_string());
        im_ctx.element = Some(imb.element.clone());
        let [pres] = component_values(
            catalog,
            profile,
            &loadout,
            &im_ctx,
            "MelvorBase:MagicSpell",
            ["RunePreservationChance"],
        );
        let costs = imb
            .rune_costs
            .iter()
            .map(|rc| {
                let mut rc_ctx = im_ctx.clone();
                rc_ctx.rune_id = Some(rc.item_id.clone());
                let [flat] = component_values(
                    catalog,
                    profile,
                    &loadout,
                    &rc_ctx,
                    "MelvorBase:MagicSpell",
                    ["FlatRuneCost"],
                );
                let qty = (rc.quantity + (flat as i64)).max(1);
                ItemQty {
                    item_id: rc.item_id.clone(),
                    quantity: qty,
                }
            })
            .collect();
        (costs, pres)
    } else {
        (Vec::new(), 0.0)
    };

    // 9. Active Prayers with modified cost & ConsumesOn character
    let mut player_prayers = Vec::new();
    let mut active_prayer_ids = Vec::new();
    for prayer_id in loadout.prayers.values() {
        let prayer = &catalog.prayers[prayer_id];
        let (mod_cost, pres) =
            prayer_cost_and_preservation(catalog, profile, &loadout, player_ctx.clone(), prayer);
        let consumes_on_enemy = prayer
            .consumes_on
            .as_ref()
            .and_then(|co| co.data.get("Character"))
            .and_then(|c| c.get("Component"))
            .and_then(serde_json::Value::as_str)
            == Some("Enemy");
        active_prayer_ids.push(prayer_id.clone());
        player_prayers.push(ActivePrayerRuntime {
            prayer_id: prayer_id.clone(),
            base_cost: prayer.cost.quantity,
            modified_cost: mod_cost,
            preservation_chance: pres,
            consumes_on_enemy,
            active: true,
            buffered: false,
        });
    }

    // 10. Per-skill Experience modifiers (Combat stance skills + Prayer + Slayer)
    let xp_modifiers = |skill_id: &str| {
        let mut ctx = player_ctx.clone();
        ctx.experience_skill_id = Some(skill_id.to_owned());
        component_values(
            catalog,
            profile,
            &loadout,
            &ctx,
            "MelvorBase:Experience",
            ["FlatXPGained", "PercentXPGained"],
        )
    };
    let mut player_damage_xp_rates = Vec::new();
    if let Some(stance_def) = catalog.attack_stances.get(&player_stance) {
        for gain in &stance_def.experience_gain {
            let [flat_xp, pct_xp] = xp_modifiers(&gain.skill_id);
            player_damage_xp_rates.push((
                gain.skill_id.clone(),
                gain.experience_per_damage,
                flat_xp,
                pct_xp,
            ));
        }
    }
    let [player_prayer_xp_flat, player_prayer_xp_pct] = xp_modifiers("MelvorBase:Prayer");
    let [player_slayer_xp_flat, player_slayer_xp_pct] = xp_modifiers("MelvorBase:Slayer");

    // 11. Active toolbelt & consumable trigger items
    let mut active_toolbelt_items = Vec::new();
    let mut player_consumable_triggers = Vec::new();
    let mut seen_tb: BTreeSet<String> = BTreeSet::new();
    let active_potion_id = loadout.potion.as_ref().map(|p| p.item_id.as_str());
    let query_tb_preservation = |item_id: &str| -> f64 {
        let mut tb_ctx = player_ctx.clone();
        tb_ctx.item_id = Some(item_id.to_string());
        component_values(
            catalog,
            profile,
            &loadout,
            &tb_ctx,
            "MelvorBase:Toolbelt",
            ["PreservationChance"],
        )[0]
    };
    let query_equip_preservation = |item_id: &str| -> f64 {
        let mut eq_ctx = player_ctx.clone();
        eq_ctx.item_id = Some(item_id.to_string());
        component_values(
            catalog,
            profile,
            &loadout,
            &eq_ctx,
            "MelvorBase:Equipment",
            ["PreservationChance"],
        )[0]
    };
    for (slot_id, item_id) in &loadout.toolbelt {
        if active_potion_id == Some(item_id.as_str()) {
            continue;
        }
        if !crate::stats::toolbelt_entry_is_eligible(
            catalog,
            profile,
            slot_id,
            item_id,
            Some("MelvorBase:Combat"),
            cfg.ignore_unlock_requirements,
            false,
        ) {
            continue;
        }
        if seen_tb.insert(item_id.clone()) {
            active_toolbelt_items.push(item_id.clone());
            if let Some(item) = catalog.items.get(item_id)
                && let Some(tb) = &item.capabilities.toolbelt
                && !tb.consumes_on.is_empty()
            {
                let mode = loadout
                    .extra_consumables
                    .get(slot_id)
                    .filter(|c| c.enabled)
                    .or_else(|| {
                        loadout
                            .extra_consumables
                            .values()
                            .find(|c| c.enabled && c.item_id == *item_id)
                    })
                    .map(|c| c.depletion_mode)
                    .unwrap_or(DepletionMode::Deplete);
                player_consumable_triggers.push(ConsumableTriggerItem {
                    item_id: item_id.clone(),
                    is_equipment: false,
                    depletion_mode: mode,
                    toolbelt_preservation_chance: query_tb_preservation(item_id),
                    consumes_on: tb.consumes_on.clone(),
                    compiled_triggers: Vec::new(),
                });
            }
        }
    }
    if let Some(pot) = &loadout.potion
        && crate::stats::toolbelt_potion_is_eligible(
            catalog,
            profile,
            &pot.item_id,
            Some("MelvorBase:Combat"),
            cfg.ignore_unlock_requirements,
        )
        && seen_tb.insert(pot.item_id.clone())
    {
        active_toolbelt_items.push(pot.item_id.clone());
        if let Some(item) = catalog.items.get(&pot.item_id)
            && let Some(tb) = &item.capabilities.toolbelt
            && !tb.consumes_on.is_empty()
        {
            player_consumable_triggers.push(ConsumableTriggerItem {
                item_id: pot.item_id.clone(),
                is_equipment: false,
                depletion_mode: pot.depletion_mode,
                toolbelt_preservation_chance: query_tb_preservation(&pot.item_id),
                consumes_on: tb.consumes_on.clone(),
                compiled_triggers: Vec::new(),
            });
        }
    }
    for (slot_id, extra_cfg) in &loadout.extra_consumables {
        if !extra_cfg.enabled || extra_cfg.quantity_override == Some(0) {
            continue;
        }
        if !crate::stats::toolbelt_entry_is_eligible(
            catalog,
            profile,
            slot_id,
            &extra_cfg.item_id,
            Some("MelvorBase:Combat"),
            cfg.ignore_unlock_requirements,
            true,
        ) {
            continue;
        }
        if seen_tb.insert(extra_cfg.item_id.clone())
            && let Some(item) = catalog.items.get(&extra_cfg.item_id)
            && let Some(tb) = &item.capabilities.toolbelt
        {
            active_toolbelt_items.push(extra_cfg.item_id.clone());
            if !tb.consumes_on.is_empty() {
                player_consumable_triggers.push(ConsumableTriggerItem {
                    item_id: extra_cfg.item_id.clone(),
                    is_equipment: false,
                    depletion_mode: extra_cfg.depletion_mode,
                    toolbelt_preservation_chance: query_tb_preservation(&extra_cfg.item_id),
                    consumes_on: tb.consumes_on.clone(),
                    compiled_triggers: Vec::new(),
                });
            }
        }
    }
    for item_id in &active_equip_items {
        if let Some(item) = catalog.items.get(item_id)
            && let Some(eq) = &item.capabilities.equipment
            && !eq.consumes_on.is_empty()
        {
            let mode = loadout
                .extra_consumables
                .values()
                .find(|c| c.enabled && c.item_id == *item_id)
                .map(|c| c.depletion_mode)
                .unwrap_or(DepletionMode::Deplete);
            player_consumable_triggers.push(ConsumableTriggerItem {
                item_id: item_id.clone(),
                is_equipment: true,
                depletion_mode: mode,
                toolbelt_preservation_chance: query_equip_preservation(item_id),
                consumes_on: eq.consumes_on.clone(),
                compiled_triggers: Vec::new(),
            });
        }
    }

    // 12. Player base levels map
    let mut player_base_levels = BTreeMap::new();
    for lvl_id in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Ranged",
        "MelvorBase:Magic",
    ] {
        player_base_levels.insert(lvl_id.to_string(), profile.skill_level(lvl_id));
    }

    // 13. AutoEatConfig built from Player's computed MaxHitpoints
    let zero_dyn = DynamicCharMods::default();
    let initial_player_live = compute_live_stats(
        catalog,
        &player_base_levels,
        &player_base_stats,
        &player_static_mods,
        &zero_dyn,
        &player_style,
        &player_stance,
        &enemy_stance,
        &relevant_damage_types,
        area_darkness,
        false,
    );
    let auto_eat_cfg = player_agg.build_auto_eat_config(
        catalog,
        &loadout,
        initial_player_live.max_hitpoints as f64,
    );

    // 14. Spawn Interval (base 3000 ms, floor 250 ms)
    let spawn_interval_ms = compute_spawn_interval_ms(
        player_agg.component_value("MelvorBase:CombatAction", "FlatSpawnInterval"),
        player_agg.component_value("MelvorBase:CombatAction", "PercentSpawnInterval"),
    );

    // 15. Collect all active CombatEffectModifier triggers (all 7 live sources, Condition/Scaling,
    //     AreaEffectMagnitude, and CombatEffectModifierTable.TotalChance summation)
    let ce_cond_ctx = CombatEffectConditionContext {
        profile: Some(profile),
        player_style: &player_style,
        player_stance: &player_stance,
        enemy_style: &enemy_style,
        enemy_stance: &enemy_stance,
        player_spell_id: player_spell_id.as_deref(),
        combat_area_id: area_id,
        combat_area_category_id: area_category_id.as_deref(),
        fighting_slayer_task,
        active_equipment_slots: &active_equip_slots,
        active_prayers: &active_prayer_ids,
        area_effect_magnitude,
    };
    let combat_effect_triggers = collect_combat_effect_modifiers(
        catalog,
        &loadout,
        &active_equip_items,
        &active_toolbelt_items,
        loadout.food.as_ref().map(|f| f.item_id.as_str()),
        &active_prayer_ids,
        player_imbuement_id.as_deref(),
        &player_stance,
        &active_passives,
        area_id,
        &ce_cond_ctx,
    );
    let fight_effect_ids = collect_fight_effect_ids(
        catalog,
        &player_attacks,
        &enemy_attacks,
        &combat_effect_triggers,
    );
    for eff_id in &fight_effect_ids {
        for (ctx, mods) in [
            (&player_ctx, &mut player_static_mods),
            (&enemy_ctx, &mut enemy_static_mods),
        ] {
            let mut effect_ctx = ctx.clone();
            effect_ctx.effect = Some(eff_id.clone());
            let [avoidance, taken, lifesteal] = component_values(
                catalog,
                profile,
                &loadout,
                &effect_ctx,
                "MelvorBase:CombatEffect",
                ["AvoidanceChance", "PercentDamageTaken", "EffectLifesteal"],
            );
            mods.effect_avoidance_by_id
                .insert(eff_id.clone(), avoidance);
            mods.effect_damage_taken_by_id.insert(eff_id.clone(), taken);
            mods.effect_lifesteal_by_id
                .insert(eff_id.clone(), lifesteal);
        }
    }

    let combat_triangle_active = catalog
        .combat_triangle_bonuses
        .values()
        .any(|t| t.player_style == player_style && t.enemy_style == enemy_style);
    let elemental_bonus_active = catalog
        .elemental_bonuses
        .values()
        .any(|e| e.player_element == player_element && e.enemy_element == enemy_element);

    let base_synced_profile =
        profile_with_combat_loadout(raw_profile, base_loadout, Some(&player_stance));
    let mut configured_supplies = build_configured_supplies(
        catalog,
        base_synced_profile.as_ref(),
        base_loadout,
        &loadout,
        &player_ctx,
        player_imbuement_id.as_deref(),
        &player_imbuement_rune_costs,
        &player_prayers,
        cfg,
    );
    let compile_ctx = TriggerCompileCtx {
        area_id,
        area_category_id: area_category_id.as_deref(),
        fighting_slayer_task,
        player_style: &player_style,
        player_stance: &player_stance,
        enemy_style: &enemy_style,
        enemy_stance: &enemy_stance,
        player_spell_id: player_spell_id.as_deref(),
        active_equip_slots: &active_equip_slots,
    };
    for item in &mut player_consumable_triggers {
        item.compiled_triggers = compile_consumable_triggers(&item.consumes_on, &compile_ctx);
    }
    for item in &mut configured_supplies.consumables {
        item.compiled_triggers = compile_consumable_triggers(&item.consumes_on, &compile_ctx);
    }
    let has_compiled_player_triggers = player_consumable_triggers
        .iter()
        .any(|t| !t.compiled_triggers.is_empty());
    let has_compiled_configured_triggers = configured_supplies
        .consumables
        .iter()
        .any(|t| !t.compiled_triggers.is_empty());
    let base_player_live = Arc::new(initial_player_live);
    let base_enemy_live = Arc::new(compute_live_stats(
        catalog,
        &enemy.levels,
        &enemy.stats,
        &enemy_static_mods,
        &zero_dyn,
        &enemy_style,
        &enemy_stance,
        &player_stance,
        &relevant_damage_types,
        0,
        true,
    ));

    let food_restored_snapshot = if !mask.food_active
        && base_loadout
            .food
            .as_ref()
            .is_some_and(|f| f.enabled && f.depletion_mode == DepletionMode::Deplete)
        && configured_supplies
            .food
            .as_ref()
            .is_some_and(|f| f.has_healing && f.has_passive_bonuses)
    {
        let mut stocked_mask = mask.clone();
        stocked_mask.food_active = true;
        let mut stocked_loadout = base_loadout.clone();
        if let Some(food) = stocked_loadout.food.as_mut() {
            food.depletion_mode = DepletionMode::Infinite;
            food.quantity_override = None;
        }
        Some(
            build_fight_snapshot(
                catalog,
                profile,
                &stocked_loadout,
                &stocked_mask,
                enemy,
                &enemy_stance,
                area_id,
                is_dungeon,
                cfg,
            )
            .shared,
        )
    } else {
        None
    };

    FightStaticSnapshot {
        player_prayers,
        shared: Arc::new(FightSnapshotShared {
            snap_id: NEXT_FIGHT_SNAP_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            has_stat_provenance: cfg.collect_stat_provenance,
            analytical_lethal_warning: Default::default(),
            base_player_attack: BaseAttack::new(
                &base_player_live,
                &base_enemy_live,
                &player_damage_type,
            ),
            base_enemy_attack: BaseAttack::new(
                &base_enemy_live,
                &base_player_live,
                &enemy_damage_type,
            ),
            food_restored_snapshot,
            mask: mask.clone(),
            configured_supplies,
            enemy_id: enemy.id.clone(),
            area_id: area_id.map(String::from),
            area_category_id,
            is_dungeon,
            fighting_slayer_task,
            area_darkness,
            area_effect_magnitude,
            active_passives,
            active_equip_slots,
            no_death_penalty,
            player_style,
            player_stance,
            player_element,
            player_damage_type,
            player_uses_spells,
            player_required_ammo_type,
            player_ammo_item_id,
            player_ammo_depletion_mode,
            player_spell_id,
            player_spell_rune_costs,
            player_spell_rune_preservation,
            player_imbuement_id,
            player_imbuement_rune_costs,
            player_imbuement_rune_preservation,
            player_ammo_preservation: player_agg
                .component_value("MelvorBase:AmmoConsumption", "AmmoPreservationChance"),
            player_toolbelt_preservation: player_agg
                .component_value("MelvorBase:Toolbelt", "PreservationChance"),
            player_base_levels,
            player_base_stats,
            player_static_mods,
            player_attacks,
            player_damage_xp_rates,
            player_prayer_xp_flat,
            player_prayer_xp_pct,
            player_slayer_xp_flat,
            player_slayer_xp_pct,
            player_loot_item_double: player_agg
                .component_value("MelvorBase:CombatLoot", "ItemDoublingChance"),
            player_loot_buriable_double: player_agg
                .component_value("MelvorBase:CombatLoot", "BuriableDoublingChance"),
            player_loot_currency_double: player_agg
                .component_value("MelvorBase:CombatLoot", "CurrencyDoublingChance"),
            player_consumable_triggers,
            has_compiled_player_triggers,
            has_compiled_configured_triggers,
            base_player_live,
            base_enemy_live,
            enemy_style,
            enemy_stance,
            enemy_element,
            enemy_damage_type,
            enemy_base_levels: enemy.levels.clone(),
            enemy_base_stats: enemy.stats.clone(),
            enemy_static_mods,
            enemy_attacks,
            relevant_damage_types,
            spawn_interval_ms,
            auto_eat_cfg,
            combat_effect_triggers,
            combat_triangle_active,
            elemental_bonus_active,
            player_aggregated_stats: player_queries.base,
        }),
    }
}

fn add_combat_stats_block(dst: &mut CombatStatsBlock, src: &CombatStatsBlock) {
    for (k, v) in &src.stats {
        *dst.stats.entry(k.clone()).or_insert(0.0) += v;
    }
    for (k, v) in &src.power_ratings {
        *dst.power_ratings.entry(k.clone()).or_insert(0.0) += v;
    }
    for (k, v) in &src.protection_ratings {
        *dst.protection_ratings.entry(k.clone()).or_insert(0.0) += v;
    }
}

fn slot_is_configured(c: &ConsumableSlotConfig) -> bool {
    c.enabled && !(c.depletion_mode == DepletionMode::Infinite && c.quantity_override == Some(0))
}

fn bundle_has_non_preservation_food_bonuses(bundle: &mi2_data::ModifierBundle) -> bool {
    !bundle.global.is_empty()
        || !bundle.combat_effect.is_empty()
        || bundle.component.iter().any(|m| {
            !(m.stat.stats_type == "MelvorBase:CombatFood"
                && m.stat.name == "FoodPreservationChance")
        })
}

fn bundle_affects_spawn_interval(bundle: &mi2_data::ModifierBundle) -> bool {
    bundle.component.iter().any(|m| {
        m.stat.stats_type == "MelvorBase:CombatAction"
            && matches!(
                m.stat.name.as_str(),
                "FlatSpawnInterval" | "PercentSpawnInterval"
            )
    })
}

fn bundle_affects_slayer_kill_rewards(bundle: &mi2_data::ModifierBundle) -> bool {
    bundle.global.iter().any(|g| {
        matches!(
            g.stat_group.as_str(),
            "GlobalFlatXpGained" | "GlobalPercentXpGained"
        )
    }) || bundle.component.iter().any(|m| {
        (m.stat.stats_type == "MelvorBase:SlayerTasks"
            && matches!(
                m.stat.name.as_str(),
                "TaskDoublingChance" | "PercentRewardCurrency" | "FlatRewardCurrency"
            ))
            || (m.stat.stats_type == "MelvorBase:Experience"
                && matches!(m.stat.name.as_str(), "FlatXPGained" | "PercentXPGained")
                && m.local_context
                    .as_ref()
                    .and_then(|c| c.get("Component"))
                    .and_then(|c| c.get("Entity"))
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|e| e == "MelvorBase:Slayer"))
    })
}

pub(crate) fn bundle_affects_slayer_master_stats(bundle: &mi2_data::ModifierBundle) -> bool {
    bundle.component.iter().any(|m| {
        m.stat.stats_type == "MelvorBase:SlayerTasks"
            && matches!(
                m.stat.name.as_str(),
                "PercentTaskLength"
                    | "PercentRerollCost"
                    | "PercentBlockCost"
                    | "PercentExtensionCost"
            )
    })
}

fn ammo_has_passive_non_attack_bonuses(catalog: &GameCatalog, item_id: &str) -> bool {
    let Some(item) = catalog.items.get(item_id) else {
        return false;
    };
    if item.capabilities.weapon.is_some() {
        return true;
    }
    if catalog
        .equipment_set_bonuses
        .values()
        .any(|set| set.items.iter().any(|id| id == item_id))
    {
        return true;
    }
    let Some(eq) = &item.capabilities.equipment else {
        return false;
    };
    if eq.bonuses.as_ref().is_some_and(|b| {
        !b.global.is_empty() || !b.component.is_empty() || !b.combat_effect.is_empty()
    }) {
        return true;
    }
    if !eq.stats.protection_ratings.is_empty() {
        return true;
    }
    eq.stats.stats.keys().any(|k| {
        !matches!(
            k.as_str(),
            "MelvorBase:StabAttackBonus"
                | "MelvorBase:SlashAttackBonus"
                | "MelvorBase:BlockAttackBonus"
                | "MelvorBase:MeleeStrengthBonus"
                | "MelvorBase:RangedAttackBonus"
                | "MelvorBase:AccurateAttackBonus"
                | "MelvorBase:RapidAttackBonus"
                | "MelvorBase:LongrangeAttackBonus"
                | "MelvorBase:RangedStrengthBonus"
                | "MelvorBase:MagicAttackBonus"
                | "MelvorBase:MagicDamageBonus"
                | "MelvorBase:SpellMaxHit"
                | "MelvorBase:Lifesteal"
        )
    })
}

fn sum_item_qtys(costs: &[ItemQty]) -> Vec<(String, u64)> {
    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    for rc in costs {
        *totals.entry(rc.item_id.clone()).or_insert(0) += rc.quantity.max(1) as u64;
    }
    totals.into_iter().collect()
}

pub(super) fn sanitize_eligible_loadout(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    ignore_unlock_requirements: bool,
) -> SkillLoadout {
    if ignore_unlock_requirements {
        return loadout.clone();
    }
    let mut out = loadout.clone();
    out.equipment.retain(|slot_id, item_id| {
        if DISABLED_SLOT_IDS.contains(&slot_id.as_str()) {
            return false;
        }
        if let Some(slot_def) = catalog.equipment_slots.get(slot_id)
            && !slot_def.unlock_requirements.is_empty()
            && !evaluate_requirements(&slot_def.unlock_requirements, profile, catalog).is_unlocked()
        {
            return false;
        }
        if let Some(eq_cap) = catalog
            .items
            .get(item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            && !eq_cap.requirements.is_empty()
            && !evaluate_requirements(&eq_cap.requirements, profile, catalog).is_unlocked()
        {
            return false;
        }
        true
    });
    if let Some(ammo_cfg) = out.ammo.as_ref().filter(|a| a.enabled) {
        let slot_ok = catalog
            .equipment_slots
            .get("MelvorBase:Ammo")
            .is_none_or(|slot_def| {
                slot_def.unlock_requirements.is_empty()
                    || evaluate_requirements(&slot_def.unlock_requirements, profile, catalog)
                        .is_unlocked()
            });
        let item_ok = catalog
            .items
            .get(&ammo_cfg.item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_none_or(|eq_cap| {
                eq_cap.requirements.is_empty()
                    || evaluate_requirements(&eq_cap.requirements, profile, catalog).is_unlocked()
            });
        if !slot_ok || !item_ok {
            out.ammo = None;
        }
    }
    out
}

fn configured_weapon_elements(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    base_loadout: &SkillLoadout,
    cfg: &CombatSimConfig,
) -> (Vec<String>, Option<String>, Option<String>, Vec<String>) {
    let mut equip_items: Vec<String> = Vec::new();
    let mut seen_equip: BTreeSet<String> = BTreeSet::new();
    let mut weapon_id: Option<String> = None;

    for (slot_id, item_id) in &base_loadout.equipment {
        if DISABLED_SLOT_IDS.contains(&slot_id.as_str()) {
            continue;
        }
        if let Some(slot_def) = catalog.equipment_slots.get(slot_id)
            && !cfg.ignore_unlock_requirements
            && !slot_def.unlock_requirements.is_empty()
            && !evaluate_requirements(&slot_def.unlock_requirements, profile, catalog).is_unlocked()
        {
            continue;
        }
        if !cfg.ignore_unlock_requirements
            && let Some(eq_cap) = catalog
                .items
                .get(item_id)
                .and_then(|it| it.capabilities.equipment.as_ref())
            && !eq_cap.requirements.is_empty()
            && !evaluate_requirements(&eq_cap.requirements, profile, catalog).is_unlocked()
        {
            continue;
        }
        if seen_equip.insert(item_id.clone()) {
            equip_items.push(item_id.clone());
            if let Some(item) = catalog.items.get(item_id)
                && item.capabilities.weapon.is_some()
                && (slot_id == "MelvorBase:Weapon" || weapon_id.is_none())
            {
                weapon_id = Some(item_id.clone());
            }
        }
    }
    if !base_loadout.equipment.contains_key("MelvorBase:Ammo")
        && let Some(ammo_cfg) = &base_loadout.ammo
        && slot_is_configured(ammo_cfg)
    {
        let ammo_slot_unlocked =
            catalog
                .equipment_slots
                .get("MelvorBase:Ammo")
                .is_none_or(|slot_def| {
                    cfg.ignore_unlock_requirements
                        || slot_def.unlock_requirements.is_empty()
                        || evaluate_requirements(&slot_def.unlock_requirements, profile, catalog)
                            .is_unlocked()
                });
        let ammo_item_unlocked = catalog
            .items
            .get(&ammo_cfg.item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_none_or(|eq_cap| {
                cfg.ignore_unlock_requirements
                    || eq_cap.requirements.is_empty()
                    || evaluate_requirements(&eq_cap.requirements, profile, catalog).is_unlocked()
            });
        if ammo_slot_unlocked && ammo_item_unlocked && seen_equip.insert(ammo_cfg.item_id.clone()) {
            equip_items.push(ammo_cfg.item_id.clone());
        }
    }

    let (elements, req_ammo) = if let Some(wid) = weapon_id.as_deref()
        && let Some(wcap) = catalog
            .items
            .get(wid)
            .and_then(|i| i.capabilities.weapon.as_ref())
    {
        (wcap.elements.clone(), wcap.required_ammo_type.clone())
    } else {
        (vec![DEFAULT_ELEMENT.to_string()], None)
    };
    (equip_items, weapon_id, req_ammo, elements)
}

#[allow(clippy::too_many_arguments)]
fn build_configured_supplies(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    base_loadout: &SkillLoadout,
    effective_loadout: &SkillLoadout,
    player_ctx: &ModifierContext,
    active_imbuement_id: Option<&str>,
    active_imbuement_rune_costs: &[ItemQty],
    active_prayers: &[ActivePrayerRuntime],
    cfg: &CombatSimConfig,
) -> ConfiguredSupplyExpectations {
    // 1. Configured food
    let food = base_loadout.food.as_ref().and_then(|f| {
        if !slot_is_configured(f) {
            return None;
        }
        let food_cap = catalog.items.get(&f.item_id)?.capabilities.food.as_ref()?;
        let bonuses = food_cap.bonuses.as_ref();
        Some(ConfiguredFoodSupply {
            item_id: f.item_id.clone(),
            has_healing: food_cap.base_healing > 0,
            has_passive_bonuses: bonuses.is_some_and(bundle_has_non_preservation_food_bonuses),
            affects_spawn_interval: bonuses.is_some_and(bundle_affects_spawn_interval),
            affects_slayer_kill_rewards: bonuses.is_some_and(bundle_affects_slayer_kill_rewards),
        })
    });

    // 2. Configured equipment, weapon elements, and ammo (ignoring depletion mask)
    let (base_equip_items, _weapon_id, base_req_ammo_type, base_weapon_elements) =
        configured_weapon_elements(catalog, profile, base_loadout, cfg);
    let ammo_slot_configured = base_loadout.ammo.as_ref().is_none_or(slot_is_configured);
    let ammo = if let Some(req_ammo) = base_req_ammo_type.as_deref() {
        base_equip_items
            .iter()
            .find(|id| {
                let is_disabled_ammo = base_loadout
                    .ammo
                    .as_ref()
                    .is_some_and(|a| a.item_id == **id && !slot_is_configured(a));
                !is_disabled_ammo
                    && catalog
                        .items
                        .get(*id)
                        .and_then(|it| it.capabilities.equipment.as_ref())
                        .and_then(|eq| eq.ammo_type.as_deref())
                        == Some(req_ammo)
            })
            .map(|ammo_id| {
                let bonuses = catalog
                    .items
                    .get(ammo_id)
                    .and_then(|i| i.capabilities.equipment.as_ref())
                    .and_then(|e| e.bonuses.as_ref());
                ConfiguredAmmoSupply {
                    item_id: ammo_id.clone(),
                    consumes_on_attack: true,
                    has_passive_non_attack_bonuses: ammo_has_passive_non_attack_bonuses(
                        catalog, ammo_id,
                    ),
                    affects_spawn_interval: bonuses.is_some_and(bundle_affects_spawn_interval),
                    affects_slayer_kill_rewards: bonuses
                        .is_some_and(bundle_affects_slayer_kill_rewards),
                }
            })
    } else if ammo_slot_configured {
        base_loadout
            .equipment
            .get("MelvorBase:Ammo")
            .or_else(|| base_loadout.ammo.as_ref().map(|a| &a.item_id))
            .filter(|ammo_id| base_equip_items.iter().any(|id| id == *ammo_id))
            .filter(|ammo_id| ammo_has_passive_non_attack_bonuses(catalog, ammo_id))
            .map(|ammo_id| {
                let bonuses = catalog
                    .items
                    .get(ammo_id)
                    .and_then(|i| i.capabilities.equipment.as_ref())
                    .and_then(|e| e.bonuses.as_ref());
                ConfiguredAmmoSupply {
                    item_id: ammo_id.clone(),
                    consumes_on_attack: false,
                    has_passive_non_attack_bonuses: true,
                    affects_spawn_interval: bonuses.is_some_and(bundle_affects_spawn_interval),
                    affects_slayer_kill_rewards: bonuses
                        .is_some_and(bundle_affects_slayer_kill_rewards),
                }
            })
    } else {
        None
    };

    // 3. Configured eligible magic imbuement
    let imbuement = base_loadout
        .magic_imbuement
        .as_ref()
        .and_then(|id| catalog.imbuements.get(id))
        .filter(|imb| {
            let el_ok = base_weapon_elements.is_empty()
                || base_weapon_elements.iter().any(|el| el == &imb.element);
            let req_ok = cfg.ignore_unlock_requirements
                || imb.unlock_requirements.is_empty()
                || evaluate_requirements(&imb.unlock_requirements, profile, catalog).is_unlocked();
            el_ok && req_ok
        })
        .map(|imb| {
            let initial_rune_costs = sum_item_qtys(&imb.rune_costs);
            let turn_rune_costs = if active_imbuement_id == Some(imb.id.as_str()) {
                sum_item_qtys(active_imbuement_rune_costs)
            } else {
                let mut eff_with_imb = effective_loadout.clone();
                eff_with_imb.magic_imbuement = Some(imb.id.clone());
                let mut im_ctx = player_ctx.clone();
                im_ctx.spell_id = Some(imb.id.clone());
                im_ctx.element = Some(imb.element.clone());
                let mod_costs: Vec<ItemQty> = imb
                    .rune_costs
                    .iter()
                    .map(|rc| {
                        let mut rc_ctx = im_ctx.clone();
                        rc_ctx.rune_id = Some(rc.item_id.clone());
                        let [flat] = component_values(
                            catalog,
                            profile,
                            &eff_with_imb,
                            &rc_ctx,
                            "MelvorBase:MagicSpell",
                            ["FlatRuneCost"],
                        );
                        ItemQty {
                            item_id: rc.item_id.clone(),
                            quantity: (rc.quantity + (flat as i64)).max(1),
                        }
                    })
                    .collect();
                sum_item_qtys(&mod_costs)
            };
            let bonuses = imb.bonuses.as_ref();
            ConfiguredImbuementSupply {
                initial_rune_costs,
                turn_rune_costs,
                affects_spawn_interval: bonuses.is_some_and(bundle_affects_spawn_interval),
                affects_slayer_kill_rewards: bonuses
                    .is_some_and(bundle_affects_slayer_kill_rewards),
            }
        });

    // 4. Configured eligible prayers (reuse active costs on fast path; evaluate self-discounted costs if depleted)
    let mut selected_prayers = BTreeSet::new();
    let eligible_prayers: Vec<(&str, &str)> = base_loadout
        .prayers
        .iter()
        .filter(|(slot, pid)| {
            crate::stats::prayer_is_eligible(
                catalog,
                profile,
                slot,
                pid,
                cfg.ignore_unlock_requirements,
            ) && selected_prayers.insert(pid.as_str())
        })
        .map(|(slot, pid)| (slot.as_str(), pid.as_str()))
        .collect();
    let any_prayer_missing = eligible_prayers
        .iter()
        .any(|(_, pid)| !active_prayers.iter().any(|ap| ap.prayer_id == *pid));
    let full_prayer_loadout = any_prayer_missing.then(|| {
        let mut eff = effective_loadout.clone();
        for &(slot, pid) in &eligible_prayers {
            eff.prayers.insert(slot.to_string(), pid.to_string());
        }
        eff
    });
    let mut prayers = Vec::with_capacity(eligible_prayers.len());
    for (_, prayer_id) in eligible_prayers {
        let prayer = &catalog.prayers[prayer_id];
        let modified_cost =
            if let Some(ap) = active_prayers.iter().find(|ap| ap.prayer_id == prayer_id) {
                ap.modified_cost
            } else {
                prayer_cost_and_preservation(
                    catalog,
                    profile,
                    full_prayer_loadout.as_ref().unwrap_or(effective_loadout),
                    player_ctx.clone(),
                    prayer,
                )
                .0
            };
        let bonuses = prayer.bonuses.as_ref();
        prayers.push(ConfiguredPrayerSupply {
            prayer_id: prayer_id.to_string(),
            modified_cost,
            affects_spawn_interval: bonuses.is_some_and(bundle_affects_spawn_interval),
            affects_slayer_kill_rewards: bonuses.is_some_and(bundle_affects_slayer_kill_rewards),
        });
    }

    // 5. Configured consumable triggers (toolbelt, potion, extra_consumables, consuming equipment)
    let mut consumables: Vec<ConfiguredConsumableSupply> = Vec::new();
    let mut consumable_idx: BTreeMap<String, usize> = BTreeMap::new();
    let disabled_extra_ids: BTreeSet<&str> = base_loadout
        .extra_consumables
        .values()
        .filter(|c| !slot_is_configured(c))
        .map(|c| c.item_id.as_str())
        .collect();
    let mut push_consumable =
        |item_id: &str, consumes_on: &[TypedData], bonuses: Option<&mi2_data::ModifierBundle>| {
            if let Some(&idx) = consumable_idx.get(item_id) {
                let entry = &mut consumables[idx];
                entry.consumes_on.extend(consumes_on.iter().cloned());
                entry.affects_spawn_interval |= bonuses.is_some_and(bundle_affects_spawn_interval);
                entry.affects_slayer_kill_rewards |=
                    bonuses.is_some_and(bundle_affects_slayer_kill_rewards);
            } else {
                let idx = consumables.len();
                consumable_idx.insert(item_id.to_string(), idx);
                consumables.push(ConfiguredConsumableSupply {
                    item_id: item_id.to_string(),
                    consumes_on: consumes_on.to_vec(),
                    compiled_triggers: Vec::new(),
                    affects_spawn_interval: bonuses.is_some_and(bundle_affects_spawn_interval),
                    affects_slayer_kill_rewards: bonuses
                        .is_some_and(bundle_affects_slayer_kill_rewards),
                });
            }
        };

    let potion_item_id = base_loadout.potion.as_ref().map(|p| p.item_id.as_str());
    for (slot_id, item_id) in &base_loadout.toolbelt {
        if potion_item_id == Some(item_id.as_str()) || disabled_extra_ids.contains(item_id.as_str())
        {
            continue;
        }
        if !crate::stats::toolbelt_entry_is_eligible(
            catalog,
            profile,
            slot_id,
            item_id,
            Some("MelvorBase:Combat"),
            cfg.ignore_unlock_requirements,
            false,
        ) {
            continue;
        }
        if let Some(item) = catalog.items.get(item_id)
            && let Some(tb) = &item.capabilities.toolbelt
            && !tb.consumes_on.is_empty()
        {
            push_consumable(item_id, &tb.consumes_on, tb.bonuses.as_ref());
        }
    }
    if let Some(pot) = &base_loadout.potion
        && slot_is_configured(pot)
        && crate::stats::toolbelt_potion_is_eligible(
            catalog,
            profile,
            &pot.item_id,
            Some("MelvorBase:Combat"),
            cfg.ignore_unlock_requirements,
        )
        && let Some(item) = catalog.items.get(&pot.item_id)
    {
        if let Some(tb) = &item.capabilities.toolbelt {
            push_consumable(&pot.item_id, &tb.consumes_on, tb.bonuses.as_ref());
        } else {
            push_consumable(&pot.item_id, &[], None);
        }
    }
    for (slot_id, extra_cfg) in &base_loadout.extra_consumables {
        if !slot_is_configured(extra_cfg) {
            continue;
        }
        if !crate::stats::toolbelt_entry_is_eligible(
            catalog,
            profile,
            slot_id,
            &extra_cfg.item_id,
            Some("MelvorBase:Combat"),
            cfg.ignore_unlock_requirements,
            true,
        ) {
            continue;
        }
        if let Some(item) = catalog.items.get(&extra_cfg.item_id)
            && let Some(tb) = &item.capabilities.toolbelt
        {
            push_consumable(&extra_cfg.item_id, &tb.consumes_on, tb.bonuses.as_ref());
        }
    }
    for item_id in &base_equip_items {
        if disabled_extra_ids.contains(item_id.as_str()) {
            continue;
        }
        if let Some(item) = catalog.items.get(item_id)
            && let Some(eq) = &item.capabilities.equipment
            && !eq.consumes_on.is_empty()
        {
            push_consumable(item_id, &eq.consumes_on, eq.bonuses.as_ref());
        }
    }

    ConfiguredSupplyExpectations {
        food,
        ammo,
        imbuement,
        prayers,
        consumables,
    }
}

fn relevant_combat_stats(
    catalog: &GameCatalog,
    self_style: &str,
    self_stance: &str,
    opp_stance: &str,
) -> Vec<String> {
    let mut set = BTreeSet::new();
    set.insert("MelvorBase:AttackInterval".to_string());
    set.insert("MelvorBase:MaximumWard".to_string());
    set.insert("MelvorBase:Armour".to_string());
    set.insert("MelvorBase:Lifesteal".to_string());
    if let Some(st) = catalog.attack_stances.get(self_stance) {
        set.insert(st.accuracy_stat.clone());
    }
    if let Some(ost) = catalog.attack_stances.get(opp_stance) {
        set.insert(ost.evasion_stat.clone());
    }
    match self_style {
        "MelvorBase:Ranged" => {
            set.insert("MelvorBase:RangedStrengthBonus".to_string());
        }
        "MelvorBase:Magic" => {
            set.insert("MelvorBase:SpellMaxHit".to_string());
            set.insert("MelvorBase:MagicDamageBonus".to_string());
        }
        _ => {
            set.insert("MelvorBase:MeleeStrengthBonus".to_string());
        }
    }
    set.into_iter().collect()
}

fn populate_damage_type_mods_values(target: &mut StaticCharMods, dt: &str, v: [f64; 7]) {
    let [fp, pp, fpr, ppr, fr, pr, rt] = v;
    if fp != 0.0 {
        target.flat_power_ratings.insert(dt.to_string(), fp);
    }
    if pp != 0.0 {
        target.percent_power_ratings.insert(dt.to_string(), pp);
    }
    if fpr != 0.0 {
        target.flat_protection_ratings.insert(dt.to_string(), fpr);
    }
    if ppr != 0.0 {
        target
            .percent_protection_ratings
            .insert(dt.to_string(), ppr);
    }
    if fr != 0.0 {
        target.flat_resistances.insert(dt.to_string(), fr);
    }
    if pr != 0.0 {
        target.percent_resistances.insert(dt.to_string(), pr);
    }
    if rt != 0.0 {
        target
            .resistance_combat_triangles
            .insert(dt.to_string(), rt);
    }
}

fn collect_fight_effect_ids(
    catalog: &GameCatalog,
    player_attacks: &[NormalizedAttackEntry],
    enemy_attacks: &[NormalizedAttackEntry],
    triggers: &[CombatEffectModifierBinding],
) -> Vec<String> {
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<(crate::combat::effects::EffectKind, String)> = Vec::new();
    for a in player_attacks.iter().chain(enemy_attacks.iter()) {
        for e in a
            .attack
            .pre_hit_effects
            .iter()
            .chain(a.attack.on_hit_effects.iter())
        {
            if visited.insert(e.effect.effect_id.clone()) {
                stack.push((e.effect.kind, e.effect.effect_id.clone()));
            }
        }
    }
    for t in triggers {
        if visited.insert(t.effect.effect_id.clone()) {
            stack.push((t.effect.kind, t.effect.effect_id.clone()));
        }
    }
    // Follow chained `RemovalEffect`s recursively (e.g. Stun -> StunImmunity)
    while let Some((kind, eid)) = stack.pop() {
        if let Some(def) = lookup_combat_effect(catalog, kind, &eid)
            && let Some(rem_json) = &def.removal_effect
            && let Some(rem_spec) = ConfiguredEffectSpec::from_json(rem_json, catalog)
            && visited.insert(rem_spec.effect_id.clone())
        {
            stack.push((rem_spec.kind, rem_spec.effect_id));
        }
    }
    visited.into_iter().collect()
}

#[cfg(test)]
#[path = "snapshot_queries_tests.rs"]
mod snapshot_queries_tests;

fn snapshot_char_mods_from_queries(
    queries: &CombatQueries<'_>,
    incoming_style: &str,
    incoming_stance: &str,
    incoming_element: &str,
) -> StaticCharMods {
    let eva = queries.evasion(incoming_style, incoming_stance);
    let def = queries.defense(incoming_style, incoming_stance, incoming_element);
    let mut mods = extract_static_char_mods(&queries.base, &queries.base, &queries.base);
    mods.flat_evasion_rating = eva[0];
    mods.percent_evasion_rating = eva[1];
    mods.percent_damage_taken_from = def[0];
    mods.percent_damage_taken_from_attacks = def[1];
    mods.immunity_from = def[2];
    mods
}

#[cfg(test)]
fn snapshot_char_mods(
    ctx: &ModifierContext,
    base: &AggregatedStats,
    incoming_style: &str,
    incoming_stance: &str,
    incoming_element: &str,
    mut query: impl FnMut(&ModifierContext) -> AggregatedStats,
) -> StaticCharMods {
    // LocalContext falls back to the subject's style and stance. Leave the subject
    // fields intact for stance bonuses and CharacterUsing* conditions.
    let evasion = (ctx.combat_style.as_deref() != Some(incoming_style)
        || ctx.attack_stance.as_deref() != Some(incoming_stance))
    .then(|| {
        let mut local = ctx.clone();
        local.local_combat_style = Some(incoming_style.to_owned());
        local.local_attack_stance = Some(incoming_stance.to_owned());
        query(&local)
    });
    let evasion = evasion.as_ref().unwrap_or(base);

    // An explicit element resolves to a singleton, so an equal local override
    // matches exactly the same modifiers. Evasion always uses the subject element.
    let defense = (ctx.element.as_deref() != Some(incoming_element)).then(|| {
        let mut local = ctx.clone();
        local.local_combat_style = Some(incoming_style.to_owned());
        local.local_attack_stance = Some(incoming_stance.to_owned());
        local.local_element = Some(incoming_element.to_owned());
        query(&local)
    });
    extract_static_char_mods(base, defense.as_ref().unwrap_or(evasion), evasion)
}

fn extract_static_char_mods(
    base_agg: &AggregatedStats,
    def_agg: &AggregatedStats,
    eva_agg: &AggregatedStats,
) -> StaticCharMods {
    StaticCharMods {
        flat_max_hit: base_agg.component_value("MelvorBase:Character", "FlatMaxHit"),
        percent_max_hit: base_agg.component_value("MelvorBase:Character", "PercentMaxHit"),
        max_hit_combat_triangle: base_agg
            .component_value("MelvorBase:Character", "MaxHitCombatTriangle"),
        flat_min_hit: base_agg.component_value("MelvorBase:Character", "FlatMinHit"),
        min_hit_based_on_max_hit: base_agg
            .component_value("MelvorBase:Character", "MinHitBasedOnMaxHit"),
        flat_darkness: base_agg.component_value("MelvorBase:Character", "FlatDarkness"),
        percent_darkness: base_agg.component_value("MelvorBase:Character", "PercentDarkness"),
        flat_light: base_agg.component_value("MelvorBase:Character", "FlatLight"),
        percent_accuracy_rating: base_agg
            .component_value("MelvorBase:Character", "PercentAccuracyRating"),
        flat_evasion_rating: eva_agg.component_value("MelvorBase:Character", "FlatEvasionRating"),
        percent_evasion_rating: eva_agg
            .component_value("MelvorBase:Character", "PercentEvasionRating"),
        flat_attack_interval: base_agg
            .component_value("MelvorBase:Character", "FlatAttackInterval"),
        percent_attack_interval: base_agg
            .component_value("MelvorBase:Character", "PercentAttackInterval"),
        flat_max_hitpoints: base_agg.component_value("MelvorBase:Character", "FlatMaxHitpoints"),
        percent_max_hitpoints: base_agg
            .component_value("MelvorBase:Character", "PercentMaxHitpoints"),
        disable_lifesteal: base_agg.component_value("MelvorBase:Character", "DisableLifesteal"),
        percent_damage_taken: base_agg
            .component_value("MelvorBase:Character", "PercentDamageTaken"),
        percent_damage_dealt: base_agg
            .component_value("MelvorBase:Character", "PercentDamageDealt"),
        attack_damage_negation_chance: base_agg
            .component_value("MelvorBase:Character", "AttackDamageNegationChance"),
        double_ward_damage_chance: base_agg
            .component_value("MelvorBase:Character", "DoubleWardDamageChance"),
        flat_crit_chance: base_agg.component_value("MelvorBase:Character", "FlatCriticalHitChance"),
        flat_crit_multiplier: base_agg
            .component_value("MelvorBase:Character", "FlatCriticalHitMultiplier"),
        percent_attack_reflect: base_agg
            .component_value("MelvorBase:Character", "PercentAttackReflect"),
        flat_power_ratings: BTreeMap::new(),
        percent_power_ratings: BTreeMap::new(),
        flat_protection_ratings: BTreeMap::new(),
        percent_protection_ratings: BTreeMap::new(),
        flat_hit_chance: base_agg.component_value("MelvorBase:Target", "FlatHitChance"),
        flat_resistances: BTreeMap::new(),
        percent_resistances: BTreeMap::new(),
        resistance_combat_triangles: BTreeMap::new(),
        percent_damage_taken_from: def_agg
            .component_value("MelvorBase:Target", "PercentDamageTakenFrom"),
        percent_damage_taken_from_attacks: def_agg
            .component_value("MelvorBase:Target", "PercentDamageTakenFromAttacks"),
        immunity_from: def_agg.component_value("MelvorBase:Target", "ImmunityFrom"),
        effect_avoidance_base: base_agg
            .component_value("MelvorBase:CombatEffect", "AvoidanceChance"),
        effect_avoidance_by_id: BTreeMap::new(),
        effect_damage_taken_base: base_agg
            .component_value("MelvorBase:CombatEffect", "PercentDamageTaken"),
        effect_damage_taken_by_id: BTreeMap::new(),
        effect_lifesteal_base: base_agg
            .component_value("MelvorBase:CombatEffect", "EffectLifesteal"),
        effect_lifesteal_by_id: BTreeMap::new(),
        flat_combat_stats: BTreeMap::new(),
        percent_combat_stats: BTreeMap::new(),
        flat_combat_levels: BTreeMap::new(),
    }
}

/// Computes worst-case single damage instance the enemy can deal to the player (assuming Ward
/// broken & Armour broken, checking all enemy attack hit formulas + per-attack `DamageType`
/// resistance + crit if enemy crit > 0 + Stun/Freeze `+PercentDamageTaken` if enemy can apply Stun).
pub fn compute_enemy_worst_case_hit(
    catalog: &GameCatalog,
    snap: &FightStaticSnapshot,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
) -> i64 {
    compute_enemy_worst_case_hit_shared(catalog, &snap.shared, p_stats, e_stats)
}

fn compute_enemy_worst_case_hit_shared(
    catalog: &GameCatalog,
    snap: &FightSnapshotShared,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
) -> i64 {
    compute_enemy_worst_case_bounds_shared(catalog, snap, p_stats, e_stats).0
}

fn compute_enemy_worst_case_bounds_shared(
    catalog: &GameCatalog,
    snap: &FightSnapshotShared,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
) -> (i64, i64) {
    // Scan all attack & triggered combat effects for worst-case enemy offense buffs and
    // player defense/damage-taken/immunity/HP debuffs (plus damaging DoT/Bleed/EndOfTurnDamage
    // and chained `removal_effect`s) up to max stacks.
    let mut enemy_effect_stacks: BTreeMap<(EffectKind, String), f64> = BTreeMap::new();
    // Tracks `(max_stacks, applied_by_enemy, applied_by_player)` for player-targeted effects.
    let mut player_effect_stacks: BTreeMap<(EffectKind, String), (f64, bool, bool)> =
        BTreeMap::new();
    let record_enemy_effect = |map: &mut BTreeMap<(EffectKind, String), f64>,
                               effect: &ConfiguredEffectSpec| {
        let mut stack = vec![effect.clone()];
        let mut visited: BTreeSet<(EffectKind, String)> = BTreeSet::new();
        while let Some(cur) = stack.pop() {
            if !visited.insert((cur.kind, cur.effect_id.clone())) {
                continue;
            }
            let Some(def) = lookup_combat_effect(catalog, cur.kind, &cur.effect_id) else {
                continue;
            };
            let max_stacks = match cur.kind {
                EffectKind::RandomMagnitude => {
                    let lo = cur.min_stacks.or(def.default_min_stacks).unwrap_or(1);
                    cur.max_stacks
                        .or(def.default_max_stacks)
                        .unwrap_or(lo)
                        .max(lo)
                        .max(1) as f64
                }
                EffectKind::Stacking | EffectKind::DamageOverTime | EffectKind::Bleed => {
                    def.max_stacks.unwrap_or(1).max(1) as f64
                }
                _ => 1.0,
            };
            let entry = map.entry((cur.kind, cur.effect_id.clone())).or_insert(0.0);
            if max_stacks > *entry {
                *entry = max_stacks;
            }
            if let Some(rem_json) = &def.removal_effect
                && let Some(rem_spec) = ConfiguredEffectSpec::from_json(rem_json, catalog)
            {
                stack.push(rem_spec);
            }
        }
    };
    let record_player_effect = |map: &mut BTreeMap<(EffectKind, String), (f64, bool, bool)>,
                                effect: &ConfiguredEffectSpec,
                                source: CombatSide| {
        let mut stack = vec![effect.clone()];
        let mut visited: BTreeSet<(EffectKind, String)> = BTreeSet::new();
        while let Some(cur) = stack.pop() {
            if !visited.insert((cur.kind, cur.effect_id.clone())) {
                continue;
            }
            let Some(def) = lookup_combat_effect(catalog, cur.kind, &cur.effect_id) else {
                continue;
            };
            let max_stacks = match cur.kind {
                EffectKind::RandomMagnitude => {
                    let lo = cur.min_stacks.or(def.default_min_stacks).unwrap_or(1);
                    cur.max_stacks
                        .or(def.default_max_stacks)
                        .unwrap_or(lo)
                        .max(lo)
                        .max(1) as f64
                }
                EffectKind::Stacking | EffectKind::DamageOverTime | EffectKind::Bleed => {
                    def.max_stacks.unwrap_or(1).max(1) as f64
                }
                _ => 1.0,
            };
            let entry = map
                .entry((cur.kind, cur.effect_id.clone()))
                .or_insert((0.0, false, false));
            if max_stacks > entry.0 {
                entry.0 = max_stacks;
            }
            match source {
                CombatSide::Enemy => entry.1 = true,
                CombatSide::Player => entry.2 = true,
            }
            if let Some(rem_json) = &def.removal_effect
                && let Some(rem_spec) = ConfiguredEffectSpec::from_json(rem_json, catalog)
            {
                stack.push(rem_spec);
            }
        }
    };

    for atk_entry in &snap.enemy_attacks {
        for eff in atk_entry
            .attack
            .pre_hit_effects
            .iter()
            .chain(atk_entry.attack.on_hit_effects.iter())
        {
            if eff.chance <= 0.0 {
                continue;
            }
            match eff.applies_to {
                RelativeTarget::TargetChar => {
                    record_player_effect(&mut player_effect_stacks, &eff.effect, CombatSide::Enemy)
                }
                RelativeTarget::SelfChar => {
                    record_enemy_effect(&mut enemy_effect_stacks, &eff.effect)
                }
            }
        }
    }
    for atk_entry in &snap.player_attacks {
        for eff in atk_entry
            .attack
            .pre_hit_effects
            .iter()
            .chain(atk_entry.attack.on_hit_effects.iter())
        {
            if eff.chance <= 0.0 {
                continue;
            }
            match eff.applies_to {
                RelativeTarget::SelfChar => {
                    record_player_effect(&mut player_effect_stacks, &eff.effect, CombatSide::Player)
                }
                RelativeTarget::TargetChar => {
                    record_enemy_effect(&mut enemy_effect_stacks, &eff.effect)
                }
            }
        }
    }
    for b in &snap.combat_effect_triggers {
        if matches!(b.trigger, CombatEffectTriggerKind::OnDeath)
            || matches!(
                b.trigger,
                CombatEffectTriggerKind::FoodEaten {
                    is_auto_eat: Some(false)
                }
            )
            || b.chance <= 0.0
        {
            continue;
        }
        match (b.owner, b.applies_to) {
            (CombatSide::Enemy, RelativeTarget::TargetChar) => {
                record_player_effect(&mut player_effect_stacks, &b.effect, CombatSide::Enemy);
            }
            (CombatSide::Player, RelativeTarget::SelfChar) => {
                record_player_effect(&mut player_effect_stacks, &b.effect, CombatSide::Player);
            }
            (CombatSide::Enemy, RelativeTarget::SelfChar)
            | (CombatSide::Player, RelativeTarget::TargetChar) => {
                record_enemy_effect(&mut enemy_effect_stacks, &b.effect);
            }
        }
    }

    let mut e_worst_dyn = DynamicCharMods::default();
    for ((kind, eid), max_stacks) in &enemy_effect_stacks {
        let Some(def) = lookup_combat_effect(catalog, *kind, eid) else {
            continue;
        };
        for m in &def.modifiers {
            let val = m.value * *max_stacks;
            if val <= 0.0 {
                continue;
            }
            if m.stat.stats_type == "MelvorBase:Character" {
                match m.stat.name.as_str() {
                    "FlatPowerRating" => {
                        for dt in &snap.relevant_damage_types {
                            if matches_char_context(
                                m,
                                &snap.enemy_style,
                                &snap.enemy_stance,
                                &snap.enemy_element,
                                Some(dt),
                            ) {
                                *e_worst_dyn
                                    .flat_power_ratings
                                    .entry(dt.clone())
                                    .or_insert(0.0) += val;
                            }
                        }
                    }
                    "PercentPowerRating" => {
                        for dt in &snap.relevant_damage_types {
                            if matches_char_context(
                                m,
                                &snap.enemy_style,
                                &snap.enemy_stance,
                                &snap.enemy_element,
                                Some(dt),
                            ) {
                                *e_worst_dyn
                                    .percent_power_ratings
                                    .entry(dt.clone())
                                    .or_insert(0.0) += val;
                            }
                        }
                    }
                    other => {
                        if !matches_char_context(
                            m,
                            &snap.enemy_style,
                            &snap.enemy_stance,
                            &snap.enemy_element,
                            None,
                        ) {
                            continue;
                        }
                        match other {
                            "FlatMaxHit" => e_worst_dyn.flat_max_hit += val,
                            "PercentMaxHit" => e_worst_dyn.percent_max_hit += val,
                            "PercentDamageDealt" => e_worst_dyn.percent_damage_dealt += val,
                            "FlatCriticalHitChance" => e_worst_dyn.flat_crit_chance += val,
                            "FlatCriticalHitMultiplier" => e_worst_dyn.flat_crit_multiplier += val,
                            "FlatMaxHitpoints" => e_worst_dyn.flat_max_hitpoints += val,
                            "PercentMaxHitpoints" => e_worst_dyn.percent_max_hitpoints += val,
                            "FlatCombatStatValue" => {
                                if let Some(stat_id) = local_ctx_str(m, "CombatStat") {
                                    *e_worst_dyn
                                        .flat_combat_stats
                                        .entry(stat_id.to_string())
                                        .or_insert(0.0) += val;
                                }
                            }
                            "PercentCombatStatValue" => {
                                if let Some(stat_id) = local_ctx_str(m, "CombatStat") {
                                    *e_worst_dyn
                                        .percent_combat_stats
                                        .entry(stat_id.to_string())
                                        .or_insert(0.0) += val;
                                }
                            }
                            "FlatCombatLevel" => {
                                if let Some(lvl_id) = local_ctx_str(m, "CombatLevel") {
                                    *e_worst_dyn
                                        .flat_combat_levels
                                        .entry(lvl_id.to_string())
                                        .or_insert(0.0) += val;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    let mut p_worst_dyn = DynamicCharMods::default();
    for ((kind, eid), &(max_stacks, _, _)) in &player_effect_stacks {
        let Some(def) = lookup_combat_effect(catalog, *kind, eid) else {
            continue;
        };
        for m in &def.modifiers {
            let val = m.value * max_stacks;
            match m.stat.stats_type.as_str() {
                "MelvorBase:Character" => match m.stat.name.as_str() {
                    "FlatProtectionRating" if val < 0.0 => {
                        for dt in &snap.relevant_damage_types {
                            if matches_char_context(
                                m,
                                &snap.player_style,
                                &snap.player_stance,
                                &snap.player_element,
                                Some(dt),
                            ) {
                                *p_worst_dyn
                                    .flat_protection_ratings
                                    .entry(dt.clone())
                                    .or_insert(0.0) += val;
                            }
                        }
                    }
                    "PercentProtectionRating" if val < 0.0 => {
                        for dt in &snap.relevant_damage_types {
                            if matches_char_context(
                                m,
                                &snap.player_style,
                                &snap.player_stance,
                                &snap.player_element,
                                Some(dt),
                            ) {
                                *p_worst_dyn
                                    .percent_protection_ratings
                                    .entry(dt.clone())
                                    .or_insert(0.0) += val;
                            }
                        }
                    }
                    other => {
                        if !matches_char_context(
                            m,
                            &snap.player_style,
                            &snap.player_stance,
                            &snap.player_element,
                            None,
                        ) {
                            continue;
                        }
                        match other {
                            "PercentDamageTaken" if val > 0.0 => {
                                p_worst_dyn.percent_damage_taken += val;
                            }
                            "FlatMaxHitpoints" if val < 0.0 => {
                                p_worst_dyn.flat_max_hitpoints += val;
                            }
                            "PercentMaxHitpoints" if val < 0.0 => {
                                p_worst_dyn.percent_max_hitpoints += val;
                            }
                            "FlatCombatLevel" if val < 0.0 => {
                                if let Some(lvl_id) = local_ctx_str(m, "CombatLevel")
                                    && lvl_id == "MelvorBase:Hitpoints"
                                {
                                    *p_worst_dyn
                                        .flat_combat_levels
                                        .entry(lvl_id.to_string())
                                        .or_insert(0.0) += val;
                                }
                            }
                            _ => {}
                        }
                    }
                },
                "MelvorBase:Target" => match m.stat.name.as_str() {
                    "FlatResistance" if val < 0.0 => {
                        for dt in &snap.relevant_damage_types {
                            if matches_char_context(
                                m,
                                &snap.player_style,
                                &snap.player_stance,
                                &snap.player_element,
                                Some(dt),
                            ) {
                                *p_worst_dyn
                                    .flat_resistances
                                    .entry(dt.clone())
                                    .or_insert(0.0) += val;
                            }
                        }
                    }
                    "PercentResistance" if val < 0.0 => {
                        for dt in &snap.relevant_damage_types {
                            if matches_char_context(
                                m,
                                &snap.player_style,
                                &snap.player_stance,
                                &snap.player_element,
                                Some(dt),
                            ) {
                                *p_worst_dyn
                                    .percent_resistances
                                    .entry(dt.clone())
                                    .or_insert(0.0) += val;
                            }
                        }
                    }
                    "PercentDamageTakenFrom" if val > 0.0 => {
                        if matches_char_context(
                            m,
                            &snap.enemy_style,
                            &snap.enemy_stance,
                            &snap.enemy_element,
                            None,
                        ) {
                            p_worst_dyn.percent_damage_taken_from += val;
                        }
                    }
                    "PercentDamageTakenFromAttacks" if val > 0.0 => {
                        if matches_char_context(
                            m,
                            &snap.enemy_style,
                            &snap.enemy_stance,
                            &snap.enemy_element,
                            None,
                        ) {
                            p_worst_dyn.percent_damage_taken_from_attacks += val;
                        }
                    }
                    "ImmunityFrom"
                        if val < 0.0
                            && matches_char_context(
                                m,
                                &snap.enemy_style,
                                &snap.enemy_stance,
                                &snap.enemy_element,
                                None,
                            ) =>
                    {
                        p_worst_dyn.immunity_from += val;
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    let p_eff: Cow<'_, LiveCombatantStats> = if p_worst_dyn.is_empty() {
        Cow::Borrowed(p_stats)
    } else {
        let p_debuffed = compute_live_stats(
            catalog,
            &snap.player_base_levels,
            &snap.player_base_stats,
            &snap.player_static_mods,
            &p_worst_dyn,
            &snap.player_style,
            &snap.player_stance,
            &snap.enemy_stance,
            &snap.relevant_damage_types,
            snap.area_darkness,
            false,
        );
        let mut merged = p_stats.clone();
        merged.max_hitpoints = p_stats.max_hitpoints.min(p_debuffed.max_hitpoints);
        merged.percent_damage_taken = p_stats
            .percent_damage_taken
            .max(p_debuffed.percent_damage_taken);
        merged.percent_damage_taken_from = p_stats
            .percent_damage_taken_from
            .max(p_debuffed.percent_damage_taken_from);
        merged.percent_damage_taken_from_attacks = p_stats
            .percent_damage_taken_from_attacks
            .max(p_debuffed.percent_damage_taken_from_attacks);
        merged.immunity_from =
            (p_stats.immunity_from + p_worst_dyn.immunity_from).min(p_debuffed.immunity_from);
        for dt in &snap.relevant_damage_types {
            let prot = p_stats
                .protection_rating_for(dt)
                .min(p_debuffed.protection_rating_for(dt));
            merged.protection_ratings.insert(dt.clone(), prot);
            let flat_r = p_stats
                .flat_resistances
                .get(dt)
                .copied()
                .unwrap_or(0.0)
                .min(p_debuffed.flat_resistances.get(dt).copied().unwrap_or(0.0));
            merged.flat_resistances.insert(dt.clone(), flat_r);
            let pct_r = p_stats
                .percent_resistances
                .get(dt)
                .copied()
                .unwrap_or(0.0)
                .min(
                    p_debuffed
                        .percent_resistances
                        .get(dt)
                        .copied()
                        .unwrap_or(0.0),
                );
            merged.percent_resistances.insert(dt.clone(), pct_r);
        }
        Cow::Owned(merged)
    };

    let worst_player_max_hp = p_eff.max_hitpoints;
    if p_stats.immunity_from > 0.0 && p_stats.immunity_from + p_worst_dyn.immunity_from > 0.0 {
        return (0, worst_player_max_hp);
    }

    let e_eff: Cow<'_, LiveCombatantStats> = if e_worst_dyn.is_empty() {
        Cow::Borrowed(e_stats)
    } else {
        let e_buffed = compute_live_stats(
            catalog,
            &snap.enemy_base_levels,
            &snap.enemy_base_stats,
            &snap.enemy_static_mods,
            &e_worst_dyn,
            &snap.enemy_style,
            &snap.enemy_stance,
            &snap.player_stance,
            &snap.relevant_damage_types,
            0,
            true,
        );
        let mut merged = e_stats.clone();
        merged.max_hit = e_stats.max_hit.max(e_buffed.max_hit);
        merged.min_hit = e_stats.min_hit.max(e_buffed.min_hit);
        merged.max_hitpoints = e_stats.max_hitpoints.max(e_buffed.max_hitpoints);
        merged.crit_chance = e_stats.crit_chance.max(e_buffed.crit_chance);
        merged.crit_multiplier = e_stats.crit_multiplier.max(e_buffed.crit_multiplier);
        merged.percent_damage_dealt = e_stats
            .percent_damage_dealt
            .max(e_buffed.percent_damage_dealt);
        for dt in &snap.relevant_damage_types {
            let pwr = e_stats
                .power_rating_for(dt)
                .max(e_buffed.power_rating_for(dt));
            merged.power_ratings.insert(dt.clone(), pwr);
        }
        Cow::Owned(merged)
    };

    let e_roll = FormulaRollInput {
        min_hit: e_eff.min_hit,
        max_hit: e_eff.max_hit,
        current_hp: e_eff.max_hitpoints,
        max_hp: e_eff.max_hitpoints,
        // Previous damage is health damage and is bounded by the defender's HP.
        last_attack_damage_dealt: p_stats.max_hitpoints,
    };
    let p_roll = FormulaRollInput {
        min_hit: p_stats.min_hit,
        max_hit: p_stats.max_hit,
        current_hp: p_stats.max_hitpoints,
        max_hp: p_stats.max_hitpoints,
        last_attack_damage_dealt: e_eff.max_hitpoints,
    };

    let mut worst = 0i64;
    for atk_entry in &snap.enemy_attacks {
        let atk_dt = atk_entry
            .attack
            .damage_type
            .as_deref()
            .unwrap_or(&snap.enemy_damage_type);
        let atk_player_res = p_eff.resistance_against(&e_eff, atk_dt);
        for hit in &atk_entry.attack.hits {
            let mut raw = 0i64;
            for dmg in &hit.damage {
                raw += max_damage_entry(dmg, e_roll, p_roll);
            }
            if e_eff.crit_chance > 0.0 {
                raw = ((raw as f64) * e_eff.crit_multiplier) as i64;
            }
            if raw > 0 {
                let mut d = (raw as f64) * (1.0 + e_eff.percent_damage_dealt);
                d *= 1.0
                    + p_eff.percent_damage_taken
                    + p_eff.percent_damage_taken_from
                    + p_eff.percent_damage_taken_from_attacks;
                d *= 1.0 - atk_player_res;
                let final_dmg = (d.max(1.0)) as i64;
                if final_dmg > worst {
                    worst = final_dmg;
                }
            }
        }
    }

    // Worst-case `DamageOverTime`, `Bleed`, and `EndOfTurnDamage` ticks on the player
    // (at max stacks, Ward 0, Armour broken) so Auto-Eat safety accounts for lethal effect procs.
    let e_effect_roll = FormulaRollInput {
        last_attack_damage_dealt: worst.min(p_stats.max_hitpoints),
        ..e_roll
    };
    for ((kind, eid), &(max_stacks, from_enemy, from_player)) in &player_effect_stacks {
        if !matches!(
            kind,
            EffectKind::DamageOverTime | EffectKind::Bleed | EffectKind::EndOfTurnDamage
        ) {
            continue;
        }
        let Some(def) = lookup_combat_effect(catalog, *kind, eid) else {
            continue;
        };
        let mut dyn_eff_taken = 0.0_f64;
        for ((k2, e2), &(stacks2, _, _)) in &player_effect_stacks {
            let Some(def2) = lookup_combat_effect(catalog, *k2, e2) else {
                continue;
            };
            for m in &def2.modifiers {
                if m.stat.stats_type == "MelvorBase:CombatEffect"
                    && m.stat.name == "PercentDamageTaken"
                    && local_ctx_str(m, "Effect").is_none_or(|target| target == eid)
                {
                    let val = m.value * stacks2;
                    if val > 0.0 {
                        dyn_eff_taken += val;
                    }
                }
            }
        }
        let eff_taken = snap.player_static_mods.static_effect_damage_taken(eid) + dyn_eff_taken;
        let max_s = (max_stacks as i64).max(1);

        let mut eval_source = |src_roll: FormulaRollInput,
                               src_stats: &LiveCombatantStats,
                               src_dt: &str| {
            let raw = match kind {
                EffectKind::DamageOverTime | EffectKind::Bleed => {
                    let per_stack = if let Some(entry) = def
                        .damage_per_proc
                        .as_ref()
                        .and_then(ParsedDamageEntry::from_json)
                    {
                        max_damage_entry(&entry, src_roll, p_roll).max(1)
                    } else if let Some(pct) = def.percent_damage_dealt_per_proc {
                        (((src_roll.last_attack_damage_dealt as f64) * pct) as i64).max(1)
                    } else {
                        1
                    };
                    per_stack.saturating_mul(max_s)
                }
                EffectKind::EndOfTurnDamage => {
                    let Some(entry) = def
                        .damage_per_turn
                        .as_ref()
                        .and_then(ParsedDamageEntry::from_json)
                    else {
                        return;
                    };
                    max_damage_entry(&entry, src_roll, p_roll)
                }
                _ => return,
            };
            if raw > 0 {
                let eff_res = p_eff.resistance_against(src_stats, src_dt);
                let mut d = (raw as f64) * (1.0 + src_stats.percent_damage_dealt);
                d *= 1.0 + p_eff.percent_damage_taken + eff_taken + p_eff.percent_damage_taken_from;
                d *= 1.0 - eff_res;
                let final_dmg = (d.max(1.0)) as i64;
                if final_dmg > worst {
                    worst = final_dmg;
                }
            }
        };

        if from_enemy {
            eval_source(e_effect_roll, &e_eff, &snap.enemy_damage_type);
        }
        if from_player {
            eval_source(p_roll, p_stats, &snap.player_damage_type);
        }
    }
    (worst, worst_player_max_hp)
}

fn hit_exceeds_health_guard(hit: i64, safe_max: f64, max_hp: i64) -> bool {
    if safe_max > 0.0 {
        hit as f64 > safe_max
    } else {
        hit >= max_hp
    }
}

fn analytical_lethal_warning(catalog: &GameCatalog, snap: &FightStaticSnapshot) -> bool {
    analytical_lethal_warning_shared(catalog, &snap.shared)
}

fn analytical_lethal_warning_shared(catalog: &GameCatalog, snap: &FightSnapshotShared) -> bool {
    // summarize_snapshot also publishes this bound. Never call set from
    // inside get_or_init on the same OnceLock.
    snap.analytical_lethal_warning
        .get()
        .copied()
        .unwrap_or_else(|| summarize_snapshot_shared(catalog, snap).lethal_oneshot_warning)
}

fn record_snapshot_lethal_warnings(
    catalog: &GameCatalog,
    snap: &FightStaticSnapshot,
    sample: &mut EncounterSample,
) {
    if !analytical_lethal_warning(catalog, snap) {
        return;
    }
    sample.lethal_oneshot_warning = true;
    if !sample.inherent_lethal_oneshot_warning {
        let inherent = match snap.food_restored_snapshot.as_deref() {
            Some(stocked) => {
                stocked.auto_eat_cfg.threshold_hp() <= 0.0
                    || stocked.auto_eat_cfg.safe_max_hit() <= 0.0
                    || analytical_lethal_warning_shared(catalog, stocked)
            }
            None => true,
        };
        sample.inherent_lethal_oneshot_warning |= inherent;
    }
}

pub fn summarize_snapshot(
    catalog: &GameCatalog,
    snap: &FightStaticSnapshot,
) -> CombatEncounterSummary {
    summarize_snapshot_shared(catalog, &snap.shared)
}

fn summarize_snapshot_shared(
    catalog: &GameCatalog,
    snap: &FightSnapshotShared,
) -> CombatEncounterSummary {
    let p_live = &snap.base_player_live;
    let e_live = &snap.base_enemy_live;

    let player_hit_chance = if e_live.immunity_from > 0.0 {
        0.0
    } else {
        compute_hit_chance(
            p_live.accuracy_rating,
            e_live.evasion_against_opp,
            p_live.flat_hit_chance,
        )
    };
    let enemy_hit_chance = if p_live.immunity_from > 0.0 {
        0.0
    } else {
        compute_hit_chance(
            e_live.accuracy_rating,
            p_live.evasion_against_opp,
            e_live.flat_hit_chance,
        )
    };

    // Player resistance against Enemy's incoming DamageType; Enemy resistance against Player's outgoing DamageType
    let player_res = p_live.resistance_against(e_live, &snap.enemy_damage_type);
    let enemy_res = e_live.resistance_against(p_live, &snap.player_damage_type);

    let player_eff_max = (((p_live.max_hit as f64)
        * (1.0 + p_live.percent_damage_dealt)
        * (1.0
            + e_live.percent_damage_taken
            + e_live.percent_damage_taken_from
            + e_live.percent_damage_taken_from_attacks)
        * (1.0 - enemy_res))
        .max(1.0)) as i64;
    let enemy_eff_max = (((e_live.max_hit as f64)
        * (1.0 + e_live.percent_damage_dealt)
        * (1.0
            + p_live.percent_damage_taken
            + p_live.percent_damage_taken_from
            + p_live.percent_damage_taken_from_attacks)
        * (1.0 - player_res))
        .max(1.0)) as i64;

    let (enemy_worst_case_hit, worst_player_max_hp) =
        compute_enemy_worst_case_bounds_shared(catalog, snap, p_live, e_live);
    let safe_max = snap
        .auto_eat_cfg
        .with_max_hp(worst_player_max_hp as f64)
        .safe_max_hit();
    let lethal_oneshot_warning =
        hit_exceeds_health_guard(enemy_worst_case_hit, safe_max, worst_player_max_hp);

    // A guild or a diagnostic query may already have derived this exact
    // matchup before the first actual hit. Reuse only the immutable bound.
    let _ = snap.analytical_lethal_warning.set(lethal_oneshot_warning);
    CombatEncounterSummary {
        target_id: snap.enemy_id.clone(),
        area_id: snap.area_id.clone(),
        player_snapshot: to_char_snapshot(
            &snap.player_style,
            &snap.player_stance,
            &snap.player_element,
            &snap.player_damage_type,
            &snap.enemy_stance,
            p_live,
        ),
        enemy_snapshot: to_char_snapshot(
            &snap.enemy_style,
            &snap.enemy_stance,
            &snap.enemy_element,
            &snap.enemy_damage_type,
            &snap.player_stance,
            e_live,
        ),
        player_hit_chance,
        enemy_hit_chance,
        player_resistance: player_res,
        enemy_resistance: enemy_res,
        player_effective_max_hit: player_eff_max,
        enemy_effective_max_hit: enemy_eff_max,
        enemy_worst_case_hit,
        auto_eat_threshold_hp: snap.auto_eat_cfg.threshold_hp(),
        auto_eat_safe_max_hit: safe_max,
        lethal_oneshot_warning,
        spawn_interval_ms: snap.spawn_interval_ms,
        spawn_interval_ticks: ms_to_ticks(snap.spawn_interval_ms),
        combat_triangle_bonus_active: snap.combat_triangle_active,
        elemental_bonus_active: snap.elemental_bonus_active,
        active_passives: snap.active_passives.clone(),
        active_area_effect_magnitude: snap.area_effect_magnitude,
        no_death_penalty: snap.no_death_penalty,
    }
}

fn to_char_snapshot(
    style: &str,
    stance: &str,
    element: &str,
    damage_type: &str,
    opp_stance: &str,
    live: &LiveCombatantStats,
) -> CombatCharacterSnapshot {
    CombatCharacterSnapshot {
        combat_style: style.to_string(),
        attack_stance: stance.to_string(),
        element: element.to_string(),
        damage_type: damage_type.to_string(),
        combat_level: live.combat_level,
        max_hitpoints: live.max_hitpoints,
        max_ward: live.max_ward,
        base_max_ward: live.base_max_ward,
        armour: live.armour,
        base_armour: live.base_armour,
        attack_interval_ms: live.attack_interval_ms,
        attack_interval_ticks: ms_to_ticks(live.attack_interval_ms),
        base_max_hit: live.base_max_hit,
        max_hit: live.max_hit,
        min_hit: live.min_hit,
        accuracy_rating: live.accuracy_rating,
        evasion_ratings: BTreeMap::from([(opp_stance.to_string(), live.evasion_against_opp)]),
        power_ratings: live.power_ratings.clone(),
        protection_ratings: live.protection_ratings.clone(),
        lifesteal: live.lifesteal,
        crit_chance: live.crit_chance,
        crit_multiplier: live.crit_multiplier,
        percent_damage_dealt: live.percent_damage_dealt,
        percent_damage_taken: live.percent_damage_taken,
        attack_damage_negation_chance: live.attack_damage_negation_chance,
        double_ward_damage_chance: live.double_ward_damage_chance,
        percent_attack_reflect: live.percent_attack_reflect,
        darkness_penalty: live.darkness_penalty,
    }
}

fn enemy_active_stances(enemy: &Enemy) -> Vec<&str> {
    let mut stances: Vec<&str> = Vec::new();
    for stance in &enemy.stances {
        if stance.weight.is_finite()
            && stance.weight > 0.0
            && !stances.contains(&stance.stance_id.as_str())
        {
            stances.push(stance.stance_id.as_str());
        }
    }
    if stances.is_empty() {
        stances.push(
            enemy
                .stances
                .first()
                .map_or("MelvorBase:Stab", |s| s.stance_id.as_str()),
        );
    }
    stances
}

pub(crate) fn is_worse_encounter_summary(
    cand: &CombatEncounterSummary,
    cur: &CombatEncounterSummary,
) -> bool {
    if cand.lethal_oneshot_warning != cur.lethal_oneshot_warning {
        return cand.lethal_oneshot_warning;
    }
    let damage_margin = |summary: &CombatEncounterSummary| {
        let limit = if summary.auto_eat_safe_max_hit > 0.0 {
            summary.auto_eat_safe_max_hit
        } else {
            summary.player_snapshot.max_hitpoints.saturating_sub(1) as f64
        };
        limit - summary.enemy_worst_case_hit as f64
    };
    match damage_margin(cand).total_cmp(&damage_margin(cur)) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => {
            cand.enemy_worst_case_hit
                .cmp(&cur.enemy_worst_case_hit)
                .then_with(|| {
                    cur.enemy_snapshot
                        .attack_stance
                        .cmp(&cand.enemy_snapshot.attack_stance)
                })
                == std::cmp::Ordering::Greater
        }
    }
}

pub(crate) fn build_worst_snapshot_and_summary_with_cfg(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: Option<&str>,
    cfg: &CombatSimConfig,
) -> Option<(FightStaticSnapshot, CombatEncounterSummary)> {
    let enemy = catalog.enemies.get(enemy_id)?;
    let resolved_area = area_id.or_else(|| find_enemy_area(catalog, enemy_id));
    let is_dungeon = resolved_area.is_some_and(|aid| catalog.dungeons.contains_key(aid));
    let mask = ActiveConsumableMask::initial(catalog, profile, loadout, cfg);
    let mut worst: Option<(FightStaticSnapshot, CombatEncounterSummary)> = None;
    for stance_id in enemy_active_stances(enemy) {
        let snap = build_fight_snapshot(
            catalog,
            profile,
            loadout,
            &mask,
            enemy,
            stance_id,
            resolved_area,
            is_dungeon,
            cfg,
        );
        let sum = summarize_snapshot(catalog, &snap);
        if worst
            .as_ref()
            .is_none_or(|(_, cur)| is_worse_encounter_summary(&sum, cur))
        {
            worst = Some((snap, sum));
        }
    }
    worst
}

/// Builds an analytical [`CombatEncounterSummary`] for `(profile, loadout, enemy_id, area_id)`.
pub fn build_encounter_summary(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: Option<&str>,
    fighting_slayer_task: bool,
) -> Option<CombatEncounterSummary> {
    let cfg = CombatSimConfig {
        fighting_slayer_task,
        collect_stat_provenance: false,
        ..CombatSimConfig::default()
    };
    let synced_profile = profile_with_combat_loadout(profile, loadout, None);
    build_worst_snapshot_and_summary_with_cfg(
        catalog,
        synced_profile.as_ref(),
        loadout,
        enemy_id,
        area_id,
        &cfg,
    )
    .map(|(_, sum)| sum)
}

// ==================== Turn Action State Machine (`CharacterComponent`) ====================

#[derive(Debug, Clone)]
enum TurnActionState {
    Attack {
        attack: TurnAttack,
        turn_id: u64,
        is_executing: bool,
        is_started: bool,
        hit_timer: CombatTickTimer,
        current_hit_index: usize,
        current_hit_count: u32,
        total_attack_count: u32,
        total_hit_count: u32,
    },
    Stunned {
        turn_id: u64,
        turns_left: i64,
        is_executing: bool,
    },
}

impl TurnActionState {
    fn active_hit_timer(&mut self) -> Option<&mut CombatTickTimer> {
        match self {
            Self::Attack {
                hit_timer,
                is_executing: true,
                ..
            } => Some(hit_timer),
            _ => None,
        }
    }

    fn turn_id(&self) -> u64 {
        match self {
            Self::Attack { turn_id, .. } | Self::Stunned { turn_id, .. } => *turn_id,
        }
    }

    fn is_executing(&self) -> bool {
        match self {
            Self::Attack { is_executing, .. } | Self::Stunned { is_executing, .. } => *is_executing,
        }
    }

    fn set_executing(&mut self, val: bool) {
        match self {
            Self::Attack { is_executing, .. } | Self::Stunned { is_executing, .. } => {
                *is_executing = val;
            }
        }
    }

    fn is_started_attack(&self) -> bool {
        matches!(
            self,
            Self::Attack {
                is_started: true,
                ..
            }
        )
    }
}

// ==================== Encounter Sample (Shared with MicroBracketCache) ====================

impl EncounterSample {
    #[inline]
    pub(crate) fn item_consumed(&self, item_id: &str) -> u64 {
        if self.use_flat_items {
            return self
                .flat_items
                .iter()
                .find(|(k, _, _)| k.len() == item_id.len() && k == item_id)
                .map_or(0, |(_, c, _)| *c);
        }
        self.items_consumed.get(item_id).copied().unwrap_or(0)
    }

    #[cfg(feature = "verify-stat-selection")]
    #[inline]
    pub(crate) fn item_required(&self, item_id: &str) -> u64 {
        if self.use_flat_items {
            return self
                .flat_items
                .iter()
                .find(|(k, _, _)| k.len() == item_id.len() && k == item_id)
                .map_or(0, |(_, _, r)| *r);
        }
        self.required_items.get(item_id).copied().unwrap_or(0)
    }

    #[inline]
    pub(crate) fn require_item(&mut self, item_id: &str, need: u64) {
        if need == 0 {
            return;
        }
        if self.use_flat_items {
            if let Some((_, c, r)) = self
                .flat_items
                .iter_mut()
                .find(|(k, _, _)| k.len() == item_id.len() && k == item_id)
            {
                let needed = c.saturating_add(need);
                if needed > *r {
                    *r = needed;
                }
            } else {
                self.flat_items.push((item_id.to_owned(), 0, need));
            }
            return;
        }
        let needed = self.item_consumed(item_id).saturating_add(need);
        if let Some(peak) = self.required_items.get_mut(item_id) {
            if needed > *peak {
                *peak = needed;
            }
        } else {
            self.required_items.insert(item_id.to_owned(), needed);
        }
    }

    #[inline]
    pub(crate) fn record_item_consumed(&mut self, item_id: &str, qty: u64) {
        if qty == 0 {
            return;
        }
        self.item_consume_gen = self.item_consume_gen.wrapping_add(1);
        if self.use_flat_items {
            if let Some((_, c, _)) = self
                .flat_items
                .iter_mut()
                .find(|(k, _, _)| k.len() == item_id.len() && k == item_id)
            {
                *c = c.saturating_add(qty);
            } else {
                self.flat_items.push((item_id.to_owned(), qty, 0));
            }
            return;
        }
        if let Some(cur) = self.items_consumed.get_mut(item_id) {
            *cur = cur.saturating_add(qty);
        } else {
            self.items_consumed.insert(item_id.to_owned(), qty);
        }
    }

    pub(crate) fn flush_flat_items(&mut self) {
        if !self.use_flat_items {
            return;
        }
        self.use_flat_items = false;
        for (id, consumed, required) in self.flat_items.drain(..) {
            if consumed > 0 {
                if let Some(cur) = self.items_consumed.get_mut(id.as_str()) {
                    *cur = cur.saturating_add(consumed);
                } else {
                    self.items_consumed.insert(id.clone(), consumed);
                }
            }
            if required > 0 {
                if let Some(peak) = self.required_items.get_mut(id.as_str()) {
                    if required > *peak {
                        *peak = required;
                    }
                } else {
                    self.required_items.insert(id, required);
                }
            }
        }
    }

    #[inline]
    pub(crate) fn require_prayer(&mut self, need: u64) {
        if need == 0 {
            return;
        }
        self.required_prayer_points = self
            .required_prayer_points
            .max(self.prayer_points_consumed.saturating_add(need));
    }

    /// Reuse fight timing, never the particular drops from the warm-up pool.
    pub(super) fn roll_loot(
        &mut self,
        catalog: &GameCatalog,
        pool: &DropPool,
        bank: &mut crate::stats::BankCapacity,
        rng: &mut Xoshiro256PlusPlus,
    ) {
        let Some([items, buriable, currency]) = self.loot_chances else {
            return;
        };
        self.items_looted.clear();
        self.currency_looted.clear();
        roll_drops(
            Some(bank),
            catalog,
            pool,
            items,
            buriable,
            currency,
            &mut self.items_looted,
            &mut self.currency_looted,
            rng,
        );
    }

    /// Zero-clone drop rolling into reusable scratch maps for bootstrapped encounters.
    pub(super) fn roll_loot_into(
        &self,
        catalog: &GameCatalog,
        pool: &DropPool,
        bank: &mut crate::stats::BankCapacity,
        items_out: &mut BTreeMap<String, u64>,
        currency_out: &mut BTreeMap<String, u64>,
        rng: &mut Xoshiro256PlusPlus,
    ) -> bool {
        let Some([items, buriable, currency]) = self.loot_chances else {
            return false;
        };
        items_out.clear();
        currency_out.clear();
        roll_drops(
            Some(bank),
            catalog,
            pool,
            items,
            buriable,
            currency,
            items_out,
            currency_out,
            rng,
        );
        true
    }
}

/// Complete literal-tick outcome of a single encounter (1 enemy kill/death or 1 dungeon clear/death).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EncounterSample {
    #[serde(skip)]
    pub(super) starting_hp: Option<f64>,
    /// Actual wave selections, including kills before a partial clear.
    #[serde(skip)]
    pub(super) dungeon_enemy_kills: BTreeMap<String, u64>,
    #[serde(skip)]
    pub(super) lethal_oneshot_warning: bool,
    #[serde(skip)]
    pub(super) inherent_lethal_oneshot_warning: bool,
    /// Per-encounter modifiers at the instant the reward was earned.
    #[serde(skip)]
    pub(super) loot_chances: Option<[f64; 3]>,
    /// Total per-item actual consumption during this encounter (food + ammo + runes + consumables),
    /// used internally to compose peak `required_items` under a single shared item budget.
    #[serde(skip)]
    pub(crate) items_consumed: BTreeMap<String, u64>,
    #[serde(skip)]
    pub(super) item_consume_gen: u64,
    #[serde(skip)]
    pub(crate) use_flat_items: bool,
    #[serde(skip)]
    pub(crate) flat_items: Vec<(String, u64, u64)>,
    pub elapsed_ticks: u64,
    pub survived: bool,
    pub kills: u64,
    pub dungeon_clears: u64,
    pub lethal_oneshot_death: bool,
    pub food_exhaustion_death: bool,
    pub stalled_cannot_attack: bool,
    pub auto_eat_triggers: u64,
    pub food_eaten: u64,
    pub food_consumed: u64,
    /// Peak starting stock needed to fund each Auto-Eat batch before preservation.
    #[serde(default)]
    pub food_required: u64,
    pub prayer_points_consumed: u64,
    /// Peak starting prayer points needed across payment attempts (before preservation)
    /// and active-prayer retention events during this encounter.
    #[serde(default)]
    pub required_prayer_points: u64,
    pub runes_consumed: BTreeMap<String, u64>,
    pub ammo_consumed: u64,
    pub consumables_consumed: BTreeMap<String, u64>,
    /// Peak starting stock needed per item ID (food, ammo, runes, consumables) across
    /// payment attempts (before preservation) and active-slot retention events.
    #[serde(default)]
    pub required_items: BTreeMap<String, u64>,
    pub items_looted: BTreeMap<String, u64>,
    pub currency_looted: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub items_lost_on_death: BTreeMap<String, u64>,
    pub xp_gained: BTreeMap<String, f64>,
    pub player_attacks_performed: u64,
    pub player_hits_landed: u64,
    pub player_crits: u64,
    pub enemy_attacks_performed: u64,
    pub enemy_hits_landed: u64,
    pub total_damage_dealt_to_enemy: u64,
    pub total_damage_taken_by_player: u64,
    pub total_lifesteal_healed: u64,
    pub total_effect_healing: u64,
    pub total_reflect_damage: u64,
    pub effects_applied: BTreeMap<String, u64>,
}

impl EncounterSample {
    fn add_xp(&mut self, skill_id: &str, amount: f64) {
        if let Some(total) = self.xp_gained.get_mut(skill_id) {
            *total += amount;
        } else {
            self.xp_gained.insert(skill_id.to_owned(), amount);
        }
    }
}

// ==================== Mutable Combat Session State ====================

type CachedLiveStats = Vec<(CachedDynamicCharMods, Arc<LiveCombatantStats>)>;

#[derive(Default)]
struct LiveStatsCache {
    snapshot: Option<Arc<FightSnapshotShared>>,
    player: CachedLiveStats,
    enemy: CachedLiveStats,
}

impl LiveStatsCache {
    fn compute_fast(
        &mut self,
        catalog: &GameCatalog,
        snap: &FightStaticSnapshot,
        side: CombatSide,
        mods: &FastDynamicCharModsRef<'_>,
    ) -> Arc<LiveCombatantStats> {
        if mods.is_empty() {
            return match side {
                CombatSide::Player => Arc::clone(&snap.base_player_live),
                CombatSide::Enemy => Arc::clone(&snap.base_enemy_live),
            };
        }
        if self
            .snapshot
            .as_ref()
            .is_none_or(|current| !Arc::ptr_eq(current, &snap.shared))
        {
            self.snapshot = Some(Arc::clone(&snap.shared));
            self.player.clear();
            self.enemy.clear();
        }
        let (cache, levels, stats, static_mods, style, stance, opponent, darkness) = match side {
            CombatSide::Player => (
                &mut self.player,
                &snap.player_base_levels,
                &snap.player_base_stats,
                &snap.player_static_mods,
                &snap.player_style,
                &snap.player_stance,
                &snap.enemy_stance,
                snap.area_darkness,
            ),
            CombatSide::Enemy => (
                &mut self.enemy,
                &snap.enemy_base_levels,
                &snap.enemy_base_stats,
                &snap.enemy_static_mods,
                &snap.enemy_style,
                &snap.enemy_stance,
                &snap.player_stance,
                0,
            ),
        };
        if let Some((_, stats)) = cache.iter().find(|(known, _)| mods.matches(known)) {
            return Arc::clone(stats);
        }
        let d_mods = mods.to_dynamic_char_mods();
        let updated = Arc::new(compute_live_stats(
            catalog,
            levels,
            stats,
            static_mods,
            &d_mods,
            style,
            stance,
            opponent,
            &snap.relevant_damage_types,
            darkness,
            side == CombatSide::Enemy,
        ));
        // Effect stacks can generate many combinations over long sessions.
        // Bound memory while retaining recurring combinations for common turn effects.
        if cache.len() == 8 {
            cache.remove(0);
        }
        cache.push((mods.to_owned_cached(), Arc::clone(&updated)));
        updated
    }
}

/// Session-local cached handle for the most recently resolved stationary bracket
/// (including negative `None` entries) to skip per-kill hashing and lock acquisitions.
pub(super) struct CachedBracketHandle {
    pub(super) cache_id: u64,
    pub(super) clear_epoch: u64,
    pub(super) target_id: String,
    pub(super) area_id: Option<String>,
    pub(super) is_dungeon: bool,
    pub(super) populate_bracket_cache: bool,
    pub(super) cfg_key: u64,
    pub(super) fighting_slayer_task: bool,
    pub(super) slayer_master_id: Option<String>,
    pub(super) levels: (u32, u32, u32, u32, u32, u32, u32, u32),
    pub(super) entry: Option<std::sync::Arc<super::cache::MicroBracketEntry>>,
}

/// Persistent player combat inventory, health, XP, and consumable state carried across fights
/// in a single trial (single enemy, Dungeon waves, or Slayer Master task loop).
pub(crate) type SnapshotCacheKey = (String, String, Option<String>, bool, bool, Option<String>);

pub struct CombatSessionState {
    pub(super) bank: crate::stats::BankCapacity,
    live_stats_cache: LiveStatsCache,
    pub(super) guild: Option<Box<super::guild::Tracker>>,
    level_goal: Option<(String, f64)>,
    pub(super) level_goal_reached: bool,
    pub profile: PlayerProfile,
    pub base_loadout: SkillLoadout,
    pub mask: ActiveConsumableMask,
    pub auto_eat: AutoEatState,
    pub hp_initialized: bool,
    pub prayer_points_remaining: u64,
    /// Authoritative mutable consumable/item stock map for the entire session (never resurrected
    /// from `owned_pool.bank_quantities` once depleted).
    pub item_stocks: BTreeMap<String, u64>,
    /// Tracks whether `item_stocks` has changes not yet flushed into `self.profile.owned_pool`.
    pub(super) profile_stocks_dirty: bool,
    /// Tracks which item IDs have already had an explicit `quantity_override` seeded once so
    /// switching loadouts back and forth in Slayer never resets depleted overrides.
    pub initialized_override_items: BTreeSet<String>,
    pub(super) loot_kinds: rustc_hash::FxHashMap<String, super::food::LootKind>,
    /// Tracks whether the initial unmodified imbuement activation check has been recorded
    /// for the current session or Slayer loadout switch.
    pub(crate) imbuement_activation_checked: bool,
    pub player_effects: CombatEffectsStore,
    pub milestones: Vec<LevelMilestone>,
    pub elapsed_ticks: u64,
    pub kills_so_far: u64,
    pub active_astrology_bonus_event: Option<ActiveAstrologyBonusEvent>,
    pub active_rare_bonus_event: Option<ActiveRareBonusEvent>,
    pub rare_event_timer_ticks: u64,
    pub snapshot_cache: BTreeMap<SnapshotCacheKey, FightStaticSnapshot>,
    /// Split env vs effective-loadout hashes so mask/consumable changes avoid rehashing `hash_env`.
    pub(super) cached_env_hash: std::cell::Cell<Option<(u64, u64)>>,
    pub(super) cached_loadout_hash: std::cell::Cell<Option<u64>>,
    pub(super) cached_bracket_handle: std::cell::RefCell<Option<CachedBracketHandle>>,
    /// Tracks `(oldest_qty, latest_qty)` for items whose `owned_pool` quantities were updated
    /// by `flush_profile_stocks()` since the last `qty_gates` check in `MicroBracketCache`, so
    /// crossing a `quantity > 1` `EquipmentItemEquipped`/`ToolbeltItemEquipped` threshold cannot
    /// be hidden by an intermediate flush before cache lookup.
    pub(super) pending_qty_gate_deltas: rustc_hash::FxHashMap<String, (u64, u64)>,
    qty_gates: SessionQtyGateCache,
}

impl CombatSessionState {
    #[inline]
    pub(super) fn guild_done(&self) -> bool {
        self.guild.as_ref().is_some_and(|t| t.done())
    }

    pub fn new(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        initial_max_hp: i64,
        cfg: &CombatSimConfig,
    ) -> Self {
        let mut working_profile = profile.clone();
        // Sync simulated combat loadout onto `working_profile` so EquipmentItemEquipped,
        // ToolbeltItemEquipped, and CharacterUsingCombatStyle gates evaluate against `loadout`.
        working_profile
            .skill_loadouts
            .insert("MelvorBase:Combat".to_string(), loadout.clone());
        // Ensure skill XP is initialized cleanly for all combat skills so dynamic level-ups track accurately
        for sid in [
            "MelvorBase:Attack",
            "MelvorBase:Strength",
            "MelvorBase:Defence",
            "MelvorBase:Hitpoints",
            "MelvorBase:Ranged",
            "MelvorBase:Magic",
            "MelvorBase:Prayer",
            "MelvorBase:Slayer",
        ] {
            let entry = match working_profile.skills.get_mut(sid) {
                Some(entry) => entry,
                None => working_profile.skills.entry(sid.to_owned()).or_default(),
            };
            if entry.level == 0 {
                entry.level = 1;
            }
            let min_xp = standard_xp_for_level(entry.level);
            if entry.xp < min_xp {
                entry.xp = min_xp;
            }
        }

        let prayer_pts = working_profile
            .owned_pool
            .currency("MelvorBase:PrayerPoints")
            .max(0) as u64;

        // Sparse mutable consumable stock overlay (falls back to `working_profile.owned_pool`).
        let mut item_stocks = BTreeMap::new();
        let mut profile_stocks_dirty = false;
        let mut initialized_override_items = BTreeSet::new();
        let mut seed_override = |c: &ConsumableSlotConfig| {
            if c.enabled && c.depletion_mode == DepletionMode::Deplete {
                initialized_override_items.insert(c.item_id.clone());
                if let Some(ov) = c.quantity_override {
                    item_stocks.insert(c.item_id.clone(), ov);
                    profile_stocks_dirty = true;
                }
            }
        };
        if let Some(food) = &loadout.food {
            seed_override(food);
        }
        if let Some(ammo) = &loadout.ammo {
            seed_override(ammo);
        }
        if let Some(pot) = &loadout.potion {
            seed_override(pot);
        }
        for c in loadout.extra_consumables.values() {
            seed_override(c);
        }
        for item_id in loadout.equipment.values() {
            initialized_override_items.insert(item_id.clone());
        }
        for item_id in loadout.toolbelt.values() {
            initialized_override_items.insert(item_id.clone());
        }

        if profile_stocks_dirty {
            for (item_id, &rem) in &item_stocks {
                working_profile
                    .owned_pool
                    .set_consumable_quantity(item_id, rem);
                if rem == 0 {
                    working_profile.owned_pool.set_bank_quantity(item_id, 0);
                }
            }
            profile_stocks_dirty = false;
        }

        let food_stock = loadout.food.as_ref().map_or(0, |f| {
            item_stocks
                .get(&f.item_id)
                .copied()
                .unwrap_or_else(|| working_profile.owned_pool.consumable_quantity(&f.item_id))
        });
        let mask = ActiveConsumableMask::initial_from_stocks(
            catalog,
            &working_profile,
            loadout,
            &item_stocks,
            prayer_pts,
            cfg,
        );

        let active_astrology_bonus_event = working_profile
            .active_astrology_bonus_event
            .clone()
            .filter(|e| e.is_activated && e.charges_left > 0);
        let rare_event_timer_ticks =
            crate::skills::events::timer(&working_profile, "MelvorBase:Combat");
        let active_rare_bonus_event = working_profile
            .active_rare_bonus_events
            .get("MelvorBase:Combat")
            .cloned()
            .filter(|e| e.is_activated && e.charges_left > 0);

        Self {
            level_goal: None,
            level_goal_reached: false,
            bank: crate::stats::BankCapacity::new(catalog, profile),
            profile: working_profile,
            base_loadout: loadout.clone(),
            mask,
            auto_eat: AutoEatState::new(initial_max_hp.max(1) as f64, food_stock),
            hp_initialized: false,
            prayer_points_remaining: prayer_pts,
            item_stocks,
            profile_stocks_dirty,
            initialized_override_items,
            loot_kinds: Default::default(),
            imbuement_activation_checked: false,
            player_effects: CombatEffectsStore::default(),
            milestones: Vec::new(),
            elapsed_ticks: 0,
            kills_so_far: 0,
            active_astrology_bonus_event,
            active_rare_bonus_event,
            rare_event_timer_ticks,
            snapshot_cache: BTreeMap::new(),
            live_stats_cache: LiveStatsCache::default(),
            guild: None,
            cached_env_hash: std::cell::Cell::new(None),
            cached_loadout_hash: std::cell::Cell::new(None),
            cached_bracket_handle: std::cell::RefCell::new(None),
            pending_qty_gate_deltas: rustc_hash::FxHashMap::default(),
            qty_gates: None,
        }
    }

    /// Advances the `RareEventsComponent` 60-second (`3,600` ticks) timer while active in combat,
    /// draining `CombatAurora` charges and invalidating snapshots cleanly on exhaustion.
    pub fn advance_rare_event_timer(&mut self, ticks: u64) -> bool {
        if self.active_rare_bonus_event.is_none() || ticks == 0 {
            return false;
        }
        self.rare_event_timer_ticks += ticks;
        let fires = self.rare_event_timer_ticks / RARE_EVENT_TIMER_TICKS;
        if fires == 0 {
            return false;
        }
        self.rare_event_timer_ticks %= RARE_EVENT_TIMER_TICKS;
        let mut depleted = false;
        if let Some(active) = self.active_rare_bonus_event.as_mut() {
            active.charges_left = (active.charges_left - fires as i64).max(0);
            if active.charges_left == 0 {
                depleted = true;
            }
        }
        if depleted {
            self.active_rare_bonus_event = None;
            self.profile
                .active_rare_bonus_events
                .remove("MelvorBase:Combat");
            self.invalidate_snapshots();
            true
        } else {
            if let Some(active) = &self.active_rare_bonus_event {
                self.profile
                    .active_rare_bonus_events
                    .insert("MelvorBase:Combat".to_string(), active.clone());
            }
            false
        }
    }

    pub fn invalidate_snapshots(&mut self) {
        self.snapshot_cache.clear();
        self.cached_env_hash.set(None);
        self.cached_loadout_hash.set(None);
        self.cached_bracket_handle.borrow_mut().take();
        self.pending_qty_gate_deltas.clear();
    }

    /// Invalidates loadout/mask-dependent snapshots and bracket keys while preserving `cached_env_hash`.
    pub(crate) fn invalidate_loadout_snapshots(&mut self) {
        self.snapshot_cache.clear();
        self.cached_loadout_hash.set(None);
        self.cached_bracket_handle.borrow_mut().take();
    }

    /// Returns `true` if any configured, eligible supply on `base_loadout` is currently
    /// missing or deactivated in `mask` (so cached stationary brackets must not hide shortfall).
    pub(crate) fn has_missing_configured_supply(
        &self,
        catalog: &GameCatalog,
        cfg: &CombatSimConfig,
    ) -> bool {
        if !self.mask.depleted_items.is_empty() {
            return true;
        }
        if !self.mask.food_active
            && self
                .base_loadout
                .food
                .as_ref()
                .is_some_and(slot_is_configured)
        {
            return true;
        }
        if !self.mask.potion_active
            && self
                .base_loadout
                .potion
                .as_ref()
                .is_some_and(slot_is_configured)
        {
            return true;
        }
        if !self.mask.ammo_active
            && (self
                .base_loadout
                .ammo
                .as_ref()
                .is_some_and(slot_is_configured)
                || self.base_loadout.equipment.contains_key("MelvorBase:Ammo")
                || resolved_loadout_ammo_id(catalog, &self.base_loadout).is_some())
        {
            return true;
        }
        let synced_profile = profile_with_combat_loadout(&self.profile, &self.base_loadout, None);
        if !self.mask.imbuement_active
            && let Some(imb) = self
                .base_loadout
                .magic_imbuement
                .as_ref()
                .and_then(|id| catalog.imbuements.get(id))
        {
            let (_, _, _, weapon_elements) = configured_weapon_elements(
                catalog,
                synced_profile.as_ref(),
                &self.base_loadout,
                cfg,
            );
            let el_ok =
                weapon_elements.is_empty() || weapon_elements.iter().any(|el| el == &imb.element);
            let req_ok = cfg.ignore_unlock_requirements
                || imb.unlock_requirements.is_empty()
                || evaluate_requirements(
                    &imb.unlock_requirements,
                    synced_profile.as_ref(),
                    catalog,
                )
                .is_unlocked();
            if el_ok && req_ok {
                return true;
            }
        }
        let mut selected = BTreeSet::new();
        for (slot, prayer_id) in &self.base_loadout.prayers {
            if crate::stats::prayer_is_eligible(
                catalog,
                synced_profile.as_ref(),
                slot,
                prayer_id,
                cfg.ignore_unlock_requirements,
            ) && selected.insert(prayer_id.as_str())
                && !self.mask.active_prayer_slots.contains(slot)
            {
                return true;
            }
        }
        false
    }

    pub fn stock_of(&self, item_id: &str) -> u64 {
        self.item_stocks
            .get(item_id)
            .copied()
            .unwrap_or_else(|| self.profile.owned_pool.consumable_quantity(item_id))
    }

    pub(crate) fn flush_profile_stocks(&mut self) {
        if !self.profile_stocks_dirty {
            return;
        }
        self.profile_stocks_dirty = false;
        let mut crossed_zero_boundary = false;
        for (item_id, &rem) in &self.item_stocks {
            let old = self.profile.owned_pool.consumable_quantity(item_id);
            if old != rem {
                if (old > 0) != (rem > 0) {
                    crossed_zero_boundary = true;
                }
                self.pending_qty_gate_deltas
                    .entry(item_id.clone())
                    .and_modify(|(_, latest)| *latest = rem)
                    .or_insert((old, rem));
            }
            self.profile
                .owned_pool
                .set_consumable_quantity(item_id, rem);
            if rem == 0 {
                self.profile.owned_pool.set_bank_quantity(item_id, 0);
            }
        }
        if crossed_zero_boundary {
            // Crossing 0 <-> >0 can change `is_farming_consumable_active` in `hash_env`
            // (for shared `MelvorBase:Farming` Deplete consumables) and `quantity >= 1`
            // item-equipped gates, so invalidate all cached snapshots and env/bracket state.
            self.invalidate_snapshots();
        }
    }

    /// Updates authoritative `item_stocks` lazily (flushed into `self.profile.owned_pool`
    /// only before snapshot rebuilds or external `session.profile` reads). Also marks `item_id`
    /// in `initialized_override_items` so a late loadout switch can never overwrite mutated live stock.
    pub fn sync_pool_stock(&mut self, item_id: &str, rem: u64) {
        if !self.initialized_override_items.contains(item_id) {
            self.initialized_override_items.insert(item_id.to_string());
        }
        let prev = self
            .item_stocks
            .get(item_id)
            .copied()
            .unwrap_or_else(|| self.profile.owned_pool.consumable_quantity(item_id));
        if (prev > 0) != (rem > 0) {
            // Crossing 0 <-> >0 can flip `is_farming_consumable_active` in `hash_env`
            // and `quantity >= 1` item-equipped gates, so invalidate cached snapshots and
            // env/bracket state immediately without forcing hot-path flushes on other decrements.
            self.invalidate_snapshots();
        }
        if let Some(slot) = self.item_stocks.get_mut(item_id) {
            if *slot != rem {
                *slot = rem;
                self.profile_stocks_dirty = true;
            }
        } else {
            self.item_stocks.insert(item_id.to_string(), rem);
            self.profile_stocks_dirty = true;
        }
    }

    /// Marks every item referenced by `loadout` as already initialized so a late Slayer
    /// loadout switch (e.g. to a previously skipped enemy with `quantity_override: Some(0)`)
    /// can never clobber starting or live stocks of shared items.
    pub fn mark_loadout_items_initialized(&mut self, loadout: &SkillLoadout) {
        if let Some(f) = &loadout.food
            && f.enabled
        {
            self.initialized_override_items.insert(f.item_id.clone());
        }
        if let Some(a) = &loadout.ammo
            && a.enabled
        {
            self.initialized_override_items.insert(a.item_id.clone());
        }
        if let Some(p) = &loadout.potion
            && p.enabled
        {
            self.initialized_override_items.insert(p.item_id.clone());
        }
        for c in loadout.extra_consumables.values() {
            if c.enabled {
                self.initialized_override_items.insert(c.item_id.clone());
            }
        }
        for item_id in loadout.equipment.values() {
            self.initialized_override_items.insert(item_id.clone());
        }
        for item_id in loadout.toolbelt.values() {
            self.initialized_override_items.insert(item_id.clone());
        }
    }

    /// Seeds an active Deplete loadout slot's `quantity_override` into `item_stocks` at most ONCE per session.
    pub fn seed_override_stock_once(&mut self, slot: &ConsumableSlotConfig) {
        if slot.enabled
            && slot.depletion_mode == DepletionMode::Deplete
            && let Some(ov) = slot.quantity_override
            && self.initialized_override_items.insert(slot.item_id.clone())
        {
            self.sync_pool_stock(&slot.item_id, ov);
        }
    }

    pub fn consume_stock(&mut self, item_id: &str, qty: u64, mode: DepletionMode) -> bool {
        if mode != DepletionMode::Deplete {
            return true;
        }
        let cur = self.stock_of(item_id);
        if cur < qty {
            return false;
        }
        let rem = cur - qty;
        self.bank.consume(item_id, qty);
        self.sync_pool_stock(item_id, rem);
        true
    }

    /// Keep immediate wallet visibility for cost trackers without allocating
    /// a currency ID on every attack. Prayer Points has no legacy alias.
    pub(super) fn pay_prayer_points(&mut self, amount: u64) {
        const ID: &str = "MelvorBase:PrayerPoints";
        self.prayer_points_remaining = self.prayer_points_remaining.saturating_sub(amount);
        let balance = self.prayer_points_remaining as i64;
        let pool = &mut self.profile.owned_pool;
        if let Some(points) = pool.currencies.get_mut(ID) {
            *points = balance;
        } else {
            pool.set_currency(ID, balance);
        }
    }

    // Frozen snapshots still accumulate XP. Keep the stop threshold separate from
    // the levels used to build combat stats and resolve unlocks.
    pub(super) fn set_level_goal(
        &mut self,
        skill: &str,
        level: u32,
        cfg: &CombatSimConfig,
    ) -> bool {
        if skill.is_empty() || !(1..=cfg.skill_level_cap).contains(&level) {
            return false;
        }
        let threshold = standard_xp_for_level(level);
        if !threshold.is_finite() {
            return false;
        }
        self.level_goal_reached = self.profile.skill_level(skill) >= level
            || self
                .profile
                .skills
                .get(skill)
                .is_some_and(|s| s.xp >= threshold);
        self.level_goal = Some((skill.to_owned(), threshold));
        true
    }

    pub(super) fn would_reach_goal(&self, skill: &str, xp: f64) -> bool {
        self.level_goal
            .as_ref()
            .is_some_and(|(id, threshold)| id == skill && xp >= *threshold)
    }

    pub(super) fn can_train(
        &mut self,
        catalog: &GameCatalog,
        enemy: &Enemy,
        area: Option<&str>,
        dungeon: bool,
        cfg: &CombatSimConfig,
        skill: &str,
    ) -> bool {
        let stance = enemy
            .stances
            .first()
            .map_or("MelvorBase:Stab", |s| s.stance_id.as_str());
        let snap = self.get_or_build_snapshot(catalog, enemy, stance, area, dungeon, cfg);
        snap.player_damage_xp_rates
            .iter()
            .any(|(id, base, flat, pct)| id == skill && *pct > -1.0 && (*base > 0.0 || *flat > 0.0))
            || (skill == "MelvorBase:Prayer"
                && snap
                    .player_prayers
                    .iter()
                    .any(|p| p.active && p.base_cost > 0))
    }

    pub fn award_skill_xp(&mut self, skill_id: &str, amount: f64, cfg: &CombatSimConfig) -> bool {
        if amount <= 0.0 || !amount.is_finite() {
            return false;
        }
        let entry = match self.profile.skills.get_mut(skill_id) {
            Some(entry) => entry,
            None => self.profile.skills.entry(skill_id.to_owned()).or_default(),
        };
        if entry.level == 0 {
            entry.level = 1;
        }
        entry.xp += amount;
        self.level_goal_reached |= self
            .level_goal
            .as_ref()
            .is_some_and(|(id, threshold)| id == skill_id && entry.xp >= *threshold);
        if cfg.progression_mode == ProgressionMode::Dynamic
            && entry.level < cfg.skill_level_cap
            && entry.xp >= standard_xp_for_level(entry.level + 1)
        {
            let new_lvl = standard_level_from_xp(entry.xp, cfg.skill_level_cap);
            if new_lvl > entry.level {
                let old_lvl = entry.level;
                entry.level = new_lvl;
                self.milestones.push(LevelMilestone {
                    kind: MilestoneKind::SkillLevel,
                    target_id: skill_id.to_string(),
                    label: format!("{skill_id} reached level {new_lvl}"),
                    old_value: old_lvl,
                    new_value: new_lvl,
                    elapsed_hours: (self.elapsed_ticks as f64) / (TICKS_PER_SECOND * 3600.0),
                    at_action: self.kills_so_far,
                });
                self.invalidate_snapshots();
                return true;
            }
        }
        false
    }

    fn qty_gates_for(
        &mut self,
        catalog: &GameCatalog,
    ) -> Arc<rustc_hash::FxHashMap<String, Vec<u64>>> {
        let id = catalog.identity.downgrade();
        if let Some((weak, map)) = &self.qty_gates
            && weak.upgrade().is_some()
            && std::sync::Weak::ptr_eq(weak, &id)
        {
            return Arc::clone(map);
        }
        let built = session_qty_gates_for(catalog);
        self.qty_gates = Some((id, Arc::clone(&built)));
        built
    }

    pub fn get_or_build_snapshot(
        &mut self,
        catalog: &GameCatalog,
        enemy: &Enemy,
        enemy_stance_id: &str,
        area_id: Option<&str>,
        is_dungeon: bool,
        cfg: &CombatSimConfig,
    ) -> FightStaticSnapshot {
        if !self.snapshot_cache.is_empty()
            && (self.profile_stocks_dirty || !self.pending_qty_gate_deltas.is_empty())
        {
            let qty_gates = self.qty_gates_for(catalog);
            let crossed = !qty_gates.is_empty()
                && (self
                    .pending_qty_gate_deltas
                    .iter()
                    .any(|(item_id, &(old, latest))| {
                        qty_gates.get(item_id).is_some_and(|thresholds| {
                            let cur = self.item_stocks.get(item_id).copied().unwrap_or(latest);
                            thresholds.iter().any(|&q| (old >= q) != (cur >= q))
                        })
                    })
                    || (self.profile_stocks_dirty
                        && self.item_stocks.iter().any(|(item_id, &rem)| {
                            qty_gates.get(item_id).is_some_and(|thresholds| {
                                let old = self.profile.owned_pool.consumable_quantity(item_id);
                                thresholds.iter().any(|&q| (old >= q) != (rem >= q))
                            })
                        })));
            if crossed {
                self.invalidate_snapshots();
            }
        }
        let eff_slayer = cfg.fighting_slayer_task;
        let eff_master = eff_slayer
            .then_some(cfg.slayer_master_id.as_deref())
            .flatten();
        // Repeated encounters with one enemy need no owned lookup strings.
        if let Some(((id, stance, area, dungeon, sl_task, sl_master), snap)) =
            self.snapshot_cache.first_key_value()
            && id == &enemy.id
            && stance == enemy_stance_id
            && area.as_deref() == area_id
            && *dungeon == is_dungeon
            && *sl_task == eff_slayer
            && sl_master.as_deref() == eff_master
        {
            return snap.clone();
        }
        let key = (
            enemy.id.clone(),
            enemy_stance_id.to_string(),
            area_id.map(String::from),
            is_dungeon,
            eff_slayer,
            eff_master.map(String::from),
        );
        if let Some(snap) = self.snapshot_cache.get(&key) {
            return snap.clone();
        }
        self.flush_profile_stocks();
        let snap = build_fight_snapshot(
            catalog,
            &self.profile,
            &self.base_loadout,
            &self.mask,
            enemy,
            enemy_stance_id,
            area_id,
            is_dungeon,
            cfg,
        );
        self.snapshot_cache.insert(key, snap.clone());
        snap
    }
}

pub fn roll_enemy_stance<'a>(enemy: &'a Enemy, rng: &mut Xoshiro256PlusPlus) -> &'a str {
    if enemy.stances.is_empty() {
        return "MelvorBase:Stab";
    }
    if enemy.stances.len() == 1 {
        return enemy.stances[0].stance_id.as_str();
    }
    let total: f64 = enemy.stances.iter().map(|s| s.weight.max(0.0)).sum();
    if total <= 0.0 {
        return enemy.stances[0].stance_id.as_str();
    }
    let mut r = next_double(rng) * total;
    for st in &enemy.stances {
        r -= st.weight.max(0.0);
        if r <= 0.0 {
            return st.stance_id.as_str();
        }
    }
    enemy.stances[0].stance_id.as_str()
}

// ==================== Loot Rolling (`CombatLootComponent.ProvideDrops`) ====================

#[allow(clippy::too_many_arguments)]
pub fn roll_drop_pool(
    catalog: &GameCatalog,
    pool: &DropPool,
    item_double_chance: f64,
    buriable_double_chance: f64,
    currency_double_chance: f64,
    items_out: &mut BTreeMap<String, u64>,
    currency_out: &mut BTreeMap<String, u64>,
    rng: &mut Xoshiro256PlusPlus,
) {
    roll_drops(
        None,
        catalog,
        pool,
        item_double_chance,
        buriable_double_chance,
        currency_double_chance,
        items_out,
        currency_out,
        rng,
    );
}

// Roll everything, including the doubling checks, even if the bank will
// reject the stack. Insertion order matters for the final free slot.
#[allow(clippy::too_many_arguments)]
fn roll_drops(
    mut bank: Option<&mut crate::stats::BankCapacity>,
    catalog: &GameCatalog,
    pool: &DropPool,
    item_double_chance: f64,
    buriable_double_chance: f64,
    currency_double_chance: f64,
    items_out: &mut BTreeMap<String, u64>,
    currency_out: &mut BTreeMap<String, u64>,
    rng: &mut Xoshiro256PlusPlus,
) {
    let double_items = roll_chance(rng, item_double_chance);

    for fi in &pool.fixed_items {
        let mut qty = next_inclusive_i64(rng, fi.min_quantity, fi.max_quantity).max(0);
        if double_items {
            qty *= 2;
        }
        if buriable_double_chance > 0.
            && catalog
                .items
                .get(&fi.item_id)
                .is_some_and(|i| i.capabilities.bury.is_some())
            && roll_chance(rng, buriable_double_chance)
        {
            qty *= 2;
        }
        if qty > 0
            && bank
                .as_mut()
                .is_none_or(|b| b.credit(&fi.item_id, qty as u64))
        {
            *items_out.entry(fi.item_id.clone()).or_insert(0) += qty as u64;
        }
    }

    for table in &pool.item_tables {
        if table.table.is_empty() || !roll_chance(rng, table.chance) {
            continue;
        }
        let total_w: f64 = table.table.iter().map(|w| w.weight.max(0.0)).sum();
        if total_w <= 0.0 {
            continue;
        }
        let mut r = next_double(rng) * total_w;
        let mut chosen = &table.table[0];
        for row in &table.table {
            r -= row.weight.max(0.0);
            if r <= 0.0 {
                chosen = row;
                break;
            }
        }
        let mut qty = next_inclusive_i64(rng, chosen.min_quantity, chosen.max_quantity).max(0);
        if double_items {
            qty *= 2;
        }
        if buriable_double_chance > 0.
            && catalog
                .items
                .get(&chosen.item_id)
                .is_some_and(|i| i.capabilities.bury.is_some())
            && roll_chance(rng, buriable_double_chance)
        {
            qty *= 2;
        }
        if qty > 0
            && bank
                .as_mut()
                .is_none_or(|b| b.credit(&chosen.item_id, qty as u64))
        {
            *items_out.entry(chosen.item_id.clone()).or_insert(0) += qty as u64;
        }
    }

    for fc in &pool.fixed_currencies {
        let mut qty = next_inclusive_i64(rng, fc.min_quantity, fc.max_quantity).max(0);
        if roll_chance(rng, currency_double_chance) {
            qty *= 2;
        }
        if qty > 0 {
            *currency_out.entry(fc.currency_id.clone()).or_insert(0) += qty as u64;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rebuild_snapshot_preserving_buffers(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    enemy: &Enemy,
    enemy_stance: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    cfg: &CombatSimConfig,
    sample: &mut EncounterSample,
    record_lethal: bool,
) {
    let buffered_ids: BTreeSet<String> = snap
        .player_prayers
        .iter()
        .filter(|p| p.active && p.buffered)
        .map(|p| p.prayer_id.clone())
        .collect();
    *snap = session.get_or_build_snapshot(catalog, enemy, enemy_stance, area_id, is_dungeon, cfg);
    if let Some(guild) = &mut session.guild {
        guild.select(catalog, snap);
    }
    if record_lethal {
        record_snapshot_lethal_warnings(catalog, snap, sample);
    }
    if !buffered_ids.is_empty() {
        for pr in &mut snap.player_prayers {
            if buffered_ids.contains(&pr.prayer_id) {
                pr.buffered = true;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn refresh_live_combat_stats(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &FightStaticSnapshot,
    p_stats: &mut Arc<LiveCombatantStats>,
    e_stats: &mut Arc<LiveCombatantStats>,
    last_effects_gen: &mut u64,
    enemy_hp: Option<&mut i64>,
    player_ward: Option<&mut i64>,
    enemy_ward: Option<&mut i64>,
) {
    *p_stats = if session.player_effects.list(CombatSide::Player).is_empty() {
        Arc::clone(&snap.base_player_live)
    } else {
        let p_dyn = compute_dynamic_char_mods_fast(
            &session.player_effects,
            CombatSide::Player,
            &snap.player_style,
            &snap.player_stance,
            &snap.player_element,
            &snap.relevant_damage_types,
            &snap.enemy_style,
            &snap.enemy_stance,
            &snap.enemy_element,
        );
        session
            .live_stats_cache
            .compute_fast(catalog, snap, CombatSide::Player, &p_dyn)
    };
    *e_stats = if session.player_effects.list(CombatSide::Enemy).is_empty() {
        Arc::clone(&snap.base_enemy_live)
    } else {
        let e_dyn = compute_dynamic_char_mods_fast(
            &session.player_effects,
            CombatSide::Enemy,
            &snap.enemy_style,
            &snap.enemy_stance,
            &snap.enemy_element,
            &snap.relevant_damage_types,
            &snap.player_style,
            &snap.player_stance,
            &snap.player_element,
        );
        session
            .live_stats_cache
            .compute_fast(catalog, snap, CombatSide::Enemy, &e_dyn)
    };
    if session.auto_eat.current_hp > p_stats.max_hitpoints as f64 {
        session.auto_eat.current_hp = p_stats.max_hitpoints as f64;
    }
    if let Some(hp) = enemy_hp {
        *hp = (*hp).min(e_stats.max_hitpoints);
    }
    if let Some(pw) = player_ward {
        *pw = (*pw).min(p_stats.max_ward);
    }
    if let Some(ew) = enemy_ward {
        *ew = (*ew).min(e_stats.max_ward);
    }
    *last_effects_gen = session.player_effects.generation;
}

fn has_player_damaging_effects_on_enemy(effects: &CombatEffectsStore) -> bool {
    effects.enemy.iter().any(|eff| {
        eff.source == CombatSide::Player
            && matches!(
                eff.state,
                ActiveEffectState::DamageOverTime { .. }
                    | ActiveEffectState::EndOfTurnDamage { .. }
            )
    })
}

fn require_item_qtys(sample: &mut EncounterSample, costs: &[ItemQty]) {
    if costs.len() == 1 {
        let rc = &costs[0];
        sample.require_item(&rc.item_id, rc.quantity.max(1) as u64);
        return;
    }
    let mut totals: BTreeMap<&str, u64> = BTreeMap::new();
    for rc in costs {
        *totals.entry(rc.item_id.as_str()).or_insert(0) += rc.quantity.max(1) as u64;
    }
    for (id, qty) in totals {
        sample.require_item(id, qty);
    }
}

fn record_spawn_interval_requirements(
    session: &mut CombatSessionState,
    snap: &FightStaticSnapshot,
    sample: &mut EncounterSample,
) {
    let expected = &snap.configured_supplies;
    if let Some(food) = &expected.food
        && food.affects_spawn_interval
    {
        sample.food_required = sample
            .food_required
            .max(sample.food_consumed.saturating_add(1));
        sample.require_item(&food.item_id, 1);
    }
    if let Some(ammo) = &expected.ammo
        && ammo.affects_spawn_interval
    {
        sample.require_item(&ammo.item_id, 1);
    }
    for item in &expected.consumables {
        if item.affects_spawn_interval {
            sample.require_item(&item.item_id, 1);
        }
    }
    if let Some(imb) = &expected.imbuement
        && imb.affects_spawn_interval
    {
        if !session.imbuement_activation_checked {
            for (rune_id, qty) in &imb.initial_rune_costs {
                sample.require_item(rune_id, *qty);
            }
            session.imbuement_activation_checked = true;
        }
        for (rune_id, qty) in &imb.turn_rune_costs {
            sample.require_item(rune_id, *qty);
        }
    }
    for cp in &expected.prayers {
        if cp.affects_spawn_interval {
            sample.require_prayer(cp.modified_cost);
        }
    }
}

#[derive(Default)]
struct BuffReqMemo {
    snap_id: u64,
    item_consume_gen: u64,
    food_consumed: u64,
    recorded_unbuffered_imb: bool,
}

fn record_active_buff_requirements(
    session: &mut CombatSessionState,
    snap: &FightStaticSnapshot,
    sample: &mut EncounterSample,
    imbuement_buffered: bool,
    memo: &mut BuffReqMemo,
) {
    let expected = &snap.configured_supplies;
    let imb_activation_ready = expected.imbuement.is_none() || session.imbuement_activation_checked;
    let same_state = memo.snap_id == snap.shared.snap_id
        && memo.item_consume_gen == sample.item_consume_gen
        && memo.food_consumed == sample.food_consumed;
    let skip_items =
        imb_activation_ready && same_state && (memo.recorded_unbuffered_imb || imbuement_buffered);
    if !skip_items {
        if let Some(food) = &expected.food
            && food.has_passive_bonuses
        {
            sample.food_required = sample
                .food_required
                .max(sample.food_consumed.saturating_add(1));
            sample.require_item(&food.item_id, 1);
        }
        if let Some(ammo) = &expected.ammo
            && ammo.has_passive_non_attack_bonuses
        {
            sample.require_item(&ammo.item_id, 1);
        }
        for item in &expected.consumables {
            sample.require_item(&item.item_id, 1);
        }
        if let Some(imb) = &expected.imbuement {
            if !session.imbuement_activation_checked {
                for (rune_id, qty) in &imb.initial_rune_costs {
                    sample.require_item(rune_id, *qty);
                }
                session.imbuement_activation_checked = true;
            }
            if !imbuement_buffered {
                for (rune_id, qty) in &imb.turn_rune_costs {
                    sample.require_item(rune_id, *qty);
                }
            }
        }
        memo.recorded_unbuffered_imb = if same_state {
            memo.recorded_unbuffered_imb || !imbuement_buffered
        } else {
            !imbuement_buffered
        };
        memo.snap_id = snap.shared.snap_id;
        memo.item_consume_gen = sample.item_consume_gen;
        memo.food_consumed = sample.food_consumed;
    } else {
        #[cfg(feature = "verify-stat-selection")]
        {
            let check_req = |id: &str, need: u64| {
                if need > 0 {
                    let needed = sample.item_consumed(id).saturating_add(need);
                    let existing = sample.item_required(id);
                    assert!(
                        needed <= existing,
                        "BuffReqMemo skipped required_items update for {id}: {needed} > {existing}"
                    );
                }
            };
            if let Some(food) = &expected.food
                && food.has_passive_bonuses
            {
                let food_needed = sample.food_consumed.saturating_add(1);
                assert!(
                    food_needed <= sample.food_required,
                    "BuffReqMemo skipped food_required update: {food_needed} > {}",
                    sample.food_required
                );
                check_req(&food.item_id, 1);
            }
            if let Some(ammo) = &expected.ammo
                && ammo.has_passive_non_attack_bonuses
            {
                check_req(&ammo.item_id, 1);
            }
            for item in &expected.consumables {
                check_req(&item.item_id, 1);
            }
            if let Some(imb) = &expected.imbuement
                && !imbuement_buffered
            {
                for (rune_id, qty) in &imb.turn_rune_costs {
                    check_req(rune_id, *qty);
                }
            }
        }
    }
    for cp in &expected.prayers {
        let is_buffered = snap
            .player_prayers
            .iter()
            .any(|pr| pr.active && pr.buffered && pr.prayer_id == cp.prayer_id);
        if !is_buffered {
            sample.require_prayer(cp.modified_cost);
        }
    }
}

pub(crate) fn apply_initial_imbuement_requirement(
    session: &mut CombatSessionState,
    snap: Option<&FightStaticSnapshot>,
    required_items: &mut BTreeMap<String, u64>,
    consumed_by_item: &BTreeMap<String, u64>,
) {
    if session.imbuement_activation_checked {
        return;
    }
    if let Some(imb) = snap.and_then(|s| s.configured_supplies.imbuement.as_ref()) {
        for (rune_id, qty) in &imb.initial_rune_costs {
            let prior = consumed_by_item.get(rune_id).copied().unwrap_or(0);
            let entry = required_items.entry(rune_id.clone()).or_default();
            *entry = (*entry).max(prior.saturating_add(*qty));
        }
        session.imbuement_activation_checked = true;
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_slayer_kill_reward_requirements(
    snap: &FightStaticSnapshot,
    required_items: &mut BTreeMap<String, u64>,
    required_prayer_points: &mut u64,
    consumed_by_item: &BTreeMap<String, u64>,
    prayer_points_consumed: u64,
    food_required_by_item: &mut BTreeMap<String, u64>,
    food_consumed_by_item: &BTreeMap<String, u64>,
    prior_loot: &BTreeMap<String, u64>,
) {
    let bump_item =
        |map: &mut BTreeMap<String, u64>, consumed: &BTreeMap<String, u64>, id: &str, need: u64| {
            if need == 0 {
                return;
            }
            let prior = consumed.get(id).copied().unwrap_or(0);
            let entry = map.entry(id.to_owned()).or_default();
            *entry = (*entry).max(prior.saturating_add(need));
        };
    let expected = &snap.configured_supplies;
    if let Some(food) = &expected.food
        && food.has_passive_bonuses
        && food.affects_slayer_kill_rewards
    {
        let need = 1u64.saturating_sub(prior_loot.get(&food.item_id).copied().unwrap_or(0));
        bump_item(required_items, consumed_by_item, &food.item_id, need);
        bump_item(
            food_required_by_item,
            food_consumed_by_item,
            &food.item_id,
            need,
        );
    }
    if let Some(ammo) = &expected.ammo
        && ammo.affects_slayer_kill_rewards
    {
        bump_item(required_items, consumed_by_item, &ammo.item_id, 1);
    }
    for item in &expected.consumables {
        if item.affects_slayer_kill_rewards {
            bump_item(required_items, consumed_by_item, &item.item_id, 1);
        }
    }
    if let Some(imb) = &expected.imbuement
        && imb.affects_slayer_kill_rewards
    {
        for (rune_id, qty) in &imb.turn_rune_costs {
            bump_item(required_items, consumed_by_item, rune_id, *qty);
        }
    }
    for cp in &expected.prayers {
        if cp.affects_slayer_kill_rewards {
            *required_prayer_points = (*required_prayer_points)
                .max(prayer_points_consumed.saturating_add(cp.modified_cost));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_slayer_master_stat_requirements(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    default_loadout: &SkillLoadout,
    cfg: &CombatSimConfig,
    required_items: &mut BTreeMap<String, u64>,
    required_prayer_points: &mut u64,
    consumed_by_item: &BTreeMap<String, u64>,
    prayer_points_consumed: u64,
    food_required_by_item: &mut BTreeMap<String, u64>,
    food_consumed_by_item: &BTreeMap<String, u64>,
    prior_loot: &BTreeMap<String, u64>,
) {
    let bump_item =
        |map: &mut BTreeMap<String, u64>, consumed: &BTreeMap<String, u64>, id: &str, need: u64| {
            if need == 0 {
                return;
            }
            let prior = consumed.get(id).copied().unwrap_or(0);
            let entry = map.entry(id.to_owned()).or_default();
            *entry = (*entry).max(prior.saturating_add(need));
        };
    if let Some(food) = default_loadout
        .food
        .as_ref()
        .filter(|f| slot_is_configured(f))
        && let Some(bonuses) = catalog
            .items
            .get(&food.item_id)
            .and_then(|i| i.capabilities.food.as_ref())
            .and_then(|f| f.bonuses.as_ref())
        && bundle_affects_slayer_master_stats(bonuses)
    {
        let need = 1u64.saturating_sub(prior_loot.get(&food.item_id).copied().unwrap_or(0));
        bump_item(required_items, consumed_by_item, &food.item_id, need);
        bump_item(
            food_required_by_item,
            food_consumed_by_item,
            &food.item_id,
            need,
        );
    }
    if let Some(pot) = default_loadout
        .potion
        .as_ref()
        .filter(|p| slot_is_configured(p))
        && crate::stats::toolbelt_potion_is_eligible(
            catalog,
            profile,
            &pot.item_id,
            Some("MelvorBase:Combat"),
            cfg.ignore_unlock_requirements,
        )
        && let Some(bonuses) = catalog
            .items
            .get(&pot.item_id)
            .and_then(|i| i.capabilities.toolbelt.as_ref())
            .and_then(|tb| tb.bonuses.as_ref())
        && bundle_affects_slayer_master_stats(bonuses)
    {
        bump_item(required_items, consumed_by_item, &pot.item_id, 1);
    }
    for (slot_id, item_id) in &default_loadout.toolbelt {
        if !crate::stats::toolbelt_entry_is_eligible(
            catalog,
            profile,
            slot_id,
            item_id,
            Some("MelvorBase:Combat"),
            cfg.ignore_unlock_requirements,
            false,
        ) {
            continue;
        }
        if let Some(tb) = catalog
            .items
            .get(item_id)
            .and_then(|i| i.capabilities.toolbelt.as_ref())
            && !tb.consumes_on.is_empty()
            && tb
                .bonuses
                .as_ref()
                .is_some_and(bundle_affects_slayer_master_stats)
        {
            bump_item(required_items, consumed_by_item, item_id, 1);
        }
    }
    for (slot_id, extra) in default_loadout
        .extra_consumables
        .iter()
        .filter(|(_, c)| slot_is_configured(c))
    {
        if !crate::stats::toolbelt_entry_is_eligible(
            catalog,
            profile,
            slot_id,
            &extra.item_id,
            Some("MelvorBase:Combat"),
            cfg.ignore_unlock_requirements,
            true,
        ) {
            continue;
        }
        if let Some(bonuses) = catalog
            .items
            .get(&extra.item_id)
            .and_then(|i| i.capabilities.toolbelt.as_ref())
            .and_then(|tb| tb.bonuses.as_ref())
            && bundle_affects_slayer_master_stats(bonuses)
        {
            bump_item(required_items, consumed_by_item, &extra.item_id, 1);
        }
    }
    for (slot_id, item_id) in &default_loadout.equipment {
        if DISABLED_SLOT_IDS.contains(&slot_id.as_str()) {
            continue;
        }
        if let Some(eq) = catalog
            .items
            .get(item_id)
            .and_then(|i| i.capabilities.equipment.as_ref())
            && !eq.consumes_on.is_empty()
            && eq
                .bonuses
                .as_ref()
                .is_some_and(bundle_affects_slayer_master_stats)
        {
            bump_item(required_items, consumed_by_item, item_id, 1);
        }
    }
    if let Some(imb) = default_loadout
        .magic_imbuement
        .as_ref()
        .and_then(|id| catalog.imbuements.get(id))
        && imb
            .bonuses
            .as_ref()
            .is_some_and(bundle_affects_slayer_master_stats)
    {
        for rc in &imb.rune_costs {
            bump_item(
                required_items,
                consumed_by_item,
                &rc.item_id,
                rc.quantity.max(1) as u64,
            );
        }
    }
    let mut selected = BTreeSet::new();
    let eligible_master_prayers: Vec<(&str, &str)> = default_loadout
        .prayers
        .iter()
        .filter(|(slot, pid)| {
            crate::stats::prayer_is_eligible(
                catalog,
                profile,
                slot,
                pid,
                cfg.ignore_unlock_requirements,
            ) && selected.insert(pid.as_str())
                && catalog
                    .prayers
                    .get(*pid)
                    .and_then(|p| p.bonuses.as_ref())
                    .is_some_and(bundle_affects_slayer_master_stats)
        })
        .map(|(s, p)| (s.as_str(), p.as_str()))
        .collect();
    if !eligible_master_prayers.is_empty() {
        let mut ctx = ModifierContext::for_combat();
        ctx.ignore_unlock_requirements = cfg.ignore_unlock_requirements;
        ctx.time_weather = Some(
            cfg.time_weather
                .clone()
                .unwrap_or_else(|| profile.time_weather.clone()),
        );
        populate_profile_bonus_events(&mut ctx, profile, Some("MelvorBase:Combat"));
        for (_, pid) in eligible_master_prayers {
            let prayer = &catalog.prayers[pid];
            let cost = prayer_cost_and_preservation(
                catalog,
                profile,
                default_loadout,
                ctx.clone(),
                prayer,
            )
            .0;
            *required_prayer_points =
                (*required_prayer_points).max(prayer_points_consumed.saturating_add(cost));
        }
    }
}

// ==================== Exact 60 Hz Single-Enemy Encounter Tick Loop ====================

/// Runs one complete enemy encounter: `SpawnTimer` (`SpawnInterval`) followed by the exact
/// 60 Hz `CombatEntity.Tick()` loop (`CombatEffects -> Player -> Enemy -> Player.DeathTick -> Enemy.DeathTick`)
/// until Enemy dies, Player dies, `max_ticks_remaining` is exhausted, or Player is permanently unable to attack.
#[allow(clippy::too_many_arguments)]
pub fn run_enemy_encounter(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    enemy: &Enemy,
    area_id: Option<&str>,
    is_dungeon: bool,
    enemies_drop_loot: bool,
    cfg: &CombatSimConfig,
    max_ticks_budget: Option<u64>,
    rng: &mut Xoshiro256PlusPlus,
) -> (EncounterSample, FightStaticSnapshot) {
    let (mut sample, snap) = run_enemy_encounter_inner(
        catalog,
        session,
        enemy,
        area_id,
        is_dungeon,
        enemies_drop_loot,
        cfg,
        max_ticks_budget,
        rng,
    );
    sample.flush_flat_items();
    (sample, snap)
}

#[allow(clippy::too_many_arguments)]
fn run_enemy_encounter_inner(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    enemy: &Enemy,
    area_id: Option<&str>,
    is_dungeon: bool,
    enemies_drop_loot: bool,
    cfg: &CombatSimConfig,
    max_ticks_budget: Option<u64>,
    rng: &mut Xoshiro256PlusPlus,
) -> (EncounterSample, FightStaticSnapshot) {
    let enemy_stance = roll_enemy_stance(enemy, rng);
    let mut snap =
        session.get_or_build_snapshot(catalog, enemy, enemy_stance, area_id, is_dungeon, cfg);

    let mut sample = EncounterSample {
        use_flat_items: true,
        ..EncounterSample::default()
    };
    let mut buff_req_memo = BuffReqMemo::default();
    let mut ticks_spent: u64 = 0;

    // 1. SpawnTimer phase (during spawning, existing Player DoTs still tick per CombatEntity.Tick!)
    let mut spawn_timer = CombatTickTimer::default();
    spawn_timer.start_with_interval(snap.spawn_interval_ms);

    let mut player_is_dying = false;
    let mut lethal_oneshot_death = false;
    let mut food_exhaustion_death = false;

    let mut p_stats = if session.player_effects.list(CombatSide::Player).is_empty() {
        Arc::clone(&snap.base_player_live)
    } else {
        let p_dyn = compute_dynamic_char_mods_fast(
            &session.player_effects,
            CombatSide::Player,
            &snap.player_style,
            &snap.player_stance,
            &snap.player_element,
            &snap.relevant_damage_types,
            &snap.enemy_style,
            &snap.enemy_stance,
            &snap.enemy_element,
        );
        session
            .live_stats_cache
            .compute_fast(catalog, &snap, CombatSide::Player, &p_dyn)
    };
    let mut e_stats = Arc::clone(&snap.base_enemy_live);
    let mut last_effects_gen: u64 = session.player_effects.generation;

    // Ensure initial HP reflects true modified MaxHitpoints (+Flat/+PercentMaxHitpoints)
    // and never exceeds current MaxHitpoints.
    if !session.hp_initialized {
        session.auto_eat.current_hp = session.profile.starting_hp(p_stats.max_hitpoints as f64);
        session.hp_initialized = true;
    } else if session.auto_eat.current_hp <= 0.0
        || session.auto_eat.current_hp > p_stats.max_hitpoints as f64
    {
        session.auto_eat.current_hp = p_stats.max_hitpoints as f64;
    }

    sample.starting_hp = Some(session.auto_eat.current_hp);
    // Per DLL `CombatActionComponent.StartSpawning -> EnemyComponent.Spawn`: `SpawnTick` is
    // recorded before the spawn countdown begins, so `ActiveKillEnemyTimeGoal` includes spawn time.
    let spawned_at = ticks_spent;

    // Spawn wait loop: runs `advance_rare_event_timer` + `CombatEffects.Tick()` (with Armour
    // subtraction and full Auto-Eat side-effects) on EVERY spawn tick including the final tick
    // (e.g. tick 180) before `spawn_timer.tick()` finishes spawning.
    let mut snapshot_dirty = false;
    let mut pending_lethal_check = false;
    let mut spawn_p_turn = TurnActionState::Attack {
        attack: TurnAttack::Normal,
        turn_id: 0,
        is_executing: false,
        is_started: false,
        hit_timer: CombatTickTimer::default(),
        current_hit_index: 0,
        current_hit_count: 0,
        total_attack_count: 0,
        total_hit_count: 0,
    };
    let mut spawn_p_timer = CombatTickTimer::default();
    let mut spawn_e_turn = spawn_p_turn.clone();
    let mut spawn_e_timer = CombatTickTimer::default();
    let mut recorded_spawn_interval_supplies = false;
    loop {
        if cfg.cancelled() || max_ticks_budget.is_some_and(|budget| ticks_spent >= budget) {
            sample.elapsed_ticks = ticks_spent;
            sample.survived = true;
            return (sample, snap);
        }
        if !recorded_spawn_interval_supplies {
            record_spawn_interval_requirements(session, &snap, &mut sample);
            recorded_spawn_interval_supplies = true;
        }

        let remaining = max_ticks_budget.map_or(u64::MAX, |budget| budget - ticks_spent);
        let ticks_before_rare = if session.active_rare_bonus_event.is_some() {
            RARE_EVENT_TIMER_TICKS
                .saturating_sub(1)
                .saturating_sub(session.rare_event_timer_ticks)
        } else {
            u64::MAX
        };
        let skip = spawn_timer
            .ticks_before_fire()
            .min(session.player_effects.ticks_before_proc())
            .min(ticks_before_rare)
            .min(remaining);
        if skip > 0 && skip != u64::MAX {
            spawn_timer.skip_idle_ticks(skip);
            session.player_effects.skip_idle_ticks(skip);
            if session.active_rare_bonus_event.is_some() {
                session.rare_event_timer_ticks += skip;
            }
            ticks_spent += skip;
            session.elapsed_ticks += skip;
            if max_ticks_budget == Some(ticks_spent) {
                continue;
            }
        }

        ticks_spent += 1;
        session.elapsed_ticks += 1;
        snapshot_dirty |= session.advance_rare_event_timer(1);

        // CombatEffects.Tick() still runs during spawning for lingering player DoTs.
        // Keep final-proc DoTs live until after event resolution so their own modifiers apply.
        if !session.player_effects.player.is_empty() {
            if snapshot_dirty || session.player_effects.generation != last_effects_gen {
                if snapshot_dirty {
                    rebuild_snapshot_preserving_buffers(
                        catalog,
                        session,
                        &mut snap,
                        enemy,
                        enemy_stance,
                        area_id,
                        is_dungeon,
                        cfg,
                        &mut sample,
                        true,
                    );
                    snapshot_dirty = false;
                }
                refresh_live_combat_stats(
                    catalog,
                    session,
                    &snap,
                    &mut p_stats,
                    &mut e_stats,
                    &mut last_effects_gen,
                    None,
                    None,
                    None,
                );
            }
            let eff_events = session.player_effects.tick_all_deferred();
            if !eff_events.is_empty() {
                if let Some(guild) = &mut session.guild {
                    guild.select(catalog, &snap);
                }
                record_active_buff_requirements(
                    session,
                    &snap,
                    &mut sample,
                    false,
                    &mut buff_req_memo,
                );
            }
            for ev in eff_events {
                match ev {
                    EffectTickEvent::DealEffectDamage {
                        target: CombatSide::Player,
                        effect_id,
                        raw_damage,
                        damage_type,
                        ..
                    } => {
                        if raw_damage <= 0 {
                            continue;
                        }
                        let eff_taken = snap
                            .player_static_mods
                            .static_effect_damage_taken(&effect_id)
                            + session
                                .player_effects
                                .dynamic_effect_damage_taken(CombatSide::Player, &effect_id);
                        let res = p_stats.resistance_against(&e_stats, &damage_type);
                        let mut d = (raw_damage as f64)
                            * (1.0 + p_stats.percent_damage_taken + eff_taken)
                            * (1.0 - res);
                        d -= p_stats.armour as f64;
                        let final_dmg = (d.max(1.0)) as i64;
                        let effect_damage_kind = PlayerDamageKind::Effect {
                            source: CombatSide::Enemy,
                            effect_id: &effect_id,
                            raw_damage,
                            damage_type: &damage_type,
                            player_armour_broken: false,
                            include_source_dealt: false,
                        };
                        if !sample.inherent_lethal_oneshot_warning {
                            let live_auto_eat =
                                snap.auto_eat_cfg.with_max_hp(p_stats.max_hitpoints as f64);
                            if hit_exceeds_health_guard(
                                final_dmg,
                                live_auto_eat.safe_max_hit(),
                                p_stats.max_hitpoints,
                            ) {
                                sample.lethal_oneshot_warning = true;
                                sample.inherent_lethal_oneshot_warning = session.mask.food_active
                                    || !food_restored_prevents_lethal_hit(
                                        catalog,
                                        session,
                                        &snap,
                                        effect_damage_kind,
                                    );
                            }
                        }
                        let mut spawn_enemy_hp = e_stats.max_hitpoints;
                        let mut spawn_enemy_dying = false;
                        apply_player_damage_with_side_effects(
                            catalog,
                            session,
                            &mut snap,
                            final_dmg,
                            effect_damage_kind,
                            &p_stats,
                            &e_stats,
                            &mut spawn_enemy_hp,
                            0,
                            0,
                            false,
                            false,
                            0,
                            0,
                            false,
                            false,
                            &mut player_is_dying,
                            &mut spawn_enemy_dying,
                            &mut lethal_oneshot_death,
                            &mut food_exhaustion_death,
                            &mut spawn_p_turn,
                            &mut spawn_p_timer,
                            &mut spawn_e_turn,
                            &mut spawn_e_timer,
                            &mut sample,
                            &mut snapshot_dirty,
                            rng,
                            0,
                            false,
                        );
                    }
                    EffectTickEvent::HealTarget {
                        target: CombatSide::Player,
                        amount,
                    } if amount > 0 && session.auto_eat.current_hp > 0.0 => {
                        let nhp = (session.auto_eat.current_hp + amount as f64)
                            .min(p_stats.max_hitpoints as f64);
                        sample.total_effect_healing +=
                            (nhp - session.auto_eat.current_hp).max(0.0) as u64;
                        session.auto_eat.current_hp = nhp;
                    }
                    _ => {}
                }
            }
            session.player_effects.purge_expired_dots();
            if player_is_dying {
                apply_unprotected_death_penalty(catalog, session, &snap, &mut sample, rng);
                session.player_effects.clear_all();
                if snapshot_dirty || !sample.items_lost_on_death.is_empty() {
                    snap = session.get_or_build_snapshot(
                        catalog,
                        enemy,
                        enemy_stance,
                        area_id,
                        is_dungeon,
                        cfg,
                    );
                }
                session.auto_eat.current_hp = snap.base_player_live.max_hitpoints as f64;
                sample.elapsed_ticks = ticks_spent;
                sample.survived = false;
                if let Some(tracker) = &mut session.guild {
                    tracker.risk = Some(summarize_snapshot(catalog, &snap));
                }
                sample.lethal_oneshot_death = lethal_oneshot_death;
                sample.food_exhaustion_death = food_exhaustion_death;
                return (sample, snap);
            }
        }

        if spawn_timer.tick() {
            break;
        }
    }

    // Flush any snapshot or effect changes from spawn phase right before `StartFighting()`!
    if snapshot_dirty || session.player_effects.generation != last_effects_gen {
        if snapshot_dirty {
            rebuild_snapshot_preserving_buffers(
                catalog,
                session,
                &mut snap,
                enemy,
                enemy_stance,
                area_id,
                is_dungeon,
                cfg,
                &mut sample,
                true,
            );
            snapshot_dirty = false;
        }
        refresh_live_combat_stats(
            catalog,
            session,
            &snap,
            &mut p_stats,
            &mut e_stats,
            &mut last_effects_gen,
            None,
            None,
            None,
        );
    }

    if let Some(guild) = &mut session.guild {
        guild.select(catalog, &snap);
    }
    record_snapshot_lethal_warnings(catalog, &snap, &mut sample);

    // 2. StartFighting(): ensure spawned enemy starts with clean effects, reset Ward & ArmourBroken
    // for both Player & Enemy, and initialize turn state synchronized with any lingering Player Stun.
    session.player_effects.clear_side(CombatSide::Enemy);
    let mut player_ward = p_stats.max_ward;
    let mut player_armour_broken = false;
    let mut player_last_dmg_dealt: i64 = 0;

    let mut enemy_hp = e_stats.max_hitpoints;
    let mut enemy_ward = e_stats.max_ward;
    let mut enemy_armour_broken = false;
    let mut enemy_last_dmg_dealt: i64 = 0;
    let mut enemy_is_dying = false;

    let mut player_turn_timer = CombatTickTimer::default();
    let mut player_turn =
        if let Some(turns_left) = session.player_effects.active_stun_turns(CombatSide::Player) {
            TurnActionState::Stunned {
                turn_id: 1,
                turns_left,
                is_executing: false,
            }
        } else {
            TurnActionState::Attack {
                attack: roll_next_attack(&snap.player_attacks, rng),
                turn_id: 1,
                is_executing: false,
                is_started: false,
                hit_timer: CombatTickTimer::default(),
                current_hit_index: 0,
                current_hit_count: 0,
                total_attack_count: 0,
                total_hit_count: 0,
            }
        };
    player_turn_timer.start_with_interval(p_stats.attack_interval_ms);

    let mut enemy_turn_timer = CombatTickTimer::default();
    let mut enemy_turn = TurnActionState::Attack {
        attack: roll_next_attack(&snap.enemy_attacks, rng),
        turn_id: 1,
        is_executing: false,
        is_started: false,
        hit_timer: CombatTickTimer::default(),
        current_hit_index: 0,
        current_hit_count: 0,
        total_attack_count: 0,
        total_hit_count: 0,
    };
    enemy_turn_timer.start_with_interval(e_stats.attack_interval_ms);

    // Fire `AtStartOfFight` CombatEffect triggers & `CharacterFightStarted` consumables
    record_active_buff_requirements(session, &snap, &mut sample, false, &mut buff_req_memo);
    snapshot_dirty |= consume_triggers_for_event(
        catalog,
        session,
        &snap,
        "MelvorBase:CharacterFightStarted",
        p_stats.base_max_ward,
        e_stats.base_max_ward,
        &mut sample,
        rng,
    );
    fire_effect_triggers(
        catalog,
        session,
        &mut snap,
        CombatSide::Player,
        CombatEffectTriggerKind::AtStartOfFight,
        &p_stats,
        &e_stats,
        &mut enemy_hp,
        player_ward,
        enemy_ward,
        player_armour_broken,
        enemy_armour_broken,
        player_last_dmg_dealt,
        enemy_last_dmg_dealt,
        false,
        false,
        &mut player_is_dying,
        &mut enemy_is_dying,
        &mut lethal_oneshot_death,
        &mut food_exhaustion_death,
        &mut player_turn,
        &mut player_turn_timer,
        &mut enemy_turn,
        &mut enemy_turn_timer,
        &mut sample,
        &mut snapshot_dirty,
        rng,
        0,
    );
    fire_effect_triggers(
        catalog,
        session,
        &mut snap,
        CombatSide::Enemy,
        CombatEffectTriggerKind::AtStartOfFight,
        &p_stats,
        &e_stats,
        &mut enemy_hp,
        player_ward,
        enemy_ward,
        player_armour_broken,
        enemy_armour_broken,
        player_last_dmg_dealt,
        enemy_last_dmg_dealt,
        false,
        false,
        &mut player_is_dying,
        &mut enemy_is_dying,
        &mut lethal_oneshot_death,
        &mut food_exhaustion_death,
        &mut player_turn,
        &mut player_turn_timer,
        &mut enemy_turn,
        &mut enemy_turn_timer,
        &mut sample,
        &mut snapshot_dirty,
        rng,
        0,
    );

    let mut stalled_turns: u32 = 0;
    let mut stall_ref_enemy_hp: Option<i64> = None;
    let mut immune_stalled_turns: u32 = 0;
    let mut immune_stall_ref_enemy_hp: Option<i64> = None;

    // 3. Exact 60 Hz CombatEntity.Tick() Loop
    loop {
        if cfg.cancelled()
            || session.level_goal_reached
            || session.guild_done()
            || max_ticks_budget.is_some_and(|budget| ticks_spent >= budget)
        {
            unbuffer_all_prayers_on_fight_end(session, &mut snap, &mut snapshot_dirty);
            session.player_effects.on_fight_ended(CombatSide::Player);
            session.player_effects.clear_side(CombatSide::Enemy);
            sample.elapsed_ticks = ticks_spent;
            sample.survived = true;
            return (sample, snap);
        }

        // Advance combat and effect timers only up to the next event. Keep the
        // original ordering on the event tick itself.
        if !player_is_dying && !enemy_is_dying {
            let p_hit = player_turn.active_hit_timer();
            let e_hit = enemy_turn.active_hit_timer();
            let remaining = max_ticks_budget.map_or(u64::MAX, |budget| budget - ticks_spent);
            let ticks_before_rare = if session.active_rare_bonus_event.is_some() {
                RARE_EVENT_TIMER_TICKS
                    .saturating_sub(1)
                    .saturating_sub(session.rare_event_timer_ticks)
            } else {
                u64::MAX
            };
            let skip = remaining
                .min(ticks_before_rare)
                .min(session.player_effects.ticks_before_proc())
                .min(player_turn_timer.ticks_before_fire())
                .min(enemy_turn_timer.ticks_before_fire())
                .min(
                    p_hit
                        .as_deref()
                        .map_or(u64::MAX, CombatTickTimer::ticks_before_fire),
                )
                .min(
                    e_hit
                        .as_deref()
                        .map_or(u64::MAX, CombatTickTimer::ticks_before_fire),
                );
            if skip > 0 && skip != u64::MAX {
                session.player_effects.skip_idle_ticks(skip);
                player_turn_timer.skip_idle_ticks(skip);
                enemy_turn_timer.skip_idle_ticks(skip);
                for timer in p_hit.into_iter().chain(e_hit) {
                    timer.skip_idle_ticks(skip);
                }
                if session.active_rare_bonus_event.is_some() {
                    session.rare_event_timer_ticks += skip;
                }
                ticks_spent += skip;
                session.elapsed_ticks += skip;
                if max_ticks_budget == Some(ticks_spent) {
                    continue;
                }
            }
        }

        ticks_spent += 1;
        session.elapsed_ticks += 1;
        snapshot_dirty |= session.advance_rare_event_timer(1);

        // ---- Step 1: CombatEffects.Tick() ----
        // Refresh stats BEFORE ticking and defer removing final-proc DoTs until after
        // `process_effect_events` so the final proc resolves with its own modifiers still active.
        if session.player_effects.has_any_effects() {
            if snapshot_dirty || session.player_effects.generation != last_effects_gen {
                if snapshot_dirty {
                    rebuild_snapshot_preserving_buffers(
                        catalog,
                        session,
                        &mut snap,
                        enemy,
                        enemy_stance,
                        area_id,
                        is_dungeon,
                        cfg,
                        &mut sample,
                        true,
                    );
                    snapshot_dirty = false;
                    pending_lethal_check = false;
                }
                refresh_live_combat_stats(
                    catalog,
                    session,
                    &snap,
                    &mut p_stats,
                    &mut e_stats,
                    &mut last_effects_gen,
                    Some(&mut enemy_hp),
                    Some(&mut player_ward),
                    Some(&mut enemy_ward),
                );
            }
            let eff_events = session.player_effects.tick_all_deferred();
            if !eff_events.is_empty() {
                if pending_lethal_check {
                    record_snapshot_lethal_warnings(catalog, &snap, &mut sample);
                    pending_lethal_check = false;
                }
                record_active_buff_requirements(
                    session,
                    &snap,
                    &mut sample,
                    player_turn.is_started_attack(),
                    &mut buff_req_memo,
                );
                process_effect_events(
                    catalog,
                    session,
                    &mut snap,
                    eff_events,
                    &p_stats,
                    &e_stats,
                    &mut enemy_hp,
                    player_ward,
                    enemy_ward,
                    player_armour_broken,
                    enemy_armour_broken,
                    player_last_dmg_dealt,
                    enemy_last_dmg_dealt,
                    &mut player_is_dying,
                    &mut enemy_is_dying,
                    &mut lethal_oneshot_death,
                    &mut food_exhaustion_death,
                    &mut player_turn,
                    &mut player_turn_timer,
                    &mut enemy_turn,
                    &mut enemy_turn_timer,
                    &mut sample,
                    &mut snapshot_dirty,
                    rng,
                );
                session.player_effects.purge_expired_dots();
            }
        }

        // ---- Step 2: Player.Tick() (always ticks on tick T before DeathTick priority checks) ----
        {
            let p_turn_fired = player_turn_timer.tick();
            let p_hit_fired = if player_turn.is_executing() {
                match &mut player_turn {
                    TurnActionState::Attack { hit_timer, .. } => hit_timer.tick(),
                    _ => false,
                }
            } else {
                false
            };

            if p_turn_fired || p_hit_fired {
                if snapshot_dirty || session.player_effects.generation != last_effects_gen {
                    if snapshot_dirty {
                        rebuild_snapshot_preserving_buffers(
                            catalog,
                            session,
                            &mut snap,
                            enemy,
                            enemy_stance,
                            area_id,
                            is_dungeon,
                            cfg,
                            &mut sample,
                            true,
                        );
                        snapshot_dirty = false;
                        pending_lethal_check = false;
                    }
                    refresh_live_combat_stats(
                        catalog,
                        session,
                        &snap,
                        &mut p_stats,
                        &mut e_stats,
                        &mut last_effects_gen,
                        Some(&mut enemy_hp),
                        Some(&mut player_ward),
                        Some(&mut enemy_ward),
                    );
                }
                if pending_lethal_check {
                    record_snapshot_lethal_warnings(catalog, &snap, &mut sample);
                    pending_lethal_check = false;
                }
                record_active_buff_requirements(
                    session,
                    &snap,
                    &mut sample,
                    player_turn.is_started_attack(),
                    &mut buff_req_memo,
                );
                let dmg_before = sample.total_damage_dealt_to_enemy;
                let turn_result = step_character_turn(
                    catalog,
                    session,
                    &mut snap,
                    enemy,
                    enemy_stance,
                    area_id,
                    is_dungeon,
                    CombatSide::Player,
                    p_turn_fired,
                    &mut p_stats,
                    &mut e_stats,
                    &mut last_effects_gen,
                    &mut enemy_hp,
                    &mut player_ward,
                    &mut enemy_ward,
                    &mut player_armour_broken,
                    &mut enemy_armour_broken,
                    &mut player_last_dmg_dealt,
                    &mut enemy_last_dmg_dealt,
                    &mut player_is_dying,
                    &mut enemy_is_dying,
                    &mut lethal_oneshot_death,
                    &mut food_exhaustion_death,
                    &mut player_turn,
                    &mut player_turn_timer,
                    &mut enemy_turn,
                    &mut enemy_turn_timer,
                    &mut sample,
                    &mut snapshot_dirty,
                    &mut pending_lethal_check,
                    cfg,
                    rng,
                );
                let immune_zero_dmg = turn_result == TurnStepStatus::Attacked
                    && !player_is_dying
                    && !enemy_is_dying
                    && e_stats.immunity_from > 0.0
                    && sample.total_damage_dealt_to_enemy == dmg_before;
                if turn_result == TurnStepStatus::CannotAttack {
                    stalled_turns += 1;
                    let has_player_dot =
                        has_player_damaging_effects_on_enemy(&session.player_effects);
                    if stalled_turns == MAX_STALLED_TURNS {
                        stall_ref_enemy_hp = Some(enemy_hp);
                    }
                    let no_net_hp_progress = stalled_turns >= 2 * MAX_STALLED_TURNS
                        && stall_ref_enemy_hp.is_some_and(|ref_hp| enemy_hp >= ref_hp);
                    if !player_is_dying
                        && !enemy_is_dying
                        && ((stalled_turns >= MAX_STALLED_TURNS && !has_player_dot)
                            || no_net_hp_progress)
                    {
                        unbuffer_all_prayers_on_fight_end(session, &mut snap, &mut snapshot_dirty);
                        session.player_effects.on_fight_ended(CombatSide::Player);
                        session.player_effects.clear_side(CombatSide::Enemy);
                        sample.elapsed_ticks = ticks_spent;
                        sample.survived = true;
                        sample.stalled_cannot_attack = true;
                        return (sample, snap);
                    }
                    if stalled_turns >= 2 * MAX_STALLED_TURNS {
                        stall_ref_enemy_hp = Some(enemy_hp);
                        stalled_turns = MAX_STALLED_TURNS;
                    }
                } else if p_turn_fired && immune_zero_dmg {
                    stalled_turns = 0;
                    stall_ref_enemy_hp = None;
                    immune_stalled_turns += 1;
                    let has_player_dot =
                        has_player_damaging_effects_on_enemy(&session.player_effects);
                    if immune_stalled_turns == MAX_IMMUNE_STALLED_TURNS {
                        immune_stall_ref_enemy_hp = Some(enemy_hp);
                    }
                    let no_net_hp_progress = immune_stalled_turns >= 2 * MAX_IMMUNE_STALLED_TURNS
                        && immune_stall_ref_enemy_hp.is_some_and(|ref_hp| enemy_hp >= ref_hp);
                    if (immune_stalled_turns >= MAX_IMMUNE_STALLED_TURNS && !has_player_dot)
                        || no_net_hp_progress
                    {
                        unbuffer_all_prayers_on_fight_end(session, &mut snap, &mut snapshot_dirty);
                        session.player_effects.on_fight_ended(CombatSide::Player);
                        session.player_effects.clear_side(CombatSide::Enemy);
                        sample.elapsed_ticks = ticks_spent;
                        sample.survived = true;
                        sample.stalled_cannot_attack = true;
                        return (sample, snap);
                    }
                    if immune_stalled_turns >= 2 * MAX_IMMUNE_STALLED_TURNS {
                        immune_stall_ref_enemy_hp = Some(enemy_hp);
                        immune_stalled_turns = MAX_IMMUNE_STALLED_TURNS;
                    }
                } else if turn_result == TurnStepStatus::Attacked && !immune_zero_dmg {
                    stalled_turns = 0;
                    stall_ref_enemy_hp = None;
                    immune_stalled_turns = 0;
                    immune_stall_ref_enemy_hp = None;
                }
            }
        }

        // ---- Step 3: Enemy.Tick() (always ticks on tick T before Player.DeathTick -> Enemy.DeathTick) ----
        {
            let e_turn_fired = enemy_turn_timer.tick();
            let e_hit_fired = if enemy_turn.is_executing() {
                match &mut enemy_turn {
                    TurnActionState::Attack { hit_timer, .. } => hit_timer.tick(),
                    _ => false,
                }
            } else {
                false
            };

            if e_turn_fired || e_hit_fired {
                if snapshot_dirty || session.player_effects.generation != last_effects_gen {
                    if snapshot_dirty {
                        rebuild_snapshot_preserving_buffers(
                            catalog,
                            session,
                            &mut snap,
                            enemy,
                            enemy_stance,
                            area_id,
                            is_dungeon,
                            cfg,
                            &mut sample,
                            true,
                        );
                        snapshot_dirty = false;
                        pending_lethal_check = false;
                    }
                    refresh_live_combat_stats(
                        catalog,
                        session,
                        &snap,
                        &mut p_stats,
                        &mut e_stats,
                        &mut last_effects_gen,
                        Some(&mut enemy_hp),
                        Some(&mut player_ward),
                        Some(&mut enemy_ward),
                    );
                }
                if pending_lethal_check {
                    record_snapshot_lethal_warnings(catalog, &snap, &mut sample);
                    pending_lethal_check = false;
                }
                record_active_buff_requirements(
                    session,
                    &snap,
                    &mut sample,
                    player_turn.is_started_attack(),
                    &mut buff_req_memo,
                );
                step_character_turn(
                    catalog,
                    session,
                    &mut snap,
                    enemy,
                    enemy_stance,
                    area_id,
                    is_dungeon,
                    CombatSide::Enemy,
                    e_turn_fired,
                    &mut p_stats,
                    &mut e_stats,
                    &mut last_effects_gen,
                    &mut enemy_hp,
                    &mut player_ward,
                    &mut enemy_ward,
                    &mut player_armour_broken,
                    &mut enemy_armour_broken,
                    &mut player_last_dmg_dealt,
                    &mut enemy_last_dmg_dealt,
                    &mut player_is_dying,
                    &mut enemy_is_dying,
                    &mut lethal_oneshot_death,
                    &mut food_exhaustion_death,
                    &mut player_turn,
                    &mut player_turn_timer,
                    &mut enemy_turn,
                    &mut enemy_turn_timer,
                    &mut sample,
                    &mut snapshot_dirty,
                    &mut pending_lethal_check,
                    cfg,
                    rng,
                );
            }
        }

        // ---- Step 4: Player.DeathTick() ----
        if player_is_dying {
            fire_effect_triggers(
                catalog,
                session,
                &mut snap,
                CombatSide::Player,
                CombatEffectTriggerKind::OnDeath,
                &p_stats,
                &e_stats,
                &mut enemy_hp,
                player_ward,
                enemy_ward,
                player_armour_broken,
                enemy_armour_broken,
                player_last_dmg_dealt,
                enemy_last_dmg_dealt,
                false,
                false,
                &mut player_is_dying,
                &mut enemy_is_dying,
                &mut lethal_oneshot_death,
                &mut food_exhaustion_death,
                &mut player_turn,
                &mut player_turn_timer,
                &mut enemy_turn,
                &mut enemy_turn_timer,
                &mut sample,
                &mut snapshot_dirty,
                rng,
                0,
            );
            unbuffer_all_prayers_on_fight_end(session, &mut snap, &mut snapshot_dirty);
            apply_unprotected_death_penalty(catalog, session, &snap, &mut sample, rng);
            session.player_effects.clear_all();
            if snapshot_dirty || !sample.items_lost_on_death.is_empty() {
                snap = session.get_or_build_snapshot(
                    catalog,
                    enemy,
                    enemy_stance,
                    area_id,
                    is_dungeon,
                    cfg,
                );
            }
            session.auto_eat.current_hp = snap.base_player_live.max_hitpoints as f64;
            sample.elapsed_ticks = ticks_spent;
            sample.survived = false;
            if let Some(tracker) = &mut session.guild {
                tracker.risk = Some(summarize_snapshot(catalog, &snap));
            }
            sample.lethal_oneshot_death = lethal_oneshot_death;
            sample.food_exhaustion_death = food_exhaustion_death;
            return (sample, snap);
        }

        // ---- Step 5: Enemy.DeathTick() ----
        if enemy_is_dying {
            fire_effect_triggers(
                catalog,
                session,
                &mut snap,
                CombatSide::Enemy,
                CombatEffectTriggerKind::OnDeath,
                &p_stats,
                &e_stats,
                &mut enemy_hp,
                player_ward,
                enemy_ward,
                player_armour_broken,
                enemy_armour_broken,
                player_last_dmg_dealt,
                enemy_last_dmg_dealt,
                false,
                false,
                &mut player_is_dying,
                &mut enemy_is_dying,
                &mut lethal_oneshot_death,
                &mut food_exhaustion_death,
                &mut player_turn,
                &mut player_turn_timer,
                &mut enemy_turn,
                &mut enemy_turn_timer,
                &mut sample,
                &mut snapshot_dirty,
                rng,
                0,
            );
            if player_is_dying {
                fire_effect_triggers(
                    catalog,
                    session,
                    &mut snap,
                    CombatSide::Player,
                    CombatEffectTriggerKind::OnDeath,
                    &p_stats,
                    &e_stats,
                    &mut enemy_hp,
                    player_ward,
                    enemy_ward,
                    player_armour_broken,
                    enemy_armour_broken,
                    player_last_dmg_dealt,
                    enemy_last_dmg_dealt,
                    false,
                    false,
                    &mut player_is_dying,
                    &mut enemy_is_dying,
                    &mut lethal_oneshot_death,
                    &mut food_exhaustion_death,
                    &mut player_turn,
                    &mut player_turn_timer,
                    &mut enemy_turn,
                    &mut enemy_turn_timer,
                    &mut sample,
                    &mut snapshot_dirty,
                    rng,
                    0,
                );
                unbuffer_all_prayers_on_fight_end(session, &mut snap, &mut snapshot_dirty);
                apply_unprotected_death_penalty(catalog, session, &snap, &mut sample, rng);
                session.player_effects.clear_all();
                if snapshot_dirty || !sample.items_lost_on_death.is_empty() {
                    snap = session.get_or_build_snapshot(
                        catalog,
                        enemy,
                        enemy_stance,
                        area_id,
                        is_dungeon,
                        cfg,
                    );
                }
                session.auto_eat.current_hp = snap.base_player_live.max_hitpoints as f64;
                sample.elapsed_ticks = ticks_spent;
                sample.survived = false;
                if let Some(tracker) = &mut session.guild {
                    tracker.risk = Some(summarize_snapshot(catalog, &snap));
                }
                sample.lethal_oneshot_death = lethal_oneshot_death;
                sample.food_exhaustion_death = food_exhaustion_death;
                return (sample, snap);
            }
            unbuffer_all_prayers_on_fight_end(session, &mut snap, &mut snapshot_dirty);
            session.player_effects.on_fight_ended(CombatSide::Player);
            session.player_effects.clear_side(CombatSide::Enemy);

            // Kill bonus XP: `ExperienceStats(ExperiencePerDamage * (4 * EnemyBaseArmour + 50 * EnemyBaseWard)).XpToAdd`
            let bonus_equiv =
                4.0 * (e_stats.base_armour as f64) + 50.0 * (e_stats.base_max_ward as f64);
            if bonus_equiv > 0.0 {
                for &(ref skill_id, base_rate, flat_xp, pct_xp) in &snap.player_damage_xp_rates {
                    let xp = ((base_rate * bonus_equiv + flat_xp) * (1.0 + pct_xp)).max(0.0);
                    if xp > 0.0 {
                        sample.add_xp(skill_id, xp);
                        session.award_skill_xp(skill_id, xp, cfg);
                    }
                }
            }

            // Enemy loot (skipped in Dungeons per `Dungeon.EnemiesDropLoot == false`)
            if enemies_drop_loot {
                sample.loot_chances = Some([
                    snap.player_loot_item_double,
                    snap.player_loot_buriable_double,
                    snap.player_loot_currency_double,
                ]);
                sample.roll_loot(catalog, &enemy.drops, &mut session.bank, rng);
            }

            // EnemyKilled consumable trigger
            consume_triggers_for_event(
                catalog,
                session,
                &snap,
                "MelvorBase:EnemyKilled",
                p_stats.base_max_ward,
                e_stats.base_max_ward,
                &mut sample,
                rng,
            );

            if let Some(guild) = &mut session.guild {
                guild.kill(ticks_spent - spawned_at);
            }
            session.kills_so_far += 1;
            sample.elapsed_ticks = ticks_spent;
            sample.survived = true;
            sample.kills = 1;
            return (sample, snap);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnStepStatus {
    Attacked,
    StunTicked,
    CannotAttack,
}

#[allow(clippy::too_many_arguments)]
fn step_character_turn(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    enemy: &Enemy,
    enemy_stance: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    side: CombatSide,
    turn_timer_fired: bool,
    p_stats: &mut Arc<LiveCombatantStats>,
    e_stats: &mut Arc<LiveCombatantStats>,
    last_effects_gen: &mut u64,
    enemy_hp: &mut i64,
    player_ward: &mut i64,
    enemy_ward: &mut i64,
    player_armour_broken: &mut bool,
    enemy_armour_broken: &mut bool,
    player_last_dmg_dealt: &mut i64,
    enemy_last_dmg_dealt: &mut i64,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    pending_lethal_check: &mut bool,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> TurnStepStatus {
    // Handle StunnedAction execution first
    let is_stunned = match side {
        CombatSide::Player => matches!(player_turn, TurnActionState::Stunned { .. }),
        CombatSide::Enemy => matches!(enemy_turn, TurnActionState::Stunned { .. }),
    };
    if is_stunned {
        if !turn_timer_fired {
            return TurnStepStatus::StunTicked;
        }
        let next_turns = {
            let t = match side {
                CombatSide::Player => &mut *player_turn,
                CombatSide::Enemy => &mut *enemy_turn,
            };
            match t {
                TurnActionState::Stunned {
                    turns_left,
                    is_executing,
                    ..
                } => {
                    *is_executing = true;
                    *turns_left - 1
                }
                _ => 0,
            }
        };
        let remaining_effect_turns = session
            .player_effects
            .list(side)
            .iter()
            .filter_map(|e| match e.state {
                ActiveEffectState::Stun {
                    turns_left,
                    applied_during_turn,
                    ..
                } => {
                    let rem = if applied_during_turn {
                        turns_left
                    } else {
                        turns_left - 1
                    };
                    (rem > 0).then_some(rem)
                }
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let next_turns = next_turns.max(remaining_effect_turns);
        finish_turn_and_transition(
            catalog,
            session,
            snap,
            enemy,
            enemy_stance,
            area_id,
            is_dungeon,
            side,
            if next_turns > 0 {
                Some(next_turns)
            } else {
                None
            },
            p_stats,
            e_stats,
            last_effects_gen,
            enemy_hp,
            player_ward,
            enemy_ward,
            *player_armour_broken,
            *enemy_armour_broken,
            *player_last_dmg_dealt,
            *enemy_last_dmg_dealt,
            player_is_dying,
            enemy_is_dying,
            lethal_oneshot_death,
            food_exhaustion_death,
            player_turn,
            player_turn_timer,
            enemy_turn,
            enemy_turn_timer,
            sample,
            snapshot_dirty,
            pending_lethal_check,
            cfg,
            rng,
        );
        return TurnStepStatus::StunTicked;
    }

    // AttackAction: extract attack metadata, turn_id & counters
    let (attack, active_turn_id, hit_index, total_attack_count, total_hit_count, started_already) = {
        let t = match side {
            CombatSide::Player => &mut *player_turn,
            CombatSide::Enemy => &mut *enemy_turn,
        };
        match t {
            TurnActionState::Attack {
                attack,
                turn_id,
                is_executing,
                is_started,
                current_hit_index,
                total_attack_count,
                total_hit_count,
                ..
            } => {
                *is_executing = true;
                (
                    attack.clone(),
                    *turn_id,
                    *current_hit_index,
                    *total_attack_count,
                    *total_hit_count,
                    *is_started,
                )
            }
            _ => return TurnStepStatus::StunTicked,
        }
    };

    // CanAttack check (Player only: ammo equipped & attack spell runes on total_attack_count == 0)
    if side == CombatSide::Player {
        let mut can_attack = true;
        if let Some(ammo) = snap
            .configured_supplies
            .ammo
            .as_ref()
            .filter(|a| a.consumes_on_attack)
        {
            sample.require_item(&ammo.item_id, 1);
        } else if let Some(ammo_id) = snap.player_ammo_item_id.as_deref() {
            sample.require_item(ammo_id, 1);
        }
        if snap.player_required_ammo_type.is_some() {
            if let Some(ammo_id) = snap.player_ammo_item_id.as_deref() {
                if snap.player_ammo_depletion_mode == DepletionMode::Deplete
                    && session.stock_of(ammo_id) == 0
                {
                    can_attack = false;
                }
            } else {
                can_attack = false;
            }
        }
        if can_attack && total_attack_count == 0 && snap.player_uses_spells {
            if snap.player_spell_id.is_none() {
                can_attack = false;
            } else {
                require_item_qtys(sample, &snap.player_spell_rune_costs);
                let rune_mode = session.base_loadout.rune_depletion_mode;
                let affordable = rune_mode != DepletionMode::Deplete
                    || snap
                        .player_spell_rune_costs
                        .iter()
                        .all(|rc| session.stock_of(&rc.item_id) >= rc.quantity as u64);
                if !affordable {
                    can_attack = false;
                } else if !roll_chance(rng, snap.player_spell_rune_preservation) {
                    for rc in &snap.player_spell_rune_costs {
                        let q = rc.quantity.max(1) as u64;
                        session.consume_stock(&rc.item_id, q, rune_mode);
                        *sample.runes_consumed.entry(rc.item_id.clone()).or_insert(0) += q;
                        sample.record_item_consumed(&rc.item_id, q);
                    }
                }
            }
        }
        if !can_attack {
            if started_already {
                unbuffer_after_attack_turn(session, snap, CombatSide::Player, snapshot_dirty);
            }
            finish_turn_and_transition(
                catalog,
                session,
                snap,
                enemy,
                enemy_stance,
                area_id,
                is_dungeon,
                CombatSide::Player,
                None,
                p_stats,
                e_stats,
                last_effects_gen,
                enemy_hp,
                player_ward,
                enemy_ward,
                *player_armour_broken,
                *enemy_armour_broken,
                *player_last_dmg_dealt,
                *enemy_last_dmg_dealt,
                player_is_dying,
                enemy_is_dying,
                lethal_oneshot_death,
                food_exhaustion_death,
                player_turn,
                player_turn_timer,
                enemy_turn,
                enemy_turn_timer,
                sample,
                snapshot_dirty,
                pending_lethal_check,
                cfg,
                rng,
            );
            return TurnStepStatus::CannotAttack;
        }
    }

    // OnAttackTurnStarted (total_attack_count == 0): Prayer drain + Imbuement rune burn!
    if total_attack_count == 0 && !started_already {
        let mut need_refresh_before_hit = false;

        if let TurnActionState::Attack { is_started, .. } = match side {
            CombatSide::Player => &mut *player_turn,
            CombatSide::Enemy => &mut *enemy_turn,
        } {
            *is_started = true;
        }
        if !snap.player_prayers.is_empty() || !snap.configured_supplies.prayers.is_empty() {
            need_refresh_before_hit = consume_prayers_for_turn_start(
                session,
                snap,
                side == CombatSide::Enemy,
                sample,
                snapshot_dirty,
                rng,
            );
        }
        if side == CombatSide::Player {
            // Consume Imbuement runes; immediately deactivate if exhausted!
            if snap.player_imbuement_id.is_some() {
                require_item_qtys(sample, &snap.player_imbuement_rune_costs);
                let rune_mode = session.base_loadout.rune_depletion_mode;
                let affordable = rune_mode != DepletionMode::Deplete
                    || snap
                        .player_imbuement_rune_costs
                        .iter()
                        .all(|rc| session.stock_of(&rc.item_id) >= rc.quantity as u64);
                if !affordable {
                    session.mask.imbuement_active = false;
                    session.invalidate_snapshots();
                    *snapshot_dirty = true;
                    need_refresh_before_hit = true;
                } else if !roll_chance(rng, snap.player_imbuement_rune_preservation) {
                    for rc in &snap.player_imbuement_rune_costs {
                        let q = rc.quantity.max(1) as u64;
                        session.consume_stock(&rc.item_id, q, rune_mode);
                        *sample.runes_consumed.entry(rc.item_id.clone()).or_insert(0) += q;
                        sample.record_item_consumed(&rc.item_id, q);
                    }
                }
            } else if let Some(imb) = &snap.configured_supplies.imbuement {
                for (rune_id, qty) in &imb.turn_rune_costs {
                    sample.require_item(rune_id, *qty);
                }
            }
        }
        if need_refresh_before_hit {
            rebuild_snapshot_preserving_buffers(
                catalog,
                session,
                snap,
                enemy,
                enemy_stance,
                area_id,
                is_dungeon,
                cfg,
                sample,
                true,
            );
            *snapshot_dirty = false;
            *pending_lethal_check = false;
            refresh_live_combat_stats(
                catalog,
                session,
                snap,
                p_stats,
                e_stats,
                last_effects_gen,
                Some(enemy_hp),
                Some(player_ward),
                Some(enemy_ward),
            );
        }
    }

    // PerformAttack()
    let was_hit = perform_single_attack_hit(
        catalog,
        session,
        snap,
        side,
        &attack,
        hit_index,
        total_attack_count,
        total_hit_count,
        p_stats,
        e_stats,
        last_effects_gen,
        enemy_hp,
        player_ward,
        enemy_ward,
        player_armour_broken,
        enemy_armour_broken,
        player_last_dmg_dealt,
        enemy_last_dmg_dealt,
        player_is_dying,
        enemy_is_dying,
        lethal_oneshot_death,
        food_exhaustion_death,
        player_turn,
        player_turn_timer,
        enemy_turn,
        enemy_turn_timer,
        sample,
        snapshot_dirty,
        cfg,
        rng,
    );

    // Self-interrupt guard: if `perform_single_attack_hit` replaced/interrupted this attacker's
    // turn (via Stun or InterruptTurn), return immediately without running post-hit counter
    // increments or a duplicate `finish_turn_and_transition`.
    let still_same_turn = match side {
        CombatSide::Player => player_turn.turn_id() == active_turn_id && player_turn.is_executing(),
        CombatSide::Enemy => enemy_turn.turn_id() == active_turn_id && enemy_turn.is_executing(),
    };
    if !still_same_turn {
        return TurnStepStatus::Attacked;
    }

    // Advance AttackAction hit counters (unless an effect already stunned/interrupted this character!)
    let mut turn_finished = false;
    {
        let t = match side {
            CombatSide::Player => &mut *player_turn,
            CombatSide::Enemy => &mut *enemy_turn,
        };
        if let TurnActionState::Attack {
            attack: cur_atk,
            hit_timer,
            current_hit_index,
            current_hit_count,
            total_attack_count: tac,
            total_hit_count: thc,
            ..
        } = t
        {
            *current_hit_count += 1;
            *tac += 1;
            if was_hit {
                *thc += 1;
            }
            if *current_hit_count >= cur_atk.hits[*current_hit_index].count {
                *current_hit_index += 1;
                *current_hit_count = 0;
            }
            if *current_hit_index >= cur_atk.hits.len() {
                turn_finished = true;
            } else {
                hit_timer.start_with_interval(cur_atk.hits[*current_hit_index].interval_ms);
                // Per DLL `CharacterComponent.Tick`: `TurnTimer.Tick()` (IL 0006) starts the
                // attack and arms `hit_timer`, then `CurrentTurn.Tick()` (IL 001E) immediately
                // ticks `hit_timer` once on the opening turn tick (`T+17` for a 300ms follow-up).
                if turn_timer_fired && hit_timer.ticks_left > 1 {
                    let _ = hit_timer.tick();
                }
            }
        }
    }

    if turn_finished {
        // OnAttackTurnExited: unbuffer prayers + unbuffer imbuement
        unbuffer_after_attack_turn(session, snap, side, snapshot_dirty);
        finish_turn_and_transition(
            catalog,
            session,
            snap,
            enemy,
            enemy_stance,
            area_id,
            is_dungeon,
            side,
            None,
            p_stats,
            e_stats,
            last_effects_gen,
            enemy_hp,
            player_ward,
            enemy_ward,
            *player_armour_broken,
            *enemy_armour_broken,
            *player_last_dmg_dealt,
            *enemy_last_dmg_dealt,
            player_is_dying,
            enemy_is_dying,
            lethal_oneshot_death,
            food_exhaustion_death,
            player_turn,
            player_turn_timer,
            enemy_turn,
            enemy_turn_timer,
            sample,
            snapshot_dirty,
            pending_lethal_check,
            cfg,
            rng,
        );
    }

    TurnStepStatus::Attacked
}

fn deactivate_prayer_in_session(session: &mut CombatSessionState, prayer_id: &str) {
    let to_remove: Vec<String> = session
        .base_loadout
        .prayers
        .iter()
        .filter(|(_, pid)| pid.as_str() == prayer_id)
        .map(|(slot, _)| slot.clone())
        .collect();
    for slot in to_remove {
        session.mask.active_prayer_slots.remove(&slot);
    }
    session.invalidate_snapshots();
}

fn consume_prayers_for_turn_start(
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    enemy_turn: bool,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    rng: &mut Xoshiro256PlusPlus,
) -> bool {
    let mode = session.base_loadout.prayer_depletion_mode;
    let mut points_dropped = false;
    let mut deactivated_any = false;
    for pr in &mut snap.player_prayers {
        if !pr.active || pr.buffered || pr.consumes_on_enemy != enemy_turn {
            continue;
        }
        sample.require_prayer(pr.modified_cost);
        let affordable =
            mode != DepletionMode::Deplete || session.prayer_points_remaining >= pr.modified_cost;
        if !affordable {
            pr.active = false;
            deactivate_prayer_in_session(session, &pr.prayer_id);
            *snapshot_dirty = true;
            deactivated_any = true;
            continue;
        }
        if !roll_chance(rng, pr.preservation_chance) {
            if mode == DepletionMode::Deplete {
                session.pay_prayer_points(pr.modified_cost);
                points_dropped = true;
                // Per DLL `ActivePrayerSlot.ActivatedConsumesOnBufferStartedHandler`:
                // `Wallet.RemoveQuantity` (IL 0080) fires `CostTrackerMaxAffordableChangedHandler`
                // synchronously BEFORE `buffered = true` (IL 008F), immediately deactivating this
                // prayer if remaining points can no longer cover its cost.
                if session.prayer_points_remaining < pr.modified_cost {
                    pr.active = false;
                    deactivate_prayer_in_session(session, &pr.prayer_id);
                    *snapshot_dirty = true;
                    deactivated_any = true;
                }
            }
            sample.prayer_points_consumed += pr.modified_cost;
            // Mirror the synchronous post-debit `CostTrackerMaxAffordableChangedHandler` check
            // before `buffered = true`: retaining this prayer through its buffered turn requires
            // `pr.modified_cost` remaining immediately after paying `pr.modified_cost`.
            sample.require_prayer(pr.modified_cost);
        }
        // CostsConsumed fires on preservation too. Guild progress may
        // use the base price even when the wallet paid a modified price.
        if let Some(guild) = &mut session.guild {
            guild.prayer(pr.base_cost.max(0) as u64, pr.modified_cost);
        }
        if pr.active {
            pr.buffered = true;
        }
    }

    // Mirror DLL `PrayerComponent.PointsChangedHandler` and missing-prayer tracking:
    // every configured prayer not currently active & buffered must remain affordable right now.
    for cp in &snap.configured_supplies.prayers {
        let is_buffered = snap
            .player_prayers
            .iter()
            .any(|pr| pr.active && pr.buffered && pr.prayer_id == cp.prayer_id);
        if !is_buffered {
            sample.require_prayer(cp.modified_cost);
        }
    }

    // Immediately deactivate every active unbuffered prayer whose modified cost now exceeds
    // remaining prayer points (matches DLL `PrayerComponent.PointsChangedHandler`!).
    if mode == DepletionMode::Deplete && (points_dropped || deactivated_any) {
        for pr in &mut snap.player_prayers {
            if pr.active && !pr.buffered && pr.modified_cost > session.prayer_points_remaining {
                pr.active = false;
                deactivate_prayer_in_session(session, &pr.prayer_id);
                *snapshot_dirty = true;
                deactivated_any = true;
            }
        }
    }
    deactivated_any
}

fn unbuffer_all_prayers_on_fight_end(
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    snapshot_dirty: &mut bool,
) {
    unbuffer_after_attack_turn(session, snap, CombatSide::Player, snapshot_dirty);
    unbuffer_after_attack_turn(session, snap, CombatSide::Enemy, snapshot_dirty);
}

fn unbuffer_after_attack_turn(
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    side: CombatSide,
    snapshot_dirty: &mut bool,
) {
    let enemy_turn = side == CombatSide::Enemy;
    let p_mode = session.base_loadout.prayer_depletion_mode;
    for pr in &mut snap.player_prayers {
        if pr.consumes_on_enemy == enemy_turn && pr.buffered {
            pr.buffered = false;
            if p_mode == DepletionMode::Deplete
                && session.prayer_points_remaining < pr.modified_cost
            {
                pr.active = false;
                deactivate_prayer_in_session(session, &pr.prayer_id);
                *snapshot_dirty = true;
            }
        }
    }

    if side == CombatSide::Player && snap.player_imbuement_id.is_some() {
        let r_mode = session.base_loadout.rune_depletion_mode;
        if r_mode == DepletionMode::Deplete {
            let still_ok = snap
                .player_imbuement_rune_costs
                .iter()
                .all(|rc| session.stock_of(&rc.item_id) >= rc.quantity as u64);
            if !still_ok {
                session.mask.imbuement_active = false;
                session.invalidate_snapshots();
                *snapshot_dirty = true;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn perform_single_attack_hit(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    attacker: CombatSide,
    attack: &ParsedAttack,
    hit_index: usize,
    prev_total_attack_count: u32,
    prev_total_hit_count: u32,
    p_stats: &mut Arc<LiveCombatantStats>,
    e_stats: &mut Arc<LiveCombatantStats>,
    last_effects_gen: &mut u64,
    enemy_hp: &mut i64,
    player_ward: &mut i64,
    enemy_ward: &mut i64,
    player_armour_broken: &mut bool,
    enemy_armour_broken: &mut bool,
    player_last_dmg_dealt: &mut i64,
    enemy_last_dmg_dealt: &mut i64,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> bool {
    let defender = attacker.opposite();

    // 1. PreHitEffects — applied BEFORE hit chance & damage resolution!
    for pre in &attack.pre_hit_effects {
        if roll_chance(rng, pre.chance) {
            let eff_target = match pre.applies_to {
                RelativeTarget::SelfChar => attacker,
                RelativeTarget::TargetChar => defender,
            };
            apply_single_effect_with_interrupt(
                catalog,
                session,
                snap,
                &pre.effect,
                attacker,
                eff_target,
                p_stats,
                e_stats,
                enemy_hp,
                *player_ward,
                *enemy_ward,
                *player_armour_broken,
                *enemy_armour_broken,
                *player_last_dmg_dealt,
                *enemy_last_dmg_dealt,
                attacker == CombatSide::Player,
                attacker == CombatSide::Enemy,
                player_is_dying,
                enemy_is_dying,
                lethal_oneshot_death,
                food_exhaustion_death,
                player_turn,
                player_turn_timer,
                enemy_turn,
                enemy_turn_timer,
                sample,
                snapshot_dirty,
                rng,
            );
        }
    }

    // Refresh live stats immediately if PreHitEffects mutated active effects so hit roll & damage
    // observe the new modifiers on THIS hit!
    if session.player_effects.generation != *last_effects_gen {
        refresh_live_combat_stats(
            catalog,
            session,
            snap,
            p_stats,
            e_stats,
            last_effects_gen,
            Some(enemy_hp),
            Some(player_ward),
            Some(enemy_ward),
        );
    }

    let (atk_stats, def_stats) = match attacker {
        CombatSide::Player => (&*p_stats, &*e_stats),
        CombatSide::Enemy => (&*e_stats, &*p_stats),
    };

    // 2. Hit Roll (unless immune or unavoidable)
    // Compare both live allocations after pre-hit effects. A nonzero
    // generation can still be back to the original pair after expiry.
    let base = if Arc::ptr_eq(p_stats, &snap.base_player_live)
        && Arc::ptr_eq(e_stats, &snap.base_enemy_live)
    {
        Some(match attacker {
            CombatSide::Player => snap.base_player_attack,
            CombatSide::Enemy => snap.base_enemy_attack,
        })
    } else {
        None
    };
    let hit_chance = base.map_or_else(
        || {
            compute_hit_chance(
                atk_stats.accuracy_rating,
                def_stats.evasion_against_opp,
                atk_stats.flat_hit_chance,
            )
        },
        |b| b.hit_chance,
    );
    let was_hit =
        def_stats.immunity_from <= 0.0 && (!attack.is_avoidable || roll_chance(rng, hit_chance));

    let mut health_damage: i64 = 0;

    if was_hit {
        let p_roll = FormulaRollInput {
            min_hit: p_stats.min_hit,
            max_hit: p_stats.max_hit,
            current_hp: session.auto_eat.current_hp as i64,
            max_hp: p_stats.max_hitpoints,
            last_attack_damage_dealt: *player_last_dmg_dealt,
        };
        let e_roll = FormulaRollInput {
            min_hit: e_stats.min_hit,
            max_hit: e_stats.max_hit,
            current_hp: *enemy_hp,
            max_hp: e_stats.max_hitpoints,
            last_attack_damage_dealt: *enemy_last_dmg_dealt,
        };
        let (src_roll, tgt_roll) = match attacker {
            CombatSide::Player => (p_roll, e_roll),
            CombatSide::Enemy => (e_roll, p_roll),
        };

        // 3. Sum rolled AttackDamage formulas
        let mut raw: i64 = 0;
        for dmg_entry in &attack.hits[hit_index].damage {
            raw += roll_damage_entry(dmg_entry, src_roll, tgt_roll, rng);
        }

        // 4. Critical Hit
        if roll_chance(rng, atk_stats.crit_chance) {
            raw = ((raw as f64) * atk_stats.crit_multiplier) as i64;
            if attacker == CombatSide::Player {
                sample.player_crits += 1;
            }
        }

        // 5. Negation
        if roll_chance(rng, def_stats.attack_damage_negation_chance) {
            raw = 0;
        }

        // 6. ModifyAttackDamage + Apply Damage + Reflect + Ward + Armour Break
        if raw > 0 {
            let attack_dt = attack.damage_type.as_deref().unwrap_or(match attacker {
                CombatSide::Player => snap.player_damage_type.as_str(),
                CombatSide::Enemy => snap.enemy_damage_type.as_str(),
            });
            let defender_res = match (base, &attack.damage_type) {
                (Some(b), None) => b.defender_resistance,
                _ => def_stats.resistance_against(atk_stats, attack_dt),
            };
            let mut d = (raw as f64) * (1.0 + atk_stats.percent_damage_dealt);
            d *= 1.0
                + def_stats.percent_damage_taken
                + def_stats.percent_damage_taken_from
                + def_stats.percent_damage_taken_from_attacks;
            d *= 1.0 - defender_res;

            let (def_ward_cur, def_armour_broken) = match defender {
                CombatSide::Player => (*player_ward, *player_armour_broken),
                CombatSide::Enemy => (*enemy_ward, *enemy_armour_broken),
            };
            let before_ward = d;
            if def_stats.max_ward > 0 && def_ward_cur > 0 {
                let ward_pct =
                    ((def_ward_cur as f64) / (def_stats.max_ward as f64)).clamp(0.0, 1.0);
                d *= 1.0 - ward_pct;
            }
            let ward_reduction = (before_ward - d).max(0.) as u64;
            if !def_armour_broken {
                d -= def_stats.armour as f64;
            }
            let final_dmg = (d.max(1.0)) as i64;

            // Deal damage to defender health
            match defender {
                CombatSide::Enemy => {
                    let actual = final_dmg.min((*enemy_hp).max(0));
                    *enemy_hp -= actual;
                    health_damage = actual;
                    sample.total_damage_dealt_to_enemy += actual as u64;
                    if let Some(guild) = &mut session.guild {
                        guild.damage(actual as u64, ward_reduction, None);
                    }
                    if *enemy_hp <= 0 {
                        *enemy_is_dying = true;
                    }
                    // Lifesteal to Player
                    if actual > 0 && atk_stats.lifesteal > 0.0 && session.auto_eat.current_hp > 0.0
                    {
                        let heal = (((actual as f64) * atk_stats.lifesteal) as i64).max(1);
                        let new_hp = (session.auto_eat.current_hp + heal as f64)
                            .min(p_stats.max_hitpoints as f64);
                        let gained = (new_hp - session.auto_eat.current_hp).max(0.0) as u64;
                        session.auto_eat.current_hp = new_hp;
                        sample.total_lifesteal_healed += gained;
                        if let Some(guild) = &mut session.guild {
                            guild.lifesteal(gained);
                        }
                    }
                    // Enemy Reflect back to Player (`ModifyReflectDamage` uses Enemy's DamageType,
                    // minimum 1 dmg before `HP - 1` clamp, triggers full Auto-Eat side-effects & Enemy Lifesteal)
                    if actual > 0 && def_stats.percent_attack_reflect > 0.0 {
                        let raw_ref = ((actual as f64) * def_stats.percent_attack_reflect) as i64;
                        let player_res =
                            p_stats.resistance_against(e_stats, &snap.enemy_damage_type);
                        let mut rd = (raw_ref as f64)
                            * (1.0 + e_stats.percent_damage_dealt)
                            * (1.0
                                + p_stats.percent_damage_taken
                                + p_stats.percent_damage_taken_from)
                            * (1.0 - player_res);
                        if !*player_armour_broken {
                            rd -= p_stats.armour as f64;
                        }
                        let cur_hp = session.auto_eat.current_hp as i64;
                        let capped_ref = ((rd as i64).max(1)).min((cur_hp - 1).max(0));
                        if capped_ref > 0 {
                            sample.total_reflect_damage += capped_ref as u64;
                            apply_player_damage_with_side_effects(
                                catalog,
                                session,
                                snap,
                                capped_ref,
                                PlayerDamageKind::Reflect,
                                p_stats,
                                e_stats,
                                enemy_hp,
                                *player_ward,
                                *enemy_ward,
                                *player_armour_broken,
                                *enemy_armour_broken,
                                *player_last_dmg_dealt,
                                *enemy_last_dmg_dealt,
                                true,
                                false,
                                player_is_dying,
                                enemy_is_dying,
                                lethal_oneshot_death,
                                food_exhaustion_death,
                                player_turn,
                                player_turn_timer,
                                enemy_turn,
                                enemy_turn_timer,
                                sample,
                                snapshot_dirty,
                                rng,
                                0,
                                true,
                            );
                            // Character Lifesteal to Enemy on reflected damage (`Health.Damaged`)
                            if def_stats.lifesteal > 0.0 && *enemy_hp > 0 {
                                let heal =
                                    (((capped_ref as f64) * def_stats.lifesteal) as i64).max(1);
                                *enemy_hp = (*enemy_hp + heal).min(e_stats.max_hitpoints);
                            }
                        }
                    }
                }
                CombatSide::Player => {
                    // Only an incoming hit needs the type to outlive a mutable
                    // snapshot update during Auto-Eat and effect processing.
                    let incoming = Arc::clone(&snap.shared);
                    let attack_damage_kind = PlayerDamageKind::Attack {
                        raw_damage: raw,
                        damage_type: attack
                            .damage_type
                            .as_deref()
                            .unwrap_or(&incoming.enemy_damage_type),
                        player_armour_broken: *player_armour_broken,
                    };
                    if session.player_effects.has_any_effects()
                        && !sample.inherent_lethal_oneshot_warning
                    {
                        // A live effect can change the attack or lower maximum HP after
                        // the static snapshot's analytical guard was calculated. Test
                        // this hit, even when an earlier depleted-food hit was lethal.
                        let live_auto_eat =
                            snap.auto_eat_cfg.with_max_hp(p_stats.max_hitpoints as f64);
                        if hit_exceeds_health_guard(
                            final_dmg,
                            live_auto_eat.safe_max_hit(),
                            p_stats.max_hitpoints,
                        ) {
                            sample.lethal_oneshot_warning = true;
                            sample.inherent_lethal_oneshot_warning = session.mask.food_active
                                || !food_restored_prevents_lethal_hit(
                                    catalog,
                                    session,
                                    snap,
                                    attack_damage_kind,
                                );
                        }
                    }
                    let old_hp = session.auto_eat.current_hp as i64;
                    let actual = final_dmg.min(old_hp.max(0));
                    health_damage = actual;
                    apply_player_damage_with_side_effects(
                        catalog,
                        session,
                        snap,
                        final_dmg,
                        attack_damage_kind,
                        p_stats,
                        e_stats,
                        enemy_hp,
                        *player_ward,
                        *enemy_ward,
                        *player_armour_broken,
                        *enemy_armour_broken,
                        *player_last_dmg_dealt,
                        *enemy_last_dmg_dealt,
                        false,
                        true,
                        player_is_dying,
                        enemy_is_dying,
                        lethal_oneshot_death,
                        food_exhaustion_death,
                        player_turn,
                        player_turn_timer,
                        enemy_turn,
                        enemy_turn_timer,
                        sample,
                        snapshot_dirty,
                        rng,
                        0,
                        true,
                    );
                    // Lifesteal to Enemy
                    if actual > 0 && atk_stats.lifesteal > 0.0 && *enemy_hp > 0 {
                        let heal = (((actual as f64) * atk_stats.lifesteal) as i64).max(1);
                        *enemy_hp = (*enemy_hp + heal).min(e_stats.max_hitpoints);
                    }
                    // Player Reflect back to Enemy (`ModifyReflectDamage` uses Player's DamageType,
                    // minimum 1 dmg before `Enemy HP - 1` clamp, triggers Player Lifesteal)
                    if actual > 0 && def_stats.percent_attack_reflect > 0.0 {
                        let raw_ref = ((actual as f64) * def_stats.percent_attack_reflect) as i64;
                        let enemy_res =
                            e_stats.resistance_against(p_stats, &snap.player_damage_type);
                        let mut rd = (raw_ref as f64)
                            * (1.0 + p_stats.percent_damage_dealt)
                            * (1.0
                                + e_stats.percent_damage_taken
                                + e_stats.percent_damage_taken_from)
                            * (1.0 - enemy_res);
                        if !*enemy_armour_broken {
                            rd -= e_stats.armour as f64;
                        }
                        let capped_ref = ((rd as i64).max(1)).min((*enemy_hp - 1).max(0));
                        if capped_ref > 0 {
                            *enemy_hp -= capped_ref;
                            sample.total_reflect_damage += capped_ref as u64;
                            sample.total_damage_dealt_to_enemy += capped_ref as u64;
                            if let Some(guild) = &mut session.guild {
                                guild.damage(capped_ref as u64, 0, None);
                            }
                            // Character Lifesteal to Player on reflected damage (`Health.Damaged`)
                            if def_stats.lifesteal > 0.0 && session.auto_eat.current_hp > 0.0 {
                                let heal =
                                    (((capped_ref as f64) * def_stats.lifesteal) as i64).max(1);
                                let new_hp = (session.auto_eat.current_hp + heal as f64)
                                    .min(p_stats.max_hitpoints as f64);
                                let gained = (new_hp - session.auto_eat.current_hp).max(0.0) as u64;
                                session.auto_eat.current_hp = new_hp;
                                sample.total_lifesteal_healed += gained;
                                if let Some(guild) = &mut session.guild {
                                    guild.lifesteal(gained);
                                }
                            }
                        }
                    }
                }
            }

            // Ward Damage
            match defender {
                CombatSide::Enemy => {
                    if *enemy_ward > 0 {
                        let wd = if roll_chance(rng, atk_stats.double_ward_damage_chance) {
                            2
                        } else {
                            1
                        };
                        *enemy_ward = (*enemy_ward - wd).max(0);
                    }
                    if (e_stats.base_armour > 0 || e_stats.armour > 0)
                        && final_dmg >= e_stats.armour
                    {
                        *enemy_armour_broken = true;
                    }
                }
                CombatSide::Player => {
                    if *player_ward > 0 {
                        let wd = if roll_chance(rng, atk_stats.double_ward_damage_chance) {
                            2
                        } else {
                            1
                        };
                        *player_ward = (*player_ward - wd).max(0);
                    }
                    if (p_stats.base_armour > 0 || p_stats.armour > 0)
                        && final_dmg >= p_stats.armour
                    {
                        *player_armour_broken = true;
                    }
                }
            }
        }

        // Update LastAttackDamageDealt BEFORE OnHitEffects (BleedEffect reads LastAttackDamageDealt!)
        match attacker {
            CombatSide::Player => *player_last_dmg_dealt = health_damage,
            CombatSide::Enemy => *enemy_last_dmg_dealt = health_damage,
        }

        // OnHitEffects
        for on_hit in &attack.on_hit_effects {
            if roll_chance(rng, on_hit.chance) {
                let eff_target = match on_hit.applies_to {
                    RelativeTarget::SelfChar => attacker,
                    RelativeTarget::TargetChar => defender,
                };
                apply_single_effect_with_interrupt(
                    catalog,
                    session,
                    snap,
                    &on_hit.effect,
                    attacker,
                    eff_target,
                    p_stats,
                    e_stats,
                    enemy_hp,
                    *player_ward,
                    *enemy_ward,
                    *player_armour_broken,
                    *enemy_armour_broken,
                    *player_last_dmg_dealt,
                    *enemy_last_dmg_dealt,
                    attacker == CombatSide::Player,
                    attacker == CombatSide::Enemy,
                    player_is_dying,
                    enemy_is_dying,
                    lethal_oneshot_death,
                    food_exhaustion_death,
                    player_turn,
                    player_turn_timer,
                    enemy_turn,
                    enemy_turn_timer,
                    sample,
                    snapshot_dirty,
                    rng,
                );
            }
        }
    } else {
        match attacker {
            CombatSide::Player => *player_last_dmg_dealt = 0,
            CombatSide::Enemy => *enemy_last_dmg_dealt = 0,
        }
    }

    let total_attack_count = prev_total_attack_count + 1;
    let total_hit_count = prev_total_hit_count + u32::from(was_hit);
    let total_miss_count = total_attack_count - total_hit_count;

    // Track attack/hit counters
    match attacker {
        CombatSide::Player => {
            sample.player_attacks_performed += 1;
            if was_hit {
                sample.player_hits_landed += 1;
            }
        }
        CombatSide::Enemy => {
            sample.enemy_attacks_performed += 1;
            if was_hit {
                sample.enemy_hits_landed += 1;
            } else if let Some(guild) = &mut session.guild {
                guild.evade();
            }
        }
    }

    // Fire `OnAttack` triggers on attacker and `WhenAttacked` triggers on defender BEFORE
    // `on_attacked`/`on_defended` (matching C# delegate subscription order: `ActiveCombatEffectModifier`
    // subscribes at `OnBonusesLoaded`, before any fight-created `ActiveAttackChargingEffect` or
    // `ActiveAttackCountingEffect`!). Passing `is_attacking = true` ensures newly created/charged
    // effects have their `applied_while_attacking`/`applied_during_attack` guard cleared by the
    // immediately following `on_attacked`/`on_defended` call, while already-charged effects are
    // NOT re-added on the hit that consumes them!
    if !snap.shared.combat_effect_triggers.is_empty() {
        fire_attack_and_defend_triggers(
            catalog,
            session,
            snap,
            attacker,
            defender,
            total_attack_count,
            total_hit_count,
            total_miss_count,
            was_hit,
            p_stats,
            e_stats,
            enemy_hp,
            *player_ward,
            *enemy_ward,
            *player_armour_broken,
            *enemy_armour_broken,
            *player_last_dmg_dealt,
            *enemy_last_dmg_dealt,
            player_is_dying,
            enemy_is_dying,
            lethal_oneshot_death,
            food_exhaustion_death,
            player_turn,
            player_turn_timer,
            enemy_turn,
            enemy_turn_timer,
            sample,
            snapshot_dirty,
            rng,
        );
    }

    // ActiveAttackChargingEffect (`Attacked`) & ActiveAttackCountingEffect (`Defended`)
    session.player_effects.on_attacked(attacker, was_hit);
    session.player_effects.on_defended(defender);

    // Player-specific OnAttack hooks: Ammo consumption, Combat XP, Prayer XP, CharacterAttacked consumables
    if attacker == CombatSide::Player {
        if let Some(ammo_id) = snap.player_ammo_item_id.as_deref()
            && !roll_chance(rng, snap.player_ammo_preservation)
        {
            session.consume_stock(ammo_id, 1, snap.player_ammo_depletion_mode);
            sample.ammo_consumed += 1;
            sample.record_item_consumed(ammo_id, 1);
            if snap.player_ammo_depletion_mode == DepletionMode::Deplete
                && session.stock_of(ammo_id) == 0
            {
                session.mask.ammo_active = false;
                session.mask.depleted_items.insert(ammo_id.to_string());
                session.invalidate_snapshots();
                *snapshot_dirty = true;
            }
        }

        if was_hit && health_damage > 0 {
            let mut gained_any_xp = false;
            for &(ref skill_id, base_rate, flat_xp, pct_xp) in &snap.player_damage_xp_rates {
                let per_dmg = ((base_rate + flat_xp) * (1.0 + pct_xp)).max(0.0);
                let xp = per_dmg * (health_damage as f64);
                if xp > 0.0 {
                    sample.add_xp(skill_id, xp);
                    if session.award_skill_xp(skill_id, xp, cfg) {
                        *snapshot_dirty = true;
                    }
                    gained_any_xp = true;
                }
            }

            // Prayer XP: `sqrt(3 + 0.2 * HealthDamage * Σ(activePrayer.Data.Cost.Quantity))`
            let sum_base_prayer_cost: i64 = snap
                .player_prayers
                .iter()
                .filter(|p| p.active)
                .map(|p| p.base_cost)
                .sum();
            if sum_base_prayer_cost > 0 {
                let base_pr_xp = compute_prayer_base_xp(health_damage, sum_base_prayer_cost);
                let mod_pr_xp = ((base_pr_xp + snap.player_prayer_xp_flat)
                    * (1.0 + snap.player_prayer_xp_pct))
                    .max(0.0);
                if mod_pr_xp > 0.0 {
                    sample.add_xp("MelvorBase:Prayer", mod_pr_xp);
                    if session.award_skill_xp("MelvorBase:Prayer", mod_pr_xp, cfg) {
                        *snapshot_dirty = true;
                    }
                    gained_any_xp = true;
                }
            }
            if gained_any_xp {
                *snapshot_dirty |= consume_triggers_for_event(
                    catalog,
                    session,
                    snap,
                    "MelvorBase:GainExperience",
                    p_stats.base_max_ward,
                    e_stats.base_max_ward,
                    sample,
                    rng,
                );
            }
        }
    }

    // Skip dispatch only when active triggers, configured-but-depleted slots, and
    // charge-draining Astrology bonus events are all absent.
    let has_active_astrology_bonus = session
        .active_astrology_bonus_event
        .as_ref()
        .is_some_and(|a| a.is_activated && a.charges_left > 0);
    if snap.has_compiled_player_triggers
        || snap.has_compiled_configured_triggers
        || has_active_astrology_bonus
    {
        let event = if attacker == CombatSide::Player {
            "MelvorBase:CharacterAttacked"
        } else {
            "MelvorBase:CharacterDefended"
        };
        *snapshot_dirty |= consume_triggers_for_event_attack(
            catalog,
            session,
            snap,
            event,
            was_hit,
            total_attack_count,
            total_hit_count,
            total_miss_count,
            p_stats.base_max_ward,
            e_stats.base_max_ward,
            sample,
            rng,
        );
    }

    was_hit
}

fn apply_player_damage(
    session: &mut CombatSessionState,
    snap: &FightStaticSnapshot,
    live_max_hp: f64,
    raw_damage: i64,
    sample: &mut EncounterSample,
    rng: &mut Xoshiro256PlusPlus,
) -> crate::stats::AutoEatOutcome {
    let old_hp = session.auto_eat.current_hp;
    let prev_consumed = session.auto_eat.total_food_consumed;
    let live_ae_cfg = snap.auto_eat_cfg.with_max_hp(live_max_hp);
    let ae_out = session
        .auto_eat
        .apply_damage_with_roll(raw_damage as f64, &live_ae_cfg, |p| roll_chance(rng, p));
    let actual_dmg = (raw_damage as f64).min(old_hp.max(0.0)) as u64;
    sample.total_damage_taken_by_player += actual_dmg;
    sample.auto_eat_triggers += u64::from(ae_out.triggers);
    if ae_out.triggers > 0
        && let Some(guild) = &mut session.guild
    {
        let after_hit = (old_hp - raw_damage as f64).max(0.);
        guild.auto_eat((ae_out.hp_after - after_hit).max(0.) as u64);
    }
    sample.food_eaten += u64::from(ae_out.food_eaten);
    let newly_consumed = session.auto_eat.total_food_consumed - prev_consumed;
    let food_id = snap
        .configured_supplies
        .food
        .as_ref()
        .map(|f| f.item_id.as_str())
        .or_else(|| {
            session
                .base_loadout
                .food
                .as_ref()
                .map(|f| f.item_id.as_str())
        });
    if ae_out.food_required > 0 {
        sample.food_required = sample
            .food_required
            .max(sample.food_consumed.saturating_add(ae_out.food_required));
        if let Some(fid) = food_id {
            sample.require_item(fid, ae_out.food_required);
        }
    } else if ae_out.survived
        && ae_out.triggers == 0
        && ae_out.hp_after < old_hp
        && ae_out.hp_after > 0.0
        && ae_out.hp_after <= live_ae_cfg.threshold_hp()
        && let Some(food) = snap
            .configured_supplies
            .food
            .as_ref()
            .filter(|f| f.has_healing)
    {
        sample.food_required = sample
            .food_required
            .max(sample.food_consumed.saturating_add(1));
        sample.require_item(&food.item_id, 1);
    }
    sample.food_consumed += newly_consumed;
    if newly_consumed > 0
        && let Some(fid) = food_id
    {
        sample.record_item_consumed(fid, newly_consumed);
    }
    if newly_consumed > 0
        && let Some(food_id) = session
            .base_loadout
            .food
            .as_ref()
            .filter(|f| f.depletion_mode == DepletionMode::Deplete)
            .map(|f| f.item_id.clone())
    {
        session.bank.consume(&food_id, newly_consumed);
        session.sync_pool_stock(&food_id, session.auto_eat.food_remaining);
    }
    ae_out
}

#[derive(Clone, Copy)]
enum PlayerDamageKind<'a> {
    Attack {
        raw_damage: i64,
        damage_type: &'a str,
        player_armour_broken: bool,
    },
    Effect {
        source: CombatSide,
        effect_id: &'a str,
        raw_damage: i64,
        damage_type: &'a str,
        player_armour_broken: bool,
        include_source_dealt: bool,
    },
    Reflect,
}

fn food_restored_prevents_lethal_hit(
    catalog: &GameCatalog,
    session: &CombatSessionState,
    snap: &FightStaticSnapshot,
    damage_kind: PlayerDamageKind<'_>,
) -> bool {
    let Some(stocked) = snap.food_restored_snapshot.as_deref() else {
        return false;
    };
    if stocked.auto_eat_cfg.threshold_hp() <= 0.0
        || stocked.auto_eat_cfg.safe_max_hit() <= 0.0
        || analytical_lethal_warning_shared(catalog, stocked)
    {
        return false;
    }
    let p_dyn = compute_dynamic_char_mods(
        &session.player_effects,
        CombatSide::Player,
        &stocked.player_style,
        &stocked.player_stance,
        &stocked.player_element,
        &stocked.relevant_damage_types,
        &stocked.enemy_style,
        &stocked.enemy_stance,
        &stocked.enemy_element,
    );
    let e_dyn = compute_dynamic_char_mods(
        &session.player_effects,
        CombatSide::Enemy,
        &stocked.enemy_style,
        &stocked.enemy_stance,
        &stocked.enemy_element,
        &stocked.relevant_damage_types,
        &stocked.player_style,
        &stocked.player_stance,
        &stocked.player_element,
    );
    let stocked_p = compute_live_stats(
        catalog,
        &stocked.player_base_levels,
        &stocked.player_base_stats,
        &stocked.player_static_mods,
        &p_dyn,
        &stocked.player_style,
        &stocked.player_stance,
        &stocked.enemy_stance,
        &stocked.relevant_damage_types,
        stocked.area_darkness,
        false,
    );
    let stocked_e = compute_live_stats(
        catalog,
        &stocked.enemy_base_levels,
        &stocked.enemy_base_stats,
        &stocked.enemy_static_mods,
        &e_dyn,
        &stocked.enemy_style,
        &stocked.enemy_stance,
        &stocked.player_stance,
        &stocked.relevant_damage_types,
        0,
        true,
    );
    let stocked_ae = stocked
        .auto_eat_cfg
        .with_max_hp(stocked_p.max_hitpoints as f64);
    if stocked_ae.threshold_hp() <= 0.0 || stocked_ae.safe_max_hit() <= 0.0 {
        return false;
    }
    let stocked_dmg = match damage_kind {
        PlayerDamageKind::Attack {
            raw_damage,
            damage_type,
            player_armour_broken,
        } => {
            if stocked_p.immunity_from > 0.0 {
                0
            } else {
                let res = stocked_p.resistance_against(&stocked_e, damage_type);
                let mut d = (raw_damage as f64) * (1.0 + stocked_e.percent_damage_dealt);
                d *= 1.0
                    + stocked_p.percent_damage_taken
                    + stocked_p.percent_damage_taken_from
                    + stocked_p.percent_damage_taken_from_attacks;
                d *= 1.0 - res;
                if !player_armour_broken {
                    d -= stocked_p.armour as f64;
                }
                (d.max(1.0)) as i64
            }
        }
        PlayerDamageKind::Effect {
            source,
            effect_id,
            raw_damage,
            damage_type,
            player_armour_broken,
            include_source_dealt,
        } => {
            let eff_taken = stocked
                .player_static_mods
                .static_effect_damage_taken(effect_id)
                + session
                    .player_effects
                    .dynamic_effect_damage_taken(CombatSide::Player, effect_id);
            let res = stocked_p.resistance_against(&stocked_e, damage_type);
            let src_dealt = if include_source_dealt {
                match source {
                    CombatSide::Player => stocked_p.percent_damage_dealt,
                    CombatSide::Enemy => stocked_e.percent_damage_dealt,
                }
            } else {
                0.0
            };
            let mut d = (raw_damage as f64) * (1.0 + src_dealt);
            d *= 1.0
                + stocked_p.percent_damage_taken
                + eff_taken
                + if include_source_dealt {
                    stocked_p.percent_damage_taken_from
                } else {
                    0.0
                };
            d *= 1.0 - res;
            if !player_armour_broken {
                d -= stocked_p.armour as f64;
            }
            (d.max(1.0)) as i64
        }
        PlayerDamageKind::Reflect => return false,
    };
    !hit_exceeds_health_guard(
        stocked_dmg,
        stocked_ae.safe_max_hit(),
        stocked_p.max_hitpoints,
    )
}

/// Shared Player damage + synchronous Auto-Eat side-effect handler across all 4 player-damage paths
/// (enemy attack, in-fight CombatEffect DoT, enemy Reflect, and spawn-phase DoT): fires `FoodEaten`
/// CombatEffect triggers, `FoodEaten` consumable triggers, and clears `mask.food_active` + invalidates
/// snapshots on `food_exhausted`.
#[allow(clippy::too_many_arguments)]
fn apply_player_damage_with_side_effects(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    raw_damage: i64,
    damage_kind: PlayerDamageKind<'_>,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
    enemy_hp: &mut i64,
    player_ward: i64,
    enemy_ward: i64,
    player_armour_broken: bool,
    enemy_armour_broken: bool,
    player_last_dmg_dealt: i64,
    enemy_last_dmg_dealt: i64,
    player_is_attacking: bool,
    enemy_is_attacking: bool,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    rng: &mut Xoshiro256PlusPlus,
    depth: u8,
    enemy_active: bool,
) {
    let ae_out = apply_player_damage(
        session,
        snap,
        p_stats.max_hitpoints as f64,
        raw_damage,
        sample,
        rng,
    );
    if !ae_out.survived {
        if !*player_is_dying {
            *player_is_dying = true;
            let has_deplete_healing_food = session.base_loadout.food.as_ref().is_some_and(|food| {
                food.enabled
                    && food.depletion_mode == DepletionMode::Deplete
                    && catalog.items.get(&food.item_id).is_some_and(|item| {
                        item.capabilities
                            .food
                            .as_ref()
                            .is_some_and(|f| f.base_healing > 0)
                    })
            });
            let food_depletion_lost_defense = ae_out.lethal_oneshot
                && ae_out.food_exhausted
                && has_deplete_healing_food
                && food_restored_prevents_lethal_hit(catalog, session, snap, damage_kind);
            let ae_threshold_active = snap.auto_eat_cfg.threshold_hp() > 0.0
                || snap
                    .food_restored_snapshot
                    .as_deref()
                    .is_some_and(|stocked| {
                        stocked.auto_eat_cfg.threshold_hp() > 0.0
                            && stocked.auto_eat_cfg.safe_max_hit() > 0.0
                    });
            *lethal_oneshot_death = ae_out.lethal_oneshot && !food_depletion_lost_defense;
            *food_exhaustion_death = (food_depletion_lost_defense || !ae_out.lethal_oneshot)
                && ae_out.food_exhausted
                && ae_threshold_active
                && has_deplete_healing_food;
            if *food_exhaustion_death
                && let Some(food) = snap
                    .configured_supplies
                    .food
                    .as_ref()
                    .filter(|f| f.has_healing)
            {
                sample.food_required = sample
                    .food_required
                    .max(sample.food_consumed.saturating_add(1));
                sample.require_item(&food.item_id, 1);
            }
        }
    } else if ae_out.triggers > 0 {
        fire_effect_triggers_with_enemy_active(
            catalog,
            session,
            snap,
            CombatSide::Player,
            CombatEffectTriggerKind::FoodEaten {
                is_auto_eat: Some(true),
            },
            p_stats,
            e_stats,
            enemy_hp,
            player_ward,
            enemy_ward,
            player_armour_broken,
            enemy_armour_broken,
            player_last_dmg_dealt,
            enemy_last_dmg_dealt,
            player_is_attacking,
            enemy_is_attacking,
            player_is_dying,
            enemy_is_dying,
            lethal_oneshot_death,
            food_exhaustion_death,
            player_turn,
            player_turn_timer,
            enemy_turn,
            enemy_turn_timer,
            sample,
            snapshot_dirty,
            rng,
            depth,
            enemy_active,
        );
        *snapshot_dirty |= consume_triggers_for_event(
            catalog,
            session,
            snap,
            "MelvorBase:FoodEaten",
            p_stats.base_max_ward,
            e_stats.base_max_ward,
            sample,
            rng,
        );
    }
    if ae_out.food_exhausted
        && session.mask.food_active
        && !snap.auto_eat_cfg.infinite_food
        && session.auto_eat.food_remaining == 0
    {
        session.mask.food_active = false;
        session.invalidate_snapshots();
        *snapshot_dirty = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_turn_and_transition(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    enemy: &Enemy,
    enemy_stance: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    side: CombatSide,
    continue_stun_turns: Option<i64>,
    p_stats: &mut Arc<LiveCombatantStats>,
    e_stats: &mut Arc<LiveCombatantStats>,
    last_effects_gen: &mut u64,
    enemy_hp: &mut i64,
    player_ward: &mut i64,
    enemy_ward: &mut i64,
    player_armour_broken: bool,
    enemy_armour_broken: bool,
    player_last_dmg_dealt: i64,
    enemy_last_dmg_dealt: i64,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    pending_lethal_check: &mut bool,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) {
    // Per DLL `SetNewTurnAction`: `_currentTurn.Exit()` sets `IsExecuting = false` BEFORE
    // `TurnEnded?.Invoke(...)` fires so chained `RemovalEffect`s (e.g. `StunImmunity`) observe
    // `IsExecuting == false` and expire after exact configured turns!
    match side {
        CombatSide::Player => player_turn.set_executing(false),
        CombatSide::Enemy => enemy_turn.set_executing(false),
    }

    // 1. Fire TurnEnded handlers (EndOfTurnDamage, EndOfTurnHealing, Stun/TurnCounting/RandomMagnitude)
    if !session.player_effects.list(side).is_empty() {
        let p_roll = FormulaRollInput {
            min_hit: p_stats.min_hit,
            max_hit: p_stats.max_hit,
            current_hp: session.auto_eat.current_hp as i64,
            max_hp: p_stats.max_hitpoints,
            last_attack_damage_dealt: player_last_dmg_dealt,
        };
        let e_roll = FormulaRollInput {
            min_hit: e_stats.min_hit,
            max_hit: e_stats.max_hit,
            current_hp: *enemy_hp,
            max_hp: e_stats.max_hitpoints,
            last_attack_damage_dealt: enemy_last_dmg_dealt,
        };
        let turn_events = session
            .player_effects
            .on_turn_ended(side, p_roll, e_roll, rng);
        process_effect_events(
            catalog,
            session,
            snap,
            turn_events,
            p_stats,
            e_stats,
            enemy_hp,
            *player_ward,
            *enemy_ward,
            player_armour_broken,
            enemy_armour_broken,
            player_last_dmg_dealt,
            enemy_last_dmg_dealt,
            player_is_dying,
            enemy_is_dying,
            lethal_oneshot_death,
            food_exhaustion_death,
            player_turn,
            player_turn_timer,
            enemy_turn,
            enemy_turn_timer,
            sample,
            snapshot_dirty,
            rng,
        );
    }
    if side == CombatSide::Player {
        *snapshot_dirty |= consume_triggers_for_event(
            catalog,
            session,
            snap,
            "MelvorBase:CharacterTurnEnded",
            p_stats.base_max_ward,
            e_stats.base_max_ward,
            sample,
            rng,
        );
    }

    // SetNewTurnAction fires TurnEnded before Enter reads the next attack list and interval.
    // Flush any snapshot rebuild (e.g. prayer/imbuement unbuffering or CharacterTurnEnded
    // consumable depletion) and refresh live stats unconditionally when rebuilt or when effects changed.
    if *snapshot_dirty {
        rebuild_snapshot_preserving_buffers(
            catalog,
            session,
            snap,
            enemy,
            enemy_stance,
            area_id,
            is_dungeon,
            cfg,
            sample,
            false,
        );
        *snapshot_dirty = false;
        *pending_lethal_check = true;
        refresh_live_combat_stats(
            catalog,
            session,
            snap,
            p_stats,
            e_stats,
            last_effects_gen,
            Some(enemy_hp),
            Some(player_ward),
            Some(enemy_ward),
        );
    } else if session.player_effects.generation != *last_effects_gen {
        refresh_live_combat_stats(
            catalog,
            session,
            snap,
            p_stats,
            e_stats,
            last_effects_gen,
            Some(enemy_hp),
            Some(player_ward),
            Some(enemy_ward),
        );
    }

    // Remain in `TurnActionState::Stunned` while any active `ActiveEffectState::Stun` remains on `side`.
    let active_stun_turns = session
        .player_effects
        .list(side)
        .iter()
        .filter_map(|e| match e.state {
            ActiveEffectState::Stun { turns_left, .. } if turns_left > 0 => Some(turns_left),
            _ => None,
        })
        .max();
    let continue_stun_turns = match (continue_stun_turns, active_stun_turns) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    // 2. Enter next TurnAction (Stunned if continuing stun, else fresh AttackAction)
    let (turn_slot, timer, attacks, interval_ms) = match side {
        CombatSide::Player => (
            player_turn,
            player_turn_timer,
            &snap.player_attacks,
            p_stats.attack_interval_ms,
        ),
        CombatSide::Enemy => (
            enemy_turn,
            enemy_turn_timer,
            &snap.enemy_attacks,
            e_stats.attack_interval_ms,
        ),
    };
    let next_turn_id = turn_slot.turn_id().wrapping_add(1);
    if let Some(turns_left) = continue_stun_turns {
        *turn_slot = TurnActionState::Stunned {
            turn_id: next_turn_id,
            turns_left,
            is_executing: false,
        };
    } else {
        *turn_slot = TurnActionState::Attack {
            attack: roll_next_attack(attacks, rng),
            turn_id: next_turn_id,
            is_executing: false,
            is_started: false,
            hit_timer: CombatTickTimer::default(),
            current_hit_index: 0,
            current_hit_count: 0,
            total_attack_count: 0,
            total_hit_count: 0,
        };
    }
    timer.start_with_interval(interval_ms);
}

const MAX_EFFECT_EVENT_RECURSION_DEPTH: u8 = 8;

#[allow(clippy::too_many_arguments)]
fn process_effect_events(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    events: Vec<EffectTickEvent>,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
    enemy_hp: &mut i64,
    player_ward: i64,
    enemy_ward: i64,
    player_armour_broken: bool,
    enemy_armour_broken: bool,
    player_last_dmg_dealt: i64,
    enemy_last_dmg_dealt: i64,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    rng: &mut Xoshiro256PlusPlus,
) {
    process_effect_events_with_depth(
        catalog,
        session,
        snap,
        events,
        p_stats,
        e_stats,
        enemy_hp,
        player_ward,
        enemy_ward,
        player_armour_broken,
        enemy_armour_broken,
        player_last_dmg_dealt,
        enemy_last_dmg_dealt,
        player_is_dying,
        enemy_is_dying,
        lethal_oneshot_death,
        food_exhaustion_death,
        player_turn,
        player_turn_timer,
        enemy_turn,
        enemy_turn_timer,
        sample,
        snapshot_dirty,
        rng,
        0,
    );
}

#[allow(clippy::too_many_arguments)]
fn process_effect_events_with_depth(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    events: Vec<EffectTickEvent>,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
    enemy_hp: &mut i64,
    player_ward: i64,
    enemy_ward: i64,
    player_armour_broken: bool,
    enemy_armour_broken: bool,
    player_last_dmg_dealt: i64,
    enemy_last_dmg_dealt: i64,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    rng: &mut Xoshiro256PlusPlus,
    depth: u8,
) {
    for ev in events {
        match ev {
            EffectTickEvent::DealEffectDamage {
                source,
                target,
                effect_id,
                raw_damage,
                damage_type,
            } => {
                // `ActiveCombatEffect.Damage`: `if (Target.Ward.Current <= 0)`
                let tgt_ward = match target {
                    CombatSide::Player => player_ward.min(p_stats.max_ward),
                    CombatSide::Enemy => enemy_ward.min(e_stats.max_ward),
                };
                if tgt_ward > 0 {
                    continue;
                }
                let (
                    src_stats,
                    tgt_stats,
                    tgt_armour_broken,
                    tgt_static_eff_taken,
                    src_static_eff_ls,
                ) = match (source, target) {
                    (CombatSide::Player, CombatSide::Enemy) => (
                        p_stats,
                        e_stats,
                        enemy_armour_broken,
                        snap.enemy_static_mods
                            .static_effect_damage_taken(&effect_id),
                        snap.player_static_mods.static_effect_lifesteal(&effect_id),
                    ),
                    (CombatSide::Enemy, CombatSide::Player) => (
                        e_stats,
                        p_stats,
                        player_armour_broken,
                        snap.player_static_mods
                            .static_effect_damage_taken(&effect_id),
                        snap.enemy_static_mods.static_effect_lifesteal(&effect_id),
                    ),
                    (CombatSide::Player, CombatSide::Player) => (
                        p_stats,
                        p_stats,
                        player_armour_broken,
                        snap.player_static_mods
                            .static_effect_damage_taken(&effect_id),
                        snap.player_static_mods.static_effect_lifesteal(&effect_id),
                    ),
                    (CombatSide::Enemy, CombatSide::Enemy) => (
                        e_stats,
                        e_stats,
                        enemy_armour_broken,
                        snap.enemy_static_mods
                            .static_effect_damage_taken(&effect_id),
                        snap.enemy_static_mods.static_effect_lifesteal(&effect_id),
                    ),
                };

                // `ModifyEffectDamage`: PercentDamageDealt, PercentDamageTaken + EffectStats.PercentDamageTaken + PercentDamageTakenFrom, DefenderResistances[damageType], Armour (Ward already == 0)
                let eff_taken = tgt_static_eff_taken
                    + session
                        .player_effects
                        .dynamic_effect_damage_taken(target, &effect_id);
                let tgt_res = tgt_stats.resistance_against(src_stats, &damage_type);
                let mut d = (raw_damage as f64) * (1.0 + src_stats.percent_damage_dealt);
                d *= 1.0
                    + tgt_stats.percent_damage_taken
                    + eff_taken
                    + tgt_stats.percent_damage_taken_from;
                d *= 1.0 - tgt_res;
                if !tgt_armour_broken {
                    d -= tgt_stats.armour as f64;
                }
                let final_dmg = (d.max(1.0)) as i64;

                let actual = match target {
                    CombatSide::Enemy => {
                        let a = final_dmg.min((*enemy_hp).max(0));
                        *enemy_hp -= a;
                        sample.total_damage_dealt_to_enemy += a as u64;
                        if source == CombatSide::Player
                            && let Some(guild) = &mut session.guild
                        {
                            guild.damage(a as u64, 0, Some(&effect_id));
                        }
                        if *enemy_hp <= 0 {
                            *enemy_is_dying = true;
                        }
                        a
                    }
                    CombatSide::Player => {
                        let effect_damage_kind = PlayerDamageKind::Effect {
                            source,
                            effect_id: &effect_id,
                            raw_damage,
                            damage_type: &damage_type,
                            player_armour_broken,
                            include_source_dealt: true,
                        };
                        if !sample.inherent_lethal_oneshot_warning {
                            let live_auto_eat =
                                snap.auto_eat_cfg.with_max_hp(p_stats.max_hitpoints as f64);
                            if hit_exceeds_health_guard(
                                final_dmg,
                                live_auto_eat.safe_max_hit(),
                                p_stats.max_hitpoints,
                            ) {
                                sample.lethal_oneshot_warning = true;
                                sample.inherent_lethal_oneshot_warning = session.mask.food_active
                                    || !food_restored_prevents_lethal_hit(
                                        catalog,
                                        session,
                                        snap,
                                        effect_damage_kind,
                                    );
                            }
                        }
                        let old_hp = session.auto_eat.current_hp as i64;
                        let a = final_dmg.min(old_hp.max(0));
                        apply_player_damage_with_side_effects(
                            catalog,
                            session,
                            snap,
                            final_dmg,
                            effect_damage_kind,
                            p_stats,
                            e_stats,
                            enemy_hp,
                            player_ward,
                            enemy_ward,
                            player_armour_broken,
                            enemy_armour_broken,
                            player_last_dmg_dealt,
                            enemy_last_dmg_dealt,
                            false,
                            false,
                            player_is_dying,
                            enemy_is_dying,
                            lethal_oneshot_death,
                            food_exhaustion_death,
                            player_turn,
                            player_turn_timer,
                            enemy_turn,
                            enemy_turn_timer,
                            sample,
                            snapshot_dirty,
                            rng,
                            depth.saturating_add(1),
                            true,
                        );
                        a
                    }
                };

                // Character Lifesteal (`Health.Damaged`) on CombatEffect damage when `source != target`
                if source != target && actual > 0 && src_stats.lifesteal > 0.0 {
                    let heal = (((actual as f64) * src_stats.lifesteal) as i64).max(1);
                    match source {
                        CombatSide::Player => {
                            if session.auto_eat.current_hp > 0.0 {
                                let nhp = (session.auto_eat.current_hp + heal as f64)
                                    .min(p_stats.max_hitpoints as f64);
                                let gained = (nhp - session.auto_eat.current_hp).max(0.0) as u64;
                                sample.total_lifesteal_healed += gained;
                                if target == CombatSide::Enemy
                                    && let Some(guild) = &mut session.guild
                                {
                                    guild.lifesteal(gained);
                                }
                                session.auto_eat.current_hp = nhp;
                            }
                        }
                        CombatSide::Enemy => {
                            if *enemy_hp > 0 {
                                *enemy_hp = (*enemy_hp + heal).min(e_stats.max_hitpoints);
                            }
                        }
                    }
                }

                // Effect Lifesteal (`Stats.EffectLifesteal`) when `source != target` and lifesteal is enabled
                let eff_ls = src_static_eff_ls
                    + session
                        .player_effects
                        .dynamic_effect_lifesteal(source, &effect_id);
                if source != target && actual > 0 && eff_ls > 0.0 && !src_stats.disable_lifesteal {
                    let heal = (((actual as f64) * eff_ls) as i64).max(1);
                    match source {
                        CombatSide::Player => {
                            if session.auto_eat.current_hp > 0.0 {
                                let nhp = (session.auto_eat.current_hp + heal as f64)
                                    .min(p_stats.max_hitpoints as f64);
                                let gained = (nhp - session.auto_eat.current_hp).max(0.0) as u64;
                                sample.total_lifesteal_healed += gained;
                                if target == CombatSide::Enemy
                                    && let Some(guild) = &mut session.guild
                                {
                                    guild.lifesteal(gained);
                                }
                                session.auto_eat.current_hp = nhp;
                            }
                        }
                        CombatSide::Enemy => {
                            if *enemy_hp > 0 {
                                *enemy_hp = (*enemy_hp + heal).min(e_stats.max_hitpoints);
                            }
                        }
                    }
                }
            }
            EffectTickEvent::HealTarget { target, amount } => {
                if amount <= 0 {
                    continue;
                }
                match target {
                    CombatSide::Player => {
                        if session.auto_eat.current_hp > 0.0 {
                            let nhp = (session.auto_eat.current_hp + amount as f64)
                                .min(p_stats.max_hitpoints as f64);
                            sample.total_effect_healing +=
                                (nhp - session.auto_eat.current_hp).max(0.0) as u64;
                            session.auto_eat.current_hp = nhp;
                        }
                    }
                    CombatSide::Enemy => {
                        if *enemy_hp > 0 {
                            *enemy_hp = (*enemy_hp + amount).min(e_stats.max_hitpoints);
                        }
                    }
                }
            }
            EffectTickEvent::ApplyChainedEffect {
                source,
                target,
                spec,
            } => {
                let side_eff = apply_single_effect(
                    catalog,
                    session,
                    snap,
                    &spec,
                    source,
                    target,
                    p_stats,
                    e_stats,
                    *enemy_hp,
                    player_ward,
                    enemy_ward,
                    player_last_dmg_dealt,
                    enemy_last_dmg_dealt,
                    false,
                    false,
                    player_turn,
                    player_turn_timer,
                    enemy_turn,
                    enemy_turn_timer,
                    sample,
                    rng,
                );
                if let Some(unbuf_side) = side_eff.unbuffer_side {
                    unbuffer_after_attack_turn(session, snap, unbuf_side, snapshot_dirty);
                }
                if let Some(ended_side) = side_eff.fire_turn_ended_side
                    && depth < MAX_EFFECT_EVENT_RECURSION_DEPTH
                {
                    let p_roll = FormulaRollInput {
                        min_hit: p_stats.min_hit,
                        max_hit: p_stats.max_hit,
                        current_hp: session.auto_eat.current_hp as i64,
                        max_hp: p_stats.max_hitpoints,
                        last_attack_damage_dealt: player_last_dmg_dealt,
                    };
                    let e_roll = FormulaRollInput {
                        min_hit: e_stats.min_hit,
                        max_hit: e_stats.max_hit,
                        current_hp: *enemy_hp,
                        max_hp: e_stats.max_hitpoints,
                        last_attack_damage_dealt: enemy_last_dmg_dealt,
                    };
                    let turn_events = session
                        .player_effects
                        .on_turn_ended(ended_side, p_roll, e_roll, rng);
                    process_effect_events_with_depth(
                        catalog,
                        session,
                        snap,
                        turn_events,
                        p_stats,
                        e_stats,
                        enemy_hp,
                        player_ward,
                        enemy_ward,
                        player_armour_broken,
                        enemy_armour_broken,
                        player_last_dmg_dealt,
                        enemy_last_dmg_dealt,
                        player_is_dying,
                        enemy_is_dying,
                        lethal_oneshot_death,
                        food_exhaustion_death,
                        player_turn,
                        player_turn_timer,
                        enemy_turn,
                        enemy_turn_timer,
                        sample,
                        snapshot_dirty,
                        rng,
                        depth + 1,
                    );
                    if ended_side == CombatSide::Player {
                        *snapshot_dirty |= consume_triggers_for_event(
                            catalog,
                            session,
                            snap,
                            "MelvorBase:CharacterTurnEnded",
                            p_stats.base_max_ward,
                            e_stats.base_max_ward,
                            sample,
                            rng,
                        );
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct ApplyTurnSideEffect {
    unbuffer_side: Option<CombatSide>,
    fire_turn_ended_side: Option<CombatSide>,
}

#[allow(clippy::too_many_arguments)]
fn apply_single_effect(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &FightStaticSnapshot,
    spec: &ConfiguredEffectSpec,
    source: CombatSide,
    target: CombatSide,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
    enemy_hp: i64,
    player_ward: i64,
    enemy_ward: i64,
    player_last_dmg_dealt: i64,
    enemy_last_dmg_dealt: i64,
    player_is_attacking: bool,
    enemy_is_attacking: bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    rng: &mut Xoshiro256PlusPlus,
) -> ApplyTurnSideEffect {
    let p_roll = FormulaRollInput {
        min_hit: p_stats.min_hit,
        max_hit: p_stats.max_hit,
        current_hp: session.auto_eat.current_hp as i64,
        max_hp: p_stats.max_hitpoints,
        last_attack_damage_dealt: player_last_dmg_dealt,
    };
    let e_roll = FormulaRollInput {
        min_hit: e_stats.min_hit,
        max_hit: e_stats.max_hit,
        current_hp: enemy_hp,
        max_hp: e_stats.max_hitpoints,
        last_attack_damage_dealt: enemy_last_dmg_dealt,
    };
    let (src_roll, tgt_roll, src_dt) = match (source, target) {
        (CombatSide::Player, CombatSide::Enemy) => {
            (p_roll, e_roll, snap.player_damage_type.as_str())
        }
        (CombatSide::Enemy, CombatSide::Player) => {
            (e_roll, p_roll, snap.enemy_damage_type.as_str())
        }
        (CombatSide::Player, CombatSide::Player) => {
            (p_roll, p_roll, snap.player_damage_type.as_str())
        }
        (CombatSide::Enemy, CombatSide::Enemy) => (e_roll, e_roll, snap.enemy_damage_type.as_str()),
    };
    let (tgt_ward, tgt_immune, static_avoid, tgt_exec, tgt_atk, opp_atk) = match target {
        CombatSide::Player => (
            player_ward,
            p_stats.immunity_from > 0.0,
            snap.player_static_mods
                .static_effect_avoidance(&spec.effect_id),
            player_turn.is_executing(),
            player_is_attacking,
            enemy_is_attacking,
        ),
        CombatSide::Enemy => (
            enemy_ward,
            e_stats.immunity_from > 0.0,
            snap.enemy_static_mods
                .static_effect_avoidance(&spec.effect_id),
            enemy_turn.is_executing(),
            enemy_is_attacking,
            player_is_attacking,
        ),
    };

    let outcome = session.player_effects.apply_effect(
        catalog,
        spec,
        source,
        target,
        tgt_ward,
        tgt_immune,
        static_avoid,
        src_roll,
        tgt_roll,
        src_dt,
        tgt_exec,
        tgt_atk,
        opp_atk,
        rng,
    );
    if outcome.applied_or_reapplied {
        if source == CombatSide::Player
            && target == CombatSide::Enemy
            && let Some(guild) = &mut session.guild
        {
            guild.apply_effect(&spec.effect_id);
        }
        *sample
            .effects_applied
            .entry(spec.effect_id.clone())
            .or_insert(0) += 1;
    }

    let mut side_eff = ApplyTurnSideEffect::default();
    if let Some(turns) = outcome.stun_turns {
        match target {
            CombatSide::Player => {
                if let TurnActionState::Stunned { turns_left, .. } = player_turn {
                    *turns_left = (*turns_left).max(turns);
                } else {
                    if player_turn.is_started_attack() {
                        side_eff.unbuffer_side = Some(CombatSide::Player);
                    }
                    if player_turn.is_executing() {
                        side_eff.fire_turn_ended_side = Some(CombatSide::Player);
                    }
                    let next_turn_id = player_turn.turn_id().wrapping_add(1);
                    *player_turn = TurnActionState::Stunned {
                        turn_id: next_turn_id,
                        turns_left: turns,
                        is_executing: false,
                    };
                    player_turn_timer.start_with_interval(p_stats.attack_interval_ms);
                }
            }
            CombatSide::Enemy => {
                if let TurnActionState::Stunned { turns_left, .. } = enemy_turn {
                    *turns_left = (*turns_left).max(turns);
                } else {
                    if enemy_turn.is_started_attack() {
                        side_eff.unbuffer_side = Some(CombatSide::Enemy);
                    }
                    if enemy_turn.is_executing() {
                        side_eff.fire_turn_ended_side = Some(CombatSide::Enemy);
                    }
                    let next_turn_id = enemy_turn.turn_id().wrapping_add(1);
                    *enemy_turn = TurnActionState::Stunned {
                        turn_id: next_turn_id,
                        turns_left: turns,
                        is_executing: false,
                    };
                    enemy_turn_timer.start_with_interval(e_stats.attack_interval_ms);
                }
            }
        }
    } else if outcome.interrupt_turn {
        match target {
            CombatSide::Player => {
                // Never overwrite an active Stunned turn with an Attack turn.
                if !matches!(player_turn, TurnActionState::Stunned { .. }) {
                    if player_turn.is_started_attack() {
                        side_eff.unbuffer_side = Some(CombatSide::Player);
                    }
                    if player_turn.is_executing() {
                        side_eff.fire_turn_ended_side = Some(CombatSide::Player);
                    }
                    let next_turn_id = player_turn.turn_id().wrapping_add(1);
                    *player_turn = TurnActionState::Attack {
                        attack: roll_next_attack(&snap.player_attacks, rng),
                        turn_id: next_turn_id,
                        is_executing: false,
                        is_started: false,
                        hit_timer: CombatTickTimer::default(),
                        current_hit_index: 0,
                        current_hit_count: 0,
                        total_attack_count: 0,
                        total_hit_count: 0,
                    };
                    player_turn_timer.start_with_interval(p_stats.attack_interval_ms);
                }
            }
            CombatSide::Enemy => {
                // Never overwrite an active Stunned turn with an Attack turn.
                if !matches!(enemy_turn, TurnActionState::Stunned { .. }) {
                    if enemy_turn.is_started_attack() {
                        side_eff.unbuffer_side = Some(CombatSide::Enemy);
                    }
                    if enemy_turn.is_executing() {
                        side_eff.fire_turn_ended_side = Some(CombatSide::Enemy);
                    }
                    let next_turn_id = enemy_turn.turn_id().wrapping_add(1);
                    *enemy_turn = TurnActionState::Attack {
                        attack: roll_next_attack(&snap.enemy_attacks, rng),
                        turn_id: next_turn_id,
                        is_executing: false,
                        is_started: false,
                        hit_timer: CombatTickTimer::default(),
                        current_hit_index: 0,
                        current_hit_count: 0,
                        total_attack_count: 0,
                        total_hit_count: 0,
                    };
                    enemy_turn_timer.start_with_interval(e_stats.attack_interval_ms);
                }
            }
        }
    }
    side_eff
}

/// Applies `spec` AND executes DLL `SetNewTurnAction` side-effects when a Stun or Turn-Interrupt
/// replaces an active/executing turn (unbuffering `AttackTurnExited` and firing `TurnEnded` so
/// `ActiveStunEffect.applied_during_turn` flips cleanly and stays 100% in sync with `StunnedAction`).
#[allow(clippy::too_many_arguments)]
fn apply_single_effect_with_interrupt(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    spec: &ConfiguredEffectSpec,
    source: CombatSide,
    target: CombatSide,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
    enemy_hp: &mut i64,
    player_ward: i64,
    enemy_ward: i64,
    player_armour_broken: bool,
    enemy_armour_broken: bool,
    player_last_dmg_dealt: i64,
    enemy_last_dmg_dealt: i64,
    player_is_attacking: bool,
    enemy_is_attacking: bool,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    rng: &mut Xoshiro256PlusPlus,
) {
    apply_single_effect_with_interrupt_depth(
        catalog,
        session,
        snap,
        spec,
        source,
        target,
        p_stats,
        e_stats,
        enemy_hp,
        player_ward,
        enemy_ward,
        player_armour_broken,
        enemy_armour_broken,
        player_last_dmg_dealt,
        enemy_last_dmg_dealt,
        player_is_attacking,
        enemy_is_attacking,
        player_is_dying,
        enemy_is_dying,
        lethal_oneshot_death,
        food_exhaustion_death,
        player_turn,
        player_turn_timer,
        enemy_turn,
        enemy_turn_timer,
        sample,
        snapshot_dirty,
        rng,
        0,
    );
}

#[allow(clippy::too_many_arguments)]
fn apply_single_effect_with_interrupt_depth(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    spec: &ConfiguredEffectSpec,
    source: CombatSide,
    target: CombatSide,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
    enemy_hp: &mut i64,
    player_ward: i64,
    enemy_ward: i64,
    player_armour_broken: bool,
    enemy_armour_broken: bool,
    player_last_dmg_dealt: i64,
    enemy_last_dmg_dealt: i64,
    player_is_attacking: bool,
    enemy_is_attacking: bool,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    rng: &mut Xoshiro256PlusPlus,
    depth: u8,
) {
    let side_eff = apply_single_effect(
        catalog,
        session,
        snap,
        spec,
        source,
        target,
        p_stats,
        e_stats,
        *enemy_hp,
        player_ward,
        enemy_ward,
        player_last_dmg_dealt,
        enemy_last_dmg_dealt,
        player_is_attacking,
        enemy_is_attacking,
        player_turn,
        player_turn_timer,
        enemy_turn,
        enemy_turn_timer,
        sample,
        rng,
    );
    if let Some(unbuf_side) = side_eff.unbuffer_side {
        unbuffer_after_attack_turn(session, snap, unbuf_side, snapshot_dirty);
    }
    if let Some(ended_side) = side_eff.fire_turn_ended_side
        && depth < MAX_EFFECT_EVENT_RECURSION_DEPTH
    {
        let p_roll = FormulaRollInput {
            min_hit: p_stats.min_hit,
            max_hit: p_stats.max_hit,
            current_hp: session.auto_eat.current_hp as i64,
            max_hp: p_stats.max_hitpoints,
            last_attack_damage_dealt: player_last_dmg_dealt,
        };
        let e_roll = FormulaRollInput {
            min_hit: e_stats.min_hit,
            max_hit: e_stats.max_hit,
            current_hp: *enemy_hp,
            max_hp: e_stats.max_hitpoints,
            last_attack_damage_dealt: enemy_last_dmg_dealt,
        };
        let turn_events = session
            .player_effects
            .on_turn_ended(ended_side, p_roll, e_roll, rng);
        process_effect_events_with_depth(
            catalog,
            session,
            snap,
            turn_events,
            p_stats,
            e_stats,
            enemy_hp,
            player_ward,
            enemy_ward,
            player_armour_broken,
            enemy_armour_broken,
            player_last_dmg_dealt,
            enemy_last_dmg_dealt,
            player_is_dying,
            enemy_is_dying,
            lethal_oneshot_death,
            food_exhaustion_death,
            player_turn,
            player_turn_timer,
            enemy_turn,
            enemy_turn_timer,
            sample,
            snapshot_dirty,
            rng,
            depth.saturating_add(1),
        );
        if ended_side == CombatSide::Player {
            *snapshot_dirty |= consume_triggers_for_event(
                catalog,
                session,
                snap,
                "MelvorBase:CharacterTurnEnded",
                p_stats.base_max_ward,
                e_stats.base_max_ward,
                sample,
                rng,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fire_effect_triggers(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    owner: CombatSide,
    kind: CombatEffectTriggerKind,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
    enemy_hp: &mut i64,
    player_ward: i64,
    enemy_ward: i64,
    player_armour_broken: bool,
    enemy_armour_broken: bool,
    player_last_dmg_dealt: i64,
    enemy_last_dmg_dealt: i64,
    player_is_attacking: bool,
    enemy_is_attacking: bool,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    rng: &mut Xoshiro256PlusPlus,
    depth: u8,
) {
    fire_effect_triggers_with_enemy_active(
        catalog,
        session,
        snap,
        owner,
        kind,
        p_stats,
        e_stats,
        enemy_hp,
        player_ward,
        enemy_ward,
        player_armour_broken,
        enemy_armour_broken,
        player_last_dmg_dealt,
        enemy_last_dmg_dealt,
        player_is_attacking,
        enemy_is_attacking,
        player_is_dying,
        enemy_is_dying,
        lethal_oneshot_death,
        food_exhaustion_death,
        player_turn,
        player_turn_timer,
        enemy_turn,
        enemy_turn_timer,
        sample,
        snapshot_dirty,
        rng,
        depth,
        true,
    );
}

#[allow(clippy::too_many_arguments)]
fn fire_effect_triggers_with_enemy_active(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    owner: CombatSide,
    kind: CombatEffectTriggerKind,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
    enemy_hp: &mut i64,
    player_ward: i64,
    enemy_ward: i64,
    player_armour_broken: bool,
    enemy_armour_broken: bool,
    player_last_dmg_dealt: i64,
    enemy_last_dmg_dealt: i64,
    player_is_attacking: bool,
    enemy_is_attacking: bool,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    rng: &mut Xoshiro256PlusPlus,
    depth: u8,
    enemy_active: bool,
) {
    if snap.shared.combat_effect_triggers.is_empty() {
        return;
    }
    let shared = Arc::clone(&snap.shared);
    for b in &shared.combat_effect_triggers {
        if b.owner != owner {
            continue;
        }
        let matched = match (b.trigger, kind) {
            (CombatEffectTriggerKind::AtStartOfFight, CombatEffectTriggerKind::AtStartOfFight) => {
                true
            }
            (CombatEffectTriggerKind::OnDeath, CombatEffectTriggerKind::OnDeath) => true,
            (
                CombatEffectTriggerKind::FoodEaten { is_auto_eat: req },
                CombatEffectTriggerKind::FoodEaten { is_auto_eat: got },
            ) => req.is_none() || req == got,
            _ => false,
        };
        if !matched || !roll_chance(rng, b.chance) {
            continue;
        }
        let target = match b.applies_to {
            RelativeTarget::SelfChar => owner,
            RelativeTarget::TargetChar => owner.opposite(),
        };
        if !enemy_active && target == CombatSide::Enemy {
            continue;
        }
        apply_single_effect_with_interrupt_depth(
            catalog,
            session,
            snap,
            &b.effect,
            owner,
            target,
            p_stats,
            e_stats,
            enemy_hp,
            player_ward,
            enemy_ward,
            player_armour_broken,
            enemy_armour_broken,
            player_last_dmg_dealt,
            enemy_last_dmg_dealt,
            player_is_attacking,
            enemy_is_attacking,
            player_is_dying,
            enemy_is_dying,
            lethal_oneshot_death,
            food_exhaustion_death,
            player_turn,
            player_turn_timer,
            enemy_turn,
            enemy_turn_timer,
            sample,
            snapshot_dirty,
            rng,
            depth,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn fire_attack_and_defend_triggers(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &mut FightStaticSnapshot,
    attacker: CombatSide,
    defender: CombatSide,
    total_attack_count: u32,
    total_hit_count: u32,
    total_miss_count: u32,
    was_hit: bool,
    p_stats: &LiveCombatantStats,
    e_stats: &LiveCombatantStats,
    enemy_hp: &mut i64,
    player_ward: i64,
    enemy_ward: i64,
    player_armour_broken: bool,
    enemy_armour_broken: bool,
    player_last_dmg_dealt: i64,
    enemy_last_dmg_dealt: i64,
    player_is_dying: &mut bool,
    enemy_is_dying: &mut bool,
    lethal_oneshot_death: &mut bool,
    food_exhaustion_death: &mut bool,
    player_turn: &mut TurnActionState,
    player_turn_timer: &mut CombatTickTimer,
    enemy_turn: &mut TurnActionState,
    enemy_turn_timer: &mut CombatTickTimer,
    sample: &mut EncounterSample,
    snapshot_dirty: &mut bool,
    rng: &mut Xoshiro256PlusPlus,
) {
    let p_atk = attacker == CombatSide::Player;
    let e_atk = attacker == CombatSide::Enemy;
    let shared = Arc::clone(&snap.shared);
    for b in &shared.combat_effect_triggers {
        let should_fire = match b.trigger {
            CombatEffectTriggerKind::OnAttack(sub) if b.owner == attacker => {
                matches_on_attack_trigger(
                    sub,
                    total_attack_count,
                    total_hit_count,
                    total_miss_count,
                    was_hit,
                )
            }
            CombatEffectTriggerKind::WhenAttacked(sub) if b.owner == defender => {
                matches_when_attacked_trigger(sub, total_hit_count, was_hit)
            }
            _ => false,
        };
        if !should_fire || !roll_chance(rng, b.chance) {
            continue;
        }
        let target = match b.applies_to {
            RelativeTarget::SelfChar => b.owner,
            RelativeTarget::TargetChar => b.owner.opposite(),
        };
        apply_single_effect_with_interrupt(
            catalog,
            session,
            snap,
            &b.effect,
            b.owner,
            target,
            p_stats,
            e_stats,
            enemy_hp,
            player_ward,
            enemy_ward,
            player_armour_broken,
            enemy_armour_broken,
            player_last_dmg_dealt,
            enemy_last_dmg_dealt,
            p_atk,
            e_atk,
            player_is_dying,
            enemy_is_dying,
            lethal_oneshot_death,
            food_exhaustion_death,
            player_turn,
            player_turn_timer,
            enemy_turn,
            enemy_turn_timer,
            sample,
            snapshot_dirty,
            rng,
        );
    }
}

struct TriggerCompileCtx<'a> {
    area_id: Option<&'a str>,
    area_category_id: Option<&'a str>,
    fighting_slayer_task: bool,
    player_style: &'a str,
    player_stance: &'a str,
    enemy_style: &'a str,
    enemy_stance: &'a str,
    player_spell_id: Option<&'a str>,
    active_equip_slots: &'a [String],
}

fn compile_trigger_conditions(
    conds_val: Option<&serde_json::Value>,
    ctx: &TriggerCompileCtx<'_>,
) -> Option<CompiledTriggerConditions> {
    let Some(arr) = conds_val.and_then(serde_json::Value::as_array) else {
        return Some(CompiledTriggerConditions::AlwaysTrue);
    };
    if arr.is_empty() {
        return Some(CompiledTriggerConditions::AlwaysTrue);
    }
    enum Eval {
        Static(bool),
        Dynamic(DynamicTriggerCond),
    }
    let eval_one = |cond: &serde_json::Value| -> Eval {
        let Some(kind) = cond.get("Type").and_then(serde_json::Value::as_str) else {
            return Eval::Static(true);
        };
        let data = cond.get("Data").unwrap_or(&serde_json::Value::Null);
        let comp_name = data
            .get("Component")
            .and_then(|c| c.get("Component"))
            .and_then(serde_json::Value::as_str);
        match kind {
            "MelvorBase:CombatInArea" => {
                if ctx.area_id.is_none() && ctx.area_category_id.is_none() {
                    return Eval::Static(false);
                }
                let area = data.get("Area").and_then(serde_json::Value::as_str);
                let cat = data.get("Category").and_then(serde_json::Value::as_str);
                Eval::Static(
                    area.is_none_or(|a| ctx.area_id == Some(a))
                        && cat.is_none_or(|c| ctx.area_category_id == Some(c)),
                )
            }
            "MelvorBase:FightingSlayerTask" => {
                if !ctx.fighting_slayer_task {
                    return Eval::Static(false);
                }
                let style = data.get("PlayerStyle").and_then(serde_json::Value::as_str);
                Eval::Static(style.is_none_or(|s| s == ctx.player_style))
            }
            "MelvorBase:PrayerActive" => {
                let target = data
                    .get("Prayer")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                Eval::Dynamic(DynamicTriggerCond::PrayerActive(target))
            }
            "MelvorBase:CharacterUsingCombatStyle" => {
                let target = data.get("Style").and_then(serde_json::Value::as_str);
                let active = if comp_name == Some("Enemy") {
                    ctx.enemy_style
                } else {
                    ctx.player_style
                };
                Eval::Static(target.is_some_and(|s| s == active))
            }
            "MelvorBase:CharacterUsingStance" => {
                let target = data.get("Stance").and_then(serde_json::Value::as_str);
                let active = if comp_name == Some("Enemy") {
                    ctx.enemy_stance
                } else {
                    ctx.player_stance
                };
                Eval::Static(target.is_some_and(|s| s == active))
            }
            "MelvorBase:UsingSpell" => {
                let target = data.get("Spell").and_then(serde_json::Value::as_str);
                Eval::Static(target.is_some() && ctx.player_spell_id == target)
            }
            "MelvorBase:EquipmentSlotEquipped" => {
                let Some(slot) = data.get("Slot").and_then(serde_json::Value::as_str) else {
                    return Eval::Static(false);
                };
                Eval::Static(ctx.active_equip_slots.iter().any(|s| s == slot))
            }
            "MelvorBase:CharacterHasWard" => Eval::Dynamic(DynamicTriggerCond::CharacterHasWard {
                is_player: comp_name == Some("Player"),
                min_ward: data.get("MinWard").and_then(serde_json::Value::as_i64),
                max_ward: data.get("MaxWard").and_then(serde_json::Value::as_i64),
            }),
            _ => Eval::Static(true),
        }
    };

    let is_or_at = |idx: usize| -> bool {
        arr[idx]
            .get("Data")
            .and_then(|d| d.get("IsOr"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    let mut and_entries: Vec<&serde_json::Value> = Vec::new();
    let mut or_groups: Vec<Vec<&serde_json::Value>> = Vec::new();
    let mut current_or: Option<Vec<&serde_json::Value>> = None;
    for (i, cond) in arr.iter().enumerate() {
        if is_or_at(i)
            && let Some(group) = current_or.as_mut()
        {
            group.push(cond);
            continue;
        }
        if let Some(group) = current_or.take() {
            or_groups.push(group);
        }
        if i + 1 < arr.len() && is_or_at(i + 1) {
            current_or = Some(vec![cond]);
        } else {
            and_entries.push(cond);
        }
    }
    if let Some(group) = current_or {
        or_groups.push(group);
    }

    let mut dyn_groups: Vec<Vec<DynamicTriggerCond>> = Vec::new();
    for cond in and_entries {
        match eval_one(cond) {
            Eval::Static(true) => {}
            Eval::Static(false) => return None,
            Eval::Dynamic(d) => dyn_groups.push(vec![d]),
        }
    }
    for group in or_groups {
        let mut kept = Vec::new();
        let mut satisfied = false;
        for cond in group {
            match eval_one(cond) {
                Eval::Static(true) => {
                    satisfied = true;
                    break;
                }
                Eval::Static(false) => {}
                Eval::Dynamic(d) => kept.push(d),
            }
        }
        if satisfied {
            continue;
        }
        if kept.is_empty() {
            return None;
        }
        dyn_groups.push(kept);
    }
    if dyn_groups.is_empty() {
        Some(CompiledTriggerConditions::AlwaysTrue)
    } else {
        Some(CompiledTriggerConditions::Dynamic(dyn_groups))
    }
}

fn compile_consumable_triggers(
    consumes_on: &[TypedData],
    ctx: &TriggerCompileCtx<'_>,
) -> Vec<CompiledConsumableTrigger> {
    let mut out = Vec::with_capacity(consumes_on.len());
    for co in consumes_on {
        let Some(conditions) = compile_trigger_conditions(co.data.get("Conditions"), ctx) else {
            continue;
        };
        let req_enemy = co
            .data
            .get("Enemy")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let xp_matches_combat = combat_trigger_component_matches_xp(&co.data);
        let was_hit = co.data.get("WasHit").and_then(serde_json::Value::as_bool);
        let total_attack_count = co
            .data
            .get("TotalAttackCount")
            .and_then(serde_json::Value::as_u64)
            .map(|v| v as u32);
        let total_hit_count = co
            .data
            .get("TotalHitCount")
            .and_then(serde_json::Value::as_u64)
            .map(|v| v as u32);
        let total_miss_count = co
            .data
            .get("TotalMissCount")
            .and_then(serde_json::Value::as_u64)
            .map(|v| v as u32);
        let chance = co
            .data
            .get("Chance")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1.0);
        out.push(CompiledConsumableTrigger {
            kind: co.kind.clone(),
            chance,
            req_enemy,
            xp_matches_combat,
            was_hit,
            total_attack_count,
            total_hit_count,
            total_miss_count,
            conditions,
        });
    }
    out
}

/// Evaluates a Melvor Idle 2 `ConditionGroup` (`Conditions` array with `IsOr` semantics) attached
/// to a combat `ConsumesOn` trigger (`SteelLanternLit`, `WardBreakerPotion`, `SlayerPotion`,
/// `PrayerPotion`, `*AccuracyCharm`, `*EvasionCharm`, `FirefliesinaJarCombat`, `SlayerChallengeContract`).
pub(crate) fn combat_trigger_conditions_met(
    conds_val: Option<&serde_json::Value>,
    snap: &FightStaticSnapshot,
    player_base_max_ward: i64,
    enemy_base_max_ward: i64,
) -> bool {
    let Some(arr) = conds_val.and_then(serde_json::Value::as_array) else {
        return true;
    };
    if arr.is_empty() {
        return true;
    }
    let eval_one = |cond: &serde_json::Value| -> bool {
        let Some(kind) = cond.get("Type").and_then(serde_json::Value::as_str) else {
            return true;
        };
        let data = cond.get("Data").unwrap_or(&serde_json::Value::Null);
        let comp_name = data
            .get("Component")
            .and_then(|c| c.get("Component"))
            .and_then(serde_json::Value::as_str);
        match kind {
            "MelvorBase:CombatInArea" => {
                if snap.area_id.is_none() && snap.area_category_id.is_none() {
                    return false;
                }
                let area = data.get("Area").and_then(serde_json::Value::as_str);
                let cat = data.get("Category").and_then(serde_json::Value::as_str);
                area.is_none_or(|a| snap.area_id.as_deref() == Some(a))
                    && cat.is_none_or(|c| snap.area_category_id.as_deref() == Some(c))
            }
            "MelvorBase:FightingSlayerTask" => {
                if !snap.fighting_slayer_task {
                    return false;
                }
                let style = data.get("PlayerStyle").and_then(serde_json::Value::as_str);
                style.is_none_or(|s| s == snap.player_style)
            }
            "MelvorBase:PrayerActive" => {
                let target = data.get("Prayer").and_then(serde_json::Value::as_str);
                match target {
                    None => snap.player_prayers.iter().any(|p| p.active),
                    Some(pid) => snap
                        .player_prayers
                        .iter()
                        .any(|p| p.active && p.prayer_id == pid),
                }
            }
            "MelvorBase:CharacterUsingCombatStyle" => {
                let target = data.get("Style").and_then(serde_json::Value::as_str);
                let active = if comp_name == Some("Enemy") {
                    snap.enemy_style.as_str()
                } else {
                    snap.player_style.as_str()
                };
                target.is_some_and(|s| s == active)
            }
            "MelvorBase:CharacterUsingStance" => {
                let target = data.get("Stance").and_then(serde_json::Value::as_str);
                let active = if comp_name == Some("Enemy") {
                    snap.enemy_stance.as_str()
                } else {
                    snap.player_stance.as_str()
                };
                target.is_some_and(|s| s == active)
            }
            "MelvorBase:UsingSpell" => {
                let target = data.get("Spell").and_then(serde_json::Value::as_str);
                target.is_some() && snap.player_spell_id.as_deref() == target
            }
            "MelvorBase:EquipmentSlotEquipped" => {
                let Some(slot) = data.get("Slot").and_then(serde_json::Value::as_str) else {
                    return false;
                };
                snap.active_equip_slots.iter().any(|s| s == slot)
            }
            "MelvorBase:CharacterHasWard" => {
                // Match DLL `CharacterHasWard`: checks `BaseMaxWard`, not current remaining Ward!
                let ward = if comp_name == Some("Player") {
                    player_base_max_ward
                } else {
                    enemy_base_max_ward
                };
                let min_w = data.get("MinWard").and_then(serde_json::Value::as_i64);
                let max_w = data.get("MaxWard").and_then(serde_json::Value::as_i64);
                if let Some(lo) = min_w
                    && ward < lo
                {
                    return false;
                }
                if let Some(hi) = max_w
                    && ward > hi
                {
                    return false;
                }
                if min_w.is_none() && max_w.is_none() {
                    ward > 0
                } else {
                    true
                }
            }
            _ => true,
        }
    };

    // Exact Melvor Idle 2 `ConditionGroup` CNF evaluation (matching `mi2-data::requirements`):
    // when `arr[i + 1].Data.IsOr == true`, `arr[i]` starts an OR group spanning all contiguous
    // following `IsOr: true` entries; all remaining entries are standalone AND entries.
    // Every AND entry AND every OR group must be satisfied!
    let is_or_at = |idx: usize| -> bool {
        arr[idx]
            .get("Data")
            .and_then(|d| d.get("IsOr"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    let mut and_entries: Vec<&serde_json::Value> = Vec::new();
    let mut or_groups: Vec<Vec<&serde_json::Value>> = Vec::new();
    let mut current_or: Option<Vec<&serde_json::Value>> = None;

    for (i, cond) in arr.iter().enumerate() {
        if is_or_at(i)
            && let Some(group) = current_or.as_mut()
        {
            group.push(cond);
            continue;
        }
        if let Some(group) = current_or.take() {
            or_groups.push(group);
        }
        if i + 1 < arr.len() && is_or_at(i + 1) {
            current_or = Some(vec![cond]);
        } else {
            and_entries.push(cond);
        }
    }
    if let Some(group) = current_or {
        or_groups.push(group);
    }

    and_entries.into_iter().all(&eval_one)
        && or_groups
            .into_iter()
            .all(|group| group.into_iter().any(&eval_one))
}

fn combat_trigger_component_matches_xp(co_data: &serde_json::Value) -> bool {
    let Some(entity) = co_data
        .get("Component")
        .and_then(|c| c.get("Entity"))
        .and_then(serde_json::Value::as_str)
    else {
        return true;
    };
    matches!(
        entity,
        "MelvorBase:Combat"
            | "MelvorBase:Attack"
            | "MelvorBase:Strength"
            | "MelvorBase:Defence"
            | "MelvorBase:Hitpoints"
            | "MelvorBase:Ranged"
            | "MelvorBase:Magic"
            | "MelvorBase:Prayer"
            | "MelvorBase:Slayer"
    )
}

#[allow(clippy::too_many_arguments)]
fn consume_triggers_for_event(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &FightStaticSnapshot,
    event_type: &str,
    player_base_max_ward: i64,
    enemy_base_max_ward: i64,
    sample: &mut EncounterSample,
    rng: &mut Xoshiro256PlusPlus,
) -> bool {
    let has_active_astrology_bonus = session
        .active_astrology_bonus_event
        .as_ref()
        .is_some_and(|a| a.is_activated && a.charges_left > 0);
    if !snap.has_compiled_player_triggers
        && !snap.has_compiled_configured_triggers
        && !has_active_astrology_bonus
    {
        return false;
    }
    let mut dirty = false;
    // Account for configured items already missing/depleted BEFORE this event whose deterministic
    // triggers match right now (e.g. a dual-trigger item depleted earlier on the same tick),
    // without touching RNG.
    if snap.has_compiled_configured_triggers {
        for item in &snap.configured_supplies.consumables {
            if item.compiled_triggers.is_empty() {
                continue;
            }
            let already_missing = session.mask.depleted_items.contains(&item.item_id)
                || !snap
                    .player_consumable_triggers
                    .iter()
                    .any(|t| t.item_id == item.item_id);
            if !already_missing {
                continue;
            }
            for co in &item.compiled_triggers {
                if co.kind != event_type {
                    continue;
                }
                if event_type == "MelvorBase:EnemyKilled"
                    && let Some(req_enemy) = co.req_enemy.as_deref()
                    && req_enemy != snap.enemy_id
                {
                    continue;
                }
                if event_type == "MelvorBase:GainExperience" && !co.xp_matches_combat {
                    continue;
                }
                if !co
                    .conditions
                    .matches(snap, player_base_max_ward, enemy_base_max_ward)
                {
                    continue;
                }
                if co.chance >= 1.0 {
                    sample.require_item(&item.item_id, 1);
                }
            }
        }
    }
    if snap.has_compiled_player_triggers {
        for item in &snap.player_consumable_triggers {
            if item.compiled_triggers.is_empty()
                || session.mask.depleted_items.contains(&item.item_id)
            {
                continue;
            }
            for co in &item.compiled_triggers {
                if co.kind != event_type {
                    continue;
                }
                if event_type == "MelvorBase:EnemyKilled"
                    && let Some(req_enemy) = co.req_enemy.as_deref()
                    && req_enemy != snap.enemy_id
                {
                    continue;
                }
                if event_type == "MelvorBase:GainExperience" && !co.xp_matches_combat {
                    continue;
                }
                if !co
                    .conditions
                    .matches(snap, player_base_max_ward, enemy_base_max_ward)
                {
                    continue;
                }
                if !roll_chance(rng, co.chance) {
                    continue;
                }
                sample.require_item(&item.item_id, 1);
                if roll_chance(rng, item.toolbelt_preservation_chance) {
                    continue;
                }
                if session.consume_stock(&item.item_id, 1, item.depletion_mode) {
                    *sample
                        .consumables_consumed
                        .entry(item.item_id.clone())
                        .or_insert(0) += 1;
                    sample.record_item_consumed(&item.item_id, 1);
                    if item.depletion_mode == DepletionMode::Deplete
                        && session.stock_of(&item.item_id) == 0
                    {
                        if session
                            .base_loadout
                            .potion
                            .as_ref()
                            .is_some_and(|p| p.item_id == item.item_id)
                        {
                            session.mask.potion_active = false;
                        }
                        session.mask.depleted_items.insert(item.item_id.clone());
                        session.invalidate_snapshots();
                        dirty = true;
                    }
                } else if item.depletion_mode == DepletionMode::Deplete {
                    if session
                        .base_loadout
                        .potion
                        .as_ref()
                        .is_some_and(|p| p.item_id == item.item_id)
                    {
                        session.mask.potion_active = false;
                    }
                    session.mask.depleted_items.insert(item.item_id.clone());
                    session.invalidate_snapshots();
                    dirty = true;
                }
            }
        }
    }

    // Drain active AstrologyBonusesEvent for non-attack combat triggers (e.g. `EnemyKilled`,
    // `GainExperience`) even when no consumable triggers are equipped.
    if let Some(active_id) = session
        .active_astrology_bonus_event
        .as_ref()
        .filter(|a| a.is_activated && a.charges_left > 0)
        .map(|a| a.event_id.clone())
        && let Some(ev_def) = catalog.astrology_bonuses_events.get(&active_id)
    {
        let mut hits = 0i64;
        for co in &ev_def.consumes_on {
            if co.kind != event_type {
                continue;
            }
            if event_type == "MelvorBase:EnemyKilled"
                && let Some(req_enemy) = co.data.get("Enemy").and_then(serde_json::Value::as_str)
                && req_enemy != snap.enemy_id
            {
                continue;
            }
            if event_type == "MelvorBase:GainExperience"
                && !combat_trigger_component_matches_xp(&co.data)
            {
                continue;
            }
            if !combat_trigger_conditions_met(
                co.data.get("Conditions"),
                snap,
                player_base_max_ward,
                enemy_base_max_ward,
            ) {
                continue;
            }
            let chance = co
                .data
                .get("Chance")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(1.0);
            if roll_chance(rng, chance) {
                hits += 1;
            }
        }
        if hits > 0 {
            let mut depleted = false;
            if let Some(active) = session.active_astrology_bonus_event.as_mut() {
                active.charges_left = (active.charges_left - hits).max(0);
                if active.charges_left == 0 {
                    depleted = true;
                }
            }
            if depleted {
                session.active_astrology_bonus_event = None;
                session.profile.active_astrology_bonus_event = None;
                session.invalidate_snapshots();
                dirty = true;
            } else {
                session.profile.active_astrology_bonus_event =
                    session.active_astrology_bonus_event.clone();
            }
        }
    }
    dirty
}

#[allow(clippy::too_many_arguments)]
fn consume_triggers_for_event_attack(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &FightStaticSnapshot,
    event_type: &str,
    was_hit: bool,
    total_attack_count: u32,
    total_hit_count: u32,
    total_miss_count: u32,
    player_base_max_ward: i64,
    enemy_base_max_ward: i64,
    sample: &mut EncounterSample,
    rng: &mut Xoshiro256PlusPlus,
) -> bool {
    let mut dirty = false;
    if snap.has_compiled_configured_triggers {
        for item in &snap.configured_supplies.consumables {
            if item.compiled_triggers.is_empty() {
                continue;
            }
            let already_missing = session.mask.depleted_items.contains(&item.item_id)
                || !snap
                    .player_consumable_triggers
                    .iter()
                    .any(|t| t.item_id == item.item_id);
            if !already_missing {
                continue;
            }
            for co in &item.compiled_triggers {
                if co.kind != event_type {
                    continue;
                }
                if let Some(req_hit) = co.was_hit
                    && req_hit != was_hit
                {
                    continue;
                }
                if let Some(req_tac) = co.total_attack_count
                    && req_tac != total_attack_count
                {
                    continue;
                }
                if let Some(req_thc) = co.total_hit_count
                    && req_thc != total_hit_count
                {
                    continue;
                }
                if let Some(req_tmc) = co.total_miss_count
                    && req_tmc != total_miss_count
                {
                    continue;
                }
                if !co
                    .conditions
                    .matches(snap, player_base_max_ward, enemy_base_max_ward)
                {
                    continue;
                }
                if co.chance >= 1.0 {
                    sample.require_item(&item.item_id, 1);
                }
            }
        }
    }
    if snap.has_compiled_player_triggers {
        for item in &snap.player_consumable_triggers {
            if item.compiled_triggers.is_empty()
                || session.mask.depleted_items.contains(&item.item_id)
            {
                continue;
            }
            for co in &item.compiled_triggers {
                if co.kind != event_type {
                    continue;
                }
                if let Some(req_hit) = co.was_hit
                    && req_hit != was_hit
                {
                    continue;
                }
                if let Some(req_tac) = co.total_attack_count
                    && req_tac != total_attack_count
                {
                    continue;
                }
                if let Some(req_thc) = co.total_hit_count
                    && req_thc != total_hit_count
                {
                    continue;
                }
                if let Some(req_tmc) = co.total_miss_count
                    && req_tmc != total_miss_count
                {
                    continue;
                }
                if !co
                    .conditions
                    .matches(snap, player_base_max_ward, enemy_base_max_ward)
                {
                    continue;
                }
                if !roll_chance(rng, co.chance) {
                    continue;
                }
                sample.require_item(&item.item_id, 1);
                if roll_chance(rng, item.toolbelt_preservation_chance) {
                    continue;
                }
                if session.consume_stock(&item.item_id, 1, item.depletion_mode) {
                    *sample
                        .consumables_consumed
                        .entry(item.item_id.clone())
                        .or_insert(0) += 1;
                    sample.record_item_consumed(&item.item_id, 1);
                    if item.depletion_mode == DepletionMode::Deplete
                        && session.stock_of(&item.item_id) == 0
                    {
                        if session
                            .base_loadout
                            .potion
                            .as_ref()
                            .is_some_and(|p| p.item_id == item.item_id)
                        {
                            session.mask.potion_active = false;
                        }
                        session.mask.depleted_items.insert(item.item_id.clone());
                        session.invalidate_snapshots();
                        dirty = true;
                    }
                } else if item.depletion_mode == DepletionMode::Deplete {
                    if session
                        .base_loadout
                        .potion
                        .as_ref()
                        .is_some_and(|p| p.item_id == item.item_id)
                    {
                        session.mask.potion_active = false;
                    }
                    session.mask.depleted_items.insert(item.item_id.clone());
                    session.invalidate_snapshots();
                    dirty = true;
                }
            }
        }
    }

    // Drain active AstrologyBonusesEvent (`BlueMoon`, `BloodMoon`) on `CharacterAttacked`
    // matching `ActiveBonusesEvent.EventConsumesOnActivatedHandler` (`ConsumesOn: CharacterAttacked`).
    if let Some(active_id) = session
        .active_astrology_bonus_event
        .as_ref()
        .filter(|a| a.is_activated && a.charges_left > 0)
        .map(|a| a.event_id.clone())
        && let Some(ev_def) = catalog.astrology_bonuses_events.get(&active_id)
    {
        let mut hits = 0i64;
        for co in &ev_def.consumes_on {
            if co.kind != event_type {
                continue;
            }
            if let Some(req_hit) = co.data.get("WasHit").and_then(serde_json::Value::as_bool)
                && req_hit != was_hit
            {
                continue;
            }
            if let Some(req_tac) = co
                .data
                .get("TotalAttackCount")
                .and_then(serde_json::Value::as_u64)
                && req_tac as u32 != total_attack_count
            {
                continue;
            }
            if let Some(req_thc) = co
                .data
                .get("TotalHitCount")
                .and_then(serde_json::Value::as_u64)
                && req_thc as u32 != total_hit_count
            {
                continue;
            }
            if let Some(req_tmc) = co
                .data
                .get("TotalMissCount")
                .and_then(serde_json::Value::as_u64)
                && req_tmc as u32 != total_miss_count
            {
                continue;
            }
            if !combat_trigger_conditions_met(
                co.data.get("Conditions"),
                snap,
                player_base_max_ward,
                enemy_base_max_ward,
            ) {
                continue;
            }
            let chance = co
                .data
                .get("Chance")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(1.0);
            if roll_chance(rng, chance) {
                hits += 1;
            }
        }
        if hits > 0 {
            let mut depleted = false;
            if let Some(active) = session.active_astrology_bonus_event.as_mut() {
                active.charges_left = (active.charges_left - hits).max(0);
                if active.charges_left == 0 {
                    depleted = true;
                }
            }
            if depleted {
                session.active_astrology_bonus_event = None;
                session.profile.active_astrology_bonus_event = None;
                session.invalidate_snapshots();
                dirty = true;
            } else {
                session.profile.active_astrology_bonus_event =
                    session.active_astrology_bonus_event.clone();
            }
        }
    }

    dirty
}

// ==================== Accumulator Helper (Merges EncounterSample -> CombatTrialOutcome) ====================

pub fn merge_sample_into_outcome(out: &mut CombatTrialOutcome, s: &EncounterSample) {
    let mut prior_by_item: BTreeMap<String, u64> = BTreeMap::new();
    for (k, &v) in &out.runes_consumed {
        *prior_by_item.entry(k.clone()).or_insert(0) += v;
    }
    for (k, &v) in &out.consumables_consumed {
        *prior_by_item.entry(k.clone()).or_insert(0) += v;
    }
    merge_sample_into_outcome_with_budget(out, s, &mut prior_by_item);
}

pub(crate) fn merge_sample_into_outcome_with_budget(
    out: &mut CombatTrialOutcome,
    s: &EncounterSample,
    consumed_by_item: &mut BTreeMap<String, u64>,
) {
    merge_sample_into_outcome_borrowed(
        out,
        s,
        &s.items_looted,
        &s.currency_looted,
        s.food_required,
        s.food_consumed,
        None,
        &[],
        consumed_by_item,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn merge_sample_into_outcome_borrowed(
    out: &mut CombatTrialOutcome,
    s: &EncounterSample,
    items_looted: &BTreeMap<String, u64>,
    currency_looted: &BTreeMap<String, u64>,
    eff_food_required: u64,
    eff_food_consumed: u64,
    food_deduct: Option<(&str, u64, u64)>, // (food_id, avail_deduct, used_deduct)
    rune_deducts: &[(String, u64, u64)],   // (rune_id, avail_deduct, used_deduct)
    consumed_by_item: &mut BTreeMap<String, u64>,
) {
    out.elapsed_ticks += s.elapsed_ticks;
    out.lethal_oneshot_warning |= s.lethal_oneshot_warning;
    out.inherent_lethal_oneshot_warning |= s.inherent_lethal_oneshot_warning;
    // Always credit earned kills (e.g. waves cleared before dying on a later Dungeon wave).
    out.kills += s.kills;
    for (id, &kills) in &s.dungeon_enemy_kills {
        *out.dungeon_enemy_kills.entry(id.clone()).or_default() += kills;
    }
    if s.survived {
        out.dungeon_clears += s.dungeon_clears;
    } else {
        out.deaths += 1;
        if s.lethal_oneshot_death {
            out.lethal_oneshot_deaths += 1;
            out.lethal_oneshot_warning = true;
            out.inherent_lethal_oneshot_warning = true;
        }
        if s.food_exhaustion_death {
            out.food_exhaustion_deaths += 1;
            out.food_exhausted = true;
        }
    }
    out.encounters_attempted += 1;
    out.auto_eat_triggers += s.auto_eat_triggers;
    out.food_eaten += s.food_eaten;
    out.food_required = out
        .food_required
        .max(out.food_consumed.saturating_add(eff_food_required));
    out.food_consumed += eff_food_consumed;
    out.required_prayer_points = out.required_prayer_points.max(
        out.prayer_points_consumed
            .saturating_add(s.required_prayer_points),
    );
    out.prayer_points_consumed += s.prayer_points_consumed;
    for (k, &peak) in &s.required_items {
        let mut deduct_avail = 0u64;
        let mut had_deduct = false;
        if let Some((fid, avail, _)) = food_deduct
            && k == fid
        {
            deduct_avail = deduct_avail.saturating_add(avail);
            had_deduct = true;
        }
        if let Some((_, avail, _)) = rune_deducts.iter().find(|(rid, _, _)| rid == k) {
            deduct_avail = deduct_avail.saturating_add(*avail);
            had_deduct = true;
        }
        let peak_eff = peak.saturating_sub(deduct_avail);
        if peak_eff == 0 && had_deduct {
            continue;
        }
        let prior = consumed_by_item.get(k).copied().unwrap_or(0);
        if let Some(entry) = out.required_items.get_mut(k.as_str()) {
            *entry = (*entry).max(prior.saturating_add(peak_eff));
        } else {
            out.required_items
                .insert(k.clone(), prior.saturating_add(peak_eff));
        }
    }
    for (k, &qty) in &s.items_consumed {
        let mut deduct_used = 0u64;
        if let Some((fid, _, used)) = food_deduct
            && k == fid
        {
            deduct_used = deduct_used.saturating_add(used);
        }
        if let Some((_, _, used)) = rune_deducts.iter().find(|(rid, _, _)| rid == k) {
            deduct_used = deduct_used.saturating_add(*used);
        }
        let qty_eff = qty.saturating_sub(deduct_used);
        if qty_eff == 0 {
            continue;
        }
        if let Some(entry) = consumed_by_item.get_mut(k.as_str()) {
            *entry += qty_eff;
        } else {
            consumed_by_item.insert(k.clone(), qty_eff);
        }
    }
    for (k, &v) in &s.runes_consumed {
        let deduct_used = rune_deducts
            .iter()
            .find(|(rid, _, _)| rid == k)
            .map_or(0, |(_, _, u)| *u);
        let eff = v.saturating_sub(deduct_used);
        if eff == 0 {
            continue;
        }
        if let Some(entry) = out.runes_consumed.get_mut(k.as_str()) {
            *entry += eff;
        } else {
            out.runes_consumed.insert(k.clone(), eff);
        }
    }
    for (k, &v) in &s.items_lost_on_death {
        if v == 0 {
            continue;
        }
        *out.items_lost_on_death.entry(k.clone()).or_default() += v;
    }
    out.ammo_consumed += s.ammo_consumed;
    for (k, &v) in &s.consumables_consumed {
        if let Some(entry) = out.consumables_consumed.get_mut(k.as_str()) {
            *entry += v;
        } else {
            out.consumables_consumed.insert(k.clone(), v);
        }
    }
    for (k, &v) in items_looted {
        if let Some(entry) = out.items_looted.get_mut(k.as_str()) {
            *entry += v;
        } else {
            out.items_looted.insert(k.clone(), v);
        }
    }
    for (k, &v) in currency_looted {
        if let Some(entry) = out.currency_looted.get_mut(k.as_str()) {
            *entry += v;
        } else {
            out.currency_looted.insert(k.clone(), v);
        }
    }
    for (k, &v) in &s.xp_gained {
        if let Some(entry) = out.xp_gained.get_mut(k.as_str()) {
            *entry += v;
        } else {
            out.xp_gained.insert(k.clone(), v);
        }
    }
    out.player_attacks_performed += s.player_attacks_performed;
    out.player_hits_landed += s.player_hits_landed;
    out.player_crits += s.player_crits;
    out.enemy_attacks_performed += s.enemy_attacks_performed;
    out.enemy_hits_landed += s.enemy_hits_landed;
    out.total_damage_dealt_to_enemy += s.total_damage_dealt_to_enemy;
    out.total_damage_taken_by_player += s.total_damage_taken_by_player;
    out.total_lifesteal_healed += s.total_lifesteal_healed;
    out.total_effect_healing += s.total_effect_healing;
    out.total_reflect_damage += s.total_reflect_damage;
    for (k, &v) in &s.effects_applied {
        if let Some(entry) = out.effects_applied.get_mut(k.as_str()) {
            *entry += v;
        } else {
            out.effects_applied.insert(k.clone(), v);
        }
    }
}

pub fn finalize_combat_outcome(
    out: &mut CombatTrialOutcome,
    session: &CombatSessionState,
    last_snap: Option<&FightStaticSnapshot>,
    catalog: &GameCatalog,
) {
    out.elapsed_hours = (out.elapsed_ticks as f64) / (TICKS_PER_SECOND * 3600.0);
    let hrs = out.elapsed_hours;
    if hrs > 0.0 {
        out.kills_per_hr = (out.kills as f64) / hrs;
        out.dungeon_clears_per_hr = (out.dungeon_clears as f64) / hrs;
        out.auto_eat_triggers_per_hr = (out.auto_eat_triggers as f64) / hrs;
        out.food_per_hr = (out.food_consumed as f64) / hrs;
        out.prayer_points_per_hr = (out.prayer_points_consumed as f64) / hrs;
        out.ammo_per_hr = (out.ammo_consumed as f64) / hrs;
        let mut total_runes = 0u64;
        for (rid, &qty) in &out.runes_consumed {
            out.runes_per_hr.insert(rid.clone(), (qty as f64) / hrs);
            total_runes += qty;
        }
        out.total_runes_per_hr = (total_runes as f64) / hrs;
        for (sid, &xp) in &out.xp_gained {
            out.xp_per_hr.insert(sid.clone(), xp / hrs);
        }
    }
    if out.encounters_attempted > 0 {
        out.death_probability = (out.deaths as f64) / (out.encounters_attempted as f64);
    }
    for (sid, prog) in &session.profile.skills {
        out.final_skill_levels.insert(sid.clone(), prog.level);
    }
    out.milestones = session.milestones.clone();
    if let Some(snap) = last_snap {
        let summary = summarize_snapshot(catalog, snap);
        out.final_stats = snap.player_aggregated_stats.clone();
        out.encounter_summary = Some(summary);
    }
    if session.base_loadout.food.as_ref().is_some_and(|f| {
        f.enabled
            && f.depletion_mode == DepletionMode::Deplete
            && session.auto_eat.food_remaining == 0
    }) {
        out.food_exhausted = true;
    }
}

/// Checks whether a stop condition has been satisfied; returns `Some(reason)` when done.
pub fn check_stop_condition(
    stop: &CombatStopCondition,
    out: &CombatTrialOutcome,
    session: &CombatSessionState,
    max_ticks_cap: u64,
) -> Option<CombatStopReason> {
    if session.guild_done() {
        return Some(CombatStopReason::MasteryReached);
    }
    if session.level_goal_reached {
        return Some(CombatStopReason::TargetLevelReached);
    }
    if let CombatStopCondition::TargetLevel { skill_id, .. } = stop
        && skill_id == "MelvorBase:Prayer"
        && session.mask.active_prayer_slots.is_empty()
        && out.prayer_points_consumed > 0
    {
        return Some(CombatStopReason::CannotAttackDepleted);
    }
    if out.elapsed_ticks >= max_ticks_cap {
        return Some(CombatStopReason::MaxDurationSafetyCap);
    }
    match stop {
        CombatStopCondition::MasteryTasks(_) => None,
        CombatStopCondition::DurationHours(h) => {
            let target_ticks = super::duration_hours_to_ticks(*h);
            if out.elapsed_ticks >= target_ticks {
                Some(CombatStopReason::DurationReached)
            } else {
                None
            }
        }
        CombatStopCondition::Kills(k) => {
            if out.kills >= *k {
                Some(CombatStopReason::KillsReached)
            } else {
                None
            }
        }
        CombatStopCondition::DungeonClears(c) => {
            if out.dungeon_clears >= *c {
                Some(CombatStopReason::DungeonClearsReached)
            } else {
                None
            }
        }
        CombatStopCondition::TargetItemQty { item_id, quantity } => {
            if out.items_looted.get(item_id).copied().unwrap_or(0) >= *quantity {
                Some(CombatStopReason::TargetItemReached)
            } else {
                None
            }
        }
        CombatStopCondition::TargetCurrencyQty {
            currency_id,
            quantity,
        } => {
            let earned = if crate::chain::is_gp_currency(currency_id) {
                out.currency_looted
                    .iter()
                    .filter(|(k, _)| crate::chain::is_gp_currency(k))
                    .map(|(_, &v)| v)
                    .sum::<u64>()
            } else {
                out.currency_looted.get(currency_id).copied().unwrap_or(0)
            };
            if earned >= *quantity {
                Some(CombatStopReason::TargetCoinsReached)
            } else {
                None
            }
        }
        CombatStopCondition::TargetLevel {
            skill_id,
            target_level,
        } => {
            if session.profile.skill_level(skill_id) >= *target_level {
                Some(CombatStopReason::TargetLevelReached)
            } else {
                None
            }
        }
    }
}

/// Per DLL `CombatActionComponent.PlayerDiedHandler`: when `NoDeathPenalty` is false,
/// select one configured equipment slot uniformly at random and remove the equipped item
/// if eligible (quantity equipment loses `max(floor(qty * 0.1), 1)`, ordinary equipment
/// loses its entire equipped quantity of 1).
fn apply_unprotected_death_penalty(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    snap: &FightStaticSnapshot,
    sample: &mut EncounterSample,
    rng: &mut Xoshiro256PlusPlus,
) {
    if snap.no_death_penalty {
        return;
    }
    let mut slots: Vec<String> = catalog
        .equipment_slots
        .keys()
        .filter(|s| !DISABLED_SLOT_IDS.contains(&s.as_str()))
        .cloned()
        .collect();
    if slots.is_empty() {
        slots.extend(
            snap.active_equip_slots
                .iter()
                .filter(|s| !DISABLED_SLOT_IDS.contains(&s.as_str()))
                .cloned(),
        );
    }
    if slots.is_empty() {
        return;
    }
    let idx = ((next_double(rng) * (slots.len() as f64)) as usize).min(slots.len() - 1);
    let chosen_slot = &slots[idx];
    // Per DLL `PlayerDiedHandler`: only an actually active equipped slot (unlocked and
    // meeting item requirements in the current fight snapshot) can lose its equipped item.
    if !snap.active_equip_slots.iter().any(|s| s == chosen_slot) {
        return;
    }
    let item_id = if chosen_slot == "MelvorBase:Ammo" {
        session
            .base_loadout
            .equipment
            .get(chosen_slot)
            .cloned()
            .or_else(|| {
                session
                    .base_loadout
                    .ammo
                    .as_ref()
                    .filter(|a| a.enabled)
                    .map(|a| a.item_id.clone())
            })
            .or_else(|| {
                let weapon_id = session.base_loadout.equipment.get("MelvorBase:Weapon");
                snap.player_ammo_item_id
                    .as_ref()
                    .filter(|ammo_id| weapon_id != Some(*ammo_id))
                    .cloned()
            })
    } else {
        session.base_loadout.equipment.get(chosen_slot).cloned()
    };
    let Some(item_id) = item_id else {
        return;
    };
    let eq_cap = catalog
        .items
        .get(&item_id)
        .and_then(|it| it.capabilities.equipment.as_ref());
    // Skip if `chosen_slot` is only a secondary `occupies_slots` entry of an item equipped elsewhere.
    if let Some(eq) = eq_cap
        && eq.occupies_slots.contains(chosen_slot)
        && catalog
            .equipment_slots
            .get(chosen_slot)
            .is_some_and(|sd| sd.fits_type != eq.equipment_type)
    {
        return;
    }
    let is_quantity_equip = eq_cap.is_some_and(|eq| eq.can_equip_quantity);
    if is_quantity_equip {
        let qty = session.stock_of(&item_id);
        if qty == 0 {
            return;
        }
        let lost = ((qty as f64 * 0.1).floor() as u64).max(1).min(qty);
        session.consume_stock(&item_id, lost, DepletionMode::Deplete);
        if session.stock_of(&item_id) == 0 {
            if snap.player_ammo_item_id.as_deref() == Some(item_id.as_str())
                || chosen_slot == "MelvorBase:Ammo"
            {
                session.mask.ammo_active = false;
            }
            session.mask.depleted_items.insert(item_id.clone());
        }
        session.invalidate_snapshots();
        *sample.items_lost_on_death.entry(item_id).or_default() += lost;
    } else {
        *sample
            .items_lost_on_death
            .entry(item_id.clone())
            .or_default() += 1;
        session.base_loadout.equipment.remove(chosen_slot);
        if let Some(eq) = eq_cap {
            for occ in &eq.occupies_slots {
                if session.base_loadout.equipment.get(occ) == Some(&item_id) {
                    session.base_loadout.equipment.remove(occ);
                }
            }
        }
        session.profile.skill_loadouts.insert(
            "MelvorBase:Combat".to_string(),
            session.base_loadout.clone(),
        );
        session.invalidate_snapshots();
    }
}

type SessionQtyGateCache = Option<(
    std::sync::Weak<()>,
    Arc<rustc_hash::FxHashMap<String, Vec<u64>>>,
)>;

fn session_qty_gates_for(catalog: &GameCatalog) -> Arc<rustc_hash::FxHashMap<String, Vec<u64>>> {
    static CACHE: std::sync::OnceLock<std::sync::RwLock<SessionQtyGateCache>> =
        std::sync::OnceLock::new();
    let lock = CACHE.get_or_init(|| std::sync::RwLock::new(None));
    let id = catalog.identity.downgrade();
    if let Ok(guard) = lock.read()
        && let Some((weak, map)) = guard.as_ref()
        && weak.upgrade().is_some()
        && std::sync::Weak::ptr_eq(weak, &id)
    {
        return Arc::clone(map);
    }
    let built = Arc::new(collect_session_qty_gate_thresholds(catalog));
    if let Ok(mut guard) = lock.write() {
        *guard = Some((id, Arc::clone(&built)));
    }
    built
}

fn collect_session_qty_gate_thresholds(
    catalog: &GameCatalog,
) -> rustc_hash::FxHashMap<String, Vec<u64>> {
    use mi2_data::requirements::RequirementKind;

    let mut map: rustc_hash::FxHashMap<String, Vec<u64>> = rustc_hash::FxHashMap::default();
    catalog.visit_requirements(|group| {
        for req in group {
            match &req.kind {
                RequirementKind::EquipmentItemEquipped { item_id, quantity }
                | RequirementKind::ToolbeltItemEquipped {
                    item_id, quantity, ..
                } if *quantity >= 1 => {
                    map.entry(item_id.clone())
                        .or_default()
                        .push(u64::from(*quantity));
                }
                _ => {}
            }
        }
    });
    for thresholds in map.values_mut() {
        thresholds.sort_unstable();
        thresholds.dedup();
    }
    map
}

/// Helper to build a default empty `CombatTrialOutcome` for an invalid target.
pub fn invalid_outcome(target: &CombatTarget) -> CombatTrialOutcome {
    CombatTrialOutcome {
        target: target.clone(),
        stop_reason: CombatStopReason::InvalidTarget,
        ..CombatTrialOutcome::default()
    }
}

#[cfg(test)]
mod h2_chained_effect_tests {
    use super::*;
    use crate::combat::effects::{ActiveEffectState, ConfiguredEffectSpec, EffectKind};
    use mi2_data::{
        Attack, AttackChance, CombatEffectDef, CombatStatsBlock, CurrencyQty, Enemy, Item,
        ItemCapabilities, Shared, ToolbeltCapability, TypedData,
    };
    use rand_core::SeedableRng;
    use serde_json::json;

    #[test]
    fn chained_stun_during_executing_turn_fires_turn_ended_and_respects_depth_cap() {
        let mut catalog = GameCatalog::default();
        catalog.stun_effects.insert(
            "test:ChainedStun".to_string(),
            CombatEffectDef {
                id: "test:ChainedStun".to_string(),
                display_name: "Chained Stun".to_string(),
                icon: String::new(),
                is_positive: false,
                modifiers: Shared::from(Vec::new()),
                default_turns: Some(1),
                default_attacks: None,
                removal_effect: None,
                proc_interval: None,
                proc_count: None,
                damage_per_proc: None,
                percent_damage_dealt_per_proc: None,
                damage_per_turn: None,
                healing_per_turn: None,
                max_stacks: None,
                default_stacks_to_add: None,
                stacks_required: None,
                remove_on_miss: None,
                should_interrupt_turn: None,
                default_min_stacks: None,
                default_max_stacks: None,
            },
        );
        catalog.end_of_turn_healing_effects.insert(
            "test:EndTurnHeal".to_string(),
            CombatEffectDef {
                id: "test:EndTurnHeal".to_string(),
                display_name: "End Turn Heal".to_string(),
                icon: String::new(),
                is_positive: true,
                modifiers: Shared::from(Vec::new()),
                default_turns: None,
                default_attacks: None,
                removal_effect: None,
                proc_interval: None,
                proc_count: None,
                damage_per_proc: None,
                percent_damage_dealt_per_proc: None,
                damage_per_turn: None,
                healing_per_turn: Some(json!({
                    "Character": "Target",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 15 } }
                })),
                max_stacks: None,
                default_stacks_to_add: None,
                stacks_required: None,
                remove_on_miss: None,
                should_interrupt_turn: None,
                default_min_stacks: None,
                default_max_stacks: None,
            },
        );
        catalog.items.insert(
            "test:TurnCharm".to_string(),
            Item {
                id: "test:TurnCharm".to_string(),
                display_name: "Turn Charm".to_string(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".to_string(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:CombatUtility".to_string(),
                        requirements: Vec::new(),
                        bonuses: None,
                        can_equip_quantity: true,
                        consumes_on: vec![TypedData {
                            kind: "MelvorBase:CharacterTurnEnded".to_string(),
                            data: json!({ "Chance": 1.0 }),
                        }],
                    }),
                    ..ItemCapabilities::default()
                },
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        catalog.attacks.insert(
            "test:Basic".to_string(),
            Attack {
                id: "test:Basic".to_string(),
                display_name: "Basic".to_string(),
                damage_type: None,
                hits: vec![json!({
                    "Count": 1,
                    "Interval": 100,
                    "Damage": [{
                        "Character": "Attacker",
                        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 5 } }
                    }]
                })],
                is_avoidable: false,
                pre_hit_effects: Vec::new(),
                on_hit_effects: Vec::new(),
            },
        );
        let enemy = Enemy {
            id: "test:Dummy".to_string(),
            display_name: "Dummy".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 200)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 2000.0)]),
                ..CombatStatsBlock::default()
            },
            damage_type: None,
            element: None,
            stances: Vec::new(),
            drops: Default::default(),
            attacks: vec![AttackChance {
                attack_id: "test:Basic".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        };
        catalog.enemies.insert(enemy.id.clone(), enemy.clone());

        let mut profile = PlayerProfile::default();
        profile.set_skill_progress("MelvorBase:Hitpoints", 50, 0.0);
        profile
            .owned_pool
            .set_consumable_quantity("test:TurnCharm", 5);
        let mut loadout = SkillLoadout::default();
        loadout.toolbelt.insert(
            "MelvorBase:CombatUtility1".to_string(),
            "test:TurnCharm".to_string(),
        );

        let cfg = CombatSimConfig::default();
        let mask = ActiveConsumableMask::initial(&catalog, &profile, &loadout, &cfg);
        let mut snap = build_fight_snapshot(
            &catalog, &profile, &loadout, &mask, &enemy, "", None, false, &cfg,
        );
        let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 500, &cfg);
        session.auto_eat.current_hp = 10.0;

        let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
        let zero_roll = FormulaRollInput {
            min_hit: 1,
            max_hit: 5,
            current_hp: 100,
            max_hp: 200,
            last_attack_damage_dealt: 0,
        };
        session.player_effects.apply_effect(
            &catalog,
            &ConfiguredEffectSpec {
                kind: EffectKind::EndOfTurnHealing,
                effect_id: "test:EndTurnHeal".to_string(),
                turns: None,
                attacks: None,
                stacks_to_add: None,
                min_stacks: None,
                max_stacks: None,
            },
            CombatSide::Player,
            CombatSide::Player,
            0,
            false,
            0.0,
            zero_roll,
            zero_roll,
            "MelvorBase:Normal",
            false,
            false,
            false,
            &mut rng,
        );

        let p_stats = (*snap.base_player_live).clone();
        let e_stats = (*snap.base_enemy_live).clone();
        let mut enemy_hp = e_stats.max_hitpoints;
        let mut player_is_dying = false;
        let mut enemy_is_dying = false;
        let mut lethal_oneshot_death = false;
        let mut food_exhaustion_death = false;
        let mut snapshot_dirty = false;
        let mut sample = EncounterSample::default();

        let mut player_turn = TurnActionState::Attack {
            attack: TurnAttack::new(&snap.player_attacks[0].attack),
            turn_id: 1,
            is_executing: true,
            is_started: true,
            hit_timer: CombatTickTimer::default(),
            current_hit_index: 0,
            current_hit_count: 0,
            total_attack_count: 0,
            total_hit_count: 0,
        };
        let mut enemy_turn = TurnActionState::Attack {
            attack: TurnAttack::new(&snap.enemy_attacks[0].attack),
            turn_id: 1,
            is_executing: false,
            is_started: false,
            hit_timer: CombatTickTimer::default(),
            current_hit_index: 0,
            current_hit_count: 0,
            total_attack_count: 0,
            total_hit_count: 0,
        };
        let mut player_turn_timer = CombatTickTimer::default();
        let mut enemy_turn_timer = CombatTickTimer::default();

        process_effect_events(
            &catalog,
            &mut session,
            &mut snap,
            vec![EffectTickEvent::ApplyChainedEffect {
                source: CombatSide::Enemy,
                target: CombatSide::Player,
                spec: ConfiguredEffectSpec {
                    kind: EffectKind::Stun,
                    effect_id: "test:ChainedStun".to_string(),
                    turns: Some(1),
                    attacks: None,
                    stacks_to_add: None,
                    min_stacks: None,
                    max_stacks: None,
                },
            }],
            &p_stats,
            &e_stats,
            &mut enemy_hp,
            0,
            0,
            false,
            false,
            0,
            0,
            &mut player_is_dying,
            &mut enemy_is_dying,
            &mut lethal_oneshot_death,
            &mut food_exhaustion_death,
            &mut player_turn,
            &mut player_turn_timer,
            &mut enemy_turn,
            &mut enemy_turn_timer,
            &mut sample,
            &mut snapshot_dirty,
            &mut rng,
        );

        assert!(
            matches!(player_turn, TurnActionState::Stunned { turns_left: 1, .. }),
            "Chained StunEffect must transition player turn to Stunned"
        );
        assert_eq!(
            sample.total_effect_healing, 15,
            "H2-COMB-3: Chained StunEffect interrupting an executing turn must fire on_turn_ended (EndOfTurnHealing)"
        );
        let stun_applied_during_turn = session
            .player_effects
            .list(CombatSide::Player)
            .iter()
            .find(|e| e.effect_id == "test:ChainedStun")
            .and_then(|e| match e.state {
                ActiveEffectState::Stun {
                    applied_during_turn,
                    ..
                } => Some(applied_during_turn),
                _ => None,
            });
        assert_eq!(
            stun_applied_during_turn,
            Some(false),
            "H2-COMB-3: on_turn_ended must flip Stun applied_during_turn from true to false"
        );
        assert_eq!(
            sample.consumables_consumed.get("test:TurnCharm").copied(),
            Some(1),
            "H2-COMB-3: Chained StunEffect interrupting Player turn must fire CharacterTurnEnded triggers"
        );
    }
}
