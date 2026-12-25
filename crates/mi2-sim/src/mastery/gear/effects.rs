//! Discover effect sources only. Actual credit, including conditional procs,
//! missing HP and status immunity, comes from the normal measured fights.
use super::*;
use crate::{
    mastery::{goal_str, goal_type},
    optimizer::OwnedCombatPreset,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Needs<'a> {
    healing: bool,
    effects: BTreeSet<&'a str>,
}

impl Needs<'_> {
    fn score(&self, c: &GameCatalog, eq: &mi2_data::EquipmentCapability) -> f64 {
        let chance = |v: &serde_json::Value| {
            if v["AppliesTo"] == "Target"
                && v["Effect"]["Data"]["Effect"]
                    .as_str()
                    .is_some_and(|id| self.effects.contains(id))
            {
                1.
            } else {
                0.
            }
        };
        let mut score = 0.;
        for roll in &eq.attacks {
            if let Some(a) = c.attacks.get(&roll.attack_id) {
                for proc in a.pre_hit_effects.iter().chain(&a.on_hit_effects) {
                    score += roll.chance * chance(proc) * proc["Chance"].as_f64().unwrap_or(1.);
                }
            }
        }
        if let Some(b) = &eq.bonuses {
            for proc in &b.combat_effect {
                if proc["Character"]["Component"] == "Player" {
                    score += chance(&proc["Modifier"]) * proc["Chance"].as_f64().unwrap_or(1.);
                }
            }
            if self.healing {
                for m in &b.component {
                    if m.stat.name == "FlatCombatStatValue"
                        && m.local_context.as_ref().is_some_and(|v| {
                            v["CombatStat"] == "MelvorBase:Lifesteal"
                                && v["Component"]["Component"] == "Player"
                        })
                    {
                        score += m.value;
                    }
                }
            }
        }
        score
    }
}

pub(super) fn presets<'a>(
    c: &'a GameCatalog,
    p: &PlayerProfile,
    skill: &str,
    ordinary: &[OwnedCombatPreset],
) -> Vec<(OwnedCombatPreset, Option<&'a str>)> {
    let mut needs = BTreeMap::<_, Needs>::new();
    let saved = p.mastery_guild_task_progress.get(skill);
    for t in c
        .mastery_guild_tasks
        .values()
        .filter(|t| t.skill_id.as_deref() == Some(skill))
    {
        let Some(g) = &t.goal else { continue };
        if saved
            .and_then(|s| s.get(&t.id))
            .is_some_and(|s| s.completed)
        {
            continue;
        }
        let style = goal_str(g, "PlayerCombatStyle").or_else(|| {
            g["Data"]["Conditions"].as_array()?.iter().find_map(|v| {
                (v["Type"] == "MelvorBase:CharacterUsingCombatStyle"
                    && v["Data"]["Component"]["Component"] == "Player")
                    .then(|| goal_str(v, "Style"))
                    .flatten()
            })
        });
        match goal_type(g) {
            "MelvorBase:CombatStealHitpoints" => needs.entry(style).or_default().healing = true,
            "MelvorBase:CombatDamageDealtByEffect" | "MelvorBase:CombatApplyEffect" => {
                if let Some(id) = goal_str(g, "CombatEffect").or_else(|| goal_str(g, "Effect")) {
                    needs.entry(style).or_default().effects.insert(id);
                }
            }
            _ => {}
        }
    }
    let mut out = vec![];
    let single_group = needs.len() == 1;
    for (style, need) in needs {
        let eligible =
            |s: &AttackStance| style.map_or_else(|| qualifies(skill, s), |id| s.combat_style == id);
        // Strength also has ranged application goals. Only open that style
        // for effect kits, leaving the ordinary XP shortlist untouched.
        let extra;
        let anchors = if style.is_some()
            && !c
                .attack_stances
                .values()
                .any(|s| eligible(s) && qualifies(skill, s))
        {
            extra = combat_presets(c, p, false, eligible);
            &extra[..]
        } else {
            ordinary
        };
        let mut sources = vec![];
        for item in c.items.values() {
            let Some(eq) = &item.capabilities.equipment else {
                continue;
            };
            if eq.can_equip_quantity
                || !eq.consumes_on.is_empty()
                || !p.owned_pool.is_owned(&item.id)
            {
                continue;
            }
            let score = need.score(c, eq);
            if score <= 0. || !evaluate_requirements(&eq.requirements, p, c).is_unlocked() {
                continue;
            }
            for slot in c
                .equipment_slots
                .values()
                .filter(|s| s.fits_type == eq.equipment_type)
            {
                if !matches!(
                    slot.id.as_str(),
                    AMMO | "MelvorBase:RingSlot2" | "MelvorBase:UniqueCombatSlot"
                ) && evaluate_requirements(&slot.unlock_requirements, p, c).is_unlocked()
                {
                    sources.push((score, &slot.id, item, eq));
                }
            }
        }
        sources.sort_by(|a, b| b.0.total_cmp(&a.0));
        // Prefer the equipped anchor, then try an optimized weapon with
        // passive sources only. Reserve room for different required styles.
        let mut tried = false;
        for anchor in anchors {
            let mut kit = anchor.clone();
            let lo = &mut kit.loadout;
            let mut used: BTreeSet<&str> = BTreeSet::new();
            for &(_, slot, item, eq) in &sources {
                if (tried && slot == WEAPON)
                    || used.contains(slot.as_str())
                    || lo.extra_consumables.contains_key(slot)
                    || eq.occupies_slots.iter().any(|s| {
                        s != slot
                            && (used.contains(s.as_str()) || lo.extra_consumables.contains_key(s))
                    })
                {
                    continue;
                }
                let blocking_slots: Vec<String> = lo
                    .equipment
                    .iter()
                    .filter(|(s, id)| {
                        s.as_str() != slot.as_str()
                            && c.items
                                .get(*id)
                                .and_then(|i| i.capabilities.equipment.as_ref())
                                .is_some_and(|e| e.occupies_slots.contains(slot))
                    })
                    .map(|(s, _)| s.clone())
                    .collect();
                if blocking_slots.iter().any(|s| {
                    used.contains(s.as_str())
                        || lo.extra_consumables.contains_key(s)
                        || (tried && s == WEAPON)
                }) {
                    continue;
                }
                if slot == WEAPON
                    && (!stances(c, Some(&item.id))
                        .iter()
                        .filter_map(|id| c.attack_stances.get(id))
                        .any(eligible)
                        || !compatible_ammo(c, lo, item))
                {
                    continue;
                }
                let evicts_weapon = blocking_slots.iter().any(|s| s == WEAPON);
                let fallback_1h = if evicts_weapon {
                    let prev_w_id = lo.equipment.get(WEAPON).map(String::as_str);
                    let mut lo_after = lo.clone();
                    lo_after.equipment.remove(WEAPON);
                    if !lo_after.equipment.contains_key(AMMO)
                        && prev_w_id.is_some_and(|pid| {
                            lo_after.ammo.as_ref().is_some_and(|a| a.item_id == pid)
                        })
                    {
                        lo_after.ammo = None;
                    }
                    let is_valid_1h = |w: &mi2_data::Item| {
                        w.capabilities.equipment.as_ref().is_some_and(|weq| {
                            weq.occupies_slots.iter().all(|os| os == WEAPON)
                                && !weq.occupies_slots.contains(slot)
                        }) && stances(c, Some(&w.id))
                            .iter()
                            .filter_map(|sid| c.attack_stances.get(sid))
                            .any(eligible)
                            && compatible_ammo(c, &lo_after, w)
                    };
                    let found = anchors
                        .iter()
                        .filter_map(|a| a.loadout.equipment.get(WEAPON))
                        .filter_map(|wid| c.items.get(wid))
                        .find(|w| is_valid_1h(w))
                        .or_else(|| {
                            c.items.values().find(|w| {
                                let Some(weq) = w.capabilities.equipment.as_ref() else {
                                    return false;
                                };
                                w.capabilities.weapon.is_some()
                                    && !weq.can_equip_quantity
                                    && weq.consumes_on.is_empty()
                                    && p.owned_pool.is_owned(&w.id)
                                    && evaluate_requirements(&weq.requirements, p, c).is_unlocked()
                                    && is_valid_1h(w)
                            })
                        });
                    if found.is_none()
                        && !stances(c, None)
                            .iter()
                            .filter_map(|sid| c.attack_stances.get(sid))
                            .any(eligible)
                    {
                        continue;
                    }
                    found
                } else {
                    None
                };
                for s in &eq.occupies_slots {
                    if s != slot {
                        lo.equipment.remove(s);
                    }
                }
                let mut evicted_weapon = false;
                for s in &blocking_slots {
                    if let Some(prev_id) = lo.equipment.remove(s)
                        && s == WEAPON
                    {
                        evicted_weapon = true;
                        if !lo.equipment.contains_key(AMMO)
                            && lo.ammo.as_ref().is_some_and(|a| a.item_id == prev_id)
                        {
                            lo.ammo = None;
                        }
                    }
                }
                if evicted_weapon
                    && !lo.equipment.contains_key(WEAPON)
                    && let Some(w) = fallback_1h
                {
                    lo.equipment.insert(WEAPON.to_string(), w.id.clone());
                }
                used.insert(slot.as_str());
                let prev = lo.equipment.insert(slot.clone(), item.id.clone());
                if slot == WEAPON {
                    if let Some(prev_id) = prev.as_deref()
                        && prev_id != item.id
                        && !lo.equipment.contains_key(AMMO)
                        && lo.ammo.as_ref().is_some_and(|a| a.item_id == prev_id)
                    {
                        lo.ammo = None;
                    }
                    if item
                        .capabilities
                        .weapon
                        .as_ref()
                        .and_then(|w| w.required_ammo_type.as_deref())
                        .is_some_and(|req| eq.ammo_type.as_deref() == Some(req))
                    {
                        if let Some(evicted_ammo) = lo.equipment.remove(AMMO) {
                            lo.extra_consumables
                                .retain(|k, c| k != AMMO && c.item_id != evicted_ammo);
                        }
                        lo.extra_consumables.remove(AMMO);
                        let prev_mode = lo
                            .ammo
                            .as_ref()
                            .filter(|a| a.item_id == item.id)
                            .map_or(mi2_data::profile::DepletionMode::Deplete, |a| {
                                a.depletion_mode
                            });
                        lo.ammo = Some(mi2_data::profile::ConsumableSlotConfig::new(
                            item.id.clone(),
                            prev_mode,
                        ));
                    }
                }
            }
            if used.is_empty()
                || !stances(c, lo.equipment.get(WEAPON))
                    .iter()
                    .filter_map(|id| c.attack_stances.get(id))
                    .any(eligible)
            {
                continue;
            }
            kit.is_equipped_baseline = false;
            out.push((kit, style));
            if !single_group || tried {
                break;
            }
            tried = true;
        }
        if out.len() == 2 {
            break;
        }
    }
    out
}

// Do not displace another usable effect weapon with a bow that would
// fail validation. The regular preset path still prices the actual stack.
fn compatible_ammo(c: &GameCatalog, lo: &SkillLoadout, item: &mi2_data::Item) -> bool {
    let Some(required) = item
        .capabilities
        .weapon
        .as_ref()
        .and_then(|w| w.required_ammo_type.as_ref())
    else {
        return true;
    };
    if item
        .capabilities
        .equipment
        .as_ref()
        .and_then(|e| e.ammo_type.as_ref())
        == Some(required)
    {
        return true;
    }
    lo.equipment
        .get(AMMO)
        .or_else(|| {
            lo.ammo
                .as_ref()
                .filter(|a| a.enabled && lo.equipment.get(WEAPON) != Some(&a.item_id))
                .map(|a| &a.item_id)
        })
        .and_then(|id| c.items.get(id))
        .and_then(|i| i.capabilities.equipment.as_ref())
        .and_then(|e| e.ammo_type.as_ref())
        == Some(required)
}
