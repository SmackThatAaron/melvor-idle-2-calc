use std::collections::BTreeMap;

use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::{CombatEffectDef, ComponentModifier, GameCatalog, ModifierBundle, OvergrowthEffect};
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::skills::{next_inclusive_i64, roll_chance};
use crate::stats::ms_to_ticks;

// ==================== Side & Damage Formulas ====================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CombatSide {
    Player,
    Enemy,
}

impl CombatSide {
    pub fn opposite(self) -> Self {
        match self {
            Self::Player => Self::Enemy,
            Self::Enemy => Self::Player,
        }
    }

    pub fn component_name(self) -> &'static str {
        match self {
            Self::Player => "Player",
            Self::Enemy => "Enemy",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormulaSubject {
    Source,
    Target,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParsedDamageFormula {
    NormalDamage { percent: f64 },
    MaxHit { percent: f64 },
    CurrentHitpoints { percent: f64 },
    MaxHitpoints { percent: f64 },
    Fixed { damage: i64 },
    FixedRange { min: i64, max: i64 },
    DamageDealt { percent: f64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedDamageEntry {
    pub subject: FormulaSubject,
    pub formula: ParsedDamageFormula,
}

impl ParsedDamageEntry {
    /// Parses either an Attack `AttackDamage` (`Character: Attacker | Defender`) or a
    /// CombatEffect `EffectDamage` (`Character: Source | Target`) JSON entry.
    pub fn from_json(v: &serde_json::Value) -> Option<Self> {
        let char_str = v.get("Character").and_then(serde_json::Value::as_str)?;
        let subject = match char_str {
            "Attacker" | "Source" => FormulaSubject::Source,
            "Defender" | "Target" => FormulaSubject::Target,
            _ => return None,
        };
        let formula_obj = v.get("Formula")?;
        let ftype = formula_obj
            .get("Type")
            .and_then(serde_json::Value::as_str)?;
        let data = formula_obj.get("Data").unwrap_or(&serde_json::Value::Null);
        let formula = match ftype {
            "MelvorBase:NormalDamage" => ParsedDamageFormula::NormalDamage {
                percent: data
                    .get("Percent")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(1.0),
            },
            "MelvorBase:MaxHit" => ParsedDamageFormula::MaxHit {
                percent: data
                    .get("Percent")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(1.0),
            },
            "MelvorBase:CurrentHitpoints" => ParsedDamageFormula::CurrentHitpoints {
                percent: data
                    .get("Percent")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0),
            },
            "MelvorBase:MaxHitpoints" => ParsedDamageFormula::MaxHitpoints {
                percent: data
                    .get("Percent")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0),
            },
            "MelvorBase:Fixed" => ParsedDamageFormula::Fixed {
                damage: data
                    .get("Damage")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0),
            },
            "MelvorBase:FixedRange" => ParsedDamageFormula::FixedRange {
                min: data
                    .get("Minimum")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0),
                max: data
                    .get("Maximum")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0),
            },
            "MelvorBase:DamageDealt" => ParsedDamageFormula::DamageDealt {
                percent: data
                    .get("Percent")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0),
            },
            _ => return None,
        };
        Some(Self { subject, formula })
    }
}

/// Snapshot of a character's live numeric properties needed to evaluate a [`ParsedDamageFormula`].
#[derive(Debug, Clone, Copy)]
pub struct FormulaRollInput {
    pub min_hit: i64,
    pub max_hit: i64,
    pub current_hp: i64,
    pub max_hp: i64,
    pub last_attack_damage_dealt: i64,
}

pub fn roll_damage_entry(
    entry: &ParsedDamageEntry,
    source: FormulaRollInput,
    target: FormulaRollInput,
    rng: &mut Xoshiro256PlusPlus,
) -> i64 {
    let inp = match entry.subject {
        FormulaSubject::Source => source,
        FormulaSubject::Target => target,
    };
    match entry.formula {
        ParsedDamageFormula::NormalDamage { percent } => {
            let lo = ((inp.min_hit as f64) * percent) as i64;
            let hi = ((inp.max_hit as f64) * percent) as i64;
            if hi <= lo {
                lo.max(0)
            } else {
                next_inclusive_i64(rng, lo, hi).max(0)
            }
        }
        ParsedDamageFormula::MaxHit { percent } => (((inp.max_hit as f64) * percent) as i64).max(0),
        ParsedDamageFormula::CurrentHitpoints { percent } => {
            (((inp.current_hp as f64) * percent) as i64).max(0)
        }
        ParsedDamageFormula::MaxHitpoints { percent } => {
            (((inp.max_hp as f64) * percent) as i64).max(0)
        }
        ParsedDamageFormula::Fixed { damage } => damage.max(0),
        ParsedDamageFormula::FixedRange { min, max } => {
            if max <= min {
                min.max(0)
            } else {
                next_inclusive_i64(rng, min, max).max(0)
            }
        }
        ParsedDamageFormula::DamageDealt { percent } => {
            (((inp.last_attack_damage_dealt as f64) * percent) as i64).max(0)
        }
    }
}

pub fn max_damage_entry(
    entry: &ParsedDamageEntry,
    source: FormulaRollInput,
    target: FormulaRollInput,
) -> i64 {
    let inp = match entry.subject {
        FormulaSubject::Source => source,
        FormulaSubject::Target => target,
    };
    match entry.formula {
        ParsedDamageFormula::NormalDamage { percent } | ParsedDamageFormula::MaxHit { percent } => {
            (((inp.max_hit as f64) * percent) as i64).max(0)
        }
        ParsedDamageFormula::CurrentHitpoints { percent }
        | ParsedDamageFormula::MaxHitpoints { percent } => {
            (((inp.max_hp as f64) * percent) as i64).max(0)
        }
        ParsedDamageFormula::Fixed { damage } => damage.max(0),
        ParsedDamageFormula::FixedRange { max, .. } => max.max(0),
        ParsedDamageFormula::DamageDealt { percent } => {
            (((inp.last_attack_damage_dealt as f64) * percent) as i64).max(0)
        }
    }
}

// ==================== Configured Combat Effects & Triggers ====================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelativeTarget {
    SelfChar,
    TargetChar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EffectKind {
    Stun,
    DamageOverTime,
    Bleed,
    EndOfTurnDamage,
    EndOfTurnHealing,
    TurnCounting,
    AttackCharging,
    AttackCounting,
    Stacking,
    RandomMagnitude,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfiguredEffectSpec {
    pub kind: EffectKind,
    pub effect_id: String,
    pub turns: Option<i64>,
    pub attacks: Option<i64>,
    pub stacks_to_add: Option<i64>,
    pub min_stacks: Option<i64>,
    pub max_stacks: Option<i64>,
}

impl ConfiguredEffectSpec {
    pub fn from_json(v: &serde_json::Value, catalog: &GameCatalog) -> Option<Self> {
        let etype = v.get("Type").and_then(serde_json::Value::as_str)?;
        let data = v.get("Data")?;
        let effect_id = data
            .get("Effect")
            .and_then(serde_json::Value::as_str)?
            .to_string();
        let cfg = data.get("Configuration");
        let kind = match etype {
            "MelvorBase:Stun" => EffectKind::Stun,
            "MelvorBase:DamageOverTime" => {
                if catalog.bleed_effects.contains_key(&effect_id) {
                    EffectKind::Bleed
                } else {
                    EffectKind::DamageOverTime
                }
            }
            "MelvorBase:Bleed" => EffectKind::Bleed,
            "MelvorBase:EndOfTurnDamage" => EffectKind::EndOfTurnDamage,
            "MelvorBase:EndOfTurnHealing" => EffectKind::EndOfTurnHealing,
            "MelvorBase:TurnCounting" => EffectKind::TurnCounting,
            "MelvorBase:AttackCharging" => EffectKind::AttackCharging,
            "MelvorBase:AttackCounting" => EffectKind::AttackCounting,
            "MelvorBase:Stacking" => EffectKind::Stacking,
            "MelvorBase:RandomMagnitude" => EffectKind::RandomMagnitude,
            _ => return None,
        };
        Some(Self {
            kind,
            effect_id,
            turns: cfg
                .and_then(|c| c.get("Turns"))
                .and_then(serde_json::Value::as_i64),
            attacks: cfg
                .and_then(|c| c.get("Attacks"))
                .and_then(serde_json::Value::as_i64),
            stacks_to_add: cfg
                .and_then(|c| c.get("StacksToAdd"))
                .and_then(serde_json::Value::as_i64),
            min_stacks: cfg
                .and_then(|c| c.get("MinStacks"))
                .and_then(serde_json::Value::as_i64),
            max_stacks: cfg
                .and_then(|c| c.get("MaxStacks"))
                .and_then(serde_json::Value::as_i64),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttackEffectSpec {
    pub effect: ConfiguredEffectSpec,
    pub chance: f64,
    pub applies_to: RelativeTarget,
}

impl AttackEffectSpec {
    pub fn from_json(v: &serde_json::Value, catalog: &GameCatalog) -> Option<Self> {
        let eff = ConfiguredEffectSpec::from_json(v.get("Effect")?, catalog)?;
        let chance = v
            .get("Chance")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1.0);
        let applies_to = match v.get("AppliesTo").and_then(serde_json::Value::as_str)? {
            "Self" => RelativeTarget::SelfChar,
            "Target" => RelativeTarget::TargetChar,
            _ => return None,
        };
        Some(Self {
            effect: eff,
            chance,
            applies_to,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnAttackSubTrigger {
    OnAttack,
    OnFirstAttack,
    OnHit,
    OnFirstHit,
    OnMiss,
    OnFirstMiss,
    OnFirstAttackHit,
    OnFirstAttackMiss,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenAttackedSubTrigger {
    WhenAttacked,
    WhenHit,
    WhenFirstHit,
    WhenAttackEvaded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatEffectTriggerKind {
    AtStartOfFight,
    FoodEaten { is_auto_eat: Option<bool> },
    OnAttack(OnAttackSubTrigger),
    WhenAttacked(WhenAttackedSubTrigger),
    OnDeath,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CombatEffectModifierBinding {
    pub owner: CombatSide,
    pub trigger: CombatEffectTriggerKind,
    pub applies_to: RelativeTarget,
    pub effect: ConfiguredEffectSpec,
    pub chance: f64,
}

impl CombatEffectModifierBinding {
    pub fn from_json(v: &serde_json::Value, catalog: &GameCatalog) -> Option<Self> {
        let comp = v
            .get("Character")
            .and_then(|c| c.get("Component"))
            .and_then(serde_json::Value::as_str)?;
        let owner = match comp {
            "Player" => CombatSide::Player,
            "Enemy" => CombatSide::Enemy,
            _ => return None,
        };
        let modifier = v.get("Modifier")?;
        let effect = ConfiguredEffectSpec::from_json(modifier.get("Effect")?, catalog)?;
        let applies_to = match modifier
            .get("AppliesTo")
            .and_then(serde_json::Value::as_str)?
        {
            "Self" => RelativeTarget::SelfChar,
            "Target" => RelativeTarget::TargetChar,
            _ => return None,
        };
        let trig_obj = modifier.get("Trigger")?;
        let ttype = trig_obj.get("Type").and_then(serde_json::Value::as_str)?;
        let tdata = trig_obj.get("Data").unwrap_or(&serde_json::Value::Null);
        let trigger = match ttype {
            "MelvorBase:AtStartOfFight" => CombatEffectTriggerKind::AtStartOfFight,
            "MelvorBase:FoodEaten" => CombatEffectTriggerKind::FoodEaten {
                is_auto_eat: tdata.get("IsAutoEat").and_then(serde_json::Value::as_bool),
            },
            "MelvorBase:OnAttack" => {
                let sub = match tdata
                    .get("Type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("OnAttack")
                {
                    "OnAttack" => OnAttackSubTrigger::OnAttack,
                    "OnFirstAttack" => OnAttackSubTrigger::OnFirstAttack,
                    "OnHit" => OnAttackSubTrigger::OnHit,
                    "OnFirstHit" => OnAttackSubTrigger::OnFirstHit,
                    "OnMiss" => OnAttackSubTrigger::OnMiss,
                    "OnFirstMiss" => OnAttackSubTrigger::OnFirstMiss,
                    "OnFirstAttackHit" => OnAttackSubTrigger::OnFirstAttackHit,
                    "OnFirstAttackMiss" => OnAttackSubTrigger::OnFirstAttackMiss,
                    _ => return None,
                };
                CombatEffectTriggerKind::OnAttack(sub)
            }
            "MelvorBase:WhenAttacked" => {
                let sub = match tdata
                    .get("Type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("WhenHit")
                {
                    "WhenAttacked" => WhenAttackedSubTrigger::WhenAttacked,
                    "WhenHit" => WhenAttackedSubTrigger::WhenHit,
                    "WhenFirstHit" => WhenAttackedSubTrigger::WhenFirstHit,
                    "WhenAttackEvaded" => WhenAttackedSubTrigger::WhenAttackEvaded,
                    _ => return None,
                };
                CombatEffectTriggerKind::WhenAttacked(sub)
            }
            "MelvorBase:OnDeath" => CombatEffectTriggerKind::OnDeath,
            _ => return None,
        };
        let chance = v
            .get("Chance")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1.0);
        Some(Self {
            owner,
            trigger,
            applies_to,
            effect,
            chance,
        })
    }
}

/// Resolves a [`CombatEffectDef`] from `catalog` across all 10 combat effect registries.
pub fn lookup_combat_effect<'a>(
    catalog: &'a GameCatalog,
    kind: EffectKind,
    effect_id: &str,
) -> Option<&'a CombatEffectDef> {
    match kind {
        EffectKind::Stun => catalog.stun_effects.get(effect_id),
        EffectKind::DamageOverTime => catalog
            .damage_over_time_effects
            .get(effect_id)
            .or_else(|| catalog.bleed_effects.get(effect_id)),
        EffectKind::Bleed => catalog
            .bleed_effects
            .get(effect_id)
            .or_else(|| catalog.damage_over_time_effects.get(effect_id)),
        EffectKind::EndOfTurnDamage => catalog.end_of_turn_damage_effects.get(effect_id),
        EffectKind::EndOfTurnHealing => catalog.end_of_turn_healing_effects.get(effect_id),
        EffectKind::TurnCounting => catalog.turn_counting_effects.get(effect_id),
        EffectKind::AttackCharging => catalog.attack_charging_effects.get(effect_id),
        EffectKind::AttackCounting => catalog.attack_counting_effects.get(effect_id),
        EffectKind::Stacking => catalog.stacking_effects.get(effect_id),
        EffectKind::RandomMagnitude => catalog.random_magnitude_effects.get(effect_id),
    }
}

/// Resolves an [`OvergrowthEffect`] from `catalog` (e.g. `MelvorBase:BushOvergrowth`).
pub fn resolve_overgrowth_effect<'a>(
    catalog: &'a GameCatalog,
    effect_id: &str,
) -> Option<&'a OvergrowthEffect> {
    catalog.overgrowth_effects.get(effect_id)
}

/// Runtime context used to evaluate `Condition` and `Scaling` on `CombatEffectModifier` entries
/// matching `CombatEffectModifierEntry` in `GamesByMalcs.Melvor2.dll`.
#[derive(Debug, Clone, Default)]
pub struct CombatEffectConditionContext<'a> {
    pub profile: Option<&'a PlayerProfile>,
    pub player_style: &'a str,
    pub player_stance: &'a str,
    pub enemy_style: &'a str,
    pub enemy_stance: &'a str,
    pub player_spell_id: Option<&'a str>,
    pub combat_area_id: Option<&'a str>,
    pub combat_area_category_id: Option<&'a str>,
    pub fighting_slayer_task: bool,
    pub active_equipment_slots: &'a [String],
    pub active_prayers: &'a [String],
    pub area_effect_magnitude: i32,
}

impl CombatEffectConditionContext<'_> {
    fn evaluate_condition(&self, cond: Option<&serde_json::Value>) -> bool {
        let Some(cond) = cond.and_then(serde_json::Value::as_object) else {
            return true;
        };
        let Some(kind) = cond.get("Type").and_then(serde_json::Value::as_str) else {
            return true;
        };
        let data = cond.get("Data").unwrap_or(&serde_json::Value::Null);
        let comp_name = data
            .get("Component")
            .and_then(|c| c.get("Component"))
            .and_then(serde_json::Value::as_str);
        match kind {
            "MelvorBase:CharacterUsingCombatStyle" => {
                let target = data.get("Style").and_then(serde_json::Value::as_str);
                let active = if comp_name == Some("Enemy") {
                    self.enemy_style
                } else {
                    self.player_style
                };
                target.is_some_and(|t| t == active)
            }
            "MelvorBase:CharacterUsingStance" => {
                let target = data.get("Stance").and_then(serde_json::Value::as_str);
                let active = if comp_name == Some("Enemy") {
                    self.enemy_stance
                } else {
                    self.player_stance
                };
                target.is_some_and(|t| t == active)
            }
            "MelvorBase:CombatInArea" => {
                if self.combat_area_id.is_none() && self.combat_area_category_id.is_none() {
                    return false;
                }
                let area = data.get("Area").and_then(serde_json::Value::as_str);
                let cat = data.get("Category").and_then(serde_json::Value::as_str);
                area.is_none_or(|a| self.combat_area_id == Some(a))
                    && cat.is_none_or(|c| self.combat_area_category_id == Some(c))
            }
            "MelvorBase:EquipmentSlotEquipped" => {
                let Some(slot) = data.get("Slot").and_then(serde_json::Value::as_str) else {
                    return false;
                };
                self.active_equipment_slots.iter().any(|s| s == slot)
            }
            "MelvorBase:FightingSlayerTask" => {
                if !self.fighting_slayer_task {
                    return false;
                }
                let style = data.get("PlayerStyle").and_then(serde_json::Value::as_str);
                style.is_none_or(|s| s == self.player_style)
            }
            "MelvorBase:PrayerActive" => {
                let prayer = data.get("Prayer").and_then(serde_json::Value::as_str);
                match prayer {
                    None => !self.active_prayers.is_empty(),
                    Some(p) => self.active_prayers.iter().any(|ap| ap == p),
                }
            }
            "MelvorBase:UsingSpell" => {
                let target = data.get("Spell").and_then(serde_json::Value::as_str);
                target.is_some() && self.player_spell_id == target
            }
            _ => false,
        }
    }

    fn evaluate_scaling(&self, scaling: Option<&serde_json::Value>) -> f64 {
        let Some(sc) = scaling.and_then(serde_json::Value::as_object) else {
            return 1.0;
        };
        let Some(kind) = sc.get("Type").and_then(serde_json::Value::as_str) else {
            return 1.0;
        };
        if kind == "MelvorBase:Level" {
            let entity = sc
                .get("Data")
                .and_then(|d| d.get("Experience"))
                .and_then(|e| e.get("Entity"))
                .and_then(serde_json::Value::as_str);
            if let (Some(profile), Some(skill_id)) = (self.profile, entity) {
                return f64::from(profile.skill_level(skill_id));
            }
            return 0.0;
        }
        1.0
    }
}

/// Collects all active `CombatEffectModifierBinding`s from all 7 live Melvor Idle 2 sources:
/// equipment, equipment/toolbelt set bonuses, toolbelt/potions, food, active prayers,
/// active imbuement, attack stance, unlocked Astrology nodes, active combat passives,
/// and area/dungeon effects (honoring `Condition`, `Scaling`, `AreaEffectMagnitude`,
/// and `CombatEffectModifierTable.TotalChance` summation).
#[allow(clippy::too_many_arguments)]
pub fn collect_combat_effect_modifiers(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    active_equipment_items: &[String],
    active_toolbelt_items: &[String],
    active_food_id: Option<&str>,
    active_prayers: &[String],
    active_imbuement_id: Option<&str>,
    player_stance_id: &str,
    active_passives: &[String],
    area_id: Option<&str>,
    cond_ctx: &CombatEffectConditionContext<'_>,
) -> Vec<CombatEffectModifierBinding> {
    let mut raw_bindings: Vec<CombatEffectModifierBinding> = Vec::new();
    let mut push_bundle = |bundle: &ModifierBundle, multiplier: f64| {
        if multiplier <= 0.0 {
            return;
        }
        for v in &bundle.combat_effect {
            if !cond_ctx.evaluate_condition(v.get("Condition")) {
                continue;
            }
            let scaling = cond_ctx.evaluate_scaling(v.get("Scaling"));
            if let Some(mut binding) = CombatEffectModifierBinding::from_json(v, catalog) {
                binding.chance *= multiplier * scaling;
                if binding.chance > 0.0 {
                    raw_bindings.push(binding);
                }
            }
        }
    };

    // 1. Equipment
    for item_id in active_equipment_items {
        if let Some(item) = catalog.items.get(item_id)
            && let Some(eq) = &item.capabilities.equipment
            && let Some(bonuses) = &eq.bonuses
        {
            push_bundle(bonuses, 1.0);
        }
    }

    // 2. Equipment & Toolbelt set bonuses
    for set in catalog.equipment_set_bonuses.values() {
        let eq_count = set
            .items
            .iter()
            .filter(|id| active_equipment_items.iter().any(|eq_id| eq_id == *id))
            .count() as u32;
        let tb_count = set
            .items
            .iter()
            .filter(|id| active_toolbelt_items.iter().any(|tb_id| tb_id == *id))
            .count() as u32;
        for tier in &set.bonuses {
            if eq_count >= tier.item_count || tb_count >= tier.item_count {
                push_bundle(&tier.modifiers, 1.0);
            }
        }
    }

    // 3. Toolbelt + Potions
    for item_id in active_toolbelt_items {
        if let Some(item) = catalog.items.get(item_id)
            && let Some(tb) = &item.capabilities.toolbelt
            && let Some(bonuses) = &tb.bonuses
        {
            push_bundle(bonuses, 1.0);
        }
    }

    // 4. Food passive combat effects
    if let Some(fid) = active_food_id
        && let Some(item) = catalog.items.get(fid)
        && let Some(food) = &item.capabilities.food
        && let Some(bonuses) = &food.bonuses
    {
        push_bundle(bonuses, 1.0);
    }

    // 5. Active prayers
    for pid in active_prayers {
        if let Some(prayer) = catalog.prayers.get(pid)
            && let Some(bonuses) = &prayer.bonuses
        {
            push_bundle(bonuses, 1.0);
        }
    }

    // 6. Active imbuement
    if let Some(imb_id) = active_imbuement_id
        && let Some(imb) = catalog.imbuements.get(imb_id)
        && let Some(bonuses) = &imb.bonuses
    {
        push_bundle(bonuses, 1.0);
    }

    // 7. Attack stance
    if let Some(stance) = catalog.attack_stances.get(player_stance_id)
        && let Some(bonuses) = &stance.bonuses
    {
        push_bundle(bonuses, 1.0);
    }

    // 8. Unlocked Astrology Nodes (minor + major: TerraMajor3, IridanMajor4, SylliaMajor3/4,
    //    ArachiMajor4, ValeMajor3, TellusMajor3)
    if let Some(profile) = cond_ctx.profile {
        let mut const_ids: Vec<&String> = profile.astrology_constellations.keys().collect();
        const_ids.sort();
        for cid in const_ids {
            if let Some(state) = profile.astrology_constellations.get(cid) {
                for node_id in state
                    .unlocked_minor_nodes
                    .iter()
                    .chain(state.unlocked_major_nodes.iter())
                {
                    if let Some(node) = catalog.astrology_nodes.get(node_id)
                        && let Some(bonuses) = &node.bonuses
                    {
                        push_bundle(bonuses, 1.0);
                    }
                }
            }
        }
    }

    // 9. Combat passives (enemy + area/dungeon)
    for pid in active_passives {
        if let Some(passive) = catalog.combat_passives.get(pid) {
            push_bundle(&passive.modifiers, 1.0);
        }
    }

    // 10. Area / Dungeon category & effect (`CombatAreasComponent.AddCurrentArea` multiplies
    //     `CurrentArea.Effect.Modifiers` by `AreaEffectMagnitude`, so `DisableAreaEffect` -> 0).
    let area_mult = f64::from(cond_ctx.area_effect_magnitude.max(0));
    if let Some(aid) = area_id {
        if let Some(area) = catalog.combat_areas.get(aid) {
            if let Some(cat) = catalog.combat_area_categories.get(&area.category)
                && let Some(bonuses) = &cat.bonuses
            {
                push_bundle(bonuses, 1.0);
            }
            if let Some(eff) = &area.effect
                && area_mult > 0.0
            {
                push_bundle(&eff.modifiers, area_mult);
            }
        } else if let Some(dungeon) = catalog.dungeons.get(aid) {
            if let Some(cat) = catalog.combat_area_categories.get(&dungeon.category)
                && let Some(bonuses) = &cat.bonuses
            {
                push_bundle(bonuses, 1.0);
            }
            if let Some(eff) = &dungeon.effect
                && area_mult > 0.0
            {
                push_bundle(&eff.modifiers, area_mult);
            }
        }
    }

    // Merge identical `(owner, trigger, applies_to, effect)` entries by summing `chance` into
    // `TotalChance` (`CombatEffectModifierTable.TotalChance`).
    let mut merged: Vec<CombatEffectModifierBinding> = Vec::with_capacity(raw_bindings.len());
    for binding in raw_bindings {
        if let Some(existing) = merged.iter_mut().find(|m| {
            m.owner == binding.owner
                && m.trigger == binding.trigger
                && m.applies_to == binding.applies_to
                && m.effect == binding.effect
        }) {
            existing.chance += binding.chance;
        } else {
            merged.push(binding);
        }
    }

    let _ = loadout;
    merged
}

// ==================== Active Combat Effect Instances ====================

#[derive(Debug, Clone)]
pub enum ActiveEffectState {
    Stun {
        turns_left: i64,
        applied_during_turn: bool,
        removal_effect: Option<ConfiguredEffectSpec>,
    },
    DamageOverTime {
        proc_interval_ticks: u64,
        ticks_left: u64,
        proc_count: i64,
        procs_done: i64,
        damage_per_proc: i64,
        stacks: i64,
        max_stacks: i64,
        default_stacks_to_add: i64,
        damage_formula: Option<ParsedDamageEntry>,
        percent_damage_dealt_per_proc: Option<f64>,
        damage_type: String,
    },
    EndOfTurnDamage {
        damage_per_turn: ParsedDamageEntry,
        damage_type: String,
    },
    EndOfTurnHealing {
        healing_per_turn: ParsedDamageEntry,
    },
    TurnCounting {
        turns_left: i64,
        applied_during_turn: bool,
        removal_effect: Option<ConfiguredEffectSpec>,
    },
    AttackCharging {
        stacks: i64,
        stacks_required: i64,
        default_stacks_to_add: i64,
        remove_on_miss: bool,
        applied_while_attacking: bool,
    },
    AttackCounting {
        attacks_left: i64,
        applied_during_attack: bool,
    },
    Stacking {
        stacks: i64,
        max_stacks: i64,
        default_stacks_to_add: i64,
    },
    RandomMagnitude {
        turns_left: i64,
        stacks: i64,
        applied_during_turn: bool,
    },
}

#[derive(Debug, Clone)]
pub struct ActiveEffect {
    pub effect_id: String,
    pub kind: EffectKind,
    pub is_positive: bool,
    pub source: CombatSide,
    pub target: CombatSide,
    pub modifiers: mi2_data::Shared<Vec<ComponentModifier>>,
    pub state: ActiveEffectState,
}

impl ActiveEffect {
    /// Current modifier multiplier (`0.0` for uncharged `AttackChargingEffect`, `stacks` for
    /// stacking/DoT/random-magnitude effects, `1.0` otherwise).
    pub fn modifier_multiplier(&self) -> f64 {
        match &self.state {
            ActiveEffectState::DamageOverTime { stacks, .. }
            | ActiveEffectState::Stacking { stacks, .. }
            | ActiveEffectState::RandomMagnitude { stacks, .. } => *stacks as f64,
            ActiveEffectState::AttackCharging {
                stacks,
                stacks_required,
                ..
            } => {
                if *stacks >= *stacks_required {
                    1.0
                } else {
                    0.0
                }
            }
            _ => 1.0,
        }
    }

    /// Returns `true` when this is a timer-driven DoT/Bleed that already fired its final proc
    /// and is awaiting [`CombatEffectsState::purge_expired_dots`].
    pub(crate) fn is_expired_dot(&self) -> bool {
        matches!(
            self.state,
            ActiveEffectState::DamageOverTime {
                proc_count,
                procs_done,
                ..
            } if procs_done >= proc_count
        )
    }
}

/// Event emitted when ticking or updating active combat effects, resolved by the tick loop
/// so health mutations, Auto-Eat, Stun transitions, and chained `RemovalEffect`s execute in
/// exact Melvor Idle 2 order.
#[derive(Debug, Clone)]
pub enum EffectTickEvent {
    DealEffectDamage {
        source: CombatSide,
        target: CombatSide,
        effect_id: String,
        raw_damage: i64,
        damage_type: String,
    },
    HealTarget {
        target: CombatSide,
        amount: i64,
    },
    ApplyChainedEffect {
        source: CombatSide,
        target: CombatSide,
        spec: ConfiguredEffectSpec,
    },
}

/// Outcome of attempting to apply an effect to `target`.
#[derive(Debug, Clone)]
pub struct ApplyEffectOutcome {
    pub applied_or_reapplied: bool,
    pub stun_turns: Option<i64>,
    pub interrupt_turn: bool,
}

/// Active combat effect store for a single fight (`Player` and `Enemy` lists).
#[derive(Debug, Clone, Default)]
pub struct CombatEffectsStore {
    pub player: Vec<ActiveEffect>,
    pub enemy: Vec<ActiveEffect>,
    pub generation: u64,
}

impl CombatEffectsStore {
    pub fn has_any_effects(&self) -> bool {
        !self.player.is_empty() || !self.enemy.is_empty()
    }

    pub fn list(&self, side: CombatSide) -> &[ActiveEffect] {
        match side {
            CombatSide::Player => &self.player,
            CombatSide::Enemy => &self.enemy,
        }
    }

    pub fn list_mut(&mut self, side: CombatSide) -> &mut Vec<ActiveEffect> {
        match side {
            CombatSide::Player => &mut self.player,
            CombatSide::Enemy => &mut self.enemy,
        }
    }

    pub fn clear_side(&mut self, side: CombatSide) {
        if !self.list(side).is_empty() {
            self.list_mut(side).clear();
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub fn clear_all(&mut self) {
        if !self.player.is_empty() || !self.enemy.is_empty() {
            self.player.clear();
            self.enemy.clear();
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Computes dynamic `CombatEffect::AvoidanceChance` contributed by active effects on `target`
    /// (e.g., `StunImmunity` granting `AvoidanceChance = 1.0` for `Stun`).
    pub fn dynamic_avoidance_chance(&self, target: CombatSide, effect_id: &str) -> f64 {
        let mut sum = 0.0;
        for active in self.list(target) {
            let mult = active.modifier_multiplier();
            if mult == 0.0 {
                continue;
            }
            for m in active.modifiers.iter() {
                if m.stat.stats_type == "MelvorBase:CombatEffect"
                    && m.stat.name == "AvoidanceChance"
                    && matches_effect_filter(m, effect_id)
                {
                    sum += m.value * mult;
                }
            }
        }
        sum
    }

    pub fn dynamic_effect_damage_taken(&self, target: CombatSide, effect_id: &str) -> f64 {
        let mut sum = 0.0;
        for active in self.list(target) {
            let mult = active.modifier_multiplier();
            if mult == 0.0 {
                continue;
            }
            for m in active.modifiers.iter() {
                if m.stat.stats_type == "MelvorBase:CombatEffect"
                    && m.stat.name == "PercentDamageTaken"
                    && matches_effect_filter(m, effect_id)
                {
                    sum += m.value * mult;
                }
            }
        }
        sum
    }

    pub fn dynamic_effect_lifesteal(&self, source: CombatSide, effect_id: &str) -> f64 {
        let mut sum = 0.0;
        for active in self.list(source) {
            let mult = active.modifier_multiplier();
            if mult == 0.0 {
                continue;
            }
            for m in active.modifiers.iter() {
                if m.stat.stats_type == "MelvorBase:CombatEffect"
                    && m.stat.name == "EffectLifesteal"
                    && matches_effect_filter(m, effect_id)
                {
                    sum += m.value * mult;
                }
            }
        }
        sum
    }

    /// Applies `spec` onto `target` from `source` following exact `CombatEffectsComponent.ApplyEffect` rules:
    /// - Negative effects blocked while `target_ward_current > 0`.
    /// - Target immunity (`source_immunity_from_target > 0`) blocks application.
    /// - Checks `AvoidanceChance` (static + active dynamic effects such as `StunImmunity`).
    /// - Reapplies ONLY `DamageOverTime`/`Bleed`, `AttackCharging`, and `Stacking`.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_effect(
        &mut self,
        catalog: &GameCatalog,
        spec: &ConfiguredEffectSpec,
        source: CombatSide,
        target: CombatSide,
        target_ward_current: i64,
        target_immune_to_source: bool,
        static_avoidance_chance: f64,
        source_roll: FormulaRollInput,
        target_roll: FormulaRollInput,
        source_damage_type: &str,
        target_is_turn_executing: bool,
        target_is_attacking: bool,
        target_opponent_is_attacking: bool,
        rng: &mut Xoshiro256PlusPlus,
    ) -> ApplyEffectOutcome {
        let Some(def) = lookup_combat_effect(catalog, spec.kind, &spec.effect_id) else {
            return ApplyEffectOutcome {
                applied_or_reapplied: false,
                stun_turns: None,
                interrupt_turn: false,
            };
        };

        // `if ((!effect.Data.IsPositive && target.Ward.Current > 0) || (source.Target == target && ImmunityFrom > 0)) return;`
        if (!def.is_positive && target_ward_current > 0)
            || (source != target && target_immune_to_source)
        {
            return ApplyEffectOutcome {
                applied_or_reapplied: false,
                stun_turns: None,
                interrupt_turn: false,
            };
        }

        let avoidance = (static_avoidance_chance + self.dynamic_avoidance_chance(target, &def.id))
            .clamp(0.0, 1.0);
        if roll_chance(rng, avoidance) {
            return ApplyEffectOutcome {
                applied_or_reapplied: false,
                stun_turns: None,
                interrupt_turn: false,
            };
        }

        // Existing effect of the same ID on `target` -> ReapplyEffect
        if let Some(existing) = self
            .list_mut(target)
            .iter_mut()
            .find(|a| a.effect_id == def.id && !a.is_expired_dot())
        {
            let reapplied = match &mut existing.state {
                ActiveEffectState::DamageOverTime {
                    stacks,
                    max_stacks,
                    default_stacks_to_add,
                    damage_per_proc,
                    damage_formula,
                    percent_damage_dealt_per_proc,
                    ..
                } => {
                    if *stacks >= *max_stacks {
                        false
                    } else {
                        let add = spec
                            .stacks_to_add
                            .unwrap_or(*default_stacks_to_add)
                            .min(*max_stacks - *stacks)
                            .max(0);
                        if add > 0 {
                            *stacks += add;
                            let per_stack = if let Some(entry) = damage_formula {
                                roll_damage_entry(entry, source_roll, target_roll, rng).max(1)
                            } else if let Some(pct) = percent_damage_dealt_per_proc {
                                (((source_roll.last_attack_damage_dealt as f64) * (*pct)) as i64)
                                    .max(1)
                            } else {
                                1
                            };
                            *damage_per_proc =
                                damage_per_proc.saturating_add(per_stack.saturating_mul(add));
                            true
                        } else {
                            false
                        }
                    }
                }
                ActiveEffectState::AttackCharging {
                    stacks,
                    stacks_required,
                    default_stacks_to_add,
                    applied_while_attacking,
                    ..
                } => {
                    if *stacks >= *stacks_required {
                        false
                    } else {
                        let add = spec
                            .stacks_to_add
                            .unwrap_or(*default_stacks_to_add)
                            .min(*stacks_required - *stacks)
                            .max(0);
                        if add > 0 {
                            *stacks += add;
                            if *stacks >= *stacks_required {
                                *applied_while_attacking = target_is_attacking;
                            }
                            true
                        } else {
                            false
                        }
                    }
                }
                ActiveEffectState::Stacking {
                    stacks,
                    max_stacks,
                    default_stacks_to_add,
                } => {
                    if *stacks >= *max_stacks {
                        false
                    } else {
                        let add = spec
                            .stacks_to_add
                            .unwrap_or(*default_stacks_to_add)
                            .min(*max_stacks - *stacks)
                            .max(0);
                        if add > 0 {
                            *stacks += add;
                            true
                        } else {
                            false
                        }
                    }
                }
                _ => false,
            };
            if reapplied {
                self.generation = self.generation.wrapping_add(1);
            }
            return ApplyEffectOutcome {
                applied_or_reapplied: reapplied,
                stun_turns: None,
                interrupt_turn: false,
            };
        }

        // Fresh effect creation
        let mut stun_turns = None;
        let mut interrupt_turn = false;
        let state = match spec.kind {
            EffectKind::Stun => {
                let turns = spec.turns.or(def.default_turns).unwrap_or(1).max(1);
                stun_turns = Some(turns);
                let removal_effect = def
                    .removal_effect
                    .as_ref()
                    .and_then(|v| ConfiguredEffectSpec::from_json(v, catalog));
                ActiveEffectState::Stun {
                    turns_left: turns,
                    applied_during_turn: target_is_turn_executing,
                    removal_effect,
                }
            }
            EffectKind::DamageOverTime | EffectKind::Bleed => {
                let max_stacks = def.max_stacks.unwrap_or(1).max(1);
                let default_add = def.default_stacks_to_add.unwrap_or(1).max(1);
                let stacks = spec
                    .stacks_to_add
                    .unwrap_or(default_add)
                    .clamp(1, max_stacks);
                let proc_interval_ms = def.proc_interval.unwrap_or(1000.0).max(16.666_667);
                let proc_interval_ticks = ms_to_ticks(proc_interval_ms);
                let proc_count = def.proc_count.unwrap_or(1).max(1);
                let damage_formula = def
                    .damage_per_proc
                    .as_ref()
                    .and_then(ParsedDamageEntry::from_json);
                let pct_dealt = def.percent_damage_dealt_per_proc;
                let per_stack = if let Some(entry) = &damage_formula {
                    roll_damage_entry(entry, source_roll, target_roll, rng).max(1)
                } else if let Some(pct) = pct_dealt {
                    (((source_roll.last_attack_damage_dealt as f64) * pct) as i64).max(1)
                } else {
                    1
                };
                interrupt_turn = def.should_interrupt_turn.unwrap_or(false);
                ActiveEffectState::DamageOverTime {
                    proc_interval_ticks,
                    ticks_left: proc_interval_ticks,
                    proc_count,
                    procs_done: 0,
                    damage_per_proc: per_stack.saturating_mul(stacks),
                    stacks,
                    max_stacks,
                    default_stacks_to_add: default_add,
                    damage_formula,
                    percent_damage_dealt_per_proc: pct_dealt,
                    damage_type: source_damage_type.to_string(),
                }
            }
            EffectKind::EndOfTurnDamage => {
                let Some(entry) = def
                    .damage_per_turn
                    .as_ref()
                    .and_then(ParsedDamageEntry::from_json)
                else {
                    return ApplyEffectOutcome {
                        applied_or_reapplied: false,
                        stun_turns: None,
                        interrupt_turn: false,
                    };
                };
                ActiveEffectState::EndOfTurnDamage {
                    damage_per_turn: entry,
                    damage_type: source_damage_type.to_string(),
                }
            }
            EffectKind::EndOfTurnHealing => {
                let Some(entry) = def
                    .healing_per_turn
                    .as_ref()
                    .and_then(ParsedDamageEntry::from_json)
                else {
                    return ApplyEffectOutcome {
                        applied_or_reapplied: false,
                        stun_turns: None,
                        interrupt_turn: false,
                    };
                };
                ActiveEffectState::EndOfTurnHealing {
                    healing_per_turn: entry,
                }
            }
            EffectKind::TurnCounting => {
                let turns = spec.turns.or(def.default_turns).unwrap_or(1).max(1);
                let removal_effect = def
                    .removal_effect
                    .as_ref()
                    .and_then(|v| ConfiguredEffectSpec::from_json(v, catalog));
                ActiveEffectState::TurnCounting {
                    turns_left: turns,
                    applied_during_turn: target_is_turn_executing,
                    removal_effect,
                }
            }
            EffectKind::AttackCharging => {
                let req = def.stacks_required.unwrap_or(1).max(1);
                let default_add = def.default_stacks_to_add.unwrap_or(1).max(1);
                let stacks = spec.stacks_to_add.unwrap_or(default_add).clamp(1, req);
                ActiveEffectState::AttackCharging {
                    stacks,
                    stacks_required: req,
                    default_stacks_to_add: default_add,
                    remove_on_miss: def.remove_on_miss.unwrap_or(false),
                    applied_while_attacking: stacks >= req && target_is_attacking,
                }
            }
            EffectKind::AttackCounting => {
                let attacks = spec.attacks.or(def.default_attacks).unwrap_or(1).max(1);
                ActiveEffectState::AttackCounting {
                    attacks_left: attacks,
                    applied_during_attack: target_opponent_is_attacking,
                }
            }
            EffectKind::Stacking => {
                let max_stacks = def.max_stacks.unwrap_or(1).max(1);
                let default_add = def.default_stacks_to_add.unwrap_or(1).max(1);
                let stacks = spec
                    .stacks_to_add
                    .unwrap_or(default_add)
                    .clamp(1, max_stacks);
                ActiveEffectState::Stacking {
                    stacks,
                    max_stacks,
                    default_stacks_to_add: default_add,
                }
            }
            EffectKind::RandomMagnitude => {
                let turns = spec.turns.or(def.default_turns).unwrap_or(1).max(1);
                let lo = spec.min_stacks.or(def.default_min_stacks).unwrap_or(1);
                let hi = spec
                    .max_stacks
                    .or(def.default_max_stacks)
                    .unwrap_or(lo)
                    .max(lo);
                let stacks = next_inclusive_i64(rng, lo, hi).max(1);
                ActiveEffectState::RandomMagnitude {
                    turns_left: turns,
                    stacks,
                    applied_during_turn: target_is_turn_executing,
                }
            }
        };

        self.list_mut(target).push(ActiveEffect {
            effect_id: def.id.clone(),
            kind: spec.kind,
            is_positive: def.is_positive,
            source,
            target,
            modifiers: def.modifiers.clone(),
            state,
        });
        self.generation = self.generation.wrapping_add(1);

        ApplyEffectOutcome {
            applied_or_reapplied: true,
            stun_turns,
            interrupt_turn,
        }
    }

    /// Returns the maximum remaining stun turns on `side`, if any active `Stun` effect exists.
    pub(crate) fn active_stun_turns(&self, side: CombatSide) -> Option<i64> {
        self.list(side)
            .iter()
            .filter_map(|effect| match effect.state {
                ActiveEffectState::Stun { turns_left, .. } if turns_left > 0 => Some(turns_left),
                _ => None,
            })
            .max()
    }

    /// Number of idle ticks before any timer-driven effect emits an event.
    pub(super) fn ticks_before_proc(&self) -> u64 {
        self.player
            .iter()
            .chain(&self.enemy)
            .filter_map(|effect| match effect.state {
                ActiveEffectState::DamageOverTime {
                    ticks_left,
                    proc_count,
                    procs_done,
                    ..
                } if procs_done < proc_count => Some(ticks_left.saturating_sub(1)),
                _ => None,
            })
            .min()
            .unwrap_or(u64::MAX)
    }

    pub(super) fn skip_idle_ticks(&mut self, ticks: u64) {
        for effect in self.player.iter_mut().chain(&mut self.enemy) {
            if let ActiveEffectState::DamageOverTime {
                ticks_left,
                proc_count,
                procs_done,
                ..
            } = &mut effect.state
                && *procs_done < *proc_count
            {
                *ticks_left = ticks_left.saturating_sub(ticks);
            }
        }
    }

    /// Ticks all active timer-driven effects (DoT & Bleed) on both characters (`CombatEffects.Tick()`),
    /// immediately removing DoTs that completed their final proc.
    pub fn tick_all(&mut self) -> Vec<EffectTickEvent> {
        let events = self.tick_all_deferred();
        self.purge_expired_dots();
        events
    }

    /// Ticks all active timer-driven effects (DoT & Bleed) while keeping final-proc DoTs live
    /// until [`Self::purge_expired_dots`] runs after damage resolution, so a final proc still
    /// benefits from its own modifiers (`PercentDamageTaken`, `FlatProtectionRating`,
    /// `FlatMaxHitpoints`, `CombatEffect::PercentDamageTaken`, `EffectLifesteal`).
    pub(crate) fn tick_all_deferred(&mut self) -> Vec<EffectTickEvent> {
        let mut events = Vec::new();
        for side in [CombatSide::Player, CombatSide::Enemy] {
            let list = self.list_mut(side);
            for item in list.iter_mut() {
                let source = item.source;
                let target = item.target;
                if let ActiveEffectState::DamageOverTime {
                    proc_interval_ticks,
                    ticks_left,
                    proc_count,
                    procs_done,
                    damage_per_proc,
                    damage_type,
                    ..
                } = &mut item.state
                {
                    if *procs_done >= *proc_count {
                        continue;
                    }
                    *ticks_left = ticks_left.saturating_sub(1);
                    if *ticks_left == 0 {
                        events.push(EffectTickEvent::DealEffectDamage {
                            source,
                            target,
                            effect_id: item.effect_id.clone(),
                            raw_damage: *damage_per_proc,
                            damage_type: damage_type.clone(),
                        });
                        *procs_done += 1;
                        if *procs_done < *proc_count {
                            *ticks_left = *proc_interval_ticks;
                        }
                    }
                }
            }
        }
        events
    }

    /// Removes DoT/Bleed effects whose final proc has already been resolved and bumps `generation`.
    pub(crate) fn purge_expired_dots(&mut self) {
        let mut mutated = false;
        for side in [CombatSide::Player, CombatSide::Enemy] {
            let list = self.list_mut(side);
            let before = list.len();
            list.retain(|item| !item.is_expired_dot());
            if list.len() != before {
                mutated = true;
            }
        }
        if mutated {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Processes `Target.TurnEnded` for `side` (EndOfTurnDamage, EndOfTurnHealing, Stun,
    /// TurnCounting, RandomMagnitude).
    pub fn on_turn_ended(
        &mut self,
        side: CombatSide,
        player_roll: FormulaRollInput,
        enemy_roll: FormulaRollInput,
        rng: &mut Xoshiro256PlusPlus,
    ) -> Vec<EffectTickEvent> {
        let mut events = Vec::new();
        let mut mutated = false;
        let list = self.list_mut(side);
        let mut idx = 0;
        while idx < list.len() {
            let mut remove_now = false;
            let source = list[idx].source;
            let target = list[idx].target;
            let (src_roll, tgt_roll) = match (source, target) {
                (CombatSide::Player, CombatSide::Player) => (player_roll, player_roll),
                (CombatSide::Player, CombatSide::Enemy) => (player_roll, enemy_roll),
                (CombatSide::Enemy, CombatSide::Player) => (enemy_roll, player_roll),
                (CombatSide::Enemy, CombatSide::Enemy) => (enemy_roll, enemy_roll),
            };
            let item = &mut list[idx];

            match &mut item.state {
                ActiveEffectState::EndOfTurnDamage {
                    damage_per_turn,
                    damage_type,
                } => {
                    let raw = roll_damage_entry(damage_per_turn, src_roll, tgt_roll, rng);
                    let effect_id = item.effect_id.clone();
                    // ModifyEffectDamage applies its one-point floor after mitigation,
                    // even when the end-of-turn formula truncates to zero.
                    events.push(EffectTickEvent::DealEffectDamage {
                        source,
                        target,
                        effect_id,
                        raw_damage: raw,
                        damage_type: damage_type.clone(),
                    });
                }
                ActiveEffectState::EndOfTurnHealing { healing_per_turn } => {
                    let heal = roll_damage_entry(healing_per_turn, src_roll, tgt_roll, rng);
                    if heal > 0 {
                        events.push(EffectTickEvent::HealTarget {
                            target,
                            amount: heal,
                        });
                    }
                }
                ActiveEffectState::Stun {
                    turns_left,
                    applied_during_turn,
                    removal_effect,
                }
                | ActiveEffectState::TurnCounting {
                    turns_left,
                    applied_during_turn,
                    removal_effect,
                } => {
                    if *applied_during_turn {
                        *applied_during_turn = false;
                    } else {
                        *turns_left -= 1;
                        if *turns_left <= 0 {
                            if let Some(rem) = removal_effect.take() {
                                events.push(EffectTickEvent::ApplyChainedEffect {
                                    source: target,
                                    target,
                                    spec: rem,
                                });
                            }
                            remove_now = true;
                        }
                    }
                }
                ActiveEffectState::RandomMagnitude {
                    turns_left,
                    applied_during_turn,
                    ..
                } => {
                    if *applied_during_turn {
                        *applied_during_turn = false;
                    } else {
                        *turns_left -= 1;
                        if *turns_left <= 0 {
                            remove_now = true;
                        }
                    }
                }
                _ => {}
            }

            if remove_now {
                list.remove(idx);
                mutated = true;
            } else {
                idx += 1;
            }
        }
        if mutated {
            self.generation = self.generation.wrapping_add(1);
        }
        events
    }

    /// Processes `Target.Attacked` for `attacker` (`ActiveAttackChargingEffect`).
    pub fn on_attacked(&mut self, attacker: CombatSide, was_hit: bool) {
        let mut mutated = false;
        let list = self.list_mut(attacker);
        let mut idx = 0;
        while idx < list.len() {
            let mut remove_now = false;
            if let ActiveEffectState::AttackCharging {
                stacks,
                stacks_required,
                remove_on_miss,
                applied_while_attacking,
                ..
            } = &mut list[idx].state
            {
                if *stacks >= *stacks_required {
                    if *applied_while_attacking {
                        *applied_while_attacking = false;
                    } else {
                        remove_now = true;
                    }
                } else if *remove_on_miss && !was_hit {
                    remove_now = true;
                }
            }
            if remove_now {
                list.remove(idx);
                mutated = true;
            } else {
                idx += 1;
            }
        }
        if mutated {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Processes `Target.Defended` for `defender` (`ActiveAttackCountingEffect`).
    pub fn on_defended(&mut self, defender: CombatSide) {
        let mut mutated = false;
        let list = self.list_mut(defender);
        let mut idx = 0;
        while idx < list.len() {
            let mut remove_now = false;
            if let ActiveEffectState::AttackCounting {
                attacks_left,
                applied_during_attack,
            } = &mut list[idx].state
            {
                if *applied_during_attack {
                    *applied_during_attack = false;
                } else {
                    *attacks_left -= 1;
                    if *attacks_left <= 0 {
                        remove_now = true;
                    }
                }
            }
            if remove_now {
                list.remove(idx);
                mutated = true;
            } else {
                idx += 1;
            }
        }
        if mutated {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Removes all fight-scoped effects when a fight ends (`Target.FightEnded`).
    /// Per DLL, Stun, EndOfTurnDamage, EndOfTurnHealing, TurnCounting, AttackCharging,
    /// AttackCounting, Stacking, and RandomMagnitude all remove on `FightEnded`;
    /// timer-driven `DamageOverTime` / `Bleed` survive on the Player until expiry/death
    /// (and are cleared on Enemy via `Enemy.Clear()` -> `CombatEffects.ClearEffects(Enemy)`).
    pub fn on_fight_ended(&mut self, side: CombatSide) {
        let prev_len = self.list(side).len();
        self.list_mut(side)
            .retain(|e| matches!(e.state, ActiveEffectState::DamageOverTime { .. }));
        if self.list(side).len() != prev_len {
            self.generation = self.generation.wrapping_add(1);
        }
    }
}

// ==================== Dynamic Effect Modifier Delta Aggregation ====================

/// Dynamic deltas summed from all currently active `CombatEffect`s on a character.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DynamicCharMods {
    pub flat_max_hit: f64,
    pub percent_max_hit: f64,
    pub flat_min_hit: f64,
    pub min_hit_based_on_max_hit: f64,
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
    pub percent_damage_taken_from: f64,
    pub percent_damage_taken_from_attacks: f64,
    pub immunity_from: f64,
    pub flat_combat_stats: BTreeMap<String, f64>,
    pub percent_combat_stats: BTreeMap<String, f64>,
    pub flat_combat_levels: BTreeMap<String, f64>,
}

impl DynamicCharMods {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.flat_max_hit == 0.0
            && self.percent_max_hit == 0.0
            && self.flat_min_hit == 0.0
            && self.min_hit_based_on_max_hit == 0.0
            && self.percent_accuracy_rating == 0.0
            && self.flat_evasion_rating == 0.0
            && self.percent_evasion_rating == 0.0
            && self.flat_attack_interval == 0.0
            && self.percent_attack_interval == 0.0
            && self.flat_max_hitpoints == 0.0
            && self.percent_max_hitpoints == 0.0
            && self.disable_lifesteal == 0.0
            && self.percent_damage_taken == 0.0
            && self.percent_damage_dealt == 0.0
            && self.attack_damage_negation_chance == 0.0
            && self.double_ward_damage_chance == 0.0
            && self.flat_crit_chance == 0.0
            && self.flat_crit_multiplier == 0.0
            && self.percent_attack_reflect == 0.0
            && self.flat_hit_chance == 0.0
            && self.percent_damage_taken_from == 0.0
            && self.percent_damage_taken_from_attacks == 0.0
            && self.immunity_from == 0.0
            && self.flat_power_ratings.is_empty()
            && self.percent_power_ratings.is_empty()
            && self.flat_protection_ratings.is_empty()
            && self.percent_protection_ratings.is_empty()
            && self.flat_resistances.is_empty()
            && self.percent_resistances.is_empty()
            && self.flat_combat_stats.is_empty()
            && self.percent_combat_stats.is_empty()
            && self.flat_combat_levels.is_empty()
    }
}

/// Evaluates all dynamic modifiers contributed by active effects on `side` given both
/// self context `(self_style, self_stance, self_element)` across all relevant `damage_types`
/// and incoming attacker context `(opp_style, opp_stance, opp_element)` for Evasion &
/// `MelvorBase:Target` defending stats.
#[allow(clippy::too_many_arguments)]
pub fn compute_dynamic_char_mods(
    store: &CombatEffectsStore,
    side: CombatSide,
    self_style: &str,
    self_stance: &str,
    self_element: &str,
    damage_types: &[String],
    opp_style: &str,
    opp_stance: &str,
    opp_element: &str,
) -> DynamicCharMods {
    let mut out = DynamicCharMods::default();
    for active in store.list(side) {
        let mult = active.modifier_multiplier();
        if mult == 0.0 {
            continue;
        }
        for m in active.modifiers.iter() {
            let val = m.value * mult;
            match m.stat.stats_type.as_str() {
                "MelvorBase:Character" => match m.stat.name.as_str() {
                    "FlatEvasionRating" => {
                        if matches_char_context(m, opp_style, opp_stance, self_element, None) {
                            out.flat_evasion_rating += val;
                        }
                    }
                    "PercentEvasionRating" => {
                        if matches_char_context(m, opp_style, opp_stance, self_element, None) {
                            out.percent_evasion_rating += val;
                        }
                    }
                    "FlatPowerRating" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                *out.flat_power_ratings.entry(dt.clone()).or_insert(0.0) += val;
                            }
                        }
                    }
                    "PercentPowerRating" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                *out.percent_power_ratings.entry(dt.clone()).or_insert(0.0) += val;
                            }
                        }
                    }
                    "FlatProtectionRating" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                *out.flat_protection_ratings.entry(dt.clone()).or_insert(0.0) +=
                                    val;
                            }
                        }
                    }
                    "PercentProtectionRating" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                *out.percent_protection_ratings
                                    .entry(dt.clone())
                                    .or_insert(0.0) += val;
                            }
                        }
                    }
                    other => {
                        if !matches_char_context(m, self_style, self_stance, self_element, None) {
                            continue;
                        }
                        match other {
                            "FlatMaxHit" => out.flat_max_hit += val,
                            "PercentMaxHit" => out.percent_max_hit += val,
                            "FlatMinHit" => out.flat_min_hit += val,
                            "MinHitBasedOnMaxHit" => out.min_hit_based_on_max_hit += val,
                            "PercentAccuracyRating" => out.percent_accuracy_rating += val,
                            "FlatAttackInterval" => out.flat_attack_interval += val,
                            "PercentAttackInterval" => out.percent_attack_interval += val,
                            "FlatMaxHitpoints" => out.flat_max_hitpoints += val,
                            "PercentMaxHitpoints" => out.percent_max_hitpoints += val,
                            "DisableLifesteal" => out.disable_lifesteal += val,
                            "PercentDamageTaken" => out.percent_damage_taken += val,
                            "PercentDamageDealt" => out.percent_damage_dealt += val,
                            "AttackDamageNegationChance" => {
                                out.attack_damage_negation_chance += val
                            }
                            "DoubleWardDamageChance" => out.double_ward_damage_chance += val,
                            "FlatCriticalHitChance" => out.flat_crit_chance += val,
                            "FlatCriticalHitMultiplier" => out.flat_crit_multiplier += val,
                            "PercentAttackReflect" => out.percent_attack_reflect += val,
                            "FlatCombatStatValue" => {
                                if let Some(stat_id) = local_ctx_str(m, "CombatStat") {
                                    *out.flat_combat_stats
                                        .entry(stat_id.to_string())
                                        .or_insert(0.0) += val;
                                }
                            }
                            "PercentCombatStatValue" => {
                                if let Some(stat_id) = local_ctx_str(m, "CombatStat") {
                                    *out.percent_combat_stats
                                        .entry(stat_id.to_string())
                                        .or_insert(0.0) += val;
                                }
                            }
                            "FlatCombatLevel" => {
                                if let Some(lvl_id) = local_ctx_str(m, "CombatLevel") {
                                    *out.flat_combat_levels
                                        .entry(lvl_id.to_string())
                                        .or_insert(0.0) += val;
                                }
                            }
                            _ => {}
                        }
                    }
                },
                "MelvorBase:Target" => match m.stat.name.as_str() {
                    "FlatHitChance" => {
                        if matches_char_context(m, self_style, self_stance, self_element, None) {
                            out.flat_hit_chance += val;
                        }
                    }
                    "FlatResistance" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                *out.flat_resistances.entry(dt.clone()).or_insert(0.0) += val;
                            }
                        }
                    }
                    "PercentResistance" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                *out.percent_resistances.entry(dt.clone()).or_insert(0.0) += val;
                            }
                        }
                    }
                    "PercentDamageTakenFrom" => {
                        if matches_char_context(m, opp_style, opp_stance, opp_element, None) {
                            out.percent_damage_taken_from += val;
                        }
                    }
                    "PercentDamageTakenFromAttacks" => {
                        if matches_char_context(m, opp_style, opp_stance, opp_element, None) {
                            out.percent_damage_taken_from_attacks += val;
                        }
                    }
                    "ImmunityFrom"
                        if matches_char_context(m, opp_style, opp_stance, opp_element, None) =>
                    {
                        out.immunity_from += val;
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    out
}

pub(crate) fn local_ctx_str<'a>(m: &'a ComponentModifier, key: &str) -> Option<&'a str> {
    m.local_context.as_ref()?.as_object()?.get(key)?.as_str()
}

/// Zero-dependency inline-backed sorted float map (0 heap allocations for <= 4 distinct keys).
#[derive(Debug, Clone, Default)]
pub(crate) enum FastFloatMap<'a> {
    #[default]
    Empty,
    Inline {
        len: usize,
        entries: [(&'a str, f64); 4],
    },
    Heap(Vec<(&'a str, f64)>),
}

impl<'a> FastFloatMap<'a> {
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    pub(crate) fn add(&mut self, key: &'a str, val: f64) {
        match self {
            Self::Empty => {
                *self = Self::Inline {
                    len: 1,
                    entries: [(key, val), ("", 0.0), ("", 0.0), ("", 0.0)],
                };
            }
            Self::Inline { len, entries } => {
                for (k, v) in entries.iter_mut().take(*len) {
                    if *k == key {
                        *v += val;
                        return;
                    }
                }
                if *len < 4 {
                    let mut pos = *len;
                    while pos > 0 && entries[pos - 1].0 > key {
                        entries[pos] = entries[pos - 1];
                        pos -= 1;
                    }
                    entries[pos] = (key, val);
                    *len += 1;
                } else {
                    let mut vec = Vec::with_capacity(8);
                    vec.extend_from_slice(&entries[..*len]);
                    let idx = vec
                        .binary_search_by(|(k, _)| (*k).cmp(key))
                        .unwrap_or_else(|p| p);
                    vec.insert(idx, (key, val));
                    *self = Self::Heap(vec);
                }
            }
            Self::Heap(vec) => match vec.binary_search_by(|(k, _)| (*k).cmp(key)) {
                Ok(idx) => vec[idx].1 += val,
                Err(idx) => vec.insert(idx, (key, val)),
            },
        }
    }

    #[inline]
    pub(crate) fn as_slice(&self) -> &[(&'a str, f64)] {
        match self {
            Self::Empty => &[],
            Self::Inline { len, entries } => &entries[..*len],
            Self::Heap(vec) => vec.as_slice(),
        }
    }

    #[inline]
    pub(crate) fn matches(&self, owned: &[(String, f64)]) -> bool {
        let s = self.as_slice();
        if s.len() != owned.len() {
            return false;
        }
        s.iter()
            .zip(owned.iter())
            .all(|((k1, v1), (k2, v2))| *k1 == k2.as_str() && *v1 == *v2)
    }

    pub(crate) fn to_owned_vec(&self) -> Vec<(String, f64)> {
        self.as_slice()
            .iter()
            .map(|(k, v)| ((*k).to_owned(), *v))
            .collect()
    }

    pub(crate) fn to_btree(&self) -> BTreeMap<String, f64> {
        self.as_slice()
            .iter()
            .map(|(k, v)| ((*k).to_owned(), *v))
            .collect()
    }
}

/// Zero-allocation stack representation of `DynamicCharMods` for `LiveStatsCache` hit checks.
#[derive(Debug, Clone, Default)]
pub(crate) struct FastDynamicCharModsRef<'a> {
    pub flat_max_hit: f64,
    pub percent_max_hit: f64,
    pub flat_min_hit: f64,
    pub min_hit_based_on_max_hit: f64,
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
    pub flat_power_ratings: FastFloatMap<'a>,
    pub percent_power_ratings: FastFloatMap<'a>,
    pub flat_protection_ratings: FastFloatMap<'a>,
    pub percent_protection_ratings: FastFloatMap<'a>,
    pub flat_hit_chance: f64,
    pub flat_resistances: FastFloatMap<'a>,
    pub percent_resistances: FastFloatMap<'a>,
    pub percent_damage_taken_from: f64,
    pub percent_damage_taken_from_attacks: f64,
    pub immunity_from: f64,
    pub flat_combat_stats: FastFloatMap<'a>,
    pub percent_combat_stats: FastFloatMap<'a>,
    pub flat_combat_levels: FastFloatMap<'a>,
}

/// Owned cache key stored inside `LiveStatsCache` (only allocated on cache miss).
#[derive(Debug, Clone, Default)]
pub(crate) struct CachedDynamicCharMods {
    pub flat_max_hit: f64,
    pub percent_max_hit: f64,
    pub flat_min_hit: f64,
    pub min_hit_based_on_max_hit: f64,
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
    pub flat_power_ratings: Vec<(String, f64)>,
    pub percent_power_ratings: Vec<(String, f64)>,
    pub flat_protection_ratings: Vec<(String, f64)>,
    pub percent_protection_ratings: Vec<(String, f64)>,
    pub flat_hit_chance: f64,
    pub flat_resistances: Vec<(String, f64)>,
    pub percent_resistances: Vec<(String, f64)>,
    pub percent_damage_taken_from: f64,
    pub percent_damage_taken_from_attacks: f64,
    pub immunity_from: f64,
    pub flat_combat_stats: Vec<(String, f64)>,
    pub percent_combat_stats: Vec<(String, f64)>,
    pub flat_combat_levels: Vec<(String, f64)>,
}

impl FastDynamicCharModsRef<'_> {
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.flat_max_hit == 0.0
            && self.percent_max_hit == 0.0
            && self.flat_min_hit == 0.0
            && self.min_hit_based_on_max_hit == 0.0
            && self.percent_accuracy_rating == 0.0
            && self.flat_evasion_rating == 0.0
            && self.percent_evasion_rating == 0.0
            && self.flat_attack_interval == 0.0
            && self.percent_attack_interval == 0.0
            && self.flat_max_hitpoints == 0.0
            && self.percent_max_hitpoints == 0.0
            && self.disable_lifesteal == 0.0
            && self.percent_damage_taken == 0.0
            && self.percent_damage_dealt == 0.0
            && self.attack_damage_negation_chance == 0.0
            && self.double_ward_damage_chance == 0.0
            && self.flat_crit_chance == 0.0
            && self.flat_crit_multiplier == 0.0
            && self.percent_attack_reflect == 0.0
            && self.flat_hit_chance == 0.0
            && self.percent_damage_taken_from == 0.0
            && self.percent_damage_taken_from_attacks == 0.0
            && self.immunity_from == 0.0
            && self.flat_power_ratings.is_empty()
            && self.percent_power_ratings.is_empty()
            && self.flat_protection_ratings.is_empty()
            && self.percent_protection_ratings.is_empty()
            && self.flat_resistances.is_empty()
            && self.percent_resistances.is_empty()
            && self.flat_combat_stats.is_empty()
            && self.percent_combat_stats.is_empty()
            && self.flat_combat_levels.is_empty()
    }

    #[inline]
    pub(crate) fn matches(&self, other: &CachedDynamicCharMods) -> bool {
        self.flat_max_hit == other.flat_max_hit
            && self.percent_max_hit == other.percent_max_hit
            && self.flat_min_hit == other.flat_min_hit
            && self.min_hit_based_on_max_hit == other.min_hit_based_on_max_hit
            && self.percent_accuracy_rating == other.percent_accuracy_rating
            && self.flat_evasion_rating == other.flat_evasion_rating
            && self.percent_evasion_rating == other.percent_evasion_rating
            && self.flat_attack_interval == other.flat_attack_interval
            && self.percent_attack_interval == other.percent_attack_interval
            && self.flat_max_hitpoints == other.flat_max_hitpoints
            && self.percent_max_hitpoints == other.percent_max_hitpoints
            && self.disable_lifesteal == other.disable_lifesteal
            && self.percent_damage_taken == other.percent_damage_taken
            && self.percent_damage_dealt == other.percent_damage_dealt
            && self.attack_damage_negation_chance == other.attack_damage_negation_chance
            && self.double_ward_damage_chance == other.double_ward_damage_chance
            && self.flat_crit_chance == other.flat_crit_chance
            && self.flat_crit_multiplier == other.flat_crit_multiplier
            && self.percent_attack_reflect == other.percent_attack_reflect
            && self.flat_hit_chance == other.flat_hit_chance
            && self.percent_damage_taken_from == other.percent_damage_taken_from
            && self.percent_damage_taken_from_attacks == other.percent_damage_taken_from_attacks
            && self.immunity_from == other.immunity_from
            && self.flat_power_ratings.matches(&other.flat_power_ratings)
            && self
                .percent_power_ratings
                .matches(&other.percent_power_ratings)
            && self
                .flat_protection_ratings
                .matches(&other.flat_protection_ratings)
            && self
                .percent_protection_ratings
                .matches(&other.percent_protection_ratings)
            && self.flat_resistances.matches(&other.flat_resistances)
            && self.percent_resistances.matches(&other.percent_resistances)
            && self.flat_combat_stats.matches(&other.flat_combat_stats)
            && self
                .percent_combat_stats
                .matches(&other.percent_combat_stats)
            && self.flat_combat_levels.matches(&other.flat_combat_levels)
    }

    pub(crate) fn to_owned_cached(&self) -> CachedDynamicCharMods {
        CachedDynamicCharMods {
            flat_max_hit: self.flat_max_hit,
            percent_max_hit: self.percent_max_hit,
            flat_min_hit: self.flat_min_hit,
            min_hit_based_on_max_hit: self.min_hit_based_on_max_hit,
            percent_accuracy_rating: self.percent_accuracy_rating,
            flat_evasion_rating: self.flat_evasion_rating,
            percent_evasion_rating: self.percent_evasion_rating,
            flat_attack_interval: self.flat_attack_interval,
            percent_attack_interval: self.percent_attack_interval,
            flat_max_hitpoints: self.flat_max_hitpoints,
            percent_max_hitpoints: self.percent_max_hitpoints,
            disable_lifesteal: self.disable_lifesteal,
            percent_damage_taken: self.percent_damage_taken,
            percent_damage_dealt: self.percent_damage_dealt,
            attack_damage_negation_chance: self.attack_damage_negation_chance,
            double_ward_damage_chance: self.double_ward_damage_chance,
            flat_crit_chance: self.flat_crit_chance,
            flat_crit_multiplier: self.flat_crit_multiplier,
            percent_attack_reflect: self.percent_attack_reflect,
            flat_power_ratings: self.flat_power_ratings.to_owned_vec(),
            percent_power_ratings: self.percent_power_ratings.to_owned_vec(),
            flat_protection_ratings: self.flat_protection_ratings.to_owned_vec(),
            percent_protection_ratings: self.percent_protection_ratings.to_owned_vec(),
            flat_hit_chance: self.flat_hit_chance,
            flat_resistances: self.flat_resistances.to_owned_vec(),
            percent_resistances: self.percent_resistances.to_owned_vec(),
            percent_damage_taken_from: self.percent_damage_taken_from,
            percent_damage_taken_from_attacks: self.percent_damage_taken_from_attacks,
            immunity_from: self.immunity_from,
            flat_combat_stats: self.flat_combat_stats.to_owned_vec(),
            percent_combat_stats: self.percent_combat_stats.to_owned_vec(),
            flat_combat_levels: self.flat_combat_levels.to_owned_vec(),
        }
    }

    pub(crate) fn to_dynamic_char_mods(&self) -> DynamicCharMods {
        DynamicCharMods {
            flat_max_hit: self.flat_max_hit,
            percent_max_hit: self.percent_max_hit,
            flat_min_hit: self.flat_min_hit,
            min_hit_based_on_max_hit: self.min_hit_based_on_max_hit,
            percent_accuracy_rating: self.percent_accuracy_rating,
            flat_evasion_rating: self.flat_evasion_rating,
            percent_evasion_rating: self.percent_evasion_rating,
            flat_attack_interval: self.flat_attack_interval,
            percent_attack_interval: self.percent_attack_interval,
            flat_max_hitpoints: self.flat_max_hitpoints,
            percent_max_hitpoints: self.percent_max_hitpoints,
            disable_lifesteal: self.disable_lifesteal,
            percent_damage_taken: self.percent_damage_taken,
            percent_damage_dealt: self.percent_damage_dealt,
            attack_damage_negation_chance: self.attack_damage_negation_chance,
            double_ward_damage_chance: self.double_ward_damage_chance,
            flat_crit_chance: self.flat_crit_chance,
            flat_crit_multiplier: self.flat_crit_multiplier,
            percent_attack_reflect: self.percent_attack_reflect,
            flat_power_ratings: self.flat_power_ratings.to_btree(),
            percent_power_ratings: self.percent_power_ratings.to_btree(),
            flat_protection_ratings: self.flat_protection_ratings.to_btree(),
            percent_protection_ratings: self.percent_protection_ratings.to_btree(),
            flat_hit_chance: self.flat_hit_chance,
            flat_resistances: self.flat_resistances.to_btree(),
            percent_resistances: self.percent_resistances.to_btree(),
            percent_damage_taken_from: self.percent_damage_taken_from,
            percent_damage_taken_from_attacks: self.percent_damage_taken_from_attacks,
            immunity_from: self.immunity_from,
            flat_combat_stats: self.flat_combat_stats.to_btree(),
            percent_combat_stats: self.percent_combat_stats.to_btree(),
            flat_combat_levels: self.flat_combat_levels.to_btree(),
        }
    }
}

/// Zero-allocation variant of `compute_dynamic_char_mods` borrowing string keys from `store` & `damage_types`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_dynamic_char_mods_fast<'a>(
    store: &'a CombatEffectsStore,
    side: CombatSide,
    self_style: &str,
    self_stance: &str,
    self_element: &str,
    damage_types: &'a [String],
    opp_style: &str,
    opp_stance: &str,
    opp_element: &str,
) -> FastDynamicCharModsRef<'a> {
    let mut out = FastDynamicCharModsRef::default();
    for active in store.list(side) {
        let mult = active.modifier_multiplier();
        if mult == 0.0 {
            continue;
        }
        for m in active.modifiers.iter() {
            let val = m.value * mult;
            match m.stat.stats_type.as_str() {
                "MelvorBase:Character" => match m.stat.name.as_str() {
                    "FlatEvasionRating" => {
                        if matches_char_context(m, opp_style, opp_stance, self_element, None) {
                            out.flat_evasion_rating += val;
                        }
                    }
                    "PercentEvasionRating" => {
                        if matches_char_context(m, opp_style, opp_stance, self_element, None) {
                            out.percent_evasion_rating += val;
                        }
                    }
                    "FlatPowerRating" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                out.flat_power_ratings.add(dt.as_str(), val);
                            }
                        }
                    }
                    "PercentPowerRating" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                out.percent_power_ratings.add(dt.as_str(), val);
                            }
                        }
                    }
                    "FlatProtectionRating" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                out.flat_protection_ratings.add(dt.as_str(), val);
                            }
                        }
                    }
                    "PercentProtectionRating" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                out.percent_protection_ratings.add(dt.as_str(), val);
                            }
                        }
                    }
                    other => {
                        if !matches_char_context(m, self_style, self_stance, self_element, None) {
                            continue;
                        }
                        match other {
                            "FlatMaxHit" => out.flat_max_hit += val,
                            "PercentMaxHit" => out.percent_max_hit += val,
                            "FlatMinHit" => out.flat_min_hit += val,
                            "MinHitBasedOnMaxHit" => out.min_hit_based_on_max_hit += val,
                            "PercentAccuracyRating" => out.percent_accuracy_rating += val,
                            "FlatAttackInterval" => out.flat_attack_interval += val,
                            "PercentAttackInterval" => out.percent_attack_interval += val,
                            "FlatMaxHitpoints" => out.flat_max_hitpoints += val,
                            "PercentMaxHitpoints" => out.percent_max_hitpoints += val,
                            "DisableLifesteal" => out.disable_lifesteal += val,
                            "PercentDamageTaken" => out.percent_damage_taken += val,
                            "PercentDamageDealt" => out.percent_damage_dealt += val,
                            "AttackDamageNegationChance" => {
                                out.attack_damage_negation_chance += val
                            }
                            "DoubleWardDamageChance" => out.double_ward_damage_chance += val,
                            "FlatCriticalHitChance" => out.flat_crit_chance += val,
                            "FlatCriticalHitMultiplier" => out.flat_crit_multiplier += val,
                            "PercentAttackReflect" => out.percent_attack_reflect += val,
                            "FlatCombatStatValue" => {
                                if let Some(stat_id) = local_ctx_str(m, "CombatStat") {
                                    out.flat_combat_stats.add(stat_id, val);
                                }
                            }
                            "PercentCombatStatValue" => {
                                if let Some(stat_id) = local_ctx_str(m, "CombatStat") {
                                    out.percent_combat_stats.add(stat_id, val);
                                }
                            }
                            "FlatCombatLevel" => {
                                if let Some(lvl_id) = local_ctx_str(m, "CombatLevel") {
                                    out.flat_combat_levels.add(lvl_id, val);
                                }
                            }
                            _ => {}
                        }
                    }
                },
                "MelvorBase:Target" => match m.stat.name.as_str() {
                    "FlatHitChance" => {
                        if matches_char_context(m, self_style, self_stance, self_element, None) {
                            out.flat_hit_chance += val;
                        }
                    }
                    "FlatResistance" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                out.flat_resistances.add(dt.as_str(), val);
                            }
                        }
                    }
                    "PercentResistance" => {
                        for dt in damage_types {
                            if matches_char_context(
                                m,
                                self_style,
                                self_stance,
                                self_element,
                                Some(dt),
                            ) {
                                out.percent_resistances.add(dt.as_str(), val);
                            }
                        }
                    }
                    "PercentDamageTakenFrom" => {
                        if matches_char_context(m, opp_style, opp_stance, opp_element, None) {
                            out.percent_damage_taken_from += val;
                        }
                    }
                    "PercentDamageTakenFromAttacks" => {
                        if matches_char_context(m, opp_style, opp_stance, opp_element, None) {
                            out.percent_damage_taken_from_attacks += val;
                        }
                    }
                    "ImmunityFrom"
                        if matches_char_context(m, opp_style, opp_stance, opp_element, None) =>
                    {
                        out.immunity_from += val;
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    out
}

fn matches_effect_filter(m: &ComponentModifier, effect_id: &str) -> bool {
    match local_ctx_str(m, "Effect") {
        None => true,
        Some(target) => target == effect_id,
    }
}

pub(crate) fn matches_char_context(
    m: &ComponentModifier,
    style: &str,
    stance: &str,
    element: &str,
    damage_type: Option<&str>,
) -> bool {
    if local_ctx_str(m, "Effect").is_some() {
        return false;
    }
    if let Some(req_style) = local_ctx_str(m, "CombatStyle")
        && req_style != style
    {
        return false;
    }
    if let Some(req_stance) = local_ctx_str(m, "AttackStance")
        && req_stance != stance
    {
        return false;
    }
    if let Some(req_el) = local_ctx_str(m, "Element")
        && req_el != element
    {
        return false;
    }
    if let Some(req_dt) = local_ctx_str(m, "DamageType")
        && damage_type != Some(req_dt)
    {
        return false;
    }
    true
}

/// Checks if an `OnAttackSubTrigger` matches the current attack hit event.
pub fn matches_on_attack_trigger(
    sub: OnAttackSubTrigger,
    total_attack_count: u32,
    total_hit_count: u32,
    total_miss_count: u32,
    was_hit: bool,
) -> bool {
    match sub {
        OnAttackSubTrigger::OnAttack => true,
        OnAttackSubTrigger::OnFirstAttack => total_attack_count == 1,
        OnAttackSubTrigger::OnHit => was_hit,
        OnAttackSubTrigger::OnFirstHit => was_hit && total_hit_count == 1,
        OnAttackSubTrigger::OnMiss => !was_hit,
        OnAttackSubTrigger::OnFirstMiss => !was_hit && total_miss_count == 1,
        OnAttackSubTrigger::OnFirstAttackHit => total_attack_count == 1 && was_hit,
        OnAttackSubTrigger::OnFirstAttackMiss => total_attack_count == 1 && !was_hit,
    }
}

/// Checks if a `WhenAttackedSubTrigger` matches the current incoming attack hit event.
pub fn matches_when_attacked_trigger(
    sub: WhenAttackedSubTrigger,
    total_hit_count: u32,
    was_hit: bool,
) -> bool {
    match sub {
        WhenAttackedSubTrigger::WhenAttacked => true,
        WhenAttackedSubTrigger::WhenHit => was_hit,
        WhenAttackedSubTrigger::WhenFirstHit => was_hit && total_hit_count == 1,
        WhenAttackedSubTrigger::WhenAttackEvaded => !was_hit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn condition_context_evaluates_all_live_branches_and_scaling() {
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Strength", 42);
        let slots = vec![
            "MelvorBase:Weapon".to_string(),
            "MelvorBase:Cape".to_string(),
        ];
        let prayers = vec!["MelvorBase:BurstOfStrength".to_string()];
        let ctx = CombatEffectConditionContext {
            profile: Some(&profile),
            player_style: "MelvorBase:Melee",
            player_stance: "MelvorBase:Crush",
            enemy_style: "MelvorBase:Magic",
            enemy_stance: "MelvorBase:Offensive",
            player_spell_id: Some("MelvorBase:FireBolt"),
            combat_area_id: Some("MelvorBase:Forest"),
            combat_area_category_id: Some("MelvorBase:Standard"),
            fighting_slayer_task: true,
            active_equipment_slots: &slots,
            active_prayers: &prayers,
            area_effect_magnitude: 1,
        };

        assert!(ctx.evaluate_condition(None));
        assert!(ctx.evaluate_condition(Some(&json!({}))));
        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:CharacterUsingCombatStyle",
            "Data": { "Component": { "Component": "Player" }, "Style": "MelvorBase:Melee" }
        }))));
        assert!(!ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:CharacterUsingCombatStyle",
            "Data": { "Component": { "Component": "Player" }, "Style": "MelvorBase:Ranged" }
        }))));
        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:CharacterUsingCombatStyle",
            "Data": { "Component": { "Component": "Enemy" }, "Style": "MelvorBase:Magic" }
        }))));

        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:CharacterUsingStance",
            "Data": { "Component": { "Component": "Player" }, "Stance": "MelvorBase:Crush" }
        }))));
        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:CharacterUsingStance",
            "Data": { "Component": { "Component": "Enemy" }, "Stance": "MelvorBase:Offensive" }
        }))));
        assert!(!ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:CharacterUsingStance",
            "Data": { "Component": { "Component": "Enemy" }, "Stance": "MelvorBase:Block" }
        }))));

        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:CombatInArea",
            "Data": { "Area": "MelvorBase:Forest" }
        }))));
        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:CombatInArea",
            "Data": { "Category": "MelvorBase:Standard" }
        }))));
        assert!(!ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:CombatInArea",
            "Data": { "Area": "MelvorBase:Desert" }
        }))));

        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:EquipmentSlotEquipped",
            "Data": { "Slot": "MelvorBase:Cape" }
        }))));
        assert!(!ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:EquipmentSlotEquipped",
            "Data": { "Slot": "MelvorBase:Ring" }
        }))));
        assert!(!ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:EquipmentSlotEquipped",
            "Data": {}
        }))));

        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:FightingSlayerTask",
            "Data": {}
        }))));
        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:FightingSlayerTask",
            "Data": { "PlayerStyle": "MelvorBase:Melee" }
        }))));
        assert!(!ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:FightingSlayerTask",
            "Data": { "PlayerStyle": "MelvorBase:Magic" }
        }))));

        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:PrayerActive",
            "Data": {}
        }))));
        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:PrayerActive",
            "Data": { "Prayer": "MelvorBase:BurstOfStrength" }
        }))));
        assert!(!ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:PrayerActive",
            "Data": { "Prayer": "MelvorBase:ClarityOfThought" }
        }))));

        assert!(ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:UsingSpell",
            "Data": { "Spell": "MelvorBase:FireBolt" }
        }))));
        assert!(!ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:UsingSpell",
            "Data": { "Spell": "MelvorBase:WaterBolt" }
        }))));
        assert!(!ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:UnknownCond",
            "Data": {}
        }))));

        assert_eq!(ctx.evaluate_scaling(None), 1.0);
        assert_eq!(ctx.evaluate_scaling(Some(&json!({}))), 1.0);
        assert_eq!(
            ctx.evaluate_scaling(Some(&json!({ "Type": "MelvorBase:Other" }))),
            1.0
        );
        assert_eq!(
            ctx.evaluate_scaling(Some(&json!({
                "Type": "MelvorBase:Level",
                "Data": { "Experience": { "Entity": "MelvorBase:Strength" } }
            }))),
            42.0
        );

        let no_ctx = CombatEffectConditionContext {
            profile: None,
            combat_area_id: None,
            combat_area_category_id: None,
            fighting_slayer_task: false,
            active_prayers: &[],
            ..ctx
        };
        assert!(!no_ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:CombatInArea",
            "Data": { "Area": "MelvorBase:Forest" }
        }))));
        assert!(!no_ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:FightingSlayerTask",
            "Data": {}
        }))));
        assert!(!no_ctx.evaluate_condition(Some(&json!({
            "Type": "MelvorBase:PrayerActive",
            "Data": {}
        }))));
        assert_eq!(
            no_ctx.evaluate_scaling(Some(&json!({
                "Type": "MelvorBase:Level",
                "Data": { "Experience": { "Entity": "MelvorBase:Strength" } }
            }))),
            0.0
        );
    }

    #[test]
    fn fast_dynamic_char_mods_matches_btree_variant_across_inline_and_heap() {
        let mut store = CombatEffectsStore::default();
        let dts: Vec<String> = (0..6).map(|i| format!("test:DT{i}")).collect();
        let mut mods = vec![ComponentModifier {
            stat: mi2_data::StatKey {
                stats_type: "MelvorBase:Character".into(),
                name: "FlatMaxHit".into(),
            },
            value: 7.5,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }];
        mods.push(ComponentModifier {
            stat: mi2_data::StatKey {
                stats_type: "MelvorBase:Character".into(),
                name: "FlatPowerRating".into(),
            },
            value: 3.25,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        });
        mods.push(ComponentModifier {
            stat: mi2_data::StatKey {
                stats_type: "MelvorBase:Target".into(),
                name: "FlatResistance".into(),
            },
            value: 0.05,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        });
        store.player.push(ActiveEffect {
            effect_id: "test:Eff".into(),
            kind: EffectKind::EndOfTurnDamage,
            is_positive: true,
            source: CombatSide::Player,
            target: CombatSide::Player,
            modifiers: mi2_data::Shared::new(mods),
            state: ActiveEffectState::Stacking {
                stacks: 2,
                max_stacks: 3,
                default_stacks_to_add: 1,
            },
        });
        let slow = compute_dynamic_char_mods(
            &store,
            CombatSide::Player,
            "MelvorBase:Melee",
            "MelvorBase:Stab",
            "MelvorBase:Normal",
            &dts,
            "MelvorBase:Melee",
            "MelvorBase:Stab",
            "MelvorBase:Normal",
        );
        let fast = compute_dynamic_char_mods_fast(
            &store,
            CombatSide::Player,
            "MelvorBase:Melee",
            "MelvorBase:Stab",
            "MelvorBase:Normal",
            &dts,
            "MelvorBase:Melee",
            "MelvorBase:Stab",
            "MelvorBase:Normal",
        );
        assert_eq!(fast.to_dynamic_char_mods(), slow);
        assert!(fast.matches(&fast.to_owned_cached()));
    }
}
