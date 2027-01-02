//! A small skill-specific search shared by every fight in a Rush scan.
use crate::{
    optimizer::{combat_presets, has_refill},
    stats::prayer_is_eligible,
};
use mi2_data::{
    AttackStance, GameCatalog,
    profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout},
    requirements::evaluate_requirements,
};

mod effects;

const COMBAT: &str = "MelvorBase:Combat";
const WEAPON: &str = "MelvorBase:Weapon";
const AMMO: &str = "MelvorBase:Ammo";
const LIMIT: usize = 6;

type Prayers = std::collections::BTreeMap<String, String>;

// Prayer tasks check the sum of *base* costs, including both unlocked
// combat slots. Preserve the cheapest setup at each distinct threshold
// and the highest spend for XP. Only a funded trial can choose a winner.
pub(super) fn prayer_sets(c: &GameCatalog, profile: &PlayerProfile) -> Vec<Prayers> {
    let choices: Vec<_> = c
        .prayer_slots
        .values()
        .flat_map(|slot| c.prayers.values().map(move |p| (slot, p)))
        .filter(|(slot, p)| {
            p.cost.quantity > 0
                && p.cost.currency_id == "MelvorBase:PrayerPoints"
                && p.consumes_on.is_some()
                && prayer_is_eligible(c, profile, &slot.id, &p.id, false)
        })
        .collect();
    let mut by_cost = std::collections::BTreeMap::new();
    for &(slot, prayer) in &choices {
        by_cost
            .entry(prayer.cost.quantity)
            .or_insert_with(|| Prayers::from([(slot.id.clone(), prayer.id.clone())]));
    }
    for &(slot, prayer) in &choices {
        for &(other, second) in &choices {
            if slot.id >= other.id || prayer.id == second.id {
                continue;
            }
            by_cost
                .entry(prayer.cost.quantity.saturating_add(second.cost.quantity))
                .or_insert_with(|| {
                    Prayers::from([
                        (slot.id.clone(), prayer.id.clone()),
                        (other.id.clone(), second.id.clone()),
                    ])
                });
        }
    }
    let Some((&largest, _)) = by_cost.last_key_value() else {
        return vec![];
    };
    let mut costs = std::collections::BTreeSet::from([*by_cost.keys().next().unwrap(), largest]);
    for condition in c
        .mastery_guild_tasks
        .values()
        .filter(|t| t.skill_id.as_deref() == Some("MelvorBase:Prayer"))
        .filter_map(|t| t.goal.as_ref())
        .flat_map(|g| g["Data"]["Conditions"].as_array().into_iter().flatten())
        .filter(|v| v["Type"] == "MelvorBase:TotalPrayerCostActive")
    {
        let data = &condition["Data"];
        let from = data["MinBaseTotalCost"].as_i64().unwrap_or(1);
        if let Some((&cost, _)) = by_cost.range(from..).next()
            && data["MaxBaseTotalCost"]
                .as_i64()
                .is_none_or(|max| cost <= max)
        {
            costs.insert(cost);
        }
    }
    costs
        .into_iter()
        .filter_map(|cost| by_cost.remove(&cost))
        .collect()
}

fn no_potion(c: &GameCatalog, candidate: &mut SkillLoadout) {
    if candidate.potion.as_ref().is_some_and(|p| p.enabled) {
        crate::optimizer::strip_toolbelt_potion_slots(c, candidate);
        candidate.potion = None;
    }
}

fn qualifies(skill: &str, stance: &AttackStance) -> bool {
    match skill {
        "MelvorBase:Attack" => stance.combat_style == "MelvorBase:Melee",
        "MelvorBase:Strength" => matches!(
            stance.id.as_str(),
            "MelvorBase:Crush" | "MelvorBase:Slash" | "MelvorBase:Powerful"
        ),
        "MelvorBase:Defence" => matches!(
            stance.id.as_str(),
            "MelvorBase:Block" | "MelvorBase:LongRange" | "MelvorBase:Defensive"
        ),
        "MelvorBase:Magic" | "MelvorBase:Ranged" => stance.combat_style == skill,
        _ => true,
    }
}

fn stance_priority(skill: &str, stance: &AttackStance) -> u8 {
    match (skill, stance.id.as_str()) {
        ("MelvorBase:Strength", "MelvorBase:Crush" | "MelvorBase:Powerful") => 0,
        ("MelvorBase:Strength", "MelvorBase:Slash") => 1,
        ("MelvorBase:Attack", "MelvorBase:Stab") => 0,
        ("MelvorBase:Attack", "MelvorBase:Slash") => 1,
        ("MelvorBase:Attack", _) => 2,
        _ => 0,
    }
}

fn stances<'a>(c: &'a GameCatalog, weapon: Option<&String>) -> &'a [String] {
    let ty = match weapon {
        None => "MelvorBase:Melee",
        Some(id) => {
            let Some(w) = c.items.get(id).and_then(|i| i.capabilities.weapon.as_ref()) else {
                return &[];
            };
            &w.weapon_type
        }
    };
    c.weapon_types.get(ty).map_or(&[], |w| &w.stances)
}

// Skip brews with no applicable modifiers before starting a full fight pilot.
// A style-specific damage bonus may also grant protection to other styles.
pub(super) fn potion_applies(
    c: &GameCatalog,
    kit: &SkillLoadout,
    target: &super::CombatTarget,
    id: &str,
) -> bool {
    let Some(bonus) = c.items[id]
        .capabilities
        .toolbelt
        .as_ref()
        .and_then(|t| t.bonuses.as_ref())
    else {
        return false;
    };
    if !bonus.global.is_empty() || !bonus.combat_effect.is_empty() {
        return true;
    }
    let allowed = stances(c, kit.equipment.get(WEAPON));
    let style = kit
        .attack_stance
        .as_ref()
        .filter(|s| allowed.contains(s))
        .or(allowed.first())
        .and_then(|s| c.attack_stances.get(s))
        .map(|s| s.combat_style.as_str());
    bonus.component.iter().any(|m| {
        if let Some(required) = m
            .local_context
            .as_ref()
            .and_then(|ctx| ctx["CombatStyle"].as_str())
            && style.is_some_and(|actual| actual != required)
        {
            return false;
        }
        !m.condition
            .as_ref()
            .is_some_and(|cond| cond.kind == "MelvorBase:FightingSlayerTask")
            || matches!(target, super::CombatTarget::SlayerMaster(_))
    })
}

fn label(c: &GameCatalog, base: &SkillLoadout, lo: &SkillLoadout) -> String {
    let name = |id: &str| {
        c.items
            .get(id)
            .map_or_else(|| id.to_string(), |i| i.display_name.clone())
    };
    let mut changes = Vec::new();
    for (slot, id) in &lo.equipment {
        if base.equipment.get(slot) != Some(id) {
            changes.push(name(id));
        }
    }
    for (slot, id) in &base.equipment {
        if !lo.equipment.contains_key(slot) {
            changes.push(format!("remove {}", name(id)));
        }
    }
    if lo.ammo != base.ammo
        && lo.equipment.get(AMMO) == base.equipment.get(AMMO)
        && let Some(a) = &lo.ammo
    {
        changes.push(format!("use {}", name(&a.item_id)));
    }
    if lo.food != base.food
        && let Some(f) = &lo.food
    {
        changes.push(format!("eat {}", name(&f.item_id)));
    }
    if lo.attack_stance != base.attack_stance
        && let Some(id) = &lo.attack_stance
    {
        changes.push(format!("{} stance", c.attack_stances[id].display_name));
    }
    if lo.magic_spell != base.magic_spell
        && let Some(id) = &lo.magic_spell
    {
        changes.push(format!("cast {}", c.magic_spells[id].display_name));
    }
    if lo.potion.is_none() && base.potion.as_ref().is_some_and(|p| p.enabled) {
        changes.push("potion off".into());
    }
    if lo.prayers != base.prayers {
        if lo.prayers.is_empty() {
            changes.push("prayers off".into());
        } else {
            changes.extend(
                lo.prayers
                    .values()
                    .map(|id| format!("pray {}", c.prayers[id].display_name)),
            );
        }
    }
    changes.join(" · ")
}

#[cfg(test)]
pub(super) fn alternatives(
    c: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
) -> Vec<(String, SkillLoadout)> {
    permitted_alternatives(c, profile, skill, &Default::default())
}

pub(super) fn permitted_alternatives(
    c: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    excluded: &std::collections::BTreeSet<String>,
) -> Vec<(String, SkillLoadout)> {
    let base = profile.loadout_for_skill(COMBAT);
    // Refill candidates must not crowd a cheaper owned stack out of
    // the search. Score both sets in a stance that can earn this skill.
    let legal = |s: &AttackStance| {
        !crate::planner::guide::matrix::stance_trains_excluded_skill(c, excluded, &s.id)
    };
    let eligible = |stance: &AttackStance| legal(stance) && qualifies(skill, stance);
    let owned_inv = crate::optimizer::CombatPresetInventory::build(c, profile, false);
    let mut refill_inv = crate::optimizer::CombatPresetInventory::build(c, profile, true);
    refill_inv.prefer_refills(c, profile, excluded);
    let mut presets = owned_inv.presets_for(c, eligible);
    for preset in &mut presets {
        if preset.is_equipped_baseline {
            owned_inv.supply_owned_food(&mut preset.loadout);
        }
    }
    for preset in refill_inv.refill_presets(c, profile, excluded, eligible) {
        if !presets.iter().any(|p| p.loadout == preset.loadout) {
            presets.push(preset);
        }
    }
    for mut preset in refill_inv.presets_for(c, eligible) {
        if preset.is_equipped_baseline {
            refill_inv.supply_owned_food(&mut preset.loadout);
        }
        if !presets.iter().any(|p| p.loadout == preset.loadout) {
            presets.push(preset);
        }
    }
    if skill == "MelvorBase:Strength" {
        let task_required = |stance: &AttackStance| {
            matches!(
                stance.id.as_str(),
                "MelvorBase:Crush" | "MelvorBase:Powerful"
            )
        };
        for inv in [&owned_inv, &refill_inv] {
            for preset in inv.presets_for(c, task_required) {
                if !presets.iter().any(|p| p.loadout == preset.loadout) {
                    presets.push(preset);
                }
            }
        }
    } else if skill == "MelvorBase:Attack" {
        for preset in owned_inv.presets_for(c, |s| s.id == "MelvorBase:Stab") {
            if !presets.iter().any(|p| p.loadout == preset.loadout) {
                presets.push(preset);
            }
        }
    }
    // Try one per style before the second (defensive) preset for each.
    let mut seen = std::collections::BTreeSet::new();
    let mut candidates = Vec::new();
    let prayer_goal = skill == "MelvorBase:Prayer";
    let prayers = if prayer_goal {
        prayer_sets(c, profile)
    } else {
        vec![]
    };
    // Reuse the first optimized stance for the extra thresholds, falling
    // back to the equipped kit if the player only has starter equipment.
    let mut prayer_anchor = None;
    let mut starter = None;
    let focused = effects::presets(c, profile, skill, &presets);
    let mut additions = Vec::new();
    let ordinary_count = presets.len();
    for (i, (preset, style)) in presets
        .into_iter()
        .map(|p| (p, None))
        .chain(focused)
        .enumerate()
    {
        let mut lo = preset.loadout;
        // The optimizer inherits untouched slots from the equipped profile.
        if !lo.equipment.iter().all(|(slot, id)| {
            let Some(eq) = c
                .items
                .get(id)
                .and_then(|i| i.capabilities.equipment.as_ref())
            else {
                return false;
            };
            c.equipment_slots.get(slot).is_some_and(|def| {
                def.fits_type == eq.equipment_type
                    && evaluate_requirements(&def.unlock_requirements, profile, c).is_unlocked()
            }) && evaluate_requirements(&eq.requirements, profile, c).is_unlocked()
                && !eq
                    .occupies_slots
                    .iter()
                    .any(|other| other != slot && lo.equipment.contains_key(other))
        }) {
            continue;
        }
        let weapon = lo.equipment.get(WEAPON);
        let allowed = stances(c, weapon);
        let current = lo
            .attack_stance
            .as_ref()
            .filter(|id| allowed.contains(id))
            .or(allowed.first());
        let mut choices = allowed
            .iter()
            .filter_map(|id| c.attack_stances.get(id))
            .filter(|s| {
                legal(s) && style.map_or_else(|| qualifies(skill, s), |id| s.combat_style == id)
            })
            .collect::<Vec<_>>();
        choices.sort_by_key(|s| (stance_priority(skill, s), Some(&s.id) != current));
        if choices.is_empty() {
            continue;
        }
        let w = weapon
            .and_then(|id| c.items.get(id))
            .and_then(|i| i.capabilities.weapon.as_ref());
        if let Some(required) = w.and_then(|w| w.required_ammo_type.as_ref()) {
            let thrown = weapon.cloned().filter(|id| {
                c.items
                    .get(id)
                    .and_then(|i| i.capabilities.equipment.as_ref())
                    .and_then(|eq| eq.ammo_type.as_ref())
                    == Some(required)
            });
            if thrown.is_some() {
                lo.equipment.remove(AMMO);
                lo.extra_consumables.remove(AMMO);
            }
            let Some(id) = thrown
                .as_ref()
                .or_else(|| lo.equipment.get(AMMO))
                .or_else(|| lo.ammo.as_ref().filter(|a| a.enabled).map(|a| &a.item_id))
            else {
                continue;
            };
            if c.items
                .get(id)
                .and_then(|i| i.capabilities.equipment.as_ref())
                .and_then(|e| e.ammo_type.as_ref())
                != Some(required)
            {
                continue;
            }
            // Only carry a quantity override across a swap if it still refers to the same stack.
            lo.ammo = match &base.ammo {
                Some(a)
                    if &a.item_id == id
                        && a.enabled
                        && base.equipment.get(AMMO) == lo.equipment.get(AMMO) =>
                {
                    Some(a.clone())
                }
                None if base.equipment.get(AMMO) == Some(id) => None,
                _ => Some(ConsumableSlotConfig::new(id, DepletionMode::Deplete)),
            };
        }
        if choices[0].combat_style == "MelvorBase:Magic" {
            let compatible = |sp: &mi2_data::MagicSpell| {
                w.is_none_or(|w| w.elements.is_empty() || w.elements.contains(&sp.element))
                    && evaluate_requirements(&c.effective_magic_spell_requirements(sp), profile, c)
                        .is_unlocked()
            };
            if !lo
                .magic_spell
                .as_ref()
                .and_then(|id| c.magic_spells.get(id))
                .is_some_and(compatible)
            {
                let Some(sp) = c
                    .magic_spells
                    .values()
                    .filter(|sp| {
                        compatible(sp)
                            && sp.rune_costs.iter().all(|r| {
                                r.quantity <= 0
                                    || profile.owned_pool.consumable_quantity(&r.item_id)
                                        >= r.quantity as u64
                                    || has_refill(c, profile, &r.item_id)
                            })
                    })
                    .max_by(|a, b| {
                        let ha = a
                            .stats
                            .stats
                            .get("MelvorBase:SpellMaxHit")
                            .copied()
                            .unwrap_or(0.0);
                        let hb = b
                            .stats
                            .stats
                            .get("MelvorBase:SpellMaxHit")
                            .copied()
                            .unwrap_or(0.0);
                        ha.total_cmp(&hb).then_with(|| a.id.cmp(&b.id))
                    })
                else {
                    continue;
                };
                lo.magic_spell = Some(sp.id.clone());
            }
        }
        if crate::chain::probes::excludes_skill(c, excluded, "MelvorBase:Prayer") {
            lo.prayers.clear();
        }
        lo.prayers
            .retain(|s, p| prayer_is_eligible(c, profile, s, p, false));
        if prayer_goal
            && lo.prayers.is_empty()
            && let Some(cheapest) = prayers.first()
        {
            lo.prayers.clone_from(cheapest);
        }
        let renewable = lo.food.as_ref().is_some_and(|f| {
            f.enabled
                && crate::planner::guide::matrix::simple_fast_food_score(
                    c, profile, &f.item_id, excluded,
                )
                .is_some()
        }) && lo
            .equipment
            .get(AMMO)
            .is_none_or(|id| has_refill(c, profile, id));
        let first = seen.insert((preset.style_label, renewable));
        for (index, s) in choices.into_iter().enumerate() {
            let mut candidate = lo.clone();
            if base.attack_stance.is_none()
                && Some(&s.id) == allowed.first()
                && candidate.equipment.get(WEAPON) == base.equipment.get(WEAPON)
            {
                candidate.attack_stance = None;
            } else {
                candidate.attack_stance = Some(s.id.clone());
            }
            if i >= ordinary_count {
                additions.push(candidate);
                break;
            }
            if index == 0 {
                let priority = if first && renewable {
                    1
                } else if first {
                    2
                } else {
                    3
                };
                candidates.push((priority, candidate.clone()));
                if prayer_goal {
                    // A guild item drop does not require spending prayer.
                    let mut plain = candidate.clone();
                    plain.prayers.clear();
                    no_potion(c, &mut plain);
                    candidates.push((priority, plain.clone()));
                    if preset.is_equipped_baseline {
                        starter = Some(plain);
                    } else if prayer_anchor.is_none() {
                        prayer_anchor = Some(plain);
                    }
                } else if !candidate.prayers.is_empty() {
                    candidate.prayers.clear();
                    candidates.push((priority + 1, candidate.clone()));
                }
                if candidate.potion.as_ref().is_some_and(|p| p.enabled) {
                    no_potion(c, &mut candidate);
                    candidates.push((priority, candidate));
                }
            } else if !prayer_goal || !prayers.is_empty() {
                candidates.push((5, candidate));
            }
        }
    }
    let limit = LIMIT + prayers.len().saturating_sub(1);
    if let Some(mut anchor) = prayer_anchor.or(starter) {
        for active in prayers {
            anchor.prayers = active;
            candidates.push((0, anchor.clone()));
        }
    }
    candidates.sort_by_key(|(priority, _)| *priority);
    let mut results = Vec::new();
    for (_, lo) in candidates {
        if lo == base
            || results.iter().any(|(_, other)| other == &lo)
            || crate::chain::probes::combat_setup_excluded(c, &lo, excluded)
        {
            continue;
        }
        let description = label(c, &base, &lo);
        if !description.is_empty() {
            results.push((description, lo));
            if results.len() == limit {
                break;
            }
        }
    }
    for lo in additions {
        if lo == base
            || results.iter().any(|(_, other)| other == &lo)
            || crate::chain::probes::combat_setup_excluded(c, &lo, excluded)
        {
            continue;
        }
        let description = label(c, &base, &lo);
        if !description.is_empty() {
            results.push((description, lo));
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{
        CurrencyQty, Prayer, PrayerSlot, TypedData, WeaponType,
        requirements::{Requirement, RequirementKind},
    };

    fn melee() -> GameCatalog {
        let mut c = GameCatalog::default();
        let id = "MelvorBase:Melee".to_string();
        let mut w = WeaponType {
            id: id.clone(),
            display_name: "Melee".into(),
            stances: vec![],
        };
        for name in ["Stab", "Crush", "Block"] {
            let stance = format!("MelvorBase:{name}");
            w.stances.push(stance.clone());
            c.attack_stances.insert(
                stance.clone(),
                AttackStance {
                    id: stance,
                    display_name: name.into(),
                    icon: String::new(),
                    combat_style: id.clone(),
                    accuracy_stat: String::new(),
                    evasion_stat: String::new(),
                    experience_gain: vec![],
                    bonuses: None,
                },
            );
        }
        c.weapon_types.insert(id, w);
        c
    }

    #[test]
    fn stance_only_excludes_implicit_baseline() {
        let c = melee();
        let p = PlayerProfile::default();
        for (skill, expected) in [("Strength", "Crush"), ("Defence", "Block")] {
            let a = alternatives(&c, &p, &format!("MelvorBase:{skill}"));
            assert_eq!(a.len(), 1);
            assert_eq!(a[0].0, format!("{expected} stance"));
            assert_eq!(a[0].1.attack_stance, Some(format!("MelvorBase:{expected}")));
            assert!(a[0].1.equipment.is_empty());
        }
        assert_eq!(alternatives(&c, &p, "MelvorBase:Attack").len(), 2);
        assert!(alternatives(&c, &p, "MelvorBase:Magic").is_empty());
    }

    #[test]
    fn prayer_requires_open_slot_and_can_be_removed_for_attack() {
        let mut c = melee();
        let mut p = PlayerProfile::default();
        let skill = "MelvorBase:Prayer";
        c.prayers.insert(
            "guard".into(),
            Prayer {
                id: "guard".into(),
                display_name: "Guard".into(),
                icon: String::new(),
                fits_in_slot: "combat".into(),
                bonuses: None,
                cost: CurrencyQty {
                    currency_id: "MelvorBase:PrayerPoints".into(),
                    quantity: 1,
                },
                consumes_on: Some(TypedData {
                    kind: "attack".into(),
                    data: Default::default(),
                }),
                unlock_requirements: vec![],
            },
        );
        c.prayer_slots.insert(
            "slot".into(),
            PrayerSlot {
                id: "slot".into(),
                fits_type: "combat".into(),
                unlock_requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: skill.into(),
                        level: 10,
                    },
                }],
            },
        );
        assert!(alternatives(&c, &p, skill).is_empty());
        p.set_skill_level(skill, 10);
        let kits = alternatives(&c, &p, skill);
        assert_eq!(kits[0].0, "pray Guard");
        assert_eq!(kits[0].1.prayers["slot"], "guard");
        p.skill_loadouts.insert(COMBAT.into(), kits[0].1.clone());
        assert!(
            alternatives(&c, &p, "MelvorBase:Attack")
                .iter()
                .any(|(label, lo)| label == "prayers off" && lo.prayers.is_empty())
        );
    }

    #[test]
    fn prayer_thresholds_use_two_different_unlocked_slots_and_keep_loot_free() {
        let mut c = melee();
        let mut p = PlayerProfile::default();
        let skill = "MelvorBase:Prayer";
        let unlock = |level| Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: skill.into(),
                level,
            },
        };
        for (id, level) in [("one", 1), ("two", 50)] {
            c.prayer_slots.insert(
                id.into(),
                PrayerSlot {
                    id: id.into(),
                    fits_type: "combat".into(),
                    unlock_requirements: vec![unlock(level)],
                },
            );
        }
        for (id, cost, level) in [
            ("basic", 1, 1),
            ("other", 4, 2),
            ("major", 6, 3),
            ("locked", 12, 90),
        ] {
            c.prayers.insert(
                id.into(),
                Prayer {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    fits_in_slot: "combat".into(),
                    bonuses: None,
                    cost: CurrencyQty {
                        currency_id: "MelvorBase:PrayerPoints".into(),
                        quantity: cost,
                    },
                    consumes_on: Some(TypedData {
                        kind: "attack".into(),
                        data: Default::default(),
                    }),
                    unlock_requirements: vec![unlock(level)],
                },
            );
        }
        for threshold in [5, 10] {
            let id = format!("threshold_{threshold}");
            c.mastery_guild_tasks.insert(id.clone(), mi2_data::MasteryGuildTask {
                id, skill_id: Some(skill.into()), category:"easy".into(), custom_description:None,
                goal:Some(serde_json::json!({"Type":"MelvorBase:CombatDamageEnemy","Data":{
                    "Conditions":[{"Type":"MelvorBase:TotalPrayerCostActive","Data":{"MinBaseTotalCost":threshold}}]}})),
                condition_goal:None, has_trigger_goal:false, linked_task:None,
            });
        }
        p.set_skill_level(skill, 49);
        let cost = |prayers: &Prayers| {
            prayers
                .values()
                .map(|id| c.prayers[id].cost.quantity)
                .sum::<i64>()
        };
        assert_eq!(
            prayer_sets(&c, &p).iter().map(cost).collect::<Vec<_>>(),
            [1, 6]
        );
        p.set_skill_level(skill, 50);
        p.skill_loadouts
            .entry(COMBAT.into())
            .or_default()
            .prayers
            .insert("one".into(), "basic".into());
        let kits = alternatives(&c, &p, skill);
        assert!(
            kits.iter()
                .any(|(label, lo)| label == "prayers off" && lo.prayers.is_empty())
        );
        for required in [5, 10] {
            assert!(kits.iter().any(|(_, lo)| cost(&lo.prayers) == required));
        }
        for (_, lo) in &kits {
            let unique: std::collections::BTreeSet<_> = lo.prayers.values().collect();
            assert_eq!(unique.len(), lo.prayers.len());
            assert!(cost(&lo.prayers) <= 10);
        }
    }

    #[test]
    #[ignore = "requires MI2_BASE_JSON"]
    fn catalog_owned_weapons_and_ammo() {
        let data = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
        let c = mi2_data::load_catalog_from_str(&data, "", Default::default()).unwrap();
        let mut p = PlayerProfile::default();
        for id in c.skills.keys() {
            p.set_skill_level(id, 99);
        }
        let mut base = SkillLoadout::default();
        base.equipment
            .insert(WEAPON.into(), "MelvorBase:RuneScimitar".into());
        let mut stale = ConsumableSlotConfig::new("old", DepletionMode::Infinite);
        stale.quantity_override = Some(0);
        base.ammo = Some(stale);
        p.skill_loadouts.insert(COMBAT.into(), base.clone());
        for id in ["MelvorBase:Copper2HSword", "MelvorBase:Iron2HCrossbow"] {
            p.owned_pool.mark_owned(id);
        }
        // Supply arrows and bolts for the two explicit weapons. Javelins
        // are weapons in their own right and are exercised separately.
        for i in c.items.values().filter(|i| {
            i.capabilities.weapon.is_none()
                && i.capabilities
                    .equipment
                    .as_ref()
                    .is_some_and(|e| e.ammo_type.is_some())
        }) {
            p.owned_pool.bank_quantities.insert(i.id.clone(), 100);
        }
        let kits = alternatives(&c, &p, "MelvorBase:Strength");
        assert_eq!(kits, alternatives(&c, &p, "MelvorBase:Strength"));
        assert!(kits.len() <= LIMIT);
        for stance in ["MelvorBase:Crush", "MelvorBase:Powerful"] {
            let (label, lo) = kits
                .iter()
                .find(|(_, lo)| lo.attack_stance.as_deref() == Some(stance))
                .unwrap_or_else(|| panic!("{kits:?}"));
            assert!(label.contains(&c.items[&lo.equipment[WEAPON]].display_name));
            assert!(p.owned_pool.is_owned(&lo.equipment[WEAPON]));
            if stance == "MelvorBase:Powerful" {
                assert_eq!(lo.equipment[WEAPON], "MelvorBase:Iron2HCrossbow");
                let ammo = &lo.equipment[AMMO];
                assert_eq!(
                    lo.ammo,
                    Some(ConsumableSlotConfig::new(ammo, DepletionMode::Deplete))
                );
                assert!(label.contains(&c.items[ammo].display_name));
            }
        }
        assert!(!alternatives(&c, &p, "MelvorBase:Prayer").is_empty());
        assert_eq!(p.loadout_for_skill(COMBAT), base);
    }

    #[test]
    #[ignore = "requires MI2_BASE_JSON"]
    fn elemental_spells_refills_and_stance_penalties() {
        let data = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
        let c = mi2_data::load_catalog_from_str(&data, "", Default::default()).unwrap();
        let mut p = PlayerProfile::default();
        for skill in c.skills.keys() {
            p.set_skill_level(skill, 99);
        }
        let staff = "MelvorBase:AirStaff";
        let plate = "MelvorBase:IronPlatebody";
        let magic = "MelvorBase:Magic";
        let eq = c.items[plate].capabilities.equipment.as_ref().unwrap();
        let chest = &c
            .equipment_slots
            .values()
            .find(|s| s.fits_type == eq.equipment_type)
            .unwrap()
            .id;
        assert!(eq.stats.stats["MelvorBase:OffensiveAttackBonus"] < 0.);
        p.owned_pool.mark_owned(staff);
        let mut base = SkillLoadout::default();
        base.equipment.insert(chest.clone(), plate.into());
        let potion = ConsumableSlotConfig::new("temporary", DepletionMode::Deplete);
        base.potion = Some(potion.clone());
        base.toolbelt
            .insert("MelvorBase:Potion".into(), potion.item_id.clone());
        base.extra_consumables
            .insert("MelvorBase:Potion".into(), potion);
        p.skill_loadouts.insert(COMBAT.into(), base.clone());

        // Without rune stock, only the funded search can consider crafting runes.
        let ranked = crate::optimizer::precompute_owned_combat_presets(&c, &p);
        assert!(!ranked.iter().any(|r| r.style_label == "Magic"));
        let kits = alternatives(&c, &p, magic);
        assert!(!kits.is_empty());
        assert!(kits.iter().any(|(_, lo)| lo.equipment.contains_key(chest)));
        let mut found_off = false;
        for (description, lo) in &kits {
            assert_eq!(lo.equipment[WEAPON], staff);
            let spell = &c.magic_spells[lo.magic_spell.as_ref().unwrap()];
            assert_eq!(spell.element, "MelvorBase:Air");
            assert!(spell.rune_costs.iter().any(|cost| cost.quantity > 0));
            assert!(
                spell
                    .rune_costs
                    .iter()
                    .all(|cost| cost.quantity <= 0 || has_refill(&c, &p, &cost.item_id))
            );
            if !lo.equipment.contains_key(chest) && lo.potion.is_none() {
                assert!(description.contains("potion off"));
                assert!(lo.toolbelt.is_empty() && lo.extra_consumables.is_empty());
                found_off = true;
            }
        }
        assert!(found_off);
        assert_eq!(p.loadout_for_skill(COMBAT), base);
        // A fire spell cannot displace the owned Air spell, even if it
        // would have scored higher on damage in a global spell ranking.
        for sp in c.magic_spells.values() {
            for r in &sp.rune_costs {
                p.owned_pool.set_consumable_quantity(&r.item_id, 1000);
            }
        }
        let ranked = crate::optimizer::precompute_owned_combat_presets(&c, &p);
        let cast = ranked.iter().find(|p| p.style_label == "Magic").unwrap();
        assert_eq!(
            c.magic_spells[cast.loadout.magic_spell.as_ref().unwrap()].element,
            "MelvorBase:Air"
        );
        assert!(!cast.loadout.equipment.contains_key(chest));
    }

    #[test]
    #[ignore = "requires MI2_BASE_JSON"]
    fn thrown_stack_replaces_old_ammunition() {
        let data = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
        let c = mi2_data::load_catalog_from_str(&data, "", Default::default()).unwrap();
        let mut p = PlayerProfile::default();
        for skill in c.skills.keys() {
            p.set_skill_level(skill, 99);
        }
        let weapon = "MelvorBase:CopperJavelin";
        let bolts = "MelvorBase:RubyBolts";
        let mut base = SkillLoadout {
            ammo: Some(ConsumableSlotConfig::new(bolts, DepletionMode::Infinite)),
            ..Default::default()
        };
        base.equipment.insert(AMMO.into(), bolts.into());
        p.skill_loadouts.insert(COMBAT.into(), base.clone());
        p.owned_pool.set_consumable_quantity(weapon, 100);
        let kits = alternatives(&c, &p, "MelvorBase:Ranged");
        assert!(!kits.is_empty());
        for (_, lo) in kits {
            assert_eq!(lo.equipment[WEAPON], weapon);
            assert!(!lo.equipment.contains_key(AMMO));
            assert_eq!(
                lo.ammo,
                Some(ConsumableSlotConfig::new(weapon, DepletionMode::Deplete))
            );
        }
        assert_eq!(p.loadout_for_skill(COMBAT), base);
    }

    #[test]
    fn strength_qualifies_slash_stance() {
        let slash = AttackStance {
            id: "MelvorBase:Slash".into(),
            display_name: "Slash".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            accuracy_stat: "MelvorBase:SlashAttackBonus".into(),
            evasion_stat: "MelvorBase:SlashDefenceBonus".into(),
            experience_gain: vec![],
            bonuses: None,
        };
        assert!(qualifies("MelvorBase:Strength", &slash));
    }

    #[test]
    fn strength_crush_weapon_survives_stronger_slash_baseline() {
        let mut c = melee();
        c.attack_stances.insert(
            "MelvorBase:Slash".into(),
            AttackStance {
                id: "MelvorBase:Slash".into(),
                display_name: "Slash".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Melee".into(),
                accuracy_stat: "MelvorBase:SlashAttackBonus".into(),
                evasion_stat: "MelvorBase:SlashDefenceBonus".into(),
                experience_gain: vec![],
                bonuses: None,
            },
        );
        c.weapon_types.insert(
            "MelvorBase:Scimitar".into(),
            mi2_data::WeaponType {
                id: "MelvorBase:Scimitar".into(),
                display_name: "Scimitar".into(),
                stances: vec!["MelvorBase:Slash".into()],
            },
        );
        c.weapon_types.insert(
            "MelvorBase:Mallet".into(),
            mi2_data::WeaponType {
                id: "MelvorBase:Mallet".into(),
                display_name: "Mallet".into(),
                stances: vec!["MelvorBase:Crush".into()],
            },
        );
        c.equipment_slots.insert(
            WEAPON.into(),
            mi2_data::EquipmentSlot {
                id: WEAPON.into(),
                display_name: "Weapon".into(),
                fits_type: "MelvorBase:Weapon".into(),
                unlock_requirements: vec![],
            },
        );
        let make_weapon = |id: &str, name: &str, wt: &str, bonus: f64| {
            let mut stats = mi2_data::CombatStatsBlock::default();
            stats
                .stats
                .insert("MelvorBase:MeleeStrengthBonus".into(), bonus);
            mi2_data::Item {
                id: id.into(),
                display_name: name.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: mi2_data::ItemCapabilities {
                    equipment: Some(mi2_data::EquipmentCapability {
                        equipment_type: "MelvorBase:Weapon".into(),
                        occupies_slots: vec![],
                        requirements: vec![],
                        stats,
                        bonuses: None,
                        can_equip_quantity: false,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![],
                    }),
                    weapon: Some(mi2_data::WeaponCapability {
                        weapon_type: wt.into(),
                        damage_type: "MelvorBase:Physical".into(),
                        elements: vec![],
                        required_ammo_type: None,
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            }
        };
        let slash_w = "MelvorBase:StrongScimitar";
        let crush_w = "MelvorBase:WeakMallet";
        c.items.insert(
            slash_w.into(),
            make_weapon(slash_w, "Strong Scimitar", "MelvorBase:Scimitar", 100.0),
        );
        c.items.insert(
            crush_w.into(),
            make_weapon(crush_w, "Weak Mallet", "MelvorBase:Mallet", 10.0),
        );
        let mut p = PlayerProfile::default();
        p.owned_pool.mark_owned(slash_w);
        p.owned_pool.mark_owned(crush_w);
        let mut base = SkillLoadout::default();
        base.equipment.insert(WEAPON.into(), slash_w.into());
        p.skill_loadouts.insert(COMBAT.into(), base);

        let kits = alternatives(&c, &p, "MelvorBase:Strength");
        assert!(
            kits.iter().any(|(_, lo)| {
                lo.equipment.get(WEAPON).map(String::as_str) == Some(crush_w)
                    && lo.attack_stance.as_deref() == Some("MelvorBase:Crush")
            }),
            "expected Weak Mallet in Crush stance among {kits:?}"
        );
        assert_eq!(
            stance_priority("MelvorBase:Attack", &c.attack_stances["MelvorBase:Stab"]),
            0
        );
        assert_eq!(
            stance_priority("MelvorBase:Attack", &c.attack_stances["MelvorBase:Slash"]),
            1
        );
        assert_eq!(
            stance_priority("MelvorBase:Attack", &c.attack_stances["MelvorBase:Crush"]),
            2
        );
    }

    #[test]
    fn chain13_ranged_2h_eviction_preserves_kit_without_1h_and_swaps_with_1h() {
        let mut c = GameCatalog::default();
        c.attack_stances.insert(
            "MelvorBase:Rapid".into(),
            AttackStance {
                id: "MelvorBase:Rapid".into(),
                display_name: "Rapid".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Ranged".into(),
                accuracy_stat: String::new(),
                evasion_stat: String::new(),
                experience_gain: vec![],
                bonuses: None,
            },
        );
        c.weapon_types.insert(
            "MelvorBase:Bow".into(),
            mi2_data::WeaponType {
                id: "MelvorBase:Bow".into(),
                display_name: "Bow".into(),
                stances: vec!["MelvorBase:Rapid".into()],
            },
        );
        c.weapon_types.insert(
            "MelvorBase:Crossbow".into(),
            mi2_data::WeaponType {
                id: "MelvorBase:Crossbow".into(),
                display_name: "Crossbow".into(),
                stances: vec!["MelvorBase:Rapid".into()],
            },
        );
        for (slot_id, fits) in [
            (WEAPON, "MelvorBase:Weapon"),
            ("MelvorBase:Offhand", "MelvorBase:Offhand"),
            ("MelvorBase:RingSlot1", "MelvorBase:Ring"),
        ] {
            c.equipment_slots.insert(
                slot_id.into(),
                mi2_data::EquipmentSlot {
                    id: slot_id.into(),
                    display_name: slot_id.into(),
                    fits_type: fits.into(),
                    unlock_requirements: vec![],
                },
            );
        }

        let make_eq_item =
            |id: &str, eq_type: &str, occupies: Vec<&str>, wt: Option<&str>, lifesteal: f64| {
                let bonuses = (lifesteal > 0.0).then(|| mi2_data::ModifierBundle {
                    component: vec![mi2_data::ComponentModifier {
                        stat: mi2_data::StatKey {
                            stats_type: "MelvorBase:Combat".into(),
                            name: "FlatCombatStatValue".into(),
                        },
                        value: lifesteal,
                        condition: None,
                        scaling: None,
                        from_context: None,
                        local_context: Some(serde_json::json!({
                            "CombatStat": "MelvorBase:Lifesteal",
                            "Component": { "Component": "Player" }
                        })),
                    }],
                    ..Default::default()
                });
                mi2_data::Item {
                    id: id.into(),
                    display_name: id.into(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 1,
                    },
                    capabilities: mi2_data::ItemCapabilities {
                        equipment: Some(mi2_data::EquipmentCapability {
                            equipment_type: eq_type.into(),
                            occupies_slots: occupies.into_iter().map(str::to_string).collect(),
                            requirements: vec![],
                            stats: mi2_data::CombatStatsBlock::default(),
                            bonuses,
                            can_equip_quantity: false,
                            attacks: vec![],
                            ammo_type: None,
                            consumes_on: vec![],
                        }),
                        weapon: wt.map(|t| mi2_data::WeaponCapability {
                            weapon_type: t.into(),
                            damage_type: "MelvorBase:Physical".into(),
                            elements: vec![],
                            required_ammo_type: None,
                        }),
                        ..Default::default()
                    },
                    bank_tags: vec![],
                    ignore_completion: false,
                }
            };

        c.items.insert(
            "i:TwoHBow".into(),
            make_eq_item(
                "i:TwoHBow",
                "MelvorBase:Weapon",
                vec![WEAPON, "MelvorBase:Offhand"],
                Some("MelvorBase:Bow"),
                0.0,
            ),
        );
        c.items.insert(
            "i:OneHCrossbow".into(),
            make_eq_item(
                "i:OneHCrossbow",
                "MelvorBase:Weapon",
                vec![WEAPON],
                Some("MelvorBase:Crossbow"),
                0.0,
            ),
        );
        c.items.insert(
            "i:LifestealOffhand".into(),
            make_eq_item(
                "i:LifestealOffhand",
                "MelvorBase:Offhand",
                vec!["MelvorBase:Offhand"],
                None,
                100.0,
            ),
        );
        c.items.insert(
            "i:LifestealRing".into(),
            make_eq_item(
                "i:LifestealRing",
                "MelvorBase:Ring",
                vec!["MelvorBase:RingSlot1"],
                None,
                50.0,
            ),
        );
        c.mastery_guild_tasks.insert(
            "task:StealHp".into(),
            mi2_data::MasteryGuildTask {
                id: "task:StealHp".into(),
                skill_id: Some("MelvorBase:Ranged".into()),
                category: "cat:Easy".into(),
                custom_description: None,
                goal: Some(serde_json::json!({
                    "Type": "MelvorBase:CombatStealHitpoints",
                    "Data": { "PlayerCombatStyle": "MelvorBase:Ranged", "MaxProgress": 1 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );

        let mut p = PlayerProfile::default();
        p.set_skill_level("MelvorBase:Ranged", 20);
        p.owned_pool.mark_owned("i:TwoHBow");
        p.owned_pool.mark_owned("i:LifestealOffhand");
        p.owned_pool.mark_owned("i:LifestealRing");
        let mut base = SkillLoadout::default();
        base.equipment.insert(WEAPON.into(), "i:TwoHBow".into());
        base.attack_stance = Some("MelvorBase:Rapid".into());
        p.skill_loadouts.insert(COMBAT.into(), base.clone());

        let equipped_2h_anchor = crate::optimizer::OwnedCombatPreset {
            style_label: "Ranged",
            is_equipped_baseline: true,
            loadout: base,
            swaps: 0,
        };

        // Case A: no 1H Ranged weapon owned -> effects::presets must keep 2H Bow and equip LifestealRing.
        let kits_a = effects::presets(
            &c,
            &p,
            "MelvorBase:Ranged",
            std::slice::from_ref(&equipped_2h_anchor),
        );
        assert!(
            kits_a.iter().any(|(preset, _)| {
                preset.loadout.equipment.get(WEAPON).map(String::as_str) == Some("i:TwoHBow")
                    && preset
                        .loadout
                        .equipment
                        .get("MelvorBase:RingSlot1")
                        .map(String::as_str)
                        == Some("i:LifestealRing")
            }),
            "Case A expected 2H Bow + LifestealRing kit from effects::presets, got {kits_a:?}"
        );

        // Case B: 1H Crossbow owned -> effects::presets must swap cleanly to 1H Crossbow + LifestealOffhand.
        p.owned_pool.mark_owned("i:OneHCrossbow");
        let kits_b = effects::presets(&c, &p, "MelvorBase:Ranged", &[equipped_2h_anchor]);
        assert!(
            kits_b.iter().any(|(preset, _)| {
                preset.loadout.equipment.get(WEAPON).map(String::as_str) == Some("i:OneHCrossbow")
                    && preset
                        .loadout
                        .equipment
                        .get("MelvorBase:Offhand")
                        .map(String::as_str)
                        == Some("i:LifestealOffhand")
            }),
            "Case B expected 1H Crossbow + LifestealOffhand kit from effects::presets, got {kits_b:?}"
        );
    }

    #[test]
    fn cycle2_mastery_gear_enforces_spellbook_effective_requirements() {
        let mut c = GameCatalog::default();
        c.attack_stances.insert(
            "MelvorBase:Magic".into(),
            AttackStance {
                id: "MelvorBase:Magic".into(),
                display_name: "Magic".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Magic".into(),
                accuracy_stat: String::new(),
                evasion_stat: String::new(),
                experience_gain: vec![],
                bonuses: None,
            },
        );
        c.weapon_types.insert(
            "MelvorBase:Wand".into(),
            mi2_data::WeaponType {
                id: "MelvorBase:Wand".into(),
                display_name: "Wand".into(),
                stances: vec!["MelvorBase:Magic".into()],
            },
        );
        c.equipment_slots.insert(
            WEAPON.into(),
            mi2_data::EquipmentSlot {
                id: WEAPON.into(),
                display_name: "Weapon".into(),
                fits_type: "MelvorBase:Weapon".into(),
                unlock_requirements: vec![],
            },
        );
        c.items.insert(
            "i:Wand".into(),
            mi2_data::Item {
                id: "i:Wand".into(),
                display_name: "Wand".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: mi2_data::ItemCapabilities {
                    equipment: Some(mi2_data::EquipmentCapability {
                        equipment_type: "MelvorBase:Weapon".into(),
                        occupies_slots: vec![WEAPON.into()],
                        requirements: vec![],
                        stats: mi2_data::CombatStatsBlock::default(),
                        bonuses: None,
                        can_equip_quantity: false,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![],
                    }),
                    weapon: Some(mi2_data::WeaponCapability {
                        weapon_type: "MelvorBase:Wand".into(),
                        damage_type: "MelvorBase:Normal".into(),
                        elements: vec!["MelvorBase:Air".into()],
                        required_ammo_type: None,
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        c.spell_books.insert(
            "sb:Open".into(),
            mi2_data::SpellBook {
                id: "sb:Open".into(),
                display_name: "Open".into(),
                icon: String::new(),
                requirements: vec![],
            },
        );
        c.spell_books.insert(
            "sb:Locked".into(),
            mi2_data::SpellBook {
                id: "sb:Locked".into(),
                display_name: "Locked".into(),
                icon: String::new(),
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: "MelvorBase:Magic".into(),
                        level: 99,
                    },
                }],
            },
        );
        for (id, book, max_hit) in [
            ("sp:OpenSmall", "sb:Open", 10.0),
            ("sp:LockedBig", "sb:Locked", 500.0),
        ] {
            c.magic_spells.insert(
                id.into(),
                mi2_data::MagicSpell {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    book: book.into(),
                    element: "MelvorBase:Air".into(),
                    stats: mi2_data::CombatStatsBlock {
                        stats: std::collections::BTreeMap::from([(
                            "MelvorBase:SpellMaxHit".into(),
                            max_hit,
                        )]),
                        ..Default::default()
                    },
                    rune_costs: vec![mi2_data::ItemQty {
                        item_id: "i:AirRune".into(),
                        quantity: 1,
                    }],
                    unlock_requirements: vec![],
                    attack_override: None,
                },
            );
        }

        let mut p = PlayerProfile::default();
        p.set_skill_level("MelvorBase:Magic", 10);
        p.owned_pool.mark_owned("i:Wand");
        p.owned_pool.set_consumable_quantity("i:AirRune", 100);
        let mut base = SkillLoadout::default();
        base.equipment.insert(WEAPON.into(), "i:Wand".into());
        base.attack_stance = Some("MelvorBase:Magic".into());
        p.skill_loadouts.insert(COMBAT.into(), base);

        let kits = alternatives(&c, &p, "MelvorBase:Magic");
        assert!(!kits.is_empty(), "expected at least one Magic kit");
        assert!(
            kits.iter()
                .all(|(_, lo)| lo.magic_spell.as_deref() != Some("sp:LockedBig")),
            "mastery gear must not select spell from locked SpellBook: {kits:?}"
        );
        assert!(
            kits.iter()
                .any(|(_, lo)| lo.magic_spell.as_deref() == Some("sp:OpenSmall")),
            "mastery gear should select unlocked OpenSmall spell: {kits:?}"
        );
    }

    #[test]
    fn permitted_alternatives_filters_effect_additions_by_excluded() {
        let mut c = melee();
        c.equipment_slots.insert(
            WEAPON.into(),
            mi2_data::EquipmentSlot {
                id: WEAPON.into(),
                display_name: "Weapon".into(),
                fits_type: "MelvorBase:Weapon".into(),
                unlock_requirements: vec![],
            },
        );
        c.equipment_slots.insert(
            "MelvorBase:RingSlot1".into(),
            mi2_data::EquipmentSlot {
                id: "MelvorBase:RingSlot1".into(),
                display_name: "Ring".into(),
                fits_type: "MelvorBase:Ring".into(),
                unlock_requirements: vec![],
            },
        );
        c.items.insert(
            "i:VampRing".into(),
            mi2_data::Item {
                id: "i:VampRing".into(),
                display_name: "Vamp Ring".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 100,
                },
                capabilities: mi2_data::ItemCapabilities {
                    equipment: Some(mi2_data::EquipmentCapability {
                        equipment_type: "MelvorBase:Ring".into(),
                        occupies_slots: vec![],
                        can_equip_quantity: false,
                        stats: mi2_data::CombatStatsBlock::default(),
                        bonuses: Some(mi2_data::ModifierBundle {
                            component: vec![mi2_data::ComponentModifier {
                                stat: mi2_data::StatKey {
                                    stats_type: "MelvorBase:Character".into(),
                                    name: "FlatCombatStatValue".into(),
                                },
                                value: 0.25,
                                local_context: Some(serde_json::json!({
                                    "CombatStat": "MelvorBase:Lifesteal",
                                    "Component": { "Component": "Player" }
                                })),
                                from_context: None,
                                condition: None,
                                scaling: None,
                            }],
                            ..Default::default()
                        }),
                        requirements: vec![Requirement {
                            is_or: false,
                            kind: RequirementKind::Level {
                                skill_id: "MelvorBase:Defence".into(),
                                level: 5,
                            },
                        }],
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        c.mastery_guild_tasks.insert(
            "task:Heal".into(),
            mi2_data::MasteryGuildTask {
                id: "task:Heal".into(),
                skill_id: Some("MelvorBase:Attack".into()),
                category: "MelvorBase:Combat".into(),
                custom_description: None,
                goal: Some(serde_json::json!({
                    "Type": "MelvorBase:CombatStealHitpoints",
                    "Data": {}
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );

        let mut p = PlayerProfile::default();
        p.set_skill_level("MelvorBase:Attack", 10);
        p.set_skill_level("MelvorBase:Defence", 10);
        p.owned_pool.mark_owned("i:VampRing");
        let base = SkillLoadout {
            attack_stance: Some("MelvorBase:Stab".into()),
            ..Default::default()
        };
        p.skill_loadouts.insert(COMBAT.into(), base);

        let empty_excl = std::collections::BTreeSet::new();
        // Without exclusions, the lifesteal ring addition appears with a non-empty label.
        let unexcluded = permitted_alternatives(&c, &p, "MelvorBase:Attack", &empty_excl);
        assert!(
            unexcluded
                .iter()
                .any(|(desc, lo)| !desc.is_empty()
                    && lo.equipment.get("MelvorBase:RingSlot1").map(String::as_str)
                        == Some("i:VampRing")),
            "expected VampRing effect addition when not excluded: {unexcluded:?}"
        );

        // When Hitpoints (trained/required by combat setups) is excluded, permitted_alternatives
        // must filter VampRing out of effects::presets additions too!
        let excluded = std::collections::BTreeSet::from(["MelvorBase:Hitpoints".to_string()]);
        let filtered = permitted_alternatives(&c, &p, "MelvorBase:Attack", &excluded);
        assert!(
            filtered.iter().all(|(desc, lo)| !desc.is_empty()
                && lo.equipment.get("MelvorBase:RingSlot1").map(String::as_str)
                    != Some("i:VampRing")),
            "excluded VampRing must be filtered out of effects::presets additions: {filtered:?}"
        );
    }
}
