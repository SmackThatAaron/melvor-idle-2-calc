use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use mi2_data::acquisition::SourceKind;
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{
    RequirementKind, evaluate_requirements, evaluate_requirements_with_lookup,
};
use mi2_data::{GameCatalog, Item};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::iter::{IntoParallelRefIterator, ParallelIterator};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::chain::probes::ProbeBook;
use crate::chain::{
    ChainRequest, ChainTarget, ObjectiveMetric, aggregate_chain_trials, is_gp_currency,
    item_drop_value_gp, item_opportunity_value_gp, resolve_dag_plan_with_probes,
    simulate_chain_trial,
};
use crate::combat::{
    CombatEncounterSummary, CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache,
    simulate_combat_trial_with_config,
};
use crate::passive::{
    PassiveDemand, PassiveTarget, partition_supply_slots, simulate_passive_trial,
};
use crate::runner::{SimError, SimJobToken};
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
};

pub(crate) mod ammo;

const DISABLED_SLOT_IDS: &[&str] = &["MelvorBase:RingSlot2", "MelvorBase:UniqueCombatSlot"];
const MAX_CANDIDATES_PER_SLOT: usize = 12;
const EVAL_SEED: u64 = 0xAE01_2026_0001;

// ==================== Public DTOs (Tauri v2 IPC Ready) ====================

/// Concrete activity or supply-chain context against which Auto-Equip evaluates owned gear.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AutoEquipTarget {
    SkillAction(SkillActionTarget),
    Passive(PassiveTarget),
    Combat(CombatTarget),
    Chain(Box<ChainRequest>),
}

/// Optimization objective for [`auto_equip_best_owned`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutoEquipGoal {
    #[default]
    MaxXpPerHr,
    MaxNetGpPerHr,
    FastestActionSpeed,
    BestCombatSafeAutoEat,
}

/// Single slot change between the player's current loadout and the Auto-Equip recommendation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoEquipSlotDiff {
    pub category: String,
    pub slot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_item_id: Option<String>,
}

/// Result returned by [`crate::runner::SimRunner::auto_equip_best_owned`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AutoEquipResult {
    pub goal: AutoEquipGoal,
    pub skill_id: String,
    pub recommended_loadout: SkillLoadout,
    pub active_set_bonuses: Vec<String>,
    pub slot_diffs: Vec<AutoEquipSlotDiff>,

    pub baseline_xp_per_hr: f64,
    pub baseline_net_gp_per_hr: f64,
    pub baseline_actions_per_hr: f64,
    pub baseline_death_probability: f64,
    pub baseline_lethal_oneshot_warning: bool,

    pub recommended_xp_per_hr: f64,
    pub recommended_net_gp_per_hr: f64,
    pub recommended_actions_per_hr: f64,
    pub recommended_death_probability: f64,
    pub recommended_lethal_oneshot_warning: bool,

    pub delta_xp_per_hr: f64,
    pub delta_net_gp_per_hr: f64,
    pub delta_actions_per_hr: f64,
    pub delta_death_probability: f64,

    pub consumables_modified: bool,
    pub candidates_evaluated: usize,
    pub warnings: Vec<String>,
}

// ==================== Internal Evaluator ====================

#[derive(Debug, Clone, Default)]
struct LoadoutMetrics {
    xp_per_hr: f64,
    net_gp_per_hr: f64,
    actions_per_hr: f64,
    death_probability: f64,
    lethal_oneshot_warning: bool,
    safety_margin_hp: f64,
}

#[derive(Debug, Clone, Default)]
struct ChainEvalContext {
    root_path_key: Option<String>,
    root_item_id: Option<String>,
    root_enemy_id: Option<String>,
}

fn build_encounter_summary_with_cfg(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: Option<&str>,
    cfg: &CombatSimConfig,
) -> Option<CombatEncounterSummary> {
    crate::combat::build_worst_snapshot_and_summary_with_cfg(
        catalog, profile, loadout, enemy_id, area_id, cfg,
    )
    .map(|(_, sum)| sum)
}

fn normalize_loadout_skill_id(skill_id: String) -> String {
    if crate::stats::is_combat_skill(&skill_id) {
        "MelvorBase:Combat".to_string()
    } else {
        skill_id
    }
}

fn target_skill_and_base_loadout(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &AutoEquipTarget,
    cache: Option<&MicroBracketCache>,
    probes: Option<&ProbeBook>,
    token: Option<&SimJobToken>,
) -> Result<(String, SkillLoadout, ChainEvalContext), SimError> {
    match target {
        AutoEquipTarget::SkillAction(st) => {
            let sid = st.skill_id().to_string();
            let lo = profile.loadout_for_skill(&sid);
            Ok((sid, lo, ChainEvalContext::default()))
        }
        AutoEquipTarget::Passive(pt) => {
            let sid = pt.skill_id().to_string();
            let lo = profile.loadout_for_skill(&sid);
            Ok((sid, lo, ChainEvalContext::default()))
        }
        AutoEquipTarget::Combat(ct) => {
            let lo = match ct {
                CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. } => {
                    profile.loadout_for_enemy(eid)
                }
                CombatTarget::Dungeon(_) | CombatTarget::SlayerMaster(_) => {
                    profile.loadout_for_skill("MelvorBase:Combat")
                }
            };
            Ok((
                "MelvorBase:Combat".to_string(),
                lo,
                ChainEvalContext::default(),
            ))
        }
        AutoEquipTarget::Chain(req) => {
            if token.is_some_and(SimJobToken::is_cancelled) {
                return Err(SimError::Cancelled);
            }
            let mut probe_req = (**req).clone();
            probe_req.profile = profile.clone();
            let resolved_plan =
                match resolve_dag_plan_with_probes(catalog, &probe_req, cache, probes) {
                    Ok(plan) => Some(plan),
                    Err(_) if token.is_some_and(SimJobToken::is_cancelled) => {
                        return Err(SimError::Cancelled);
                    }
                    Err(_) => None,
                };
            if token.is_some_and(SimJobToken::is_cancelled) {
                return Err(SimError::Cancelled);
            }
            let raw_sid = req
                .target_skill_id
                .clone()
                .or_else(|| {
                    resolved_plan
                        .as_ref()
                        .and_then(|p| p.target_skill_id.clone())
                })
                .unwrap_or_else(|| "MelvorBase:Combat".to_string());
            let sid = normalize_loadout_skill_id(raw_sid);

            let mut chain_ctx = ChainEvalContext::default();
            if let Some(plan) = &resolved_plan {
                let root = &plan.nodes[plan.root_idx];
                chain_ctx.root_path_key = Some(root.node_path_key.clone());
                chain_ctx.root_item_id = Some(root.item_id.clone());
                if let SourceKind::CombatDrop { enemy_id, .. } = &root.source_kind {
                    chain_ctx.root_enemy_id = Some(enemy_id.clone());
                }
            }
            if chain_ctx.root_enemy_id.is_none()
                && let ChainTarget::Combat(
                    CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. },
                ) = &req.target
            {
                chain_ctx.root_enemy_id = Some(eid.clone());
            }

            let override_lo = chain_ctx
                .root_path_key
                .as_deref()
                .and_then(|k| req.node_overrides.get(k))
                .and_then(|ov| ov.loadout.clone())
                .or_else(|| {
                    chain_ctx
                        .root_item_id
                        .as_deref()
                        .and_then(|k| req.node_overrides.get(k))
                        .and_then(|ov| ov.loadout.clone())
                });

            let lo = if let Some(ov_lo) = override_lo {
                ov_lo
            } else if let Some(eid) = &chain_ctx.root_enemy_id {
                profile.loadout_for_enemy(eid)
            } else {
                profile.loadout_for_skill(&sid)
            };
            Ok((sid, lo, chain_ctx))
        }
    }
}

fn strip_disabled_slots(loadout: &mut SkillLoadout) {
    for &slot in DISABLED_SLOT_IDS {
        loadout.equipment.remove(slot);
        loadout.prayers.remove(slot);
    }
}

/// Remove any baseline/override equipment, ammo, or toolbelt entries whose slot unlock
/// requirements or item equip requirements (`EquipmentComponent.TryEquipItem`) are unmet.
fn sanitize_illegal_loadout_items(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    lookup: &mi2_data::requirements::RequirementLookup,
    loadout: &mut SkillLoadout,
) -> bool {
    let mut removed = false;
    let illegal_eq: Vec<String> = loadout
        .equipment
        .iter()
        .filter_map(|(slot_id, item_id)| {
            let slot_ok = catalog.equipment_slots.get(slot_id).is_none_or(|sd| {
                evaluate_requirements_with_lookup(&sd.unlock_requirements, profile, lookup)
                    .is_unlocked()
            });
            let item_ok = catalog
                .items
                .get(item_id)
                .and_then(|it| it.capabilities.equipment.as_ref())
                .is_none_or(|eq| {
                    evaluate_requirements_with_lookup(&eq.requirements, profile, lookup)
                        .is_unlocked()
                });
            (!slot_ok || !item_ok).then(|| slot_id.clone())
        })
        .collect();
    let mut removed_weapon: Option<String> = None;
    for slot_id in illegal_eq {
        if let Some(item_id) = loadout.equipment.remove(&slot_id) {
            removed = true;
            if slot_id == "MelvorBase:Weapon" {
                removed_weapon = Some(item_id.clone());
            }
            loadout
                .extra_consumables
                .retain(|k, c| k != &slot_id && c.item_id != item_id);
            if (slot_id == "MelvorBase:Ammo" || slot_id == "MelvorBase:Weapon")
                && loadout.ammo.as_ref().is_some_and(|a| a.item_id == item_id)
            {
                loadout.ammo = None;
            }
        }
    }
    if let Some(rem_w) = removed_weapon.as_deref() {
        reconcile_attack_stance(catalog, loadout, &SkillLoadout::default(), Some(rem_w));
    }
    if let Some(ammo) = &loadout.ammo {
        let ammo_ok = catalog
            .items
            .get(&ammo.item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_none_or(|eq| {
                evaluate_requirements_with_lookup(&eq.requirements, profile, lookup).is_unlocked()
            });
        if !ammo_ok {
            loadout.ammo = None;
            loadout.equipment.remove("MelvorBase:Ammo");
            loadout.extra_consumables.remove("MelvorBase:Ammo");
            removed = true;
        }
    }
    if let Some(potion) = &loadout.potion {
        let potion_ok = catalog.items.get(&potion.item_id).is_none_or(|it| {
            it.capabilities.toolbelt.as_ref().is_some_and(|tb| {
                if !evaluate_requirements_with_lookup(&tb.requirements, profile, lookup)
                    .is_unlocked()
                {
                    return false;
                }
                let mut has_matching_slot = false;
                let mut has_unlocked_slot = false;
                for (slot_id, slot_def) in &catalog.toolbelt_slots {
                    if *slot_id == tb.fits_in_slot || slot_def.fits_type == tb.fits_in_slot {
                        has_matching_slot = true;
                        if evaluate_requirements_with_lookup(
                            &slot_def.unlock_requirements,
                            profile,
                            lookup,
                        )
                        .is_unlocked()
                        {
                            has_unlocked_slot = true;
                            break;
                        }
                    }
                }
                !has_matching_slot || has_unlocked_slot
            })
        });
        if !potion_ok {
            let pot_id = potion.item_id.clone();
            loadout.potion = None;
            loadout
                .extra_consumables
                .retain(|_, cfg| cfg.item_id != pot_id);
            removed = true;
        }
    }
    let illegal_tb: Vec<String> = loadout
        .toolbelt
        .iter()
        .filter_map(|(slot_id, item_id)| {
            let slot_ok = catalog.toolbelt_slots.get(slot_id).is_none_or(|sd| {
                evaluate_requirements_with_lookup(&sd.unlock_requirements, profile, lookup)
                    .is_unlocked()
            });
            let item_ok = catalog
                .items
                .get(item_id)
                .and_then(|it| it.capabilities.toolbelt.as_ref())
                .is_none_or(|tb| {
                    evaluate_requirements_with_lookup(&tb.requirements, profile, lookup)
                        .is_unlocked()
                });
            (!slot_ok || !item_ok).then(|| slot_id.clone())
        })
        .collect();
    for slot_id in illegal_tb {
        if let Some(item_id) = loadout.toolbelt.remove(&slot_id) {
            removed = true;
            if loadout
                .extra_consumables
                .get(&slot_id)
                .is_some_and(|c| c.item_id == item_id)
            {
                loadout.extra_consumables.remove(&slot_id);
            }
        }
    }
    removed
}

fn is_potion_toolbelt_entry(catalog: &GameCatalog, slot_id: &str, item_id: &str) -> bool {
    if slot_id.contains("Potion") {
        return true;
    }
    if catalog
        .toolbelt_slots
        .get(slot_id)
        .is_some_and(|sd| sd.fits_type.contains("Potion"))
    {
        return true;
    }
    catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.toolbelt.as_ref())
        .is_some_and(|tb| tb.fits_in_slot.contains("Potion"))
}

pub(crate) fn strip_toolbelt_potion_slots(catalog: &GameCatalog, loadout: &mut SkillLoadout) {
    let potion_slots: Vec<(String, String)> = loadout
        .toolbelt
        .iter()
        .filter(|(s, id)| is_potion_toolbelt_entry(catalog, s, id))
        .map(|(s, id)| (s.clone(), id.clone()))
        .collect();
    for (slot_id, item_id) in potion_slots {
        loadout.toolbelt.remove(&slot_id);
        loadout.extra_consumables.remove(&slot_id);
        loadout
            .extra_consumables
            .retain(|_, cfg| cfg.item_id != item_id);
    }
}

fn weapon_occupies_offhand(catalog: &GameCatalog, item_id: &str) -> bool {
    catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.equipment.as_ref())
        .is_some_and(|eq| eq.occupies_slots.iter().any(|s| s == "MelvorBase:Offhand"))
}

pub(crate) fn reconcile_attack_stance(
    catalog: &GameCatalog,
    loadout: &mut SkillLoadout,
    base_loadout: &SkillLoadout,
    prev_weapon_id: Option<&str>,
) {
    let weapon_id = loadout
        .equipment
        .get("MelvorBase:Weapon")
        .map(String::as_str);
    let weapon_type_id = match weapon_id {
        Some(wid) => catalog
            .items
            .get(wid)
            .and_then(|it| it.capabilities.weapon.as_ref())
            .map(|wp| wp.weapon_type.as_str()),
        // Unarmed (e.g. off-hand evicted a 2H weapon) falls back to Melee, matching combat/tick.rs.
        None => Some("MelvorBase:Melee"),
    };
    if let Some(wt_id) = weapon_type_id {
        if let Some(wt) = catalog.weapon_types.get(wt_id) {
            if !wt.stances.is_empty()
                && !loadout
                    .attack_stance
                    .as_ref()
                    .is_some_and(|st| wt.stances.iter().any(|s| s == st))
            {
                loadout.attack_stance = base_loadout
                    .attack_stance
                    .as_ref()
                    .filter(|st| wt.stances.iter().any(|s| s == *st))
                    .cloned()
                    .or_else(|| wt.stances.first().cloned());
            }
        } else if prev_weapon_id != weapon_id {
            loadout.attack_stance = None;
        }
    }
}

fn is_self_ammo_thrown_weapon(item: &Item) -> bool {
    item.capabilities
        .weapon
        .as_ref()
        .and_then(|w| w.required_ammo_type.as_deref())
        .is_some_and(|req| {
            item.capabilities
                .equipment
                .as_ref()
                .and_then(|eq| eq.ammo_type.as_deref())
                == Some(req)
        })
}

pub(crate) fn equip_item_safely(
    catalog: &GameCatalog,
    loadout: &mut SkillLoadout,
    slot_id: &str,
    item_id: &str,
    base_loadout: &SkillLoadout,
) {
    if DISABLED_SLOT_IDS.contains(&slot_id) {
        return;
    }
    let prev_weapon = loadout.equipment.get("MelvorBase:Weapon").cloned();
    let mut weapon_changed = slot_id == "MelvorBase:Weapon";
    let is_self_ammo_thrown = slot_id == "MelvorBase:Weapon"
        && catalog
            .items
            .get(item_id)
            .is_some_and(is_self_ammo_thrown_weapon);

    // Remove any currently equipped item whose occupies_slots covers `slot_id`
    let conflicting_slots: Vec<String> = loadout
        .equipment
        .iter()
        .filter_map(|(s, id)| {
            if s == slot_id {
                return None;
            }
            let eq = catalog.items.get(id)?.capabilities.equipment.as_ref()?;
            if eq.occupies_slots.iter().any(|occ| occ == slot_id) {
                Some(s.clone())
            } else {
                None
            }
        })
        .collect();
    for s in conflicting_slots {
        if s == "MelvorBase:Weapon" {
            weapon_changed = true;
        }
        if let Some(evicted) = loadout.equipment.remove(&s) {
            loadout
                .extra_consumables
                .retain(|k, c| k != &s && c.item_id != evicted);
        }
        if s == "MelvorBase:Ammo" {
            loadout.ammo = None;
        }
    }

    // Clear secondary slots occupied by this new item (e.g. 2H weapon clearing Offhand)
    if let Some(eq) = catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.equipment.as_ref())
    {
        for occ in &eq.occupies_slots {
            if occ != slot_id {
                if occ == "MelvorBase:Weapon" {
                    weapon_changed = true;
                }
                if let Some(evicted) = loadout.equipment.remove(occ) {
                    loadout
                        .extra_consumables
                        .retain(|k, c| k != occ && c.item_id != evicted);
                }
                if occ == "MelvorBase:Ammo" {
                    loadout.ammo = None;
                }
            }
        }
    }

    // Equipping any self-ammo thrown weapon (regardless of `occupies_slots`, e.g.
    // MeteoriteJavelin / RefinedMeteoriteJavelin) unconditionally clears the Ammo slot.
    if is_self_ammo_thrown {
        if let Some(evicted_ammo) = loadout.equipment.remove("MelvorBase:Ammo") {
            loadout
                .extra_consumables
                .retain(|k, c| k != "MelvorBase:Ammo" && c.item_id != evicted_ammo);
        }
        loadout.extra_consumables.remove("MelvorBase:Ammo");
    }

    // Symmetrically, equipping explicit `"MelvorBase:Ammo"` evicts any self-ammo thrown
    // weapon currently in `"MelvorBase:Weapon"` so weapon + ammo bonuses never stack.
    if slot_id == "MelvorBase:Ammo"
        && let Some(cur_w) = loadout.equipment.get("MelvorBase:Weapon")
        && catalog
            .items
            .get(cur_w)
            .is_some_and(is_self_ammo_thrown_weapon)
    {
        if let Some(evicted_w) = loadout.equipment.remove("MelvorBase:Weapon") {
            loadout
                .extra_consumables
                .retain(|k, c| k != "MelvorBase:Weapon" && c.item_id != evicted_w);
        }
        weapon_changed = true;
    }

    let prev_item = loadout
        .equipment
        .insert(slot_id.to_string(), item_id.to_string());

    // Keep `loadout.attack_stance` valid and clear stale self-ammo `loadout.ammo`
    // whenever the weapon slot changes or is evicted.
    if weapon_changed {
        reconcile_attack_stance(catalog, loadout, base_loadout, prev_weapon.as_deref());
        if let Some(pw) = prev_weapon.as_deref()
            && loadout
                .equipment
                .get("MelvorBase:Weapon")
                .map(String::as_str)
                != Some(pw)
            && !loadout.equipment.contains_key("MelvorBase:Ammo")
            && loadout.ammo.as_ref().is_some_and(|a| a.item_id == pw)
        {
            loadout.ammo = None;
        }
    }

    // Keep `loadout.ammo` strictly synchronized when `"MelvorBase:Ammo"` or a self-ammo thrown weapon changes
    if slot_id == "MelvorBase:Ammo" {
        let prev_cfg = loadout
            .ammo
            .as_ref()
            .filter(|a| a.item_id == item_id && a.enabled)
            .or_else(|| {
                base_loadout
                    .ammo
                    .as_ref()
                    .filter(|a| a.item_id == item_id && a.enabled)
            })
            .or_else(|| {
                loadout
                    .extra_consumables
                    .get(slot_id)
                    .filter(|c| c.item_id == item_id && c.enabled)
            })
            .or_else(|| {
                base_loadout
                    .extra_consumables
                    .get(slot_id)
                    .filter(|c| c.item_id == item_id && c.enabled)
            })
            .or_else(|| {
                base_loadout
                    .extra_consumables
                    .values()
                    .find(|c| c.item_id == item_id && c.enabled)
            });
        let mut cfg = ConsumableSlotConfig::new(
            item_id.to_string(),
            prev_cfg.map_or(DepletionMode::Deplete, |a| a.depletion_mode),
        );
        cfg.quantity_override = prev_cfg.and_then(|a| a.quantity_override);
        if let Some(prev_id) = prev_item.as_deref()
            && prev_id != item_id
        {
            loadout
                .extra_consumables
                .retain(|k, c| k != slot_id && c.item_id != prev_id);
        }
        loadout.ammo = Some(cfg);
    } else {
        // Sync stackable consumable equipment (non-ammo) with `extra_consumables`
        if let Some(prev_id) = prev_item
            && prev_id != item_id
        {
            loadout
                .extra_consumables
                .retain(|k, c| k != slot_id && c.item_id != prev_id);
        }
        if is_self_ammo_thrown {
            let prev_cfg = loadout
                .ammo
                .as_ref()
                .filter(|a| a.item_id == item_id && a.enabled)
                .or_else(|| {
                    base_loadout
                        .ammo
                        .as_ref()
                        .filter(|a| a.item_id == item_id && a.enabled)
                })
                .or_else(|| {
                    loadout
                        .extra_consumables
                        .get(slot_id)
                        .filter(|c| c.item_id == item_id && c.enabled)
                })
                .or_else(|| {
                    base_loadout
                        .extra_consumables
                        .get(slot_id)
                        .filter(|c| c.item_id == item_id && c.enabled)
                })
                .or_else(|| {
                    base_loadout
                        .extra_consumables
                        .values()
                        .find(|c| c.item_id == item_id && c.enabled)
                });
            let mut cfg = ConsumableSlotConfig::new(
                item_id.to_string(),
                prev_cfg.map_or(DepletionMode::Deplete, |c| c.depletion_mode),
            );
            cfg.quantity_override = prev_cfg.and_then(|c| c.quantity_override);
            loadout.ammo = Some(cfg.clone());
            loadout.extra_consumables.insert(slot_id.to_string(), cfg);
        } else if let Some(item) = catalog.items.get(item_id)
            && is_consumable_equipment(item)
        {
            let prev_cfg = loadout
                .extra_consumables
                .get(slot_id)
                .filter(|c| c.item_id == item_id && c.enabled)
                .or_else(|| {
                    base_loadout
                        .extra_consumables
                        .get(slot_id)
                        .filter(|c| c.item_id == item_id && c.enabled)
                })
                .or_else(|| {
                    base_loadout
                        .extra_consumables
                        .values()
                        .find(|c| c.item_id == item_id && c.enabled)
                });
            let mut cfg = ConsumableSlotConfig::new(
                item_id.to_string(),
                prev_cfg.map_or(DepletionMode::Deplete, |c| c.depletion_mode),
            );
            cfg.quantity_override = prev_cfg.and_then(|c| c.quantity_override);
            loadout.extra_consumables.insert(slot_id.to_string(), cfg);
        }
    }
}

pub(crate) fn equip_toolbelt_safely(
    catalog: &GameCatalog,
    loadout: &mut SkillLoadout,
    slot_id: &str,
    item_id: &str,
    base_loadout: &SkillLoadout,
) {
    let prev_item = loadout
        .toolbelt
        .insert(slot_id.to_string(), item_id.to_string());
    if let Some(prev_id) = prev_item
        && prev_id != item_id
    {
        loadout
            .extra_consumables
            .retain(|k, c| k != slot_id && c.item_id != prev_id);
    }
    if let Some(item) = catalog.items.get(item_id)
        && is_consumable_toolbelt(item, slot_id)
    {
        let prev_cfg = loadout
            .extra_consumables
            .get(slot_id)
            .filter(|c| c.item_id == item_id)
            .or_else(|| {
                base_loadout
                    .extra_consumables
                    .get(slot_id)
                    .filter(|c| c.item_id == item_id)
            })
            .or_else(|| {
                base_loadout
                    .extra_consumables
                    .values()
                    .find(|c| c.item_id == item_id)
            });
        let mut cfg = ConsumableSlotConfig::new(
            item_id.to_string(),
            prev_cfg.map_or(DepletionMode::Deplete, |c| c.depletion_mode),
        );
        cfg.quantity_override = prev_cfg.and_then(|c| c.quantity_override);
        loadout.extra_consumables.insert(slot_id.to_string(), cfg);
    } else {
        loadout.extra_consumables.remove(slot_id);
    }
}

fn is_consumable_equipment(item: &Item) -> bool {
    let Some(eq) = &item.capabilities.equipment else {
        return false;
    };
    eq.ammo_type.is_some() || (eq.can_equip_quantity && !eq.consumes_on.is_empty())
}

fn is_consumable_toolbelt(item: &Item, slot_id: &str) -> bool {
    let Some(tb) = &item.capabilities.toolbelt else {
        return false;
    };
    slot_id.contains("Potion")
        || tb.fits_in_slot.contains("Potion")
        || (tb.can_equip_quantity && !tb.consumes_on.is_empty())
}

/// Heuristic relevance score to pre-rank large owned item pools (> 12 items per slot) while
/// always preserving all owned Equipment Set Bonus pieces.
fn quick_item_heuristic(item: &Item, goal: AutoEquipGoal) -> f64 {
    let mut score = 0.0;
    if let Some(eq) = &item.capabilities.equipment {
        let armour = eq
            .stats
            .stats
            .get("MelvorBase:Armour")
            .copied()
            .unwrap_or(0.0);
        let ward = eq
            .stats
            .stats
            .get("MelvorBase:MaximumWard")
            .copied()
            .unwrap_or(0.0);
        let str_b = eq
            .stats
            .stats
            .get("MelvorBase:MeleeStrengthBonus")
            .copied()
            .unwrap_or(0.0)
            + eq.stats
                .stats
                .get("MelvorBase:RangedStrengthBonus")
                .copied()
                .unwrap_or(0.0)
            + eq.stats
                .stats
                .get("MelvorBase:MagicDamageBonus")
                .copied()
                .unwrap_or(0.0)
                * 100.0;
        let prot: f64 = eq.stats.protection_ratings.values().sum();
        let pwr: f64 = eq.stats.power_ratings.values().sum();
        let mod_cnt = eq
            .bonuses
            .as_ref()
            .map_or(0.0, |b| (b.global.len() + b.component.len()) as f64);
        score += match goal {
            AutoEquipGoal::BestCombatSafeAutoEat => {
                armour * 3.0 + prot * 2.5 + ward + str_b + pwr + mod_cnt * 10.0
            }
            _ => str_b * 2.0 + pwr + armour + mod_cnt * 15.0,
        };
    }
    if let Some(tb) = &item.capabilities.toolbelt
        && let Some(bon) = &tb.bonuses
    {
        for g in &bon.global {
            score += g.value.abs() * 100.0;
        }
        for c in &bon.component {
            score += c.value.abs() * 100.0;
        }
    }
    score
}

fn quick_defense_heuristic(item: &Item) -> f64 {
    let Some(eq) = &item.capabilities.equipment else {
        return 0.0;
    };
    let mut s = eq
        .stats
        .stats
        .get("MelvorBase:Armour")
        .copied()
        .unwrap_or(0.0)
        * 2.0
        + eq.stats.protection_ratings.values().sum::<f64>() * 3.0
        + eq.stats
            .stats
            .get("MelvorBase:MaximumWard")
            .copied()
            .unwrap_or(0.0);
    if let Some(bon) = &eq.bonuses {
        for c in &bon.component {
            if c.stat.name.contains("Armour")
                || c.stat.name.contains("Resistance")
                || c.stat.name.contains("Hitpoints")
                || c.stat.name.contains("AutoEat")
            {
                s += c.value.abs() * 50.0;
            }
        }
    }
    s
}

fn active_set_bonuses_for_loadout(
    catalog: &GameCatalog,
    skill_id: &str,
    loadout: &SkillLoadout,
) -> Vec<String> {
    let eq_items: BTreeSet<&str> = loadout.equipment.values().map(String::as_str).collect();
    let mut tb_items_by_skill: BTreeMap<Option<&str>, BTreeSet<&str>> = BTreeMap::new();
    for (slot_id, item_id) in &loadout.toolbelt {
        let slot_skill = catalog
            .toolbelt_slots
            .get(slot_id)
            .and_then(|s| s.skill_id.as_deref())
            .or(Some(skill_id));
        tb_items_by_skill
            .entry(slot_skill)
            .or_default()
            .insert(item_id.as_str());
    }
    if let Some(p) = loadout.potion.as_ref().filter(|p| p.enabled)
        && let Some(item) = catalog.items.get(&p.item_id)
        && let Some(tb) = &item.capabilities.toolbelt
    {
        let matched_slot = catalog
            .toolbelt_slots
            .values()
            .filter(|s| s.fits_type == tb.fits_in_slot || s.id == tb.fits_in_slot)
            .min_by_key(|s| {
                if s.skill_id.as_deref() == Some(skill_id) {
                    0
                } else {
                    1
                }
            });
        let slot_skill = matched_slot
            .and_then(|s| s.skill_id.as_deref())
            .or(Some(skill_id));
        tb_items_by_skill
            .entry(slot_skill)
            .or_default()
            .insert(p.item_id.as_str());
    }
    for (slot_id, ec) in &loadout.extra_consumables {
        if !ec.enabled {
            continue;
        }
        if catalog
            .items
            .get(&ec.item_id)
            .and_then(|i| i.capabilities.toolbelt.as_ref())
            .is_some()
        {
            let slot_skill = catalog
                .toolbelt_slots
                .get(slot_id)
                .and_then(|s| s.skill_id.as_deref())
                .or(Some(skill_id));
            tb_items_by_skill
                .entry(slot_skill)
                .or_default()
                .insert(ec.item_id.as_str());
        }
    }

    let mut active = Vec::new();
    for set in catalog.equipment_set_bonuses.values() {
        let applies_to_equipment = set.applies_to.is_empty()
            || set
                .applies_to
                .iter()
                .any(|c| c.entity == "MelvorBase:Combat" && c.component == "Equipment");
        let eq_cnt = if applies_to_equipment {
            set.items
                .iter()
                .filter(|id| eq_items.contains(id.as_str()))
                .count() as u32
        } else {
            0
        };
        let tb_cnt = tb_items_by_skill
            .iter()
            .filter(|(skill_opt, _)| {
                set.applies_to.is_empty()
                    || skill_opt.is_some_and(|skill| {
                        set.applies_to
                            .iter()
                            .any(|c| c.entity == skill && c.component == "Toolbelt")
                    })
            })
            .map(|(_, items)| {
                set.items
                    .iter()
                    .filter(|id| items.contains(id.as_str()))
                    .count() as u32
            })
            .max()
            .unwrap_or(0);
        if set
            .bonuses
            .iter()
            .any(|t| eq_cnt >= t.item_count || tb_cnt >= t.item_count)
        {
            active.push(set.id.clone());
        }
    }
    active
}

/// Canonical total-order projection for `f64` metrics:
/// - `NaN` is normalized to `-inf`
/// - Finite values in `[-1e18, 1e18]` are quantized to micro-units (`1e-6`)
/// - Values outside `[-1e18, 1e18]` fall back to exact `f64::total_cmp`
///
/// Because this is a pure key projection into a totally ordered domain, `Ord` is strictly
/// reflexive, antisymmetric, and transitive (guaranteed never to panic in `slice::sort_by`).
#[derive(Debug, Clone, Copy)]
enum MetricKey {
    NegInf,
    LargeNeg(f64),
    Quantized(i128),
    LargePos(f64),
    PosInf,
}

impl MetricKey {
    fn from_f64(v: f64) -> Self {
        const MAX_QUANT: f64 = 1e18;
        if v.is_nan() || (v.is_infinite() && v.is_sign_negative()) {
            Self::NegInf
        } else if v.is_infinite() {
            Self::PosInf
        } else if v < -MAX_QUANT {
            Self::LargeNeg(v)
        } else if v > MAX_QUANT {
            Self::LargePos(v)
        } else {
            Self::Quantized((v * 1e6).round() as i128)
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::NegInf => 0,
            Self::LargeNeg(_) => 1,
            Self::Quantized(_) => 2,
            Self::LargePos(_) => 3,
            Self::PosInf => 4,
        }
    }
}

impl PartialEq for MetricKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for MetricKey {}

impl PartialOrd for MetricKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for MetricKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank()
            .cmp(&other.rank())
            .then_with(|| match (*self, *other) {
                (Self::Quantized(a), Self::Quantized(b)) => a.cmp(&b),
                (Self::LargeNeg(a), Self::LargeNeg(b)) | (Self::LargePos(a), Self::LargePos(b)) => {
                    a.total_cmp(&b)
                }
                _ => Ordering::Equal,
            })
    }
}

fn survival_factor(m: &LoadoutMetrics) -> f64 {
    let dp = if m.death_probability.is_finite() {
        m.death_probability.clamp(0.0, 1.0)
    } else {
        1.0
    };
    (1.0 - dp).clamp(0.0, 1.0)
}

fn survival_weighted_gp(m: &LoadoutMetrics) -> f64 {
    let gp = if m.net_gp_per_hr.is_finite() {
        m.net_gp_per_hr
    } else {
        f64::NEG_INFINITY
    };
    let s = survival_factor(m);
    if gp >= 0.0 { gp * s } else { gp }
}

/// Strict total-order comparator for [`LoadoutMetrics`]: `Ordering::Greater` means `a` is strictly
/// better than `b` for `goal`.
fn cmp_metrics_total(goal: AutoEquipGoal, a: &LoadoutMetrics, b: &LoadoutMetrics) -> Ordering {
    match goal {
        AutoEquipGoal::BestCombatSafeAutoEat => {
            let a_safe = a.death_probability == 0.0 && !a.lethal_oneshot_warning;
            let b_safe = b.death_probability == 0.0 && !b.lethal_oneshot_warning;
            a_safe
                .cmp(&b_safe)
                .then_with(|| {
                    // Lower death probability is better (invert comparison)
                    MetricKey::from_f64(-a.death_probability)
                        .cmp(&MetricKey::from_f64(-b.death_probability))
                })
                .then_with(|| {
                    if !a_safe {
                        MetricKey::from_f64(a.safety_margin_hp)
                            .cmp(&MetricKey::from_f64(b.safety_margin_hp))
                    } else {
                        Ordering::Equal
                    }
                })
                .then_with(|| {
                    MetricKey::from_f64(a.actions_per_hr)
                        .cmp(&MetricKey::from_f64(b.actions_per_hr))
                })
                .then_with(|| {
                    MetricKey::from_f64(a.xp_per_hr).cmp(&MetricKey::from_f64(b.xp_per_hr))
                })
                .then_with(|| {
                    MetricKey::from_f64(a.net_gp_per_hr).cmp(&MetricKey::from_f64(b.net_gp_per_hr))
                })
        }
        AutoEquipGoal::MaxXpPerHr => {
            let a_surv = survival_factor(a);
            let b_surv = survival_factor(b);
            (a_surv > 0.0)
                .cmp(&(b_surv > 0.0))
                .then_with(|| {
                    MetricKey::from_f64(a.xp_per_hr * a_surv)
                        .cmp(&MetricKey::from_f64(b.xp_per_hr * b_surv))
                })
                .then_with(|| {
                    MetricKey::from_f64(survival_weighted_gp(a))
                        .cmp(&MetricKey::from_f64(survival_weighted_gp(b)))
                })
                .then_with(|| {
                    MetricKey::from_f64(-a.death_probability)
                        .cmp(&MetricKey::from_f64(-b.death_probability))
                })
                .then_with(|| {
                    MetricKey::from_f64(a.xp_per_hr).cmp(&MetricKey::from_f64(b.xp_per_hr))
                })
        }
        AutoEquipGoal::MaxNetGpPerHr => {
            let a_surv = survival_factor(a);
            let b_surv = survival_factor(b);
            (a_surv > 0.0)
                .cmp(&(b_surv > 0.0))
                .then_with(|| {
                    MetricKey::from_f64(survival_weighted_gp(a))
                        .cmp(&MetricKey::from_f64(survival_weighted_gp(b)))
                })
                .then_with(|| {
                    MetricKey::from_f64(a.xp_per_hr * a_surv)
                        .cmp(&MetricKey::from_f64(b.xp_per_hr * b_surv))
                })
                .then_with(|| {
                    MetricKey::from_f64(-a.death_probability)
                        .cmp(&MetricKey::from_f64(-b.death_probability))
                })
                .then_with(|| {
                    MetricKey::from_f64(a.net_gp_per_hr).cmp(&MetricKey::from_f64(b.net_gp_per_hr))
                })
        }
        AutoEquipGoal::FastestActionSpeed => {
            let a_surv = survival_factor(a);
            let b_surv = survival_factor(b);
            (a_surv > 0.0)
                .cmp(&(b_surv > 0.0))
                .then_with(|| {
                    MetricKey::from_f64(a.actions_per_hr * a_surv)
                        .cmp(&MetricKey::from_f64(b.actions_per_hr * b_surv))
                })
                .then_with(|| {
                    MetricKey::from_f64(a.xp_per_hr * a_surv)
                        .cmp(&MetricKey::from_f64(b.xp_per_hr * b_surv))
                })
                .then_with(|| {
                    MetricKey::from_f64(-a.death_probability)
                        .cmp(&MetricKey::from_f64(-b.death_probability))
                })
                .then_with(|| {
                    MetricKey::from_f64(a.actions_per_hr)
                        .cmp(&MetricKey::from_f64(b.actions_per_hr))
                })
        }
    }
}

fn is_better_metrics(goal: AutoEquipGoal, cand: &LoadoutMetrics, best: &LoadoutMetrics) -> bool {
    cmp_metrics_total(goal, cand, best) == Ordering::Greater
}

struct EvalCache {
    memo: FxHashMap<u64, Vec<(SkillLoadout, usize, LoadoutMetrics)>>,
    scratch_profile: Option<PlayerProfile>,
    slayer_blocked: Option<BTreeSet<String>>,
}

impl EvalCache {
    fn new(catalog: &GameCatalog, profile: &PlayerProfile, target: &AutoEquipTarget) -> Self {
        let slayer_blocked = if let AutoEquipTarget::Combat(CombatTarget::SlayerMaster(mid)) =
            target
            && let Some(master) = catalog.slayer_masters.get(mid)
        {
            let master_cfg = profile.slayer_preferences.masters.get(mid);
            let blocked_list = master_cfg.map(|m| &m.blocked_enemies);
            let max_blocks = if master.block_slots.is_empty() {
                blocked_list.map_or(0, BTreeSet::len)
            } else {
                master
                    .block_slots
                    .iter()
                    .filter(|slot| {
                        slot.unlock_requirements.is_empty()
                            || evaluate_requirements(&slot.unlock_requirements, profile, catalog)
                                .is_unlocked()
                    })
                    .count()
            };
            let master_area_enemies: BTreeSet<&str> = master
                .areas
                .iter()
                .filter_map(|aid| catalog.combat_areas.get(aid))
                .flat_map(|area| area.enemies.iter().map(String::as_str))
                .collect();
            let mut blocked_effective: BTreeSet<String> = BTreeSet::new();
            for eid in blocked_list.into_iter().flatten() {
                if !master_area_enemies.contains(eid.as_str()) {
                    continue;
                }
                if blocked_effective.len() < max_blocks {
                    blocked_effective.insert(eid.clone());
                }
            }
            Some(blocked_effective)
        } else {
            None
        };
        let needs_scratch = matches!(
            target,
            AutoEquipTarget::Combat(CombatTarget::SlayerMaster(_))
        );
        Self {
            memo: FxHashMap::default(),
            scratch_profile: needs_scratch.then(|| profile.clone()),
            slayer_blocked,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        target: &AutoEquipTarget,
        skill_id: &str,
        chain_ctx: &ChainEvalContext,
        loadout: &SkillLoadout,
        trials: usize,
        cache: Option<&MicroBracketCache>,
        probes: Option<&ProbeBook>,
    ) -> LoadoutMetrics {
        let key_trials = if matches!(target, AutoEquipTarget::Passive(_)) {
            0
        } else {
            trials
        };
        let h = {
            use std::hash::Hasher;
            let mut hasher = rustc_hash::FxHasher::default();
            crate::chain::probes::hash_loadout_bucket(loadout, &mut hasher);
            hasher.finish() ^ (key_trials as u64).rotate_left(19)
        };
        if let Some(bucket) = self.memo.get(&h)
            && let Some((_, _, m)) = bucket
                .iter()
                .find(|(lo, t, _)| *t == key_trials && lo == loadout)
        {
            return m.clone();
        }
        let m = evaluate_loadout_for_target(
            catalog,
            profile,
            target,
            skill_id,
            chain_ctx,
            loadout,
            trials,
            cache,
            probes,
            self.scratch_profile.as_mut(),
            self.slayer_blocked.as_ref(),
        );
        self.memo
            .entry(h)
            .or_default()
            .push((loadout.clone(), key_trials, m.clone()));
        m
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_batch(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        target: &AutoEquipTarget,
        skill_id: &str,
        chain_ctx: &ChainEvalContext,
        loadouts: &[SkillLoadout],
        trials: usize,
        cache: Option<&MicroBracketCache>,
        probes: Option<&ProbeBook>,
        token: Option<&SimJobToken>,
    ) -> Result<Vec<LoadoutMetrics>, SimError> {
        if self.scratch_profile.is_some() || loadouts.len() <= 1 {
            let mut out = Vec::with_capacity(loadouts.len());
            for lo in loadouts {
                if token.is_some_and(SimJobToken::is_cancelled) {
                    return Err(SimError::Cancelled);
                }
                out.push(self.evaluate(
                    catalog, profile, target, skill_id, chain_ctx, lo, trials, cache, probes,
                ));
            }
            return Ok(out);
        }
        let key_trials = if matches!(target, AutoEquipTarget::Passive(_)) {
            0
        } else {
            trials
        };
        let hash_lo = |lo: &SkillLoadout| {
            use std::hash::Hasher;
            let mut hasher = rustc_hash::FxHasher::default();
            crate::chain::probes::hash_loadout_bucket(lo, &mut hasher);
            hasher.finish() ^ (key_trials as u64).rotate_left(19)
        };
        let mut results: Vec<Option<LoadoutMetrics>> = vec![None; loadouts.len()];
        let mut miss_reps: Vec<(usize, u64)> = Vec::new();
        let mut miss_map: Vec<(usize, usize)> = Vec::new();
        let mut seen_misses: FxHashMap<u64, Vec<(usize, usize)>> = FxHashMap::default();
        for (idx, lo) in loadouts.iter().enumerate() {
            let h = hash_lo(lo);
            if let Some(bucket) = self.memo.get(&h)
                && let Some((_, _, m)) = bucket.iter().find(|(k, t, _)| *t == key_trials && k == lo)
            {
                results[idx] = Some(m.clone());
                continue;
            }
            if let Some(bucket) = seen_misses.get(&h)
                && let Some(&(rep_pos, _)) = bucket
                    .iter()
                    .find(|&&(_, rep_idx)| &loadouts[rep_idx] == lo)
            {
                miss_map.push((idx, rep_pos));
                continue;
            }
            let rep_pos = miss_reps.len();
            miss_reps.push((idx, h));
            miss_map.push((idx, rep_pos));
            seen_misses.entry(h).or_default().push((rep_pos, idx));
        }
        let computed: Vec<Option<LoadoutMetrics>> = if miss_reps.len() >= 2 {
            miss_reps
                .par_iter()
                .map(|&(idx, _)| {
                    if token.is_some_and(SimJobToken::is_cancelled) {
                        return None;
                    }
                    Some(evaluate_loadout_for_target(
                        catalog,
                        profile,
                        target,
                        skill_id,
                        chain_ctx,
                        &loadouts[idx],
                        trials,
                        cache,
                        probes,
                        None,
                        self.slayer_blocked.as_ref(),
                    ))
                })
                .collect()
        } else {
            miss_reps
                .iter()
                .map(|&(idx, _)| {
                    if token.is_some_and(SimJobToken::is_cancelled) {
                        return None;
                    }
                    Some(evaluate_loadout_for_target(
                        catalog,
                        profile,
                        target,
                        skill_id,
                        chain_ctx,
                        &loadouts[idx],
                        trials,
                        cache,
                        probes,
                        None,
                        self.slayer_blocked.as_ref(),
                    ))
                })
                .collect()
        };
        if token.is_some_and(SimJobToken::is_cancelled) {
            return Err(SimError::Cancelled);
        }
        let mut unwrapped: Vec<LoadoutMetrics> = Vec::with_capacity(computed.len());
        for (c, &(idx, h)) in computed.into_iter().zip(&miss_reps) {
            let m = c.ok_or(SimError::Cancelled)?;
            self.memo
                .entry(h)
                .or_default()
                .push((loadouts[idx].clone(), key_trials, m.clone()));
            unwrapped.push(m);
        }
        for (idx, rep_pos) in miss_map {
            results[idx] = Some(unwrapped[rep_pos].clone());
        }
        Ok(results.into_iter().map(Option::unwrap).collect())
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_loadout_for_target(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &AutoEquipTarget,
    skill_id: &str,
    chain_ctx: &ChainEvalContext,
    loadout: &SkillLoadout,
    trials: usize,
    cache: Option<&MicroBracketCache>,
    probes: Option<&ProbeBook>,
    scratch_profile: Option<&mut PlayerProfile>,
    precomputed_blocked: Option<&BTreeSet<String>>,
) -> LoadoutMetrics {
    match target {
        AutoEquipTarget::Combat(ct) => {
            let cfg = CombatSimConfig {
                fresh_slayer_tasks: true,
                progression_mode: ProgressionMode::FrozenSnapshot,
                stop_on_death: true,
                max_duration_hours: match ct {
                    CombatTarget::Dungeon(_) => 0.5,
                    CombatTarget::SlayerMaster(_) => 0.35,
                    _ => 0.25,
                },
                time_weather: Some(profile.time_weather.clone()),
                // Never waste 64 encounters warming up MicroBracketCache on throwaway gear swaps
                populate_bracket_cache: false,
                collect_stat_provenance: false,
                ..CombatSimConfig::default()
            };

            // Analytical fast-path for inner gear-search iterations (`trials <= 4`) on Enemies &
            // Dungeons: fuses safety checks and exact 1:1 `CombatEncounterSummary` metrics into a
            // single snapshot build per unique `(enemy_id, area_id)` (~2x+ faster, bit-for-bit identical).
            if trials <= 4 && !matches!(ct, CombatTarget::SlayerMaster(_)) {
                return analytical_combat_loadout_metrics(catalog, profile, loadout, ct, &cfg);
            }

            // 1. Exact analytical Auto-Eat safety check (instant!)
            let mut analytical_lethal = false;
            let mut worst_safety_margin = f64::INFINITY;

            match ct {
                CombatTarget::Enemy(eid) => {
                    if let Some(sum) =
                        build_encounter_summary_with_cfg(catalog, profile, loadout, eid, None, &cfg)
                    {
                        analytical_lethal |= sum.lethal_oneshot_warning;
                        worst_safety_margin = worst_safety_margin
                            .min(sum.auto_eat_safe_max_hit - sum.enemy_worst_case_hit as f64);
                    }
                }
                CombatTarget::EnemyInArea { enemy_id, area_id } => {
                    if let Some(sum) = build_encounter_summary_with_cfg(
                        catalog,
                        profile,
                        loadout,
                        enemy_id,
                        Some(area_id),
                        &cfg,
                    ) {
                        analytical_lethal |= sum.lethal_oneshot_warning;
                        worst_safety_margin = worst_safety_margin
                            .min(sum.auto_eat_safe_max_hit - sum.enemy_worst_case_hit as f64);
                    }
                }
                CombatTarget::Dungeon(did) => {
                    if let Some(d) = catalog.dungeons.get(did) {
                        let mut seen = BTreeSet::new();
                        for wave in &d.waves {
                            for we in &wave.enemies {
                                if !seen.insert(we.enemy_id.as_str()) {
                                    continue;
                                }
                                if let Some(sum) = build_encounter_summary_with_cfg(
                                    catalog,
                                    profile,
                                    loadout,
                                    &we.enemy_id,
                                    Some(did),
                                    &cfg,
                                ) {
                                    analytical_lethal |= sum.lethal_oneshot_warning;
                                    worst_safety_margin = worst_safety_margin.min(
                                        sum.auto_eat_safe_max_hit - sum.enemy_worst_case_hit as f64,
                                    );
                                }
                            }
                        }
                    }
                }
                CombatTarget::SlayerMaster(mid) => {
                    if let Some(master) = catalog.slayer_masters.get(mid) {
                        let owned_blocked;
                        let blocked_effective = if let Some(b) = precomputed_blocked {
                            b
                        } else {
                            let master_cfg = profile.slayer_preferences.masters.get(mid);
                            let blocked_list = master_cfg.map(|m| &m.blocked_enemies);
                            let max_blocks = if master.block_slots.is_empty() {
                                blocked_list.map_or(0, BTreeSet::len)
                            } else {
                                master
                                    .block_slots
                                    .iter()
                                    .filter(|slot| {
                                        slot.unlock_requirements.is_empty()
                                            || evaluate_requirements(
                                                &slot.unlock_requirements,
                                                profile,
                                                catalog,
                                            )
                                            .is_unlocked()
                                    })
                                    .count()
                            };
                            let master_area_enemies: BTreeSet<&str> = master
                                .areas
                                .iter()
                                .filter_map(|aid| catalog.combat_areas.get(aid))
                                .flat_map(|area| area.enemies.iter().map(String::as_str))
                                .collect();
                            let mut be: BTreeSet<String> = BTreeSet::new();
                            for eid in blocked_list.into_iter().flatten() {
                                if !master_area_enemies.contains(eid.as_str()) {
                                    continue;
                                }
                                if be.len() < max_blocks {
                                    be.insert(eid.clone());
                                }
                            }
                            owned_blocked = be;
                            &owned_blocked
                        };

                        let mut owned_prof;
                        let prof_with_loadout = if let Some(sp) = scratch_profile {
                            sp
                        } else {
                            owned_prof = profile.clone();
                            &mut owned_prof
                        };
                        let prev_combat = prof_with_loadout
                            .skill_loadouts
                            .insert("MelvorBase:Combat".to_string(), loadout.clone());
                        let mut slayer_cfg = cfg.clone();
                        slayer_cfg.fighting_slayer_task = true;
                        slayer_cfg.slayer_master_id = Some(mid.clone());

                        for area_id in &master.areas {
                            let Some(area) = catalog.combat_areas.get(area_id) else {
                                continue;
                            };
                            for enemy_id in &area.enemies {
                                if blocked_effective.contains(enemy_id) {
                                    continue;
                                }
                                let Some(enemy) = catalog.enemies.get(enemy_id) else {
                                    continue;
                                };
                                if profile.is_demo
                                    && enemy
                                        .requirements
                                        .iter()
                                        .any(|r| matches!(r.kind, RequirementKind::DemoLocked))
                                {
                                    continue;
                                }
                                let enemy_lo = prof_with_loadout.loadout_for_enemy(enemy_id);
                                if let Some(sum) = build_encounter_summary_with_cfg(
                                    catalog,
                                    prof_with_loadout,
                                    &enemy_lo,
                                    enemy_id,
                                    Some(area_id),
                                    &slayer_cfg,
                                ) {
                                    analytical_lethal |= sum.lethal_oneshot_warning;
                                    worst_safety_margin = worst_safety_margin.min(
                                        sum.auto_eat_safe_max_hit - sum.enemy_worst_case_hit as f64,
                                    );
                                }
                            }
                        }
                        if let Some(prev) = prev_combat {
                            prof_with_loadout
                                .skill_loadouts
                                .insert("MelvorBase:Combat".to_string(), prev);
                        } else {
                            prof_with_loadout.skill_loadouts.remove("MelvorBase:Combat");
                        }
                    }
                }
            }
            if !worst_safety_margin.is_finite() {
                worst_safety_margin = 0.0;
            }

            // 2. Empirical combat trials (used ONLY for high-confidence baseline & final winner
            //    verification + Slayer, using a full 30-minute window to catch DoTs & special spikes!)
            let stop_cond = match ct {
                CombatTarget::Dungeon(_) => CombatStopCondition::DungeonClears(2),
                _ => CombatStopCondition::DurationHours(0.5),
            };
            let mut verify_cfg = cfg.clone();
            verify_cfg.max_duration_hours = 1.0;
            let n = trials.max(1) as f64;
            let mut kph_sum = 0.0;
            let mut xp_sum = 0.0;
            let mut gp_sum = 0.0;
            let mut deaths = 0usize;
            let mut lethal = analytical_lethal;
            let batch = if cache.is_none() && trials > 4 {
                crate::combat::CombatBatch::new(catalog, profile, loadout, ct, &verify_cfg)
            } else {
                None
            };

            for t in 0..trials.max(1) {
                let mut rng = Xoshiro256PlusPlus::seed_from_u64(
                    EVAL_SEED.wrapping_add((t as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                );
                let res = if let Some(b) = &batch {
                    b.draw(stop_cond.clone(), &mut rng)
                } else {
                    simulate_combat_trial_with_config(
                        catalog,
                        profile,
                        loadout,
                        ct,
                        stop_cond.clone(),
                        cache,
                        &verify_cfg,
                        &mut rng,
                    )
                }
                .into_inventory();
                kph_sum += if matches!(ct, CombatTarget::Dungeon(_)) {
                    res.dungeon_clears_per_hr
                } else {
                    res.kills_per_hr
                };
                let h = res.elapsed_hours.max(1e-6);
                xp_sum += res.xp_gained.values().sum::<f64>() / h;
                let mut net_gp = 0.0;
                for (iid, &q) in &res.items_looted {
                    net_gp += q as f64 * item_drop_value_gp(catalog, iid).0;
                }
                for (cid, &q) in &res.currency_looted {
                    if is_gp_currency(cid) {
                        net_gp += q as f64;
                    }
                }
                for (id, qty) in res.charges(catalog, loadout) {
                    net_gp -= qty as f64 * item_opportunity_value_gp(catalog, &id);
                }
                gp_sum += net_gp / h;
                if res.deaths > 0 {
                    deaths += 1;
                }
                lethal |= res.lethal_oneshot_warning;
            }

            LoadoutMetrics {
                xp_per_hr: xp_sum / n,
                net_gp_per_hr: gp_sum / n,
                actions_per_hr: kph_sum / n,
                death_probability: deaths as f64 / n,
                lethal_oneshot_warning: lethal,
                safety_margin_hp: worst_safety_margin,
            }
        }
        AutoEquipTarget::SkillAction(st) => {
            let cfg = SkillSimConfig {
                stop_condition: StopCondition::DurationHours(0.5),
                progression_mode: ProgressionMode::FrozenSnapshot,
                max_duration_hours: 1.0,
                enforce_ingredient_stock: false,
                stop_on_death: true,
                time_weather: Some(profile.time_weather.clone()),
                evaluate_mastery_hints: false,
                collect_stat_provenance: false,
                ..SkillSimConfig::default()
            };
            let n = trials.max(1) as f64;
            let mut xp_sum = 0.0;
            let mut gp_sum = 0.0;
            let mut act_sum = 0.0;
            let mut deaths = 0usize;

            for t in 0..trials.max(1) {
                let mut rng = Xoshiro256PlusPlus::seed_from_u64(
                    EVAL_SEED.wrapping_add((t as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                );
                let res = simulate_skill_trial(catalog, profile, loadout, st, &cfg, &mut rng);
                let h = res.elapsed_hours.max(1e-6);
                let target_xp = res
                    .xp_gained
                    .get(st.skill_id())
                    .copied()
                    .unwrap_or_else(|| res.xp_gained.values().sum());
                xp_sum += target_xp / h;
                act_sum += res.actions_completed as f64 / h;
                let mut net_gp = 0.0;
                for (iid, &q) in res
                    .items_produced
                    .iter()
                    .chain(res.byproducts_produced.iter())
                {
                    net_gp += q as f64 * item_drop_value_gp(catalog, iid).0;
                }
                for (cid, &q) in &res.currency_gained {
                    if is_gp_currency(cid) {
                        net_gp += q as f64;
                    }
                }
                for (cid, &q) in &res.currency_spent {
                    if is_gp_currency(cid) {
                        net_gp -= q as f64;
                    }
                }
                for (iid, &q) in &res.ingredients_consumed {
                    net_gp -= q as f64 * item_opportunity_value_gp(catalog, iid);
                }
                for (cid, &q) in &res.consumables_consumed {
                    net_gp -= q as f64 * item_opportunity_value_gp(catalog, cid);
                }
                if res.food_consumed > 0
                    && let Some(f) = &loadout.food
                    && !res.consumables_consumed.contains_key(&f.item_id)
                {
                    net_gp -=
                        res.food_consumed as f64 * item_opportunity_value_gp(catalog, &f.item_id);
                }
                gp_sum += net_gp / h;
                if res.deaths > 0 {
                    deaths += 1;
                }
            }

            LoadoutMetrics {
                xp_per_hr: xp_sum / n,
                net_gp_per_hr: gp_sum / n,
                actions_per_hr: act_sum / n,
                death_probability: deaths as f64 / n,
                lethal_oneshot_warning: deaths > 0,
                safety_margin_hp: 0.0,
            }
        }
        AutoEquipTarget::Passive(pt) => {
            let mut demand = PassiveDemand {
                demand_id: "auto_equip".to_string(),
                target: pt.clone(),
                target_quantity: 20,
                ..PassiveDemand::farming("", 20)
            };
            demand.loadout_override = Some(loadout.clone());
            let plan = partition_supply_slots(
                catalog,
                profile,
                &[demand],
                &profile.afk_schedule,
                None,
                false,
            );
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(EVAL_SEED);
            let res = simulate_passive_trial(catalog, profile, &plan, &mut rng);
            let h = res.passive_wall_hours.max(1e-6);
            let xp = res.xp_by_skill.values().sum::<f64>() / h;
            let mut net_gp = -(res.direct_gp_cost as f64);
            for (iid, &q) in res.products.iter().chain(res.byproducts.iter()) {
                net_gp += q as f64 * item_drop_value_gp(catalog, iid).0;
            }
            for (iid, &q) in res
                .ingredients_consumed
                .iter()
                .chain(res.consumables_consumed.iter())
                .chain(res.compost_consumed.iter())
                .chain(res.automation_items_consumed.iter())
            {
                net_gp -= q as f64 * item_opportunity_value_gp(catalog, iid);
            }
            let harvests = res.harvests_completed.values().copied().sum::<u64>() as f64;
            LoadoutMetrics {
                xp_per_hr: xp,
                net_gp_per_hr: net_gp / h,
                actions_per_hr: harvests / h,
                death_probability: 0.0,
                lethal_oneshot_warning: false,
                safety_margin_hp: 0.0,
            }
        }
        AutoEquipTarget::Chain(req) => {
            let mut mod_req = (**req).clone();
            mod_req.profile = profile.clone();
            mod_req
                .profile
                .skill_loadouts
                .insert(skill_id.to_string(), loadout.clone());
            if let Some(eid) = &chain_ctx.root_enemy_id
                && mod_req
                    .profile
                    .slayer_preferences
                    .enemy_loadouts
                    .contains_key(eid)
            {
                mod_req
                    .profile
                    .slayer_preferences
                    .enemy_loadouts
                    .insert(eid.clone(), loadout.clone());
            }
            if let Some(rpk) = &chain_ctx.root_path_key
                && let Some(ov) = mod_req.node_overrides.get_mut(rpk)
                && ov.loadout.is_some()
            {
                ov.loadout = Some(loadout.clone());
            }
            if let Some(rid) = &chain_ctx.root_item_id
                && let Some(ov) = mod_req.node_overrides.get_mut(rid)
                && ov.loadout.is_some()
            {
                ov.loadout = Some(loadout.clone());
            }
            mod_req.stage1_trials = trials.max(4);
            mod_req.stage2_trials = mod_req.stage1_trials;
            let Ok(plan) = resolve_dag_plan_with_probes(catalog, &mod_req, cache, probes) else {
                return LoadoutMetrics::default();
            };
            let mut samples = Vec::with_capacity(mod_req.stage1_trials);
            for t in 0..mod_req.stage1_trials {
                samples.push(simulate_chain_trial(
                    catalog,
                    &mod_req,
                    &plan,
                    cache,
                    EVAL_SEED.wrapping_add(t as u64),
                    false,
                ));
            }
            let rep = aggregate_chain_trials(catalog, &mod_req, &plan, &samples, 1);
            LoadoutMetrics {
                xp_per_hr: rep.effective_target_xp_per_hr,
                net_gp_per_hr: rep.true_net_gp_per_hr,
                actions_per_hr: if rep.denominator_hours > 1e-9 {
                    rep.output_quantity / rep.denominator_hours
                } else {
                    0.0
                },
                death_probability: rep.death_probability,
                lethal_oneshot_warning: rep.lethal_oneshot_warning,
                safety_margin_hp: 0.0,
            }
        }
    }
}

/// Per-target exact analytical Best Owned loadout optimizer for Thieving.
/// Evaluates owned toolbelt items (and stocked food when `include_consumables == true`)
/// strictly against `recipe`, protecting required access consumables and never introducing
/// lethal one-shot risk.
pub fn optimize_owned_thieving_loadout(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    recipe: &mi2_data::ThievingRecipe,
    objective: ObjectiveMetric,
    include_consumables: bool,
) -> Option<(SkillLoadout, usize)> {
    let base = profile.loadout_for_skill("MelvorBase:Thieving");
    let lookup = mi2_data::requirements::RequirementLookup::from_catalog(catalog);

    let mut protected_items: BTreeSet<String> = BTreeSet::new();
    let req_slices = [
        Some(recipe.requirements.as_slice()),
        Some(recipe.access_requirements.as_slice()),
        catalog
            .thieving_locations
            .get(&recipe.category)
            .map(|l| l.requirements.as_slice()),
        catalog
            .skills
            .get("MelvorBase:Thieving")
            .map(|s| s.requirements.as_slice()),
    ];
    for reqs in req_slices.into_iter().flatten() {
        for r in reqs {
            if let RequirementKind::ToolbeltItemEquipped {
                skill_id, item_id, ..
            } = &r.kind
                && skill_id == "MelvorBase:Thieving"
            {
                protected_items.insert(item_id.clone());
            }
        }
    }

    let mut tb_slots_by_type: FxHashMap<&str, Vec<(&str, bool)>> = FxHashMap::default();
    let mut tb_items_by_slot: FxHashMap<String, Vec<String>> = FxHashMap::default();
    for (slot_id, slot_def) in &catalog.toolbelt_slots {
        if slot_def.skill_id.as_deref() != Some("MelvorBase:Thieving") {
            continue;
        }
        if !evaluate_requirements_with_lookup(&slot_def.unlock_requirements, profile, &lookup)
            .is_unlocked()
        {
            continue;
        }
        let is_potion_slot = slot_id.contains("Potion") || slot_def.fits_type.contains("Potion");
        if is_potion_slot && !include_consumables {
            continue;
        }
        tb_slots_by_type
            .entry(slot_def.fits_type.as_str())
            .or_default()
            .push((slot_id.as_str(), is_potion_slot));
        if slot_def.fits_type != *slot_id {
            tb_slots_by_type
                .entry(slot_id.as_str())
                .or_default()
                .push((slot_id.as_str(), is_potion_slot));
        }
    }

    let mut foods: Vec<(String, i64)> = Vec::new();
    for item in catalog.items.values() {
        let is_owned = profile.owned_pool.is_owned(&item.id);
        let cons_qty = if include_consumables {
            profile.owned_pool.consumable_quantity(&item.id)
        } else {
            0
        };
        if let Some(tb) = &item.capabilities.toolbelt
            && let Some(slots) = tb_slots_by_type.get(tb.fits_in_slot.as_str())
        {
            let mut req_ok: Option<bool> = None;
            for &(slot_id, is_potion_slot) in slots {
                let is_cons = is_consumable_toolbelt(item, slot_id);
                if is_cons && !include_consumables {
                    continue;
                }
                let already = base.toolbelt.get(slot_id) == Some(&item.id)
                    || (is_potion_slot
                        && base
                            .potion
                            .as_ref()
                            .is_some_and(|p| p.enabled && p.item_id == item.id));
                if !is_owned && !already {
                    continue;
                }
                if is_cons && cons_qty == 0 && !already {
                    continue;
                }
                let ok = *req_ok.get_or_insert_with(|| {
                    evaluate_requirements_with_lookup(&tb.requirements, profile, &lookup)
                        .is_unlocked()
                });
                if !ok {
                    break;
                }
                let list = tb_items_by_slot.entry(slot_id.to_string()).or_default();
                if !list.contains(&item.id) {
                    list.push(item.id.clone());
                }
            }
        }
        if include_consumables
            && let Some(fd) = &item.capabilities.food
            && fd.base_healing > 0
            && cons_qty > 0
        {
            foods.push((item.id.clone(), fd.base_healing));
        }
    }

    let score_loadout = |lo: &SkillLoadout| -> (bool, f64, f64, f64) {
        let adv =
            crate::thieving_advisor::evaluate_thieving_advisory(catalog, profile, lo, recipe, 0.0);
        let an =
            crate::skills::thieving::evaluate_thieving_analytical(catalog, profile, lo, recipe);
        let mut cost_gp_hr = 0.0;
        if adv.needs_food
            && let Some(f) = lo.food.as_ref().filter(|f| f.enabled)
            && f.depletion_mode != DepletionMode::Infinite
        {
            cost_gp_hr +=
                adv.estimated_food_per_hr * item_opportunity_value_gp(catalog, &f.item_id);
        }
        // Account for non-Infinite potion and toolbelt consumable burn rates.
        let mut seen_consumables: BTreeSet<&str> = BTreeSet::new();
        let active_pot = lo.potion.as_ref().filter(|p| p.enabled);
        let cons_candidates = lo
            .toolbelt
            .iter()
            .map(|(slot_id, item_id)| (Some(slot_id.as_str()), item_id.as_str()))
            .chain(active_pot.map(|p| (None, p.item_id.as_str())));
        let fails_per_hr = (an.attempts_per_hr - an.successes_per_hr).max(0.0);
        for (slot_opt, item_id) in cons_candidates {
            if !seen_consumables.insert(item_id) {
                continue;
            }
            if lo.potion.as_ref().is_some_and(|p| {
                p.item_id == item_id
                    && (!p.enabled
                        || p.quantity_override == Some(0)
                        || p.depletion_mode == DepletionMode::Infinite
                        || (p.depletion_mode == DepletionMode::Deplete
                            && p.quantity_override.unwrap_or_else(|| {
                                profile.owned_pool.consumable_quantity(item_id)
                            }) == 0))
            }) {
                continue;
            }
            let extra_cfg = slot_opt.and_then(|slot_id| {
                lo.extra_consumables
                    .get(slot_id)
                    .or_else(|| lo.extra_consumables.values().find(|c| c.item_id == item_id))
            });
            if let Some(ec) = extra_cfg {
                if !ec.enabled
                    || ec.quantity_override == Some(0)
                    || ec.depletion_mode == DepletionMode::Infinite
                    || (ec.depletion_mode == DepletionMode::Deplete
                        && ec
                            .quantity_override
                            .unwrap_or_else(|| profile.owned_pool.consumable_quantity(item_id))
                            == 0)
                {
                    continue;
                }
            } else if !lo.potion.as_ref().is_some_and(|p| p.item_id == item_id)
                && profile.owned_pool.consumable_quantity(item_id) == 0
            {
                continue;
            }
            let Some(tb) = catalog
                .items
                .get(item_id)
                .and_then(|it| it.capabilities.toolbelt.as_ref())
            else {
                continue;
            };
            if tb.consumes_on.is_empty() {
                continue;
            }
            let mut raw_units_per_hr = 0.0;
            for rule in &tb.consumes_on {
                let kind = rule.kind.rsplit(':').next().unwrap_or(&rule.kind);
                let data = rule.data.as_object();
                let opt_str = |k: &str| data.and_then(|d| d.get(k)).and_then(|v| v.as_str());
                let opt_bool = |k: &str| data.and_then(|d| d.get(k)).and_then(|v| v.as_bool());
                let opt_f64 = |k: &str| data.and_then(|d| d.get(k)).and_then(|v| v.as_f64());
                let entity = data
                    .and_then(|d| d.get("Component"))
                    .and_then(|c| c.get("Entity"))
                    .and_then(|v| v.as_str());
                if entity.is_some_and(|e| e != "MelvorBase:EventBus" && e != "MelvorBase:Thieving")
                {
                    continue;
                }
                if opt_str("Recipe").is_some_and(|r| r != recipe.id)
                    || opt_str("Category").is_some_and(|c| c != recipe.category)
                    || opt_str("Location").is_some_and(|l| l != recipe.category)
                    || opt_str("Subcategory").is_some()
                    || opt_str("RecipeType")
                        .is_some_and(|rt| recipe.recipe_type.as_deref() != Some(rt))
                {
                    continue;
                }
                let chance = opt_f64("Chance").unwrap_or(1.0).clamp(0.0, 1.0);
                let rate = match kind {
                    "ThievingActionPerformed" => {
                        let succ_only = opt_bool("SuccessfulActionOnly") == Some(true)
                            || opt_bool("MustBeSuccessful") == Some(true);
                        let fail_only = opt_bool("FailedActionOnly") == Some(true);
                        if succ_only {
                            an.successes_per_hr
                        } else if fail_only {
                            fails_per_hr
                        } else {
                            an.attempts_per_hr
                        }
                    }
                    "GlobalActionPerformed" | "GlobalActionPerformedTrigger" => {
                        if opt_bool("IsSubAction") == Some(true) {
                            0.0
                        } else {
                            an.attempts_per_hr
                        }
                    }
                    "GainExperience" => an.completions_per_hr,
                    "ChancePerExperience" => {
                        let scale = opt_f64("ScaleFactor").unwrap_or(1.0);
                        if scale > 0.0 {
                            an.xp_per_hr / scale
                        } else {
                            0.0
                        }
                    }
                    _ => 0.0,
                };
                raw_units_per_hr += rate * chance;
            }
            if raw_units_per_hr > 0.0 {
                let mut pctx = crate::stats::ModifierContext::for_skill("MelvorBase:Thieving")
                    .with_recipe(&recipe.id)
                    .with_category(&recipe.category)
                    .with_location(&recipe.category);
                pctx.recipe_type = recipe.recipe_type.clone();
                pctx.item_id = Some(item_id.to_string());
                pctx.time_weather = Some(profile.time_weather.clone());
                pctx.require_consumable_stock = true;
                crate::stats::populate_profile_bonus_events(
                    &mut pctx,
                    profile,
                    Some("MelvorBase:Thieving"),
                );
                let pres = crate::stats::aggregate_stats(catalog, profile, lo, &pctx)
                    .component_value("MelvorBase:Toolbelt", "PreservationChance")
                    .clamp(0.0, 1.0);
                cost_gp_hr +=
                    raw_units_per_hr * (1.0 - pres) * item_opportunity_value_gp(catalog, item_id);
            }
        }
        let net_gp_hr = an.gross_gp_per_hr - cost_gp_hr;
        let safe = !adv.lethal_oneshot_warning;
        (safe, net_gp_hr, an.xp_per_hr, an.completions_per_hr)
    };

    let better = |cand: (bool, f64, f64, f64), cur: (bool, f64, f64, f64)| -> bool {
        if cand.0 != cur.0 {
            return cand.0;
        }
        match objective {
            ObjectiveMetric::TrueNetGpPerHr => {
                if (cand.1 - cur.1).abs() > 1e-6 {
                    cand.1 > cur.1
                } else {
                    cand.2 > cur.2
                }
            }
            ObjectiveMetric::FastestTime => {
                if (cand.3 - cur.3).abs() > 1e-6 {
                    cand.3 > cur.3
                } else {
                    cand.1 > cur.1
                }
            }
            _ => {
                if (cand.2 - cur.2).abs() > 1e-6 {
                    cand.2 > cur.2
                } else {
                    cand.1 > cur.1
                }
            }
        }
    };

    let mut cur = base.clone();
    let base_score = score_loadout(&cur);
    let mut cur_score = base_score;

    let mut slot_set: BTreeSet<String> = tb_items_by_slot.keys().cloned().collect();
    for slot_id in base.toolbelt.keys() {
        let Some(slot_def) = catalog.toolbelt_slots.get(slot_id) else {
            continue;
        };
        if slot_def.skill_id.as_deref() != Some("MelvorBase:Thieving") {
            continue;
        }
        let is_potion_slot = slot_id.contains("Potion") || slot_def.fits_type.contains("Potion");
        if is_potion_slot && !include_consumables {
            continue;
        }
        slot_set.insert(slot_id.clone());
    }
    let slot_ids: Vec<String> = slot_set.into_iter().collect();
    foods.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    for _pass in 0..2 {
        let mut changed = false;
        for slot_id in &slot_ids {
            let is_potion_slot = slot_id.contains("Potion")
                || catalog
                    .toolbelt_slots
                    .get(slot_id)
                    .is_some_and(|sd| sd.fits_type.contains("Potion"));
            if cur
                .toolbelt
                .get(slot_id)
                .is_some_and(|id| protected_items.contains(id))
                || (is_potion_slot
                    && cur
                        .potion
                        .as_ref()
                        .is_some_and(|p| p.enabled && protected_items.contains(&p.item_id)))
            {
                continue;
            }
            let mut best_lo = cur.clone();
            let mut best_sc = cur_score;
            let has_tb_potion = cur
                .toolbelt
                .iter()
                .any(|(s, id)| is_potion_toolbelt_entry(catalog, s, id));
            // Allow unequipping a harmful (+Perception) or unprofitable consumable slot even when
            // no replacement item is owned.
            if cur.toolbelt.contains_key(slot_id)
                || (is_potion_slot
                    && (cur.potion.as_ref().is_some_and(|p| p.enabled) || has_tb_potion))
            {
                let mut trial = cur.clone();
                if is_potion_slot {
                    if let Some(prev_p) = trial.potion.take() {
                        trial
                            .extra_consumables
                            .retain(|_, c| c.item_id != prev_p.item_id);
                    }
                    strip_toolbelt_potion_slots(catalog, &mut trial);
                    trial.extra_consumables.remove(slot_id);
                } else {
                    let removed = trial.toolbelt.remove(slot_id);
                    trial.extra_consumables.remove(slot_id);
                    if let Some(rem_id) = removed.as_deref() {
                        trial.extra_consumables.retain(|_, c| c.item_id != rem_id);
                    }
                }
                let sc = score_loadout(&trial);
                if better(sc, best_sc) {
                    best_sc = sc;
                    best_lo = trial;
                }
            }
            let candidates = tb_items_by_slot
                .get(slot_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            for item_id in candidates {
                if is_potion_slot {
                    if cur
                        .potion
                        .as_ref()
                        .is_some_and(|p| p.enabled && p.item_id == *item_id)
                        && !has_tb_potion
                    {
                        continue;
                    }
                } else {
                    if cur.toolbelt.get(slot_id) == Some(item_id) {
                        continue;
                    }
                    // Avoid putting the exact same item into two toolbelt slots simultaneously.
                    if cur
                        .toolbelt
                        .iter()
                        .any(|(s, id)| s != slot_id && id == item_id)
                    {
                        continue;
                    }
                }
                let mut trial = cur.clone();
                if is_potion_slot {
                    if let Some(prev_p) = trial.potion.take() {
                        trial
                            .extra_consumables
                            .retain(|_, c| c.item_id != prev_p.item_id);
                    }
                    strip_toolbelt_potion_slots(catalog, &mut trial);
                    trial.extra_consumables.remove(slot_id);
                    let prev_cfg = base
                        .potion
                        .as_ref()
                        .filter(|p| p.item_id == *item_id)
                        .or_else(|| {
                            base.extra_consumables
                                .get(slot_id)
                                .filter(|c| c.item_id == *item_id)
                        })
                        .or_else(|| {
                            base.extra_consumables
                                .values()
                                .find(|c| c.item_id == *item_id)
                        });
                    let mut cfg = ConsumableSlotConfig::new(
                        item_id.clone(),
                        prev_cfg.map_or(DepletionMode::Deplete, |p| p.depletion_mode),
                    );
                    cfg.quantity_override = prev_cfg.and_then(|p| p.quantity_override);
                    trial.potion = Some(cfg);
                } else {
                    equip_toolbelt_safely(catalog, &mut trial, slot_id, item_id, &base);
                }
                let sc = score_loadout(&trial);
                if better(sc, best_sc) {
                    best_sc = sc;
                    best_lo = trial;
                }
            }
            if best_lo != cur {
                cur = best_lo;
                cur_score = best_sc;
                changed = true;
            }
        }
        if include_consumables && !foods.is_empty() {
            let adv_now = crate::thieving_advisor::evaluate_thieving_advisory(
                catalog, profile, &cur, recipe, 0.0,
            );
            let mut best_lo = cur.clone();
            let mut best_sc = cur_score;
            for (food_id, _) in &foods {
                if !adv_now.needs_food {
                    let has_bonuses = catalog
                        .items
                        .get(food_id)
                        .and_then(|it| it.capabilities.food.as_ref())
                        .is_some_and(|fd| fd.bonuses.is_some() || fd.bonuses_component.is_some());
                    if !has_bonuses {
                        continue;
                    }
                }
                if cur
                    .food
                    .as_ref()
                    .is_some_and(|f| f.enabled && f.item_id == *food_id)
                {
                    continue;
                }
                let mut trial = cur.clone();
                let prev_cfg = base.food.as_ref().filter(|f| f.item_id == *food_id);
                let mut cfg = ConsumableSlotConfig::new(
                    food_id.clone(),
                    prev_cfg.map_or(DepletionMode::Deplete, |f| f.depletion_mode),
                );
                cfg.quantity_override = prev_cfg.and_then(|f| f.quantity_override);
                trial.food = Some(cfg);
                let sc = score_loadout(&trial);
                if better(sc, best_sc) {
                    best_sc = sc;
                    best_lo = trial;
                }
            }
            if best_lo != cur {
                cur = best_lo;
                cur_score = best_sc;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut diff_count = 0usize;
    let is_potion_slot_key = |s: &str| {
        s.contains("Potion")
            || catalog
                .toolbelt_slots
                .get(s)
                .is_some_and(|sd| sd.fits_type.contains("Potion"))
            || base
                .toolbelt
                .get(s)
                .is_some_and(|id| is_potion_toolbelt_entry(catalog, s, id))
            || cur
                .toolbelt
                .get(s)
                .is_some_and(|id| is_potion_toolbelt_entry(catalog, s, id))
    };
    let all_tb_slots: BTreeSet<&str> = base
        .toolbelt
        .keys()
        .chain(cur.toolbelt.keys())
        .map(String::as_str)
        .filter(|s| !is_potion_slot_key(s))
        .collect();
    for s in all_tb_slots {
        if base.toolbelt.get(s) != cur.toolbelt.get(s) {
            diff_count += 1;
        }
    }
    if base.food.as_ref().filter(|f| f.enabled).map(|f| &f.item_id)
        != cur.food.as_ref().filter(|f| f.enabled).map(|f| &f.item_id)
    {
        diff_count += 1;
    }
    fn potion_items<'a>(catalog: &GameCatalog, lo: &'a SkillLoadout) -> BTreeSet<&'a str> {
        let mut set = BTreeSet::new();
        if let Some(p) = lo.potion.as_ref().filter(|p| p.enabled) {
            set.insert(p.item_id.as_str());
        }
        for (s, id) in &lo.toolbelt {
            if is_potion_toolbelt_entry(catalog, s, id) {
                set.insert(id.as_str());
            }
        }
        set
    }
    if potion_items(catalog, &base) != potion_items(catalog, &cur) {
        diff_count += 1;
    }

    let meaningfully_better = (!base_score.0 && cur_score.0)
        || (base_score.0 == cur_score.0
            && match objective {
                ObjectiveMetric::TrueNetGpPerHr => cur_score.1 > base_score.1 + 1.0,
                ObjectiveMetric::FastestTime => cur_score.3 > base_score.3 + 0.01,
                _ => cur_score.2 > base_score.2 + 1.0 || cur_score.1 > base_score.1 + 1.0,
            });
    if diff_count > 0 && meaningfully_better {
        Some((cur, diff_count))
    } else {
        None
    }
}

/// Evaluates owned Equipment + Toolbelt slots + all 42 Equipment Set Bonuses explicitly against
/// `target` for `goal`. Consumables (`food`, `potion`, `ammo`, `prayers`, `magic_spell`,
/// `magic_imbuement`, `bait`, `trap`, `extra_consumables`) remain untouched unless
/// `include_consumables == true`.
pub fn auto_equip_best_owned(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &AutoEquipTarget,
    goal: AutoEquipGoal,
    include_consumables: bool,
    cache: Option<&MicroBracketCache>,
) -> AutoEquipResult {
    auto_equip_best_owned_with_token(
        catalog,
        profile,
        target,
        goal,
        include_consumables,
        cache,
        None,
    )
    .expect("uncancelled auto_equip_best_owned must not return Err(Cancelled)")
}

/// Cancelable variant of [`auto_equip_best_owned`] accepting an optional [`SimJobToken`].
pub fn auto_equip_best_owned_with_token(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &AutoEquipTarget,
    goal: AutoEquipGoal,
    include_consumables: bool,
    cache: Option<&MicroBracketCache>,
    token: Option<&SimJobToken>,
) -> Result<AutoEquipResult, SimError> {
    let check_cancel = || -> Result<(), SimError> {
        if token.is_some_and(SimJobToken::is_cancelled) {
            Err(SimError::Cancelled)
        } else {
            Ok(())
        }
    };
    check_cancel()?;

    let lookup = catalog.acquisition_index.lookup();
    let chain_probes = matches!(target, AutoEquipTarget::Chain(_))
        .then(|| token.map(ProbeBook::for_job).unwrap_or_default());
    let probes_ref = chain_probes.as_ref();

    let (skill_id, raw_base_loadout, chain_ctx) =
        target_skill_and_base_loadout(catalog, profile, target, cache, probes_ref, token)?;
    let mut base_loadout = raw_base_loadout;
    strip_disabled_slots(&mut base_loadout);
    // Prevent double-potion stacking in baseline if both `loadout.potion` and a potion toolbelt slot are populated.
    if base_loadout.potion.is_some() {
        strip_toolbelt_potion_slots(catalog, &mut base_loadout);
    }
    // Keep original normalized baseline for reporting diffs, while sanitizing any illegal
    // equipped items (e.g. a stale weapon whose level requirement is no longer met) before
    // locking slots, seeding candidates, or falling back to baseline.
    let diff_base_loadout = base_loadout.clone();
    let baseline_had_illegal_items =
        sanitize_illegal_loadout_items(catalog, profile, lookup, &mut base_loadout);

    let search_trials = if matches!(target, AutoEquipTarget::Combat(_)) {
        4
    } else {
        2
    };
    let verify_trials = if matches!(target, AutoEquipTarget::Combat(_)) {
        16
    } else {
        4
    };

    let mut eval_cache = EvalCache::new(catalog, profile, target);
    let mut candidates_evaluated = 0usize;
    let baseline = eval_cache.evaluate(
        catalog,
        profile,
        target,
        &skill_id,
        &chain_ctx,
        &base_loadout,
        verify_trials,
        cache,
        probes_ref,
    );
    candidates_evaluated += 1;
    check_cancel()?;

    // 1. Collect all owned & unlocked Equipment candidates per live unlocked EquipmentSlot
    //    via a single inverted pass over `catalog.items` (preserving exact deterministic ordering).
    let set_member_ids: BTreeSet<&str> = catalog
        .equipment_set_bonuses
        .values()
        .flat_map(|s| s.items.iter().map(String::as_str))
        .collect();

    let mut eq_slots_by_type: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
    let mut eq_items_by_slot: FxHashMap<&str, Vec<(String, f64, bool)>> = FxHashMap::default();
    for (slot_id, slot_def) in &catalog.equipment_slots {
        if DISABLED_SLOT_IDS.contains(&slot_id.as_str()) {
            continue;
        }
        if !evaluate_requirements_with_lookup(&slot_def.unlock_requirements, profile, lookup)
            .is_unlocked()
        {
            continue;
        }
        eq_slots_by_type
            .entry(slot_def.fits_type.as_str())
            .or_default()
            .push(slot_id.as_str());
    }

    let mut tb_slots_by_type: FxHashMap<&str, Vec<(&str, bool)>> = FxHashMap::default();
    let mut tb_items_by_slot: FxHashMap<&str, Vec<(String, f64, bool)>> = FxHashMap::default();
    let mut pot_items_by_slot: FxHashMap<&str, Vec<String>> = FxHashMap::default();
    for (slot_id, slot_def) in &catalog.toolbelt_slots {
        if let Some(slot_skill) = &slot_def.skill_id
            && slot_skill != &skill_id
        {
            continue;
        }
        if !evaluate_requirements_with_lookup(&slot_def.unlock_requirements, profile, lookup)
            .is_unlocked()
        {
            continue;
        }
        let is_potion_slot = slot_id.contains("Potion") || slot_def.fits_type.contains("Potion");
        if is_potion_slot && !include_consumables {
            continue;
        }
        tb_slots_by_type
            .entry(slot_def.fits_type.as_str())
            .or_default()
            .push((slot_id.as_str(), is_potion_slot));
        if slot_def.fits_type != *slot_id {
            tb_slots_by_type
                .entry(slot_id.as_str())
                .or_default()
                .push((slot_id.as_str(), is_potion_slot));
        }
    }

    let mut locked_cons_eq_slots: BTreeSet<&str> = BTreeSet::new();
    let mut locked_cons_tb_slots: BTreeSet<&str> = BTreeSet::new();
    if !include_consumables {
        if base_loadout.ammo.as_ref().is_some_and(|a| a.enabled)
            || base_loadout.equipment.contains_key("MelvorBase:Ammo")
        {
            locked_cons_eq_slots.insert("MelvorBase:Ammo");
        }
        for (slot_id, item_id) in &base_loadout.equipment {
            let is_cons = slot_id == "MelvorBase:Ammo"
                || catalog
                    .items
                    .get(item_id)
                    .is_some_and(is_consumable_equipment)
                || base_loadout
                    .extra_consumables
                    .get(slot_id)
                    .is_some_and(|c| c.enabled && c.item_id == *item_id);
            if is_cons {
                locked_cons_eq_slots.insert(slot_id.as_str());
                if let Some(eq) = catalog
                    .items
                    .get(item_id)
                    .and_then(|it| it.capabilities.equipment.as_ref())
                {
                    for occ in &eq.occupies_slots {
                        locked_cons_eq_slots.insert(occ.as_str());
                    }
                }
            }
        }
        for (slot_id, item_id) in &base_loadout.toolbelt {
            let is_cons = is_potion_toolbelt_entry(catalog, slot_id, item_id)
                || catalog
                    .items
                    .get(item_id)
                    .is_some_and(|it| is_consumable_toolbelt(it, slot_id))
                || base_loadout
                    .extra_consumables
                    .get(slot_id)
                    .is_some_and(|c| c.enabled && c.item_id == *item_id);
            if is_cons {
                locked_cons_tb_slots.insert(slot_id.as_str());
            }
        }
    }

    let mut foods: Vec<(String, i64)> = Vec::new();
    for item in catalog.items.values() {
        let is_owned = profile.owned_pool.is_owned(&item.id);
        let cons_qty = if include_consumables {
            profile.owned_pool.consumable_quantity(&item.id)
        } else {
            0
        };
        if let Some(eq) = &item.capabilities.equipment
            && let Some(slots) = eq_slots_by_type.get(eq.equipment_type.as_str())
        {
            let is_cons = is_consumable_equipment(item);
            let touches_locked_cons = !include_consumables
                && eq
                    .occupies_slots
                    .iter()
                    .any(|occ| locked_cons_eq_slots.contains(occ.as_str()));
            if !(is_cons && !include_consumables) && !touches_locked_cons {
                let mut req_ok: Option<bool> = None;
                for &slot_id in slots {
                    if !include_consumables && locked_cons_eq_slots.contains(slot_id) {
                        continue;
                    }
                    let already_equipped = base_loadout.equipment.get(slot_id) == Some(&item.id)
                        || (slot_id == "MelvorBase:Ammo"
                            && base_loadout
                                .ammo
                                .as_ref()
                                .is_some_and(|a| a.enabled && a.item_id == item.id));
                    if !is_owned && !already_equipped {
                        continue;
                    }
                    if is_cons && cons_qty == 0 && !already_equipped {
                        continue;
                    }
                    let ok = *req_ok.get_or_insert_with(|| {
                        evaluate_requirements_with_lookup(&eq.requirements, profile, lookup)
                            .is_unlocked()
                    });
                    if !ok {
                        break;
                    }
                    let is_set = set_member_ids.contains(item.id.as_str());
                    eq_items_by_slot.entry(slot_id).or_default().push((
                        item.id.clone(),
                        quick_item_heuristic(item, goal),
                        is_set,
                    ));
                }
            }
        }
        if let Some(tb) = &item.capabilities.toolbelt
            && let Some(slots) = tb_slots_by_type.get(tb.fits_in_slot.as_str())
        {
            let mut req_ok: Option<bool> = None;
            for &(slot_id, is_potion_slot) in slots {
                if !include_consumables && locked_cons_tb_slots.contains(slot_id) {
                    continue;
                }
                let is_cons = is_consumable_toolbelt(item, slot_id);
                if is_cons && !include_consumables {
                    continue;
                }
                let already_equipped = base_loadout.toolbelt.get(slot_id) == Some(&item.id)
                    || base_loadout
                        .potion
                        .as_ref()
                        .is_some_and(|p| p.enabled && p.item_id == item.id);
                if !is_owned && !already_equipped {
                    continue;
                }
                if is_cons && cons_qty == 0 && !already_equipped {
                    continue;
                }
                let ok = *req_ok.get_or_insert_with(|| {
                    evaluate_requirements_with_lookup(&tb.requirements, profile, lookup)
                        .is_unlocked()
                });
                if !ok {
                    break;
                }
                if is_potion_slot {
                    let list = pot_items_by_slot.entry(slot_id).or_default();
                    if !list.contains(&item.id) {
                        list.push(item.id.clone());
                    }
                } else {
                    let is_set = set_member_ids.contains(item.id.as_str());
                    tb_items_by_slot.entry(slot_id).or_default().push((
                        item.id.clone(),
                        quick_item_heuristic(item, goal),
                        is_set,
                    ));
                }
            }
        }
        if include_consumables && let Some(f) = item.capabilities.food.as_ref() {
            let is_cur = base_loadout
                .food
                .as_ref()
                .is_some_and(|c| c.enabled && c.item_id == item.id);
            if cons_qty > 0 || is_cur {
                foods.push((item.id.clone(), f.base_healing));
            }
        }
    }

    let mut equip_candidates: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (slot_id, mut items_for_slot) in eq_items_by_slot {
        items_for_slot.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut pruned: Vec<String> = Vec::new();
        for (idx, (id, _, is_set)) in items_for_slot.into_iter().enumerate() {
            let is_cur = base_loadout.equipment.get(slot_id) == Some(&id);
            if idx < MAX_CANDIDATES_PER_SLOT || is_set || is_cur {
                pruned.push(id);
            }
        }
        equip_candidates.insert(slot_id.to_owned(), pruned);
    }
    for slot_id in base_loadout.equipment.keys() {
        if !DISABLED_SLOT_IDS.contains(&slot_id.as_str())
            && (include_consumables || !locked_cons_eq_slots.contains(slot_id.as_str()))
        {
            equip_candidates.entry(slot_id.clone()).or_default();
        }
    }

    // 2. Collect Toolbelt & Potion candidates in exact `catalog.toolbelt_slots` order
    let mut toolbelt_candidates: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut potion_candidates: Vec<String> = Vec::new();
    for slot_id in catalog.toolbelt_slots.keys() {
        if let Some(pots) = pot_items_by_slot.remove(slot_id.as_str()) {
            for id in pots {
                if !potion_candidates.contains(&id) {
                    potion_candidates.push(id);
                }
            }
        }
        if let Some(mut items_for_slot) = tb_items_by_slot.remove(slot_id.as_str()) {
            items_for_slot.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let pruned: Vec<String> = items_for_slot
                .into_iter()
                .enumerate()
                .filter(|(idx, (id, _, is_set))| {
                    *idx < MAX_CANDIDATES_PER_SLOT
                        || *is_set
                        || base_loadout.toolbelt.get(slot_id.as_str()) == Some(id)
                })
                .map(|(_, (id, _, _))| id)
                .collect();
            toolbelt_candidates.insert(slot_id.clone(), pruned);
        }
    }
    for (slot_id, item_id) in &base_loadout.toolbelt {
        if is_potion_toolbelt_entry(catalog, slot_id, item_id)
            || (!include_consumables && locked_cons_tb_slots.contains(slot_id.as_str()))
        {
            continue;
        }
        if catalog.toolbelt_slots.get(slot_id).is_some_and(|sd| {
            sd.skill_id.as_deref() == Some(skill_id.as_str()) || sd.skill_id.is_none()
        }) {
            toolbelt_candidates.entry(slot_id.clone()).or_default();
        }
    }

    // 3. Sort owned Food candidates when `include_consumables == true`
    foods.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let food_candidates: Vec<String> = foods.into_iter().take(10).map(|(id, _)| id).collect();

    // Shortlists for coupled-slot coordinate ascent (`2H <-> 1H + Offhand`, `Ranged Weapon <-> Ammo`)
    let top_offhand_shortlist: Vec<String> = equip_candidates
        .get("MelvorBase:Offhand")
        .map(|cands| {
            let mut picks: Vec<String> = cands.iter().take(3).cloned().collect();
            if let Some(best_def_oh) = cands
                .iter()
                .filter_map(|id| {
                    catalog
                        .items
                        .get(id)
                        .map(|it| (id, quick_defense_heuristic(it)))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)))
                .map(|(id, _)| id.clone())
                && !picks.contains(&best_def_oh)
            {
                picks.push(best_def_oh);
            }
            picks
        })
        .unwrap_or_default();

    let top_1h_weapon_shortlist: Vec<String> = equip_candidates
        .get("MelvorBase:Weapon")
        .map(|cands| {
            let mut picks: Vec<String> = cands
                .iter()
                .filter(|id| !weapon_occupies_offhand(catalog, id))
                .take(3)
                .cloned()
                .collect();
            if let Some(best_def_1h) = cands
                .iter()
                .filter(|id| !weapon_occupies_offhand(catalog, id))
                .filter_map(|id| {
                    catalog
                        .items
                        .get(id)
                        .map(|it| (id, quick_defense_heuristic(it)))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)))
                .map(|(id, _)| id.clone())
                && !picks.contains(&best_def_1h)
            {
                picks.push(best_def_1h);
            }
            picks
        })
        .unwrap_or_default();

    // 4. Construct explicit Equipment Set Bonus candidate group seeds (ALL 42 live sets!)
    let mut seeds: Vec<SkillLoadout> = vec![base_loadout.clone()];

    // Add Max-Defense seed for BestCombatSafeAutoEat (comparing best 2H vs best 1H + best Offhand
    // so a +1 Armour 2H weapon never wipes out a strong Shield!)
    if goal == AutoEquipGoal::BestCombatSafeAutoEat {
        let mut def_seed = base_loadout.clone();
        for (slot_id, cands) in &equip_candidates {
            if slot_id == "MelvorBase:Weapon" || slot_id == "MelvorBase:Offhand" {
                continue;
            }
            if let Some(best_def) = cands
                .iter()
                .filter_map(|id| {
                    catalog
                        .items
                        .get(id)
                        .map(|it| (id, quick_defense_heuristic(it)))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)))
                .filter(|(_, s)| *s > 0.0)
                .map(|(id, _)| id.clone())
            {
                equip_item_safely(catalog, &mut def_seed, slot_id, &best_def, &base_loadout);
            }
        }

        let weapon_cands = equip_candidates.get("MelvorBase:Weapon");
        let offhand_cands = equip_candidates.get("MelvorBase:Offhand");
        let best_2h = weapon_cands.and_then(|cands| {
            cands
                .iter()
                .filter(|id| weapon_occupies_offhand(catalog, id))
                .filter_map(|id| {
                    catalog
                        .items
                        .get(id)
                        .map(|it| (id.clone(), quick_defense_heuristic(it)))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
        });
        let best_1h = weapon_cands.and_then(|cands| {
            cands
                .iter()
                .filter(|id| !weapon_occupies_offhand(catalog, id))
                .filter_map(|id| {
                    catalog
                        .items
                        .get(id)
                        .map(|it| (id.clone(), quick_defense_heuristic(it)))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
        });
        let best_offhand = offhand_cands.and_then(|cands| {
            cands
                .iter()
                .filter_map(|id| {
                    catalog
                        .items
                        .get(id)
                        .map(|it| (id.clone(), quick_defense_heuristic(it)))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
        });

        let score_2h = best_2h.as_ref().map_or(0.0, |(_, s)| *s);
        let score_1h = best_1h.as_ref().map_or(0.0, |(_, s)| *s);
        let score_oh = best_offhand.as_ref().map_or(0.0, |(_, s)| *s);
        if score_2h > score_1h + score_oh && score_2h > 0.0 {
            if let Some((w2h, _)) = best_2h {
                equip_item_safely(
                    catalog,
                    &mut def_seed,
                    "MelvorBase:Weapon",
                    &w2h,
                    &base_loadout,
                );
            }
        } else {
            let cur_weapon_is_2h = def_seed
                .equipment
                .get("MelvorBase:Weapon")
                .is_some_and(|wid| weapon_occupies_offhand(catalog, wid));
            if let Some((oh_id, oh_s)) = best_offhand
                && oh_s > 0.0
            {
                if cur_weapon_is_2h {
                    if let Some((w1h, _)) = best_1h
                        .clone()
                        .or_else(|| top_1h_weapon_shortlist.first().map(|id| (id.clone(), 0.0)))
                    {
                        equip_item_safely(
                            catalog,
                            &mut def_seed,
                            "MelvorBase:Weapon",
                            &w1h,
                            &base_loadout,
                        );
                    }
                } else if let Some((w1h, w1h_s)) = best_1h
                    && w1h_s > 0.0
                {
                    equip_item_safely(
                        catalog,
                        &mut def_seed,
                        "MelvorBase:Weapon",
                        &w1h,
                        &base_loadout,
                    );
                }
                equip_item_safely(
                    catalog,
                    &mut def_seed,
                    "MelvorBase:Offhand",
                    &oh_id,
                    &base_loadout,
                );
            } else if let Some((w1h, w1h_s)) = best_1h
                && w1h_s > 0.0
            {
                equip_item_safely(
                    catalog,
                    &mut def_seed,
                    "MelvorBase:Weapon",
                    &w1h,
                    &base_loadout,
                );
            }
        }
        seeds.push(def_seed);
    }

    // Explicit Set Bonus group seeds (equipment & toolbelt sets, aligned with `stats.rs`)
    let mut set_group_loadouts: Vec<SkillLoadout> = Vec::new();
    for set_bonus in catalog.equipment_set_bonuses.values() {
        let applies_to_equipment = set_bonus.applies_to.is_empty()
            || set_bonus
                .applies_to
                .iter()
                .any(|c| c.entity == "MelvorBase:Combat" && c.component == "Equipment");
        let mut eq_pairs: Vec<(String, String)> = Vec::new();
        let mut used_eq_slots: BTreeSet<String> = BTreeSet::new();
        let mut tb_by_skill: BTreeMap<Option<String>, Vec<(String, String)>> = BTreeMap::new();
        let mut used_tb_slots_by_skill: BTreeMap<Option<String>, BTreeSet<String>> =
            BTreeMap::new();
        let mut used_tb_items_by_skill: BTreeMap<Option<String>, BTreeSet<String>> =
            BTreeMap::new();

        for item_id in &set_bonus.items {
            if applies_to_equipment
                && let Some((slot_id, _)) = equip_candidates.iter().find(|(s, ids)| {
                    !used_eq_slots.contains(*s) && ids.iter().any(|x| x == item_id)
                })
            {
                let conflicts_occupied = catalog
                    .items
                    .get(item_id)
                    .and_then(|it| it.capabilities.equipment.as_ref())
                    .is_some_and(|eq| {
                        eq.occupies_slots
                            .iter()
                            .any(|occ| occ != slot_id && used_eq_slots.contains(occ))
                    });
                if !conflicts_occupied {
                    used_eq_slots.insert(slot_id.clone());
                    eq_pairs.push((slot_id.clone(), item_id.clone()));
                    continue;
                }
            }
            let matching_tb_slot = toolbelt_candidates
                .iter()
                .filter(|(slot_id, ids)| {
                    let slot_skill = catalog
                        .toolbelt_slots
                        .get(*slot_id)
                        .and_then(|sd| sd.skill_id.as_deref())
                        .or(Some(skill_id.as_str()));
                    let skill_ok = set_bonus.applies_to.is_empty()
                        || slot_skill.is_some_and(|s| {
                            set_bonus
                                .applies_to
                                .iter()
                                .any(|c| c.entity == s && c.component == "Toolbelt")
                        });
                    let sk_key = slot_skill.map(str::to_owned);
                    skill_ok
                        && !used_tb_slots_by_skill
                            .get(&sk_key)
                            .is_some_and(|u| u.contains(*slot_id))
                        && !used_tb_items_by_skill
                            .get(&sk_key)
                            .is_some_and(|u| u.contains(item_id))
                        && ids.iter().any(|x| x == item_id)
                })
                .min_by_key(|(slot_id, _)| {
                    if base_loadout.toolbelt.get(*slot_id) == Some(item_id) {
                        0
                    } else {
                        1
                    }
                })
                .map(|(slot_id, _)| {
                    let slot_skill = catalog
                        .toolbelt_slots
                        .get(slot_id)
                        .and_then(|sd| sd.skill_id.as_deref())
                        .or(Some(skill_id.as_str()))
                        .map(str::to_owned);
                    (slot_skill, slot_id.clone())
                });
            if let Some((sk_key, slot_id)) = matching_tb_slot {
                used_tb_slots_by_skill
                    .entry(sk_key.clone())
                    .or_default()
                    .insert(slot_id.clone());
                used_tb_items_by_skill
                    .entry(sk_key.clone())
                    .or_default()
                    .insert(item_id.clone());
                tb_by_skill
                    .entry(sk_key)
                    .or_default()
                    .push((slot_id, item_id.clone()));
            }
        }
        let best_tb_pairs = tb_by_skill
            .into_values()
            .max_by_key(Vec::len)
            .unwrap_or_default();
        let max_achievable = eq_pairs.len().max(best_tb_pairs.len()) as u32;
        let min_tier = set_bonus
            .bonuses
            .iter()
            .map(|t| t.item_count)
            .min()
            .unwrap_or(u32::MAX);
        if max_achievable >= min_tier {
            let mut set_seed = base_loadout.clone();
            if eq_pairs.len() as u32 >= min_tier {
                for (slot_id, item_id) in &eq_pairs {
                    equip_item_safely(catalog, &mut set_seed, slot_id, item_id, &base_loadout);
                }
            }
            if best_tb_pairs.len() as u32 >= min_tier {
                for (slot_id, item_id) in &best_tb_pairs {
                    if set_seed
                        .toolbelt
                        .iter()
                        .any(|(other_slot, other_id)| other_slot != slot_id && other_id == item_id)
                    {
                        continue;
                    }
                    equip_toolbelt_safely(catalog, &mut set_seed, slot_id, item_id, &base_loadout);
                }
            }
            if active_set_bonuses_for_loadout(catalog, &skill_id, &set_seed)
                .iter()
                .any(|id| id == &set_bonus.id)
            {
                set_group_loadouts.push(set_seed.clone());
                seeds.push(set_seed);
            }
        }
    }

    // Deduplicate seeds and score all of them
    let mut unique_seeds: Vec<SkillLoadout> = Vec::new();
    for s in seeds {
        if !unique_seeds.contains(&s) {
            unique_seeds.push(s);
        }
    }

    let seed_metrics = eval_cache.evaluate_batch(
        catalog,
        profile,
        target,
        &skill_id,
        &chain_ctx,
        &unique_seeds,
        search_trials,
        cache,
        probes_ref,
        token,
    )?;
    candidates_evaluated += unique_seeds.len();
    let mut scored_seeds: Vec<(SkillLoadout, LoadoutMetrics)> =
        unique_seeds.into_iter().zip(seed_metrics).collect();

    // Sort seeds best-first using strict total-order `cmp_metrics_total` (never panics!)
    scored_seeds.sort_by(|a, b| cmp_metrics_total(goal, &b.1, &a.1));

    // 5. Coordinate ascent on top 4 seeds (slot-wise swaps + coupled moves + consumable swaps)
    let top_k = scored_seeds.len().min(4);
    let mut best_loadout = base_loadout.clone();
    let mut best_metrics = eval_cache.evaluate(
        catalog,
        profile,
        target,
        &skill_id,
        &chain_ctx,
        &best_loadout,
        search_trials,
        cache,
        probes_ref,
    );
    candidates_evaluated += 1;

    let compatible_ammo_for_weapon = |weapon_id: &str| -> Vec<String> {
        if !include_consumables {
            return Vec::new();
        }
        let Some(req_ammo) = catalog
            .items
            .get(weapon_id)
            .and_then(|it| it.capabilities.weapon.as_ref())
            .and_then(|w| w.required_ammo_type.as_deref())
        else {
            return Vec::new();
        };
        equip_candidates
            .get("MelvorBase:Ammo")
            .map(|cands| {
                cands
                    .iter()
                    .filter(|aid| {
                        catalog
                            .items
                            .get(*aid)
                            .and_then(|it| it.capabilities.equipment.as_ref())
                            .and_then(|eq| eq.ammo_type.as_deref())
                            == Some(req_ammo)
                    })
                    .take(2)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };

    for (seed_lo, seed_m) in scored_seeds.into_iter().take(top_k) {
        check_cancel()?;
        let mut cur_lo = seed_lo;
        let mut cur_m = seed_m;

        for _pass in 0..2 {
            let mut improved = false;

            // Equipment slot-wise ascent (with coupled `2H <-> 1H + Offhand` & `Ranged <-> Ammo` moves)
            for (slot_id, cands) in &equip_candidates {
                check_cancel()?;
                let mut best_slot_lo = cur_lo.clone();
                let mut best_slot_m = cur_m.clone();
                let cur_weapon_is_2h = cur_lo
                    .equipment
                    .get("MelvorBase:Weapon")
                    .is_some_and(|wid| weapon_occupies_offhand(catalog, wid));
                let mut moves: Vec<SkillLoadout> = Vec::new();

                // Evaluate unequipping a harmful piece (e.g. negative stats / interval penalty).
                if cur_lo.equipment.contains_key(slot_id)
                    && (include_consumables || !locked_cons_eq_slots.contains(slot_id.as_str()))
                {
                    let mut trial_lo = cur_lo.clone();
                    if let Some(rem_id) = trial_lo.equipment.remove(slot_id) {
                        trial_lo
                            .extra_consumables
                            .retain(|k, c| k != slot_id && c.item_id != rem_id);
                        if slot_id == "MelvorBase:Ammo"
                            || (slot_id == "MelvorBase:Weapon"
                                && trial_lo.ammo.as_ref().is_some_and(|a| a.item_id == rem_id))
                        {
                            trial_lo.ammo = None;
                        }
                        if slot_id == "MelvorBase:Weapon" {
                            reconcile_attack_stance(
                                catalog,
                                &mut trial_lo,
                                &base_loadout,
                                Some(rem_id.as_str()),
                            );
                        }
                    }
                    moves.push(trial_lo);
                }

                for item_id in cands {
                    if cur_lo.equipment.get(slot_id) == Some(item_id) {
                        continue;
                    }
                    let mut trial_lo = cur_lo.clone();
                    equip_item_safely(catalog, &mut trial_lo, slot_id, item_id, &base_loadout);
                    moves.push(trial_lo.clone());

                    // Coupled move 1: switching to a 1H weapon with empty Offhand (e.g. from 2H) -> pair with top Offhands
                    if slot_id == "MelvorBase:Weapon"
                        && !weapon_occupies_offhand(catalog, item_id)
                        && !trial_lo.equipment.contains_key("MelvorBase:Offhand")
                    {
                        let compat_ammos = compatible_ammo_for_weapon(item_id);
                        for oh_id in &top_offhand_shortlist {
                            let mut paired_lo = trial_lo.clone();
                            equip_item_safely(
                                catalog,
                                &mut paired_lo,
                                "MelvorBase:Offhand",
                                oh_id,
                                &base_loadout,
                            );
                            moves.push(paired_lo.clone());
                            if let Some(best_ammo) = compat_ammos.first()
                                && paired_lo.equipment.get("MelvorBase:Ammo") != Some(best_ammo)
                            {
                                let mut ranged_paired = paired_lo;
                                equip_item_safely(
                                    catalog,
                                    &mut ranged_paired,
                                    "MelvorBase:Ammo",
                                    best_ammo,
                                    &base_loadout,
                                );
                                moves.push(ranged_paired);
                            }
                        }
                    }

                    // Coupled move 2: Ranged weapon paired with best owned compatible ammo (when `include_consumables`)
                    if slot_id == "MelvorBase:Weapon" {
                        for ammo_id in compatible_ammo_for_weapon(item_id) {
                            if trial_lo.equipment.get("MelvorBase:Ammo") == Some(&ammo_id) {
                                continue;
                            }
                            let mut ranged_lo = trial_lo.clone();
                            equip_item_safely(
                                catalog,
                                &mut ranged_lo,
                                "MelvorBase:Ammo",
                                &ammo_id,
                                &base_loadout,
                            );
                            moves.push(ranged_lo);
                        }
                    }

                    // Coupled move 3: Equipping an Offhand when currently wearing a 2H weapon -> pair with top 1H weapons
                    if slot_id == "MelvorBase:Offhand" && cur_weapon_is_2h {
                        for w1h_id in &top_1h_weapon_shortlist {
                            let mut paired_lo = trial_lo.clone();
                            equip_item_safely(
                                catalog,
                                &mut paired_lo,
                                "MelvorBase:Weapon",
                                w1h_id,
                                &base_loadout,
                            );
                            moves.push(paired_lo);
                        }
                    }
                }
                let move_metrics = eval_cache.evaluate_batch(
                    catalog,
                    profile,
                    target,
                    &skill_id,
                    &chain_ctx,
                    &moves,
                    search_trials,
                    cache,
                    probes_ref,
                    token,
                )?;
                candidates_evaluated += moves.len();
                for (trial_lo, m) in moves.into_iter().zip(move_metrics) {
                    if is_better_metrics(goal, &m, &best_slot_m) {
                        best_slot_lo = trial_lo;
                        best_slot_m = m;
                    }
                }
                if best_slot_lo != cur_lo {
                    cur_lo = best_slot_lo;
                    cur_m = best_slot_m;
                    improved = true;
                }
            }

            // Toolbelt slot-wise ascent
            for (slot_id, cands) in &toolbelt_candidates {
                check_cancel()?;
                let mut best_slot_lo = cur_lo.clone();
                let mut best_slot_m = cur_m.clone();
                let mut moves: Vec<SkillLoadout> = Vec::new();
                if cur_lo.toolbelt.contains_key(slot_id)
                    && (include_consumables || !locked_cons_tb_slots.contains(slot_id.as_str()))
                {
                    let mut trial_lo = cur_lo.clone();
                    if let Some(rem_id) = trial_lo.toolbelt.remove(slot_id) {
                        trial_lo
                            .extra_consumables
                            .retain(|k, c| k != slot_id && c.item_id != rem_id);
                    }
                    moves.push(trial_lo);
                }
                for item_id in cands {
                    if cur_lo.toolbelt.get(slot_id) == Some(item_id) {
                        continue;
                    }
                    if cur_lo
                        .toolbelt
                        .iter()
                        .any(|(other_slot, other_id)| other_slot != slot_id && other_id == item_id)
                    {
                        continue;
                    }
                    let mut trial_lo = cur_lo.clone();
                    equip_toolbelt_safely(catalog, &mut trial_lo, slot_id, item_id, &base_loadout);
                    moves.push(trial_lo);
                }
                let move_metrics = eval_cache.evaluate_batch(
                    catalog,
                    profile,
                    target,
                    &skill_id,
                    &chain_ctx,
                    &moves,
                    search_trials,
                    cache,
                    probes_ref,
                    token,
                )?;
                candidates_evaluated += moves.len();
                for (trial_lo, m) in moves.into_iter().zip(move_metrics) {
                    if is_better_metrics(goal, &m, &best_slot_m) {
                        best_slot_lo = trial_lo;
                        best_slot_m = m;
                    }
                }
                if best_slot_lo != cur_lo {
                    cur_lo = best_slot_lo;
                    cur_m = best_slot_m;
                    improved = true;
                }
            }

            // Optional consumables ascent ONLY when `include_consumables == true`
            if include_consumables {
                if !food_candidates.is_empty() {
                    let mut best_f_lo = cur_lo.clone();
                    let mut best_f_m = cur_m.clone();
                    let mut moves: Vec<SkillLoadout> = Vec::new();
                    for fid in &food_candidates {
                        if cur_lo
                            .food
                            .as_ref()
                            .is_some_and(|f| f.enabled && &f.item_id == fid)
                        {
                            continue;
                        }
                        let base_food = base_loadout.food.as_ref().filter(|f| &f.item_id == fid);
                        let food_mode =
                            base_food.map_or(DepletionMode::Deplete, |f| f.depletion_mode);
                        let mut cfg = ConsumableSlotConfig::new(fid.clone(), food_mode);
                        cfg.quantity_override = base_food.and_then(|f| f.quantity_override);
                        let mut trial_lo = cur_lo.clone();
                        trial_lo.food = Some(cfg);
                        moves.push(trial_lo);
                    }
                    let move_metrics = eval_cache.evaluate_batch(
                        catalog,
                        profile,
                        target,
                        &skill_id,
                        &chain_ctx,
                        &moves,
                        search_trials,
                        cache,
                        probes_ref,
                        token,
                    )?;
                    candidates_evaluated += moves.len();
                    for (trial_lo, m) in moves.into_iter().zip(move_metrics) {
                        if is_better_metrics(goal, &m, &best_f_m) {
                            best_f_lo = trial_lo;
                            best_f_m = m;
                        }
                    }
                    if best_f_lo != cur_lo {
                        cur_lo = best_f_lo;
                        cur_m = best_f_m;
                        improved = true;
                    }
                }

                let has_toolbelt_potion = cur_lo
                    .toolbelt
                    .iter()
                    .any(|(s, id)| is_potion_toolbelt_entry(catalog, s, id));
                if !potion_candidates.is_empty()
                    || (goal == AutoEquipGoal::MaxNetGpPerHr
                        && (cur_lo.potion.is_some() || has_toolbelt_potion))
                {
                    let mut best_p_lo = cur_lo.clone();
                    let mut best_p_m = cur_m.clone();
                    let mut moves: Vec<SkillLoadout> = Vec::new();

                    // For MaxNetGpPerHr, also evaluate unequipping potions (`potion = None`)
                    if goal == AutoEquipGoal::MaxNetGpPerHr
                        && (cur_lo.potion.is_some() || has_toolbelt_potion)
                    {
                        let mut trial_lo = cur_lo.clone();
                        strip_toolbelt_potion_slots(catalog, &mut trial_lo);
                        trial_lo.potion = None;
                        moves.push(trial_lo);
                    }

                    for pid in &potion_candidates {
                        if cur_lo
                            .potion
                            .as_ref()
                            .is_some_and(|p| p.enabled && &p.item_id == pid)
                            && !has_toolbelt_potion
                        {
                            continue;
                        }
                        let base_pot = base_loadout
                            .potion
                            .as_ref()
                            .filter(|p| &p.item_id == pid)
                            .or_else(|| {
                                base_loadout
                                    .extra_consumables
                                    .values()
                                    .find(|c| &c.item_id == pid)
                            });
                        let pot_mode =
                            base_pot.map_or(DepletionMode::Deplete, |p| p.depletion_mode);
                        let mut cfg = ConsumableSlotConfig::new(pid.clone(), pot_mode);
                        cfg.quantity_override = base_pot.and_then(|p| p.quantity_override);
                        let mut trial_lo = cur_lo.clone();
                        strip_toolbelt_potion_slots(catalog, &mut trial_lo);
                        trial_lo.potion = Some(cfg);
                        moves.push(trial_lo);
                    }
                    let move_metrics = eval_cache.evaluate_batch(
                        catalog,
                        profile,
                        target,
                        &skill_id,
                        &chain_ctx,
                        &moves,
                        search_trials,
                        cache,
                        probes_ref,
                        token,
                    )?;
                    candidates_evaluated += moves.len();
                    for (trial_lo, m) in moves.into_iter().zip(move_metrics) {
                        if is_better_metrics(goal, &m, &best_p_m) {
                            best_p_lo = trial_lo;
                            best_p_m = m;
                        }
                    }
                    if best_p_lo != cur_lo {
                        cur_lo = best_p_lo;
                        cur_m = best_p_m;
                        improved = true;
                    }
                }
            }

            if !improved {
                break;
            }
        }

        if is_better_metrics(goal, &cur_m, &best_metrics) {
            best_loadout = cur_lo;
            best_metrics = cur_m;
        }
    }

    // Also ensure none of the full set-group candidates beat `best_loadout`
    let set_moves: Vec<SkillLoadout> = set_group_loadouts
        .into_iter()
        .map(|mut trial_lo| {
            if include_consumables {
                trial_lo.food = best_loadout.food.clone();
                if best_loadout.potion.is_some()
                    || base_loadout
                        .toolbelt
                        .iter()
                        .any(|(s, id)| is_potion_toolbelt_entry(catalog, s, id))
                {
                    strip_toolbelt_potion_slots(catalog, &mut trial_lo);
                }
                trial_lo.potion = best_loadout.potion.clone();
            }
            trial_lo
        })
        .collect();
    let set_metrics = eval_cache.evaluate_batch(
        catalog,
        profile,
        target,
        &skill_id,
        &chain_ctx,
        &set_moves,
        search_trials,
        cache,
        probes_ref,
        token,
    )?;
    candidates_evaluated += set_moves.len();
    for (trial_lo, m) in set_moves.into_iter().zip(set_metrics) {
        if is_better_metrics(goal, &m, &best_metrics) {
            best_loadout = trial_lo;
            best_metrics = m;
        }
    }

    // Strict invariant: if `!include_consumables`, guarantee consumables/prayers/spells are preserved
    // without re-introducing orphaned `extra_consumables` or evicted `ammo`.
    if !include_consumables {
        best_loadout.food = base_loadout.food.clone();
        best_loadout.potion = base_loadout.potion.clone();
        best_loadout.bait = base_loadout.bait.clone();
        best_loadout.trap = base_loadout.trap.clone();
        best_loadout.ammo = base_loadout.ammo.as_ref().and_then(|a| {
            let still_valid =
                if let Some(base_ammo_eq) = base_loadout.equipment.get("MelvorBase:Ammo") {
                    best_loadout.equipment.get("MelvorBase:Ammo") == Some(base_ammo_eq)
                } else if let Some(base_w) = base_loadout.equipment.get("MelvorBase:Weapon")
                    && base_w == &a.item_id
                {
                    best_loadout.equipment.get("MelvorBase:Weapon") == Some(base_w)
                } else {
                    !best_loadout.equipment.contains_key("MelvorBase:Ammo")
                };
            still_valid.then(|| a.clone())
        });
        best_loadout.extra_consumables = base_loadout
            .extra_consumables
            .iter()
            .filter(|(slot_id, cfg)| {
                let was_slotted = base_loadout.equipment.get(*slot_id) == Some(&cfg.item_id)
                    || base_loadout.toolbelt.get(*slot_id) == Some(&cfg.item_id);
                !was_slotted
                    || best_loadout.equipment.get(*slot_id) == Some(&cfg.item_id)
                    || best_loadout.toolbelt.get(*slot_id) == Some(&cfg.item_id)
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        best_loadout.prayers = base_loadout.prayers.clone();
        best_loadout.magic_spell = base_loadout.magic_spell.clone();
        best_loadout.magic_imbuement = base_loadout.magic_imbuement.clone();
    } else if best_loadout.potion.is_some() {
        strip_toolbelt_potion_slots(catalog, &mut best_loadout);
    }
    strip_disabled_slots(&mut best_loadout);
    check_cancel()?;

    // Final high-confidence verification pass on recommended loadout; never regress baseline on noise!
    // Validate final recommendation and fallback against equipment/toolbelt requirements.
    sanitize_illegal_loadout_items(catalog, profile, lookup, &mut best_loadout);
    let mut recommended = if best_loadout == base_loadout {
        baseline.clone()
    } else {
        candidates_evaluated += 1;
        eval_cache.evaluate(
            catalog,
            profile,
            target,
            &skill_id,
            &chain_ctx,
            &best_loadout,
            verify_trials,
            cache,
            probes_ref,
        )
    };
    check_cancel()?;
    if best_loadout != base_loadout && !is_better_metrics(goal, &recommended, &baseline) {
        best_loadout = base_loadout.clone();
        recommended = baseline.clone();
    }
    let _ = baseline_had_illegal_items;

    // Build slot diffs against the user's original (pre-sanitization) baseline so stripped
    // illegal items appear transparently in `slot_diffs`.
    let mut slot_diffs = Vec::new();
    let mut consumables_modified = false;
    let all_eq_slots: BTreeSet<&String> = diff_base_loadout
        .equipment
        .keys()
        .chain(best_loadout.equipment.keys())
        .collect();
    for s in all_eq_slots {
        let prev = diff_base_loadout.equipment.get(s).cloned();
        let next = best_loadout.equipment.get(s).cloned();
        if prev != next {
            if s == "MelvorBase:Ammo"
                || prev
                    .as_deref()
                    .and_then(|id| catalog.items.get(id))
                    .is_some_and(is_consumable_equipment)
                || next
                    .as_deref()
                    .and_then(|id| catalog.items.get(id))
                    .is_some_and(is_consumable_equipment)
            {
                consumables_modified = true;
            }
            slot_diffs.push(AutoEquipSlotDiff {
                category: "Equipment".to_string(),
                slot_id: s.clone(),
                previous_item_id: prev,
                recommended_item_id: next,
            });
        }
    }
    let all_tb_slots: BTreeSet<&String> = diff_base_loadout
        .toolbelt
        .keys()
        .chain(best_loadout.toolbelt.keys())
        .collect();
    for s in all_tb_slots {
        let prev = diff_base_loadout.toolbelt.get(s).cloned();
        let next = best_loadout.toolbelt.get(s).cloned();
        if prev != next {
            if prev
                .as_deref()
                .and_then(|id| catalog.items.get(id))
                .is_some_and(|it| is_consumable_toolbelt(it, s))
                || next
                    .as_deref()
                    .and_then(|id| catalog.items.get(id))
                    .is_some_and(|it| is_consumable_toolbelt(it, s))
            {
                consumables_modified = true;
            }
            slot_diffs.push(AutoEquipSlotDiff {
                category: "Toolbelt".to_string(),
                slot_id: s.clone(),
                previous_item_id: prev,
                recommended_item_id: next,
            });
        }
    }

    if diff_base_loadout.food != best_loadout.food {
        consumables_modified = true;
        slot_diffs.push(AutoEquipSlotDiff {
            category: "Food".to_string(),
            slot_id: "Food".to_string(),
            previous_item_id: diff_base_loadout.food.as_ref().map(|f| f.item_id.clone()),
            recommended_item_id: best_loadout.food.as_ref().map(|f| f.item_id.clone()),
        });
    }
    if diff_base_loadout.potion != best_loadout.potion {
        consumables_modified = true;
        slot_diffs.push(AutoEquipSlotDiff {
            category: "Potion".to_string(),
            slot_id: "Potion".to_string(),
            previous_item_id: diff_base_loadout.potion.as_ref().map(|p| p.item_id.clone()),
            recommended_item_id: best_loadout.potion.as_ref().map(|p| p.item_id.clone()),
        });
    }
    if diff_base_loadout.ammo != best_loadout.ammo {
        consumables_modified = true;
        if !slot_diffs
            .iter()
            .any(|d| d.category == "Equipment" && d.slot_id == "MelvorBase:Ammo")
        {
            slot_diffs.push(AutoEquipSlotDiff {
                category: "Ammo".to_string(),
                slot_id: "Ammo".to_string(),
                previous_item_id: diff_base_loadout.ammo.as_ref().map(|a| a.item_id.clone()),
                recommended_item_id: best_loadout.ammo.as_ref().map(|a| a.item_id.clone()),
            });
        }
    }
    if diff_base_loadout.extra_consumables != best_loadout.extra_consumables {
        consumables_modified = true;
    }

    let mut warnings = Vec::new();
    if goal == AutoEquipGoal::BestCombatSafeAutoEat
        && (recommended.death_probability > 0.0 || recommended.lethal_oneshot_warning)
    {
        warnings.push(
            "The recommended loadout still showed deaths or lethal hit risk in the gear search."
                .to_string(),
        );
    }

    let active_set_bonuses = active_set_bonuses_for_loadout(catalog, &skill_id, &best_loadout);
    Ok(AutoEquipResult {
        goal,
        skill_id,
        active_set_bonuses,
        recommended_loadout: best_loadout,
        slot_diffs,
        baseline_xp_per_hr: baseline.xp_per_hr,
        baseline_net_gp_per_hr: baseline.net_gp_per_hr,
        baseline_actions_per_hr: baseline.actions_per_hr,
        baseline_death_probability: baseline.death_probability,
        baseline_lethal_oneshot_warning: baseline.lethal_oneshot_warning,
        recommended_xp_per_hr: recommended.xp_per_hr,
        recommended_net_gp_per_hr: recommended.net_gp_per_hr,
        recommended_actions_per_hr: recommended.actions_per_hr,
        recommended_death_probability: recommended.death_probability,
        recommended_lethal_oneshot_warning: recommended.lethal_oneshot_warning,
        delta_xp_per_hr: recommended.xp_per_hr - baseline.xp_per_hr,
        delta_net_gp_per_hr: recommended.net_gp_per_hr - baseline.net_gp_per_hr,
        delta_actions_per_hr: recommended.actions_per_hr - baseline.actions_per_hr,
        delta_death_probability: recommended.death_probability - baseline.death_probability,
        consumables_modified,
        candidates_evaluated,
        warnings,
    })
}

/// Precomputed player-owned Combat loadout preset for fast Stage-1 combat screening across all
/// enemies and dungeons (respecting Melee / Ranged / Magic Combat Triangle & Auto-Eat safety).
#[derive(Debug, Clone)]
pub struct OwnedCombatPreset {
    pub style_label: &'static str,
    pub is_equipped_baseline: bool,
    pub loadout: SkillLoadout,
    pub swaps: usize,
}

fn weapon_combat_style(catalog: &GameCatalog, item: &Item) -> &'static str {
    let Some(wp) = &item.capabilities.weapon else {
        return "Melee";
    };
    if let Some(wt_def) = catalog.weapon_types.get(&wp.weapon_type) {
        for stance_id in &wt_def.stances {
            if let Some(st) = catalog.attack_stances.get(stance_id) {
                if st.combat_style == "MelvorBase:Magic" {
                    return "Magic";
                }
                if st.combat_style == "MelvorBase:Ranged" {
                    return "Ranged";
                }
                if st.combat_style == "MelvorBase:Melee" {
                    return "Melee";
                }
            }
        }
    }
    let wt = wp.weapon_type.to_ascii_lowercase();
    if wt.contains("staff") || wt.contains("wand") || wt.contains("magic") || wt.contains("tome") {
        "Magic"
    } else if wt.contains("bow") || wt.contains("ranged") || wt.contains("throw") {
        "Ranged"
    } else {
        "Melee"
    }
}

// Weapons and armour use the accuracy statistic of the actual stance.
// In particular magic stances use OffensiveAttackBonus and
// DefensiveAttackBonus. Heavy armour can push accuracy to the game floor.
fn accuracy_bonus(item: &Item, stance: Option<&mi2_data::AttackStance>) -> f64 {
    item.capabilities
        .equipment
        .as_ref()
        .and_then(|eq| eq.stats.stats.get(&stance?.accuracy_stat))
        .copied()
        .unwrap_or_default()
}

pub(crate) fn style_offense_score(
    item: &Item,
    style: &str,
    stance: Option<&mi2_data::AttackStance>,
) -> f64 {
    let Some(eq) = &item.capabilities.equipment else {
        return 0.0;
    };
    let s = &eq.stats.stats;
    let damage = match style {
        "Melee" => {
            s.get("MelvorBase:MeleeStrengthBonus")
                .copied()
                .unwrap_or_default()
                * 3.
        }
        "Ranged" => {
            s.get("MelvorBase:RangedStrengthBonus")
                .copied()
                .unwrap_or_default()
                * 3.
        }
        "Magic" => {
            s.get("MelvorBase:MagicDamageBonus")
                .copied()
                .unwrap_or_default()
                * 300.
        }
        _ => 0.,
    };
    let power = eq.stats.power_ratings.values().sum::<f64>();
    damage + power + accuracy_bonus(item, stance)
}

pub(crate) fn count_loadout_swaps(base: &SkillLoadout, candidate: &SkillLoadout) -> usize {
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for k in base.equipment.keys().chain(candidate.equipment.keys()) {
        keys.insert(k.as_str());
    }
    let mut swaps = keys
        .into_iter()
        .filter(|k| base.equipment.get(*k) != candidate.equipment.get(*k))
        .count();
    if base.food.as_ref().map(|f| &f.item_id) != candidate.food.as_ref().map(|f| &f.item_id) {
        swaps += 1;
    }
    if base.attack_stance != candidate.attack_stance {
        swaps += 1;
    }
    if base.magic_spell != candidate.magic_spell {
        swaps += 1;
    }
    swaps
}

/// A candidate gate only. A hit, a prayer activation or a spell still
/// has to be funded by a complete, affordable route.
pub(crate) fn has_refill(catalog: &GameCatalog, profile: &PlayerProfile, id: &str) -> bool {
    catalog
        .acquisition_index
        .sources_for_item(id, profile, false)
        .iter()
        .any(|s| {
            s.status.is_unlocked()
                && matches!(
                    s.kind,
                    SourceKind::Recipe { .. }
                        | SourceKind::ShopPurchase { .. }
                        | SourceKind::Gathering { .. }
                )
        })
}

/// Builds up to 7 player-owned Combat presets ONCE per Rankings scan (`< 5ms`):
/// Equipped Baseline + Best Owned Melee / Ranged / Magic (both DPS and Safe/Tanky variants),
/// strictly using items, weapons, ammo, spells, and food the player actually owns & has unlocked.
pub fn precompute_owned_combat_presets(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
) -> Vec<OwnedCombatPreset> {
    combat_presets(catalog, profile, false, |_| true)
}

/// A profile can use a bow or staff after obtaining its next
/// consumable. In a funded search the entire order is priced and validated
/// later. The equipped-only Rankings scan still requires stock on hand.
#[derive(Clone)]
pub(crate) struct CombatPresetInventory<'a> {
    base_loadout: SkillLoadout,
    preset_base_loadout: SkillLoadout,
    owned_by_slot: BTreeMap<String, Vec<&'a Item>>,
    best_food: Option<String>,
    base_food_usable: bool,
    stale_consumable_slots: Vec<String>,
    spells: Vec<&'a mi2_data::MagicSpell>,
}

impl<'a> CombatPresetInventory<'a> {
    pub(crate) fn build(
        catalog: &'a GameCatalog,
        profile: &PlayerProfile,
        price_refills: bool,
    ) -> Self {
        let lookup = catalog.acquisition_index.lookup();
        let base_loadout = profile.loadout_for_skill("MelvorBase:Combat");
        let mut preset_base_loadout = base_loadout.clone();
        strip_disabled_slots(&mut preset_base_loadout);
        sanitize_illegal_loadout_items(catalog, profile, lookup, &mut preset_base_loadout);

        let mut eq_slots_by_type: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
        for (slot_id, slot_def) in &catalog.equipment_slots {
            if DISABLED_SLOT_IDS.contains(&slot_id.as_str()) {
                continue;
            }
            if !evaluate_requirements_with_lookup(&slot_def.unlock_requirements, profile, lookup)
                .is_unlocked()
            {
                continue;
            }
            eq_slots_by_type
                .entry(slot_def.fits_type.as_str())
                .or_default()
                .push(slot_id.as_str());
        }
        let mut owned_by_slot: BTreeMap<String, Vec<&'a Item>> = BTreeMap::new();
        let mut stale_consumable_slots: Vec<String> = Vec::new();
        let mut best_food_entry: Option<(String, i64)> = None;
        for item in catalog.items.values() {
            let cons_qty = profile.owned_pool.consumable_quantity(&item.id);
            if let Some(eq) = &item.capabilities.equipment
                && let Some(slots) = eq_slots_by_type.get(eq.equipment_type.as_str())
            {
                let is_owned = profile.owned_pool.is_owned(&item.id);
                let is_cons = is_consumable_equipment(item);
                let mut req_ok: Option<bool> = None;
                for &slot_id in slots {
                    let already_eq = base_loadout.equipment.get(slot_id) == Some(&item.id);
                    let refillable = price_refills
                        && slot_id == "MelvorBase:Ammo"
                        && eq.ammo_type.is_some()
                        && has_refill(catalog, profile, &item.id);
                    if !is_owned && !already_eq && !refillable {
                        continue;
                    }
                    let (explicitly_disabled_or_zero, equipped_cons_usable) = if already_eq {
                        let extra_cfg = base_loadout
                            .extra_consumables
                            .get(slot_id)
                            .filter(|c| c.item_id == item.id);
                        let slot_cfg = if slot_id == "MelvorBase:Ammo"
                            || (slot_id == "MelvorBase:Weapon" && is_self_ammo_thrown_weapon(item))
                        {
                            let ammo_cfg =
                                base_loadout.ammo.as_ref().filter(|c| c.item_id == item.id);
                            ammo_cfg
                                .filter(|c| c.enabled)
                                .or_else(|| extra_cfg.filter(|c| c.enabled))
                                .or(ammo_cfg)
                                .or(extra_cfg)
                        } else {
                            extra_cfg
                        };
                        let disabled_or_zero = slot_cfg.is_some_and(|c| {
                            !c.enabled
                                || (c.depletion_mode == DepletionMode::Deplete
                                    && c.quantity_override == Some(0))
                        });
                        let usable = slot_cfg.is_some_and(|c| {
                            c.enabled
                                && (matches!(
                                    c.depletion_mode,
                                    DepletionMode::Infinite | DepletionMode::SelfSustain
                                ) || c.quantity_override.unwrap_or(cons_qty) > 0)
                        });
                        (disabled_or_zero, usable)
                    } else {
                        (false, false)
                    };
                    if is_cons
                        && (explicitly_disabled_or_zero
                            || (cons_qty == 0 && !refillable && !equipped_cons_usable))
                    {
                        if already_eq {
                            stale_consumable_slots.push(slot_id.to_owned());
                        }
                        continue;
                    }
                    let ok = *req_ok.get_or_insert_with(|| {
                        evaluate_requirements_with_lookup(&eq.requirements, profile, lookup)
                            .is_unlocked()
                    });
                    if !ok {
                        break;
                    }
                    owned_by_slot
                        .entry(slot_id.to_owned())
                        .or_default()
                        .push(item);
                }
            }
            if let Some(f) = item.capabilities.food.as_ref()
                && cons_qty > 0
            {
                let better = best_food_entry.as_ref().is_none_or(|(bid, bh)| {
                    f.base_healing > *bh || (f.base_healing == *bh && item.id < *bid)
                });
                if better {
                    best_food_entry = Some((item.id.clone(), f.base_healing));
                }
            }
        }
        let best_food: Option<String> = best_food_entry.map(|(id, _)| id);
        let base_food_usable = base_loadout.food.as_ref().is_some_and(|f| {
            f.enabled
                && catalog
                    .items
                    .get(&f.item_id)
                    .and_then(|it| it.capabilities.food.as_ref())
                    .is_some()
                && (f.depletion_mode != DepletionMode::Deplete
                    || f.quantity_override
                        .unwrap_or_else(|| profile.owned_pool.consumable_quantity(&f.item_id))
                        > 0)
        });

        let runes_infinite = base_loadout.rune_depletion_mode == DepletionMode::Infinite;
        let runes_self_sustain = base_loadout.rune_depletion_mode == DepletionMode::SelfSustain;
        let mut spells: Vec<&'a mi2_data::MagicSpell> = catalog
            .magic_spells
            .values()
            .filter(|sp| {
                evaluate_requirements_with_lookup(
                    &catalog.effective_magic_spell_requirements(sp),
                    profile,
                    lookup,
                )
                .is_unlocked()
                    && sp.rune_costs.iter().all(|rc| {
                        rc.quantity <= 0
                            || runes_infinite
                            || profile.owned_pool.consumable_quantity(&rc.item_id)
                                >= rc.quantity as u64
                            || ((price_refills || runes_self_sustain)
                                && has_refill(catalog, profile, &rc.item_id))
                    })
            })
            .collect();
        spells.sort_by(|a, b| {
            let sa: f64 = a
                .stats
                .stats
                .get("MelvorBase:SpellMaxHit")
                .copied()
                .unwrap_or_else(|| a.stats.power_ratings.values().sum());
            let sb: f64 = b
                .stats
                .stats
                .get("MelvorBase:SpellMaxHit")
                .copied()
                .unwrap_or_else(|| b.stats.power_ratings.values().sum());
            sa.total_cmp(&sb).then_with(|| a.id.cmp(&b.id))
        });

        Self {
            base_loadout,
            preset_base_loadout,
            owned_by_slot,
            best_food,
            base_food_usable,
            stale_consumable_slots,
            spells,
        }
    }

    // The equipped preset stays unchanged. Stance-only and weapon-change
    // alternatives should both be allowed to eat stocked food.
    /// Mastery also evaluates a separate, finite owned-inventory pass.
    /// A handful of powerful drops must not displace arrows we can produce
    /// throughout a long order in this second pass.
    pub(crate) fn prefer_refills(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        excluded: &std::collections::BTreeSet<String>,
    ) {
        if let Some(ammo) = self.owned_by_slot.get_mut("MelvorBase:Ammo") {
            ammo.retain(|item| {
                catalog
                    .acquisition_index
                    .sources_for_item(&item.id, profile, false)
                    .iter()
                    .any(|s| {
                        matches!(
                            s.kind,
                            SourceKind::Recipe { .. }
                                | SourceKind::ShopPurchase { .. }
                                | SourceKind::Gathering { .. }
                        ) && profile
                            .preferred_sources
                            .get(&item.id)
                            .is_none_or(|pin| pin == &s.source_id)
                            && !crate::chain::probes::source_uses_excluded_skill(
                                catalog,
                                profile,
                                excluded,
                                &s.source_id,
                            )
                    })
            });
        }
        if let Some(food) =
            crate::planner::guide::matrix::best_renewable_food(catalog, profile, excluded)
        {
            self.best_food = Some(food);
            self.base_food_usable = false;
        }
    }

    pub(crate) fn supply_owned_food(&self, lo: &mut SkillLoadout) {
        if !self.base_food_usable
            && let Some(id) = &self.best_food
        {
            lo.food = Some(ConsumableSlotConfig::new(
                id.clone(),
                DepletionMode::Deplete,
            ));
        }
    }

    pub(crate) fn presets_for(
        &self,
        catalog: &GameCatalog,
        qualifies: impl Fn(&mi2_data::AttackStance) -> bool,
    ) -> Vec<OwnedCombatPreset> {
        let base_loadout = &self.base_loadout;
        let owned_by_slot = &self.owned_by_slot;
        let spells = &self.spells;
        let mut presets: Vec<OwnedCombatPreset> = vec![OwnedCombatPreset {
            style_label: "Equipped",
            is_equipped_baseline: true,
            loadout: base_loadout.clone(),
            swaps: 0,
        }];
        let spell_for = |item: &Item| {
            let allowed = &item.capabilities.weapon.as_ref()?.elements;
            spells
                .iter()
                .rev()
                .find(|sp| allowed.is_empty() || allowed.contains(&sp.element))
                .copied()
        };

        let weapons = owned_by_slot
            .get("MelvorBase:Weapon")
            .cloned()
            .unwrap_or_default();
        let ammos = owned_by_slot
            .get("MelvorBase:Ammo")
            .cloned()
            .unwrap_or_default();

        for style in ["Melee", "Ranged", "Magic"] {
            let style_id = match style {
                "Melee" => "MelvorBase:Melee",
                "Ranged" => "MelvorBase:Ranged",
                _ => "MelvorBase:Magic",
            };
            let stance_for_weapon = |w: &Item| {
                let wt_id = &w.capabilities.weapon.as_ref()?.weapon_type;
                if let Some(wt) = catalog.weapon_types.get(wt_id)
                    && !wt.stances.is_empty()
                {
                    return wt
                        .stances
                        .iter()
                        .filter_map(|id| catalog.attack_stances.get(id))
                        .find(|stance| qualifies(stance));
                }
                catalog
                    .attack_stances
                    .values()
                    .find(|st| st.combat_style == style_id && qualifies(st))
            };
            let style_weapons: Vec<&Item> = weapons
                .iter()
                .copied()
                .filter(|it| {
                    if weapon_combat_style(catalog, it) != style
                        || stance_for_weapon(it).is_none()
                        || (style == "Magic" && spell_for(it).is_none())
                    {
                        return false;
                    }
                    if let Some(req_ammo) = it
                        .capabilities
                        .weapon
                        .as_ref()
                        .and_then(|w| w.required_ammo_type.as_deref())
                    {
                        return it
                            .capabilities
                            .equipment
                            .as_ref()
                            .and_then(|e| e.ammo_type.as_deref())
                            == Some(req_ammo)
                            || ammos.iter().any(|a| {
                                a.capabilities
                                    .equipment
                                    .as_ref()
                                    .and_then(|e| e.ammo_type.as_deref())
                                    == Some(req_ammo)
                            });
                    }
                    true
                })
                .collect();
            if style_weapons.is_empty() {
                continue;
            }

            for tanky in [false, true] {
                let mut lo = self.preset_base_loadout.clone();
                for slot_id in &self.stale_consumable_slots {
                    if let Some(evicted) = lo.equipment.remove(slot_id) {
                        lo.extra_consumables
                            .retain(|k, c| k != slot_id && c.item_id != evicted);
                        if slot_id == "MelvorBase:Ammo"
                            || lo.ammo.as_ref().is_some_and(|a| a.item_id == evicted)
                        {
                            lo.ammo = None;
                        }
                    }
                }
                let weapon_score =
                    |weapon: &Item| style_offense_score(weapon, style, stance_for_weapon(weapon));
                let best_w = style_weapons.iter().copied().max_by(|a, b| {
                    let sa = if tanky {
                        weapon_score(a) * 0.5
                            + quick_defense_heuristic(a)
                            + if weapon_occupies_offhand(catalog, &a.id) {
                                0.0
                            } else {
                                25.0
                            }
                    } else {
                        weapon_score(a)
                    };
                    let sb = if tanky {
                        weapon_score(b) * 0.5
                            + quick_defense_heuristic(b)
                            + if weapon_occupies_offhand(catalog, &b.id) {
                                0.0
                            } else {
                                25.0
                            }
                    } else {
                        weapon_score(b)
                    };
                    sa.total_cmp(&sb).then_with(|| a.id.cmp(&b.id))
                });
                let Some(chosen_w) = best_w else {
                    continue;
                };

                let stance = stance_for_weapon(chosen_w);

                for (slot_id, cands) in owned_by_slot {
                    if slot_id == "MelvorBase:Weapon"
                        || slot_id == "MelvorBase:Ammo"
                        || (slot_id == "MelvorBase:Offhand"
                            && weapon_occupies_offhand(catalog, &chosen_w.id))
                    {
                        continue;
                    }
                    // The offensive preset may leave a slot empty. Otherwise
                    // even the only owned piece (e.g. melee plate while casting)
                    // is compulsory in both the defensive and offensive presets.
                    let best_piece = cands
                        .iter()
                        .copied()
                        .filter(|item| {
                            tanky
                                || accuracy_bonus(item, stance) >= 0.
                                || style_offense_score(item, style, stance) > 0.
                        })
                        .max_by(|a, b| {
                            let sa = if tanky {
                                quick_defense_heuristic(a) * 2.0
                                    + style_offense_score(a, style, stance) * 0.25
                            } else {
                                style_offense_score(a, style, stance)
                                    + quick_defense_heuristic(a) * 0.3
                            };
                            let sb = if tanky {
                                quick_defense_heuristic(b) * 2.0
                                    + style_offense_score(b, style, stance) * 0.25
                            } else {
                                style_offense_score(b, style, stance)
                                    + quick_defense_heuristic(b) * 0.3
                            };
                            sa.total_cmp(&sb).then_with(|| a.id.cmp(&b.id))
                        });
                    if let Some(piece) = best_piece {
                        equip_item_safely(catalog, &mut lo, slot_id, &piece.id, base_loadout);
                    } else if !tanky {
                        lo.equipment.remove(slot_id);
                        lo.extra_consumables.remove(slot_id);
                    }
                }

                equip_item_safely(
                    catalog,
                    &mut lo,
                    "MelvorBase:Weapon",
                    &chosen_w.id,
                    base_loadout,
                );
                if let Some(req_ammo) = chosen_w
                    .capabilities
                    .weapon
                    .as_ref()
                    .and_then(|w| w.required_ammo_type.as_deref())
                    && chosen_w
                        .capabilities
                        .equipment
                        .as_ref()
                        .and_then(|e| e.ammo_type.as_deref())
                        != Some(req_ammo)
                    && let Some(best_ammo) = ammos
                        .iter()
                        .copied()
                        .filter(|a| {
                            a.capabilities
                                .equipment
                                .as_ref()
                                .and_then(|e| e.ammo_type.as_deref())
                                == Some(req_ammo)
                        })
                        .max_by(|a, b| {
                            style_offense_score(a, style, stance)
                                .total_cmp(&style_offense_score(b, style, stance))
                                .then_with(|| a.id.cmp(&b.id))
                        })
                {
                    equip_item_safely(
                        catalog,
                        &mut lo,
                        "MelvorBase:Ammo",
                        &best_ammo.id,
                        base_loadout,
                    );
                }
                if is_self_ammo_thrown_weapon(chosen_w) {
                    // A thrown stack is the weapon and the ammunition. Do not add
                    // the bonuses or stock limits of a previously equipped quiver.
                    lo.equipment.remove("MelvorBase:Ammo");
                    lo.extra_consumables.remove("MelvorBase:Ammo");
                    if lo.ammo.as_ref().is_none_or(|a| a.item_id != chosen_w.id) {
                        let prev_cfg = base_loadout
                            .ammo
                            .as_ref()
                            .filter(|a| a.item_id == chosen_w.id && a.enabled)
                            .or_else(|| {
                                base_loadout
                                    .extra_consumables
                                    .get("MelvorBase:Weapon")
                                    .filter(|c| c.item_id == chosen_w.id && c.enabled)
                            })
                            .or_else(|| {
                                base_loadout
                                    .extra_consumables
                                    .values()
                                    .find(|c| c.item_id == chosen_w.id && c.enabled)
                            });
                        let mut cfg = ConsumableSlotConfig::new(
                            &chosen_w.id,
                            prev_cfg.map_or(DepletionMode::Deplete, |c| c.depletion_mode),
                        );
                        cfg.quantity_override = prev_cfg.and_then(|c| c.quantity_override);
                        lo.ammo = Some(cfg);
                    }
                } else if let Some(prev_w) = base_loadout.equipment.get("MelvorBase:Weapon")
                    && prev_w != &chosen_w.id
                    && !lo.equipment.contains_key("MelvorBase:Ammo")
                    && lo.ammo.as_ref().is_some_and(|a| &a.item_id == prev_w)
                {
                    lo.ammo = None;
                }
                lo.attack_stance = stance.map(|st| st.id.clone());
                if style == "Magic" {
                    lo.magic_spell = spell_for(chosen_w).map(|sp| sp.id.clone());
                }
                self.supply_owned_food(&mut lo);

                if !presets.iter().any(|p| p.loadout == lo) {
                    let swaps = count_loadout_swaps(base_loadout, &lo);
                    presets.push(OwnedCombatPreset {
                        style_label: style,
                        is_equipped_baseline: false,
                        loadout: lo,
                        swaps,
                    });
                }
            }
        }

        presets
    }
}

/// A profile can use a bow or staff after obtaining its next
/// consumable. In a funded search the entire order is priced and validated
/// later. The equipped-only Rankings scan still requires stock on hand.
pub(crate) fn combat_presets(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    price_refills: bool,
    qualifies: impl Fn(&mi2_data::AttackStance) -> bool,
) -> Vec<OwnedCombatPreset> {
    CombatPresetInventory::build(catalog, profile, price_refills).presets_for(catalog, qualifies)
}

fn analytical_drop_pool_ev_gp(
    catalog: &GameCatalog,
    pool: &mi2_data::DropPool,
    item_mult: f64,
    buriable_mult: f64,
    currency_mult: f64,
) -> f64 {
    let mut ev = 0.0;
    for c in &pool.fixed_currencies {
        if is_gp_currency(&c.currency_id) {
            ev += 0.5 * (c.min_quantity.max(0) + c.max_quantity.max(0)) as f64 * currency_mult;
        }
    }
    for fi in &pool.fixed_items {
        let avg_qty = 0.5 * (fi.min_quantity.max(0) + fi.max_quantity.max(0)) as f64;
        let mult = if catalog
            .items
            .get(&fi.item_id)
            .is_some_and(|i| i.capabilities.bury.is_some())
        {
            item_mult * buriable_mult
        } else {
            item_mult
        };
        ev += avg_qty * mult * item_drop_value_gp(catalog, &fi.item_id).0;
    }
    for dt in &pool.item_tables {
        let chance = dt.chance.clamp(0.0, 1.0);
        let total_w: f64 = dt.table.iter().map(|r| r.weight.max(0.0)).sum();
        if chance <= 0.0 || total_w <= 0.0 {
            continue;
        }
        for row in &dt.table {
            if row.weight <= 0.0 {
                continue;
            }
            let avg_qty = 0.5 * (row.min_quantity.max(0) + row.max_quantity.max(0)) as f64;
            let mult = if catalog
                .items
                .get(&row.item_id)
                .is_some_and(|i| i.capabilities.bury.is_some())
            {
                item_mult * buriable_mult
            } else {
                item_mult
            };
            ev += chance
                * (row.weight / total_w)
                * avg_qty
                * mult
                * item_drop_value_gp(catalog, &row.item_id).0;
        }
    }
    ev
}

fn build_snapshot_and_summary_with_cfg(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: Option<&str>,
    cfg: &CombatSimConfig,
) -> Option<(
    crate::combat::tick::FightStaticSnapshot,
    CombatEncounterSummary,
)> {
    crate::combat::build_worst_snapshot_and_summary_with_cfg(
        catalog, profile, loadout, enemy_id, area_id, cfg,
    )
}

pub(crate) use crate::combat::scaled_effective_min_hit;

/// Fused single-pass analytical evaluation of a Combat loadout against an Enemy or Dungeon using
/// the exact 1:1 `CombatEncounterSummary` stats, caching `(snap, sum)` per unique `(enemy_id, area_id)`
/// so safety checks and EV metrics share a single snapshot build per enemy.
fn analytical_combat_loadout_metrics<'a>(
    catalog: &'a GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &'a CombatTarget,
    cfg: &CombatSimConfig,
) -> LoadoutMetrics {
    let mut analytical_lethal = false;
    let mut worst_safety_margin = f64::INFINITY;
    type SnapEntry = Option<(
        crate::combat::tick::FightStaticSnapshot,
        CombatEncounterSummary,
    )>;
    let mut snap_memo: FxHashMap<(&'a str, Option<&'a str>), SnapEntry> = FxHashMap::default();
    let mut populate_snap = |enemy_id: &'a str, area_id: Option<&'a str>| {
        if snap_memo.contains_key(&(enemy_id, area_id)) {
            return;
        }
        let built =
            build_snapshot_and_summary_with_cfg(catalog, profile, loadout, enemy_id, area_id, cfg);
        if let Some((_, sum)) = &built {
            analytical_lethal |= sum.lethal_oneshot_warning;
            worst_safety_margin = worst_safety_margin
                .min(sum.auto_eat_safe_max_hit - sum.enemy_worst_case_hit as f64);
        }
        snap_memo.insert((enemy_id, area_id), built);
    };

    // Populate safety checks for every enemy in target (even if ammo check fails or weight == 0)
    match target {
        CombatTarget::Enemy(eid) => {
            populate_snap(eid, None);
        }
        CombatTarget::EnemyInArea { enemy_id, area_id } => {
            populate_snap(enemy_id, Some(area_id));
        }
        CombatTarget::Dungeon(did) => {
            if let Some(d) = catalog.dungeons.get(did) {
                for wave in &d.waves {
                    for we in &wave.enemies {
                        populate_snap(&we.enemy_id, Some(did));
                    }
                }
            }
        }
        CombatTarget::SlayerMaster(_) => {}
    }
    if !worst_safety_margin.is_finite() {
        worst_safety_margin = 0.0;
    }

    // Verify player can actually attack (e.g. Ranged weapon with compatible ammo, including thrown weapons)
    let resolved_ammo = crate::combat::resolved_loadout_ammo_id(catalog, loadout);
    if !crate::combat::loadout_has_compatible_ammo(catalog, loadout) {
        return LoadoutMetrics {
            xp_per_hr: 0.0,
            net_gp_per_hr: 0.0,
            actions_per_hr: 0.0,
            death_probability: 1.0,
            lethal_oneshot_warning: analytical_lethal,
            safety_margin_hp: worst_safety_margin,
        };
    }

    let food_unit_gp = loadout
        .food
        .as_ref()
        .filter(|f| f.enabled)
        .map_or(0.0, |f| item_opportunity_value_gp(catalog, &f.item_id));
    let ammo_unit_gp = resolved_ammo
        .as_deref()
        .map_or(0.0, |aid| item_opportunity_value_gp(catalog, aid));

    struct EnemyMetrics {
        total_s: f64,
        xp_per_kill: f64,
        cost_per_kill: f64,
        death_risk: f64,
        no_food_dmg_per_kill: f64,
        player_max_hp: f64,
        loot_mults: (f64, f64, f64),
    }

    // Without healing food, Melvor Idle 2 combat has no passive HP regeneration (only lifesteal,
    // already subtracted in `net_dmg_taken`). Project net damage over the empirical verification
    // horizon (30 min = 1800s for enemies; 2 clears for dungeons) so coordinate ascent equips food
    // instead of failing Monte Carlo verification after choosing a foodless weapon.
    let no_food_risk = |single_dmg: f64, horizon_dmg: f64, max_hp: f64| -> f64 {
        let hp = max_hp.max(1.0);
        if single_dmg >= hp {
            1.0
        } else if horizon_dmg > hp * 0.4 {
            (horizon_dmg / hp).clamp(0.25, 0.999)
        } else {
            0.0
        }
    };

    let eval_one_enemy = |enemy_id: &str, area_id: Option<&str>| -> Option<EnemyMetrics> {
        let (snap, sum) = snap_memo
            .get(&(enemy_id, area_id))
            .and_then(Option::as_ref)?;
        let shared = &snap.shared;
        if (shared.player_required_ammo_type.is_some() && shared.player_ammo_item_id.is_none())
            || (shared.player_uses_spells
                && (shared.player_spell_id.is_none()
                    || (loadout.rune_depletion_mode == DepletionMode::Deplete
                        && shared.player_spell_rune_costs.iter().any(|rc| {
                            profile.owned_pool.consumable_quantity(&rc.item_id)
                                < rc.quantity.max(1) as u64
                        }))))
        {
            return None;
        }
        let est = crate::combat::analytical_encounter_estimate(sum);
        if est.raw_dps <= 1e-6 || !est.kill_seconds.is_finite() {
            return None;
        }
        let enemy_hp = sum.enemy_snapshot.max_hitpoints.max(1) as f64;
        let p_int_s = est.attack_interval_s;
        let fight_s = est.fight_seconds;
        let total_s = est.kill_seconds;

        // Incoming damage taken -> food burn and analytical death probability (accounts for
        // Armour/Evasion hit chance, Protection/DR lethal hit range, and no-food drain).
        let e_int_s = (sum.enemy_snapshot.attack_interval_ms / 1000.0).max(0.2);
        let e_hit_chance = sum.enemy_hit_chance.clamp(0.0, 1.0);
        let e_eff_min = scaled_effective_min_hit(
            sum.enemy_snapshot.min_hit,
            sum.enemy_snapshot.max_hit,
            sum.enemy_effective_max_hit,
        );
        let e_avg_hit = 0.5 * (e_eff_min + sum.enemy_effective_max_hit as f64);
        let e_dps = (e_hit_chance * e_avg_hit) / e_int_s;
        let net_dmg_taken =
            (e_dps * fight_s - enemy_hp * sum.player_snapshot.lifesteal.max(0.0)).max(0.0);
        let ae = &shared.auto_eat_cfg;
        let raw_food_heal = ae.auto_eat_healing();
        let food_headroom = (ae.max_hp.max(1.0) - ae.threshold_hp()).max(1.0);
        let food_heal = raw_food_heal.min(food_headroom);
        let food_cost = if food_heal > 0.0 {
            (net_dmg_taken / food_heal)
                * (1.0 - ae.food_preservation_chance.clamp(0.0, 1.0))
                * food_unit_gp
        } else {
            0.0
        };
        let player_max_hp = sum.player_snapshot.max_hitpoints.max(1) as f64;
        let no_food_dmg_per_kill = if food_heal <= 0.0 { net_dmg_taken } else { 0.0 };
        let death_risk = if sum.lethal_oneshot_warning {
            let span = (sum.enemy_worst_case_hit as f64 - e_eff_min).max(1.0);
            let lethal_frac =
                ((sum.enemy_worst_case_hit as f64 - sum.auto_eat_safe_max_hit).max(0.0) / span)
                    .clamp(0.05, 1.0);
            let p_lethal_attack = (e_hit_chance * lethal_frac).clamp(0.0, 0.999);
            // Smooth monotonic risk over a 60s window so higher Armour/Evasion or faster kills
            // always rank strictly safer without saturating to an identical 1.0 in f64.
            let n_attacks = ((60.0 * (fight_s / total_s.max(0.1))) / e_int_s).clamp(1.0, 20.0);
            (1.0 - (1.0 - p_lethal_attack).powf(n_attacks)).clamp(0.0, 1.0)
        } else if food_heal <= 0.0 && net_dmg_taken >= player_max_hp {
            1.0
        } else {
            0.0
        };
        let attacks = fight_s / p_int_s;
        let ammo_cost = ammo_unit_gp * (1.0 - shared.player_ammo_preservation.clamp(0.0, 1.0));
        let spell_rune_cost: f64 = shared
            .player_spell_rune_costs
            .iter()
            .map(|rc| rc.quantity.max(0) as f64 * item_opportunity_value_gp(catalog, &rc.item_id))
            .sum::<f64>()
            * (1.0 - shared.player_spell_rune_preservation.clamp(0.0, 1.0));
        let imb_rune_cost: f64 = shared
            .player_imbuement_rune_costs
            .iter()
            .map(|rc| rc.quantity.max(0) as f64 * item_opportunity_value_gp(catalog, &rc.item_id))
            .sum::<f64>()
            * (1.0 - shared.player_imbuement_rune_preservation.clamp(0.0, 1.0));
        let attack_cost = attacks * (ammo_cost + spell_rune_cost + imb_rune_cost);
        let p_hit_chance = sum.player_hit_chance.clamp(0.0, 1.0);
        let enemy_attacks = fight_s / e_int_s;
        let expected_food_eaten = if food_heal > 0.0 {
            net_dmg_taken / food_heal
        } else {
            0.0
        };
        let mut consumable_trigger_cost = 0.0;
        for item in &shared.player_consumable_triggers {
            let expected_charges: f64 = item
                .consumes_on
                .iter()
                .map(|co| {
                    if !crate::combat::tick::combat_trigger_conditions_met(
                        co.data.get("Conditions"),
                        snap,
                        snap.base_player_live.base_max_ward,
                        snap.base_enemy_live.base_max_ward,
                    ) {
                        return 0.0;
                    }
                    let chance = co
                        .data
                        .get("Chance")
                        .and_then(serde_json::Value::as_f64)
                        .unwrap_or(1.0)
                        .clamp(0.0, 1.0);
                    let events = match co.kind.as_str() {
                        "MelvorBase:CharacterAttacked" => {
                            match co.data.get("WasHit").and_then(serde_json::Value::as_bool) {
                                Some(true) => attacks * p_hit_chance,
                                Some(false) => attacks * (1.0 - p_hit_chance),
                                None => attacks,
                            }
                        }
                        "MelvorBase:CharacterDefended" => {
                            match co.data.get("WasHit").and_then(serde_json::Value::as_bool) {
                                Some(true) => enemy_attacks * e_hit_chance,
                                Some(false) => enemy_attacks * (1.0 - e_hit_chance),
                                None => enemy_attacks,
                            }
                        }
                        "MelvorBase:EnemyKilled" => {
                            let req_enemy =
                                co.data.get("Enemy").and_then(serde_json::Value::as_str);
                            if req_enemy.is_none_or(|e| e == shared.enemy_id) {
                                1.0
                            } else {
                                0.0
                            }
                        }
                        "MelvorBase:CharacterFightStarted" => 1.0,
                        "MelvorBase:CharacterTurnEnded" => attacks,
                        "MelvorBase:FoodEaten" => expected_food_eaten,
                        "MelvorBase:GainExperience" => {
                            let matches_combat = co
                                .data
                                .get("Component")
                                .and_then(|c| c.get("Entity"))
                                .and_then(serde_json::Value::as_str)
                                .is_none_or(|e| {
                                    matches!(
                                        e,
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
                                });
                            if matches_combat {
                                attacks * p_hit_chance
                            } else {
                                0.0
                            }
                        }
                        _ => 0.0,
                    };
                    events * chance
                })
                .sum();
            let pres = item.toolbelt_preservation_chance.clamp(0.0, 1.0);
            consumable_trigger_cost +=
                expected_charges * (1.0 - pres) * item_opportunity_value_gp(catalog, &item.item_id);
        }
        let bonus_equiv = 4.0 * (sum.enemy_snapshot.base_armour as f64)
            + 50.0 * (sum.enemy_snapshot.base_max_ward as f64);
        let xp_per_kill = if shared.player_damage_xp_rates.is_empty() {
            enemy_hp * 0.4 * 1.33
        } else {
            shared
                .player_damage_xp_rates
                .iter()
                .map(|(_, base_rate, flat_xp, pct_xp)| {
                    let dmg_xp = ((base_rate + flat_xp) * (1.0 + pct_xp)).max(0.0) * enemy_hp;
                    let kill_bonus = if bonus_equiv > 0.0 {
                        ((base_rate * bonus_equiv + flat_xp) * (1.0 + pct_xp)).max(0.0)
                    } else {
                        0.0
                    };
                    dmg_xp + kill_bonus
                })
                .sum()
        };
        let loot_mults = (
            1.0 + shared.player_loot_item_double.clamp(0.0, 1.0),
            1.0 + shared.player_loot_buriable_double.clamp(0.0, 1.0),
            1.0 + shared.player_loot_currency_double.clamp(0.0, 1.0),
        );
        Some(EnemyMetrics {
            total_s,
            xp_per_kill,
            cost_per_kill: food_cost + attack_cost + consumable_trigger_cost,
            death_risk,
            no_food_dmg_per_kill,
            player_max_hp,
            loot_mults,
        })
    };

    match target {
        CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. } => {
            let area_id = match target {
                CombatTarget::EnemyInArea { area_id, .. } => Some(area_id.as_str()),
                _ => None,
            };
            let Some(EnemyMetrics {
                total_s,
                xp_per_kill: xp_kill,
                cost_per_kill: cost_kill,
                death_risk,
                no_food_dmg_per_kill,
                player_max_hp,
                loot_mults: (im, bm, cm),
            }) = eval_one_enemy(eid, area_id)
            else {
                return LoadoutMetrics {
                    xp_per_hr: 0.0,
                    net_gp_per_hr: 0.0,
                    actions_per_hr: 0.0,
                    death_probability: 1.0,
                    lethal_oneshot_warning: analytical_lethal,
                    safety_margin_hp: worst_safety_margin,
                };
            };
            let horizon_dmg = no_food_dmg_per_kill * (1800.0 / total_s.max(0.1));
            let death_risk = death_risk.max(no_food_risk(
                no_food_dmg_per_kill,
                horizon_dmg,
                player_max_hp,
            ));
            let kph = 3600.0 / total_s.max(0.1);
            let loot_ev = catalog.enemies.get(eid).map_or(0.0, |e| {
                analytical_drop_pool_ev_gp(catalog, &e.drops, im, bm, cm)
            });
            LoadoutMetrics {
                xp_per_hr: kph * xp_kill,
                net_gp_per_hr: kph * (loot_ev - cost_kill),
                actions_per_hr: kph,
                death_probability: death_risk,
                lethal_oneshot_warning: analytical_lethal,
                safety_margin_hp: worst_safety_margin,
            }
        }
        CombatTarget::Dungeon(did) => {
            let Some(d) = catalog.dungeons.get(did) else {
                return LoadoutMetrics::default();
            };
            let mut total_s = 0.0;
            let mut total_xp = 0.0;
            let mut total_cost = 0.0;
            let mut total_no_food_dmg = 0.0_f64;
            let mut min_player_max_hp = f64::INFINITY;
            let mut max_death = 0.0_f64;
            let mut reward_mults = (1.0, 1.0, 1.0);
            for wave in &d.waves {
                if wave.count == 0 || wave.enemies.is_empty() {
                    continue;
                }
                let wave_count = f64::from(wave.count);
                let wave_total_w: f64 = wave
                    .enemies
                    .iter()
                    .filter(|we| we.weight.is_finite() && we.weight > 0.0)
                    .map(|we| we.weight)
                    .sum();
                let uniform = !wave_total_w.is_finite() || wave_total_w <= 0.0;
                let denom = if uniform {
                    wave.enemies.len() as f64
                } else {
                    wave_total_w
                };
                for we in &wave.enemies {
                    if !uniform && !(we.weight.is_finite() && we.weight > 0.0) {
                        continue;
                    }
                    let Some(EnemyMetrics {
                        total_s: s,
                        xp_per_kill: xp,
                        cost_per_kill: cost,
                        death_risk: dr,
                        no_food_dmg_per_kill: nf_dmg,
                        player_max_hp: p_hp,
                        loot_mults: mults,
                    }) = eval_one_enemy(&we.enemy_id, Some(did))
                    else {
                        return LoadoutMetrics {
                            xp_per_hr: 0.0,
                            net_gp_per_hr: 0.0,
                            actions_per_hr: 0.0,
                            death_probability: 1.0,
                            lethal_oneshot_warning: analytical_lethal,
                            safety_margin_hp: worst_safety_margin,
                        };
                    };
                    let prob = if uniform { 1.0 } else { we.weight } / denom;
                    total_s += s * prob * wave_count;
                    total_xp += xp * prob * wave_count;
                    total_cost += cost * prob * wave_count;
                    total_no_food_dmg += nf_dmg * prob * wave_count;
                    min_player_max_hp = min_player_max_hp.min(p_hp);
                    max_death = max_death.max(dr);
                    reward_mults = mults;
                }
            }
            if min_player_max_hp.is_finite() {
                max_death = max_death.max(no_food_risk(
                    total_no_food_dmg,
                    2.0 * total_no_food_dmg,
                    min_player_max_hp,
                ));
            }
            let total_loot = analytical_drop_pool_ev_gp(
                catalog,
                &d.rewards,
                reward_mults.0,
                reward_mults.1,
                reward_mults.2,
            );
            let clears_hr = 3600.0 / total_s.max(0.1);
            LoadoutMetrics {
                xp_per_hr: clears_hr * total_xp,
                net_gp_per_hr: clears_hr * (total_loot - total_cost),
                actions_per_hr: clears_hr,
                death_probability: max_death,
                lethal_oneshot_warning: analytical_lethal,
                safety_margin_hp: worst_safety_margin,
            }
        }
        CombatTarget::SlayerMaster(_) => LoadoutMetrics::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmp_metrics_total_is_strict_total_order_on_epsilon_chains_and_nans() {
        let mut items = Vec::new();
        // Construct epsilon-chained metrics that would panic an epsilon-based sort_by comparator!
        for i in 0..80 {
            items.push(LoadoutMetrics {
                xp_per_hr: (i as f64) * 0.4e-6,
                net_gp_per_hr: ((79 - i) as f64) * 0.4e-6,
                actions_per_hr: ((i % 13) as f64) * 0.4e-6,
                death_probability: if i % 10 == 0 {
                    0.0
                } else {
                    (i % 5) as f64 * 0.25
                },
                lethal_oneshot_warning: i % 7 == 0,
                safety_margin_hp: (i as f64 - 40.0) * 0.3e-6,
            });
        }
        items.push(LoadoutMetrics {
            xp_per_hr: f64::NAN,
            net_gp_per_hr: f64::NEG_INFINITY,
            actions_per_hr: f64::INFINITY,
            death_probability: f64::NAN,
            lethal_oneshot_warning: true,
            safety_margin_hp: f64::NAN,
        });
        items.push(LoadoutMetrics {
            xp_per_hr: 1e25,
            net_gp_per_hr: -1e25,
            actions_per_hr: 0.0,
            death_probability: 0.0,
            lethal_oneshot_warning: false,
            safety_margin_hp: 1e20,
        });

        for goal in [
            AutoEquipGoal::MaxXpPerHr,
            AutoEquipGoal::MaxNetGpPerHr,
            AutoEquipGoal::FastestActionSpeed,
            AutoEquipGoal::BestCombatSafeAutoEat,
        ] {
            let mut copy = items.clone();
            copy.sort_by(|a, b| cmp_metrics_total(goal, b, a));
            // Verify transitivity and antisymmetry across all pairs
            for a in &copy {
                assert_eq!(cmp_metrics_total(goal, a, a), Ordering::Equal);
                for b in &copy {
                    assert_eq!(
                        cmp_metrics_total(goal, a, b),
                        cmp_metrics_total(goal, b, a).reverse()
                    );
                }
            }
            for win in copy.windows(2) {
                assert_ne!(cmp_metrics_total(goal, &win[0], &win[1]), Ordering::Less);
            }
        }
    }

    #[test]
    fn equip_item_safely_clears_evicted_extra_consumables() {
        use mi2_data::{
            CombatStatsBlock, CurrencyQty, EquipmentCapability, Item, ItemCapabilities,
        };
        let mut catalog = GameCatalog::default();
        let make_eq = |id: &str, occupies: Vec<&str>| Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            bank_tags: vec![],
            ignore_completion: false,
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: occupies[0].into(),
                    occupies_slots: occupies.into_iter().map(String::from).collect(),
                    requirements: vec![],
                    stats: CombatStatsBlock::default(),
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        };
        catalog.items.insert(
            "test:Sword".into(),
            make_eq("test:Sword", vec!["MelvorBase:Weapon"]),
        );
        catalog.items.insert(
            "test:Lantern".into(),
            make_eq("test:Lantern", vec!["MelvorBase:Offhand"]),
        );
        catalog.items.insert(
            "test:Greatsword".into(),
            make_eq(
                "test:Greatsword",
                vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
            ),
        );

        let mut loadout = SkillLoadout::default();
        loadout
            .equipment
            .insert("MelvorBase:Weapon".into(), "test:Sword".into());
        loadout
            .equipment
            .insert("MelvorBase:Offhand".into(), "test:Lantern".into());
        loadout.extra_consumables.insert(
            "MelvorBase:Offhand".into(),
            ConsumableSlotConfig::new("test:Lantern", DepletionMode::Deplete),
        );
        loadout.extra_consumables.insert(
            "by-id".into(),
            ConsumableSlotConfig::new("test:Lantern", DepletionMode::Deplete),
        );
        let base = loadout.clone();
        equip_item_safely(
            &catalog,
            &mut loadout,
            "MelvorBase:Weapon",
            "test:Greatsword",
            &base,
        );
        assert_eq!(
            loadout
                .equipment
                .get("MelvorBase:Weapon")
                .map(String::as_str),
            Some("test:Greatsword")
        );
        assert!(!loadout.equipment.contains_key("MelvorBase:Offhand"));
        assert!(loadout.extra_consumables.is_empty());
    }

    #[test]
    fn normalize_combat_skills_and_analytical_dungeon_immunity_ward_doubling() {
        for sk in [
            "MelvorBase:Attack",
            "MelvorBase:Strength",
            "MelvorBase:Defence",
            "MelvorBase:Hitpoints",
            "MelvorBase:Ranged",
            "MelvorBase:Magic",
            "MelvorBase:Prayer",
            "MelvorBase:Slayer",
        ] {
            assert_eq!(normalize_loadout_skill_id(sk.into()), "MelvorBase:Combat");
        }
        assert_eq!(
            normalize_loadout_skill_id("MelvorBase:Woodcutting".into()),
            "MelvorBase:Woodcutting"
        );
        assert_eq!(scaled_effective_min_hit(50, 100, 0), 0.0);
        assert!((scaled_effective_min_hit(50, 100, 40) - 20.0).abs() < 1e-9);

        let mut catalog = GameCatalog::default();
        let coin = mi2_data::Item {
            id: "i:Loot".into(),
            display_name: "Loot".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GP".into(),
                quantity: 100,
            },
            capabilities: Default::default(),
            bank_tags: vec![],
            ignore_completion: false,
        };
        catalog.items.insert("i:Loot".into(), coin);
        catalog.attacks.insert(
            "a:Weak".into(),
            mi2_data::Attack {
                id: "a:Weak".into(),
                display_name: "Weak".into(),
                damage_type: Some("MelvorBase:Normal".into()),
                hits: vec![serde_json::json!({
                    "Count": 1,
                    "Interval": 1,
                    "Damage": [{
                        "Character": "Attacker",
                        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 1 } }
                    }]
                })],
                is_avoidable: false,
                pre_hit_effects: vec![],
                on_hit_effects: vec![],
            },
        );
        catalog.enemies.insert(
            "e:Wave".into(),
            mi2_data::Enemy {
                id: "e:Wave".into(),
                display_name: "Wave".into(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 10)]),
                stats: mi2_data::CombatStatsBlock {
                    stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2000.0)]),
                    ..Default::default()
                },
                damage_type: Some("MelvorBase:Normal".into()),
                element: None,
                stances: vec![],
                drops: mi2_data::DropPool {
                    fixed_items: vec![mi2_data::ItemRange {
                        item_id: "i:Loot".into(),
                        min_quantity: 100,
                        max_quantity: 100,
                    }],
                    ..Default::default()
                },
                attacks: vec![mi2_data::AttackChance {
                    attack_id: "a:Weak".into(),
                    chance: 1.0,
                }],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.dungeons.insert(
            "d:1".into(),
            mi2_data::Dungeon {
                id: "d:1".into(),
                display_name: "D1".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                waves: vec![mi2_data::DungeonWave {
                    enemies: vec![mi2_data::DungeonWaveEnemy {
                        enemy_id: "e:Wave".into(),
                        weight: 0.0,
                    }],
                    count: 5,
                }],
                rewards: mi2_data::DropPool {
                    fixed_items: vec![mi2_data::ItemRange {
                        item_id: "i:Loot".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                    }],
                    ..Default::default()
                },
                passives: vec![],
                effect: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Hitpoints", 20);
        profile.set_skill_level("MelvorBase:Attack", 20);
        profile.set_skill_level("MelvorBase:Strength", 20);
        let lo = SkillLoadout::default();
        let cfg = CombatSimConfig::default();
        let single_m = analytical_combat_loadout_metrics(
            &catalog,
            &profile,
            &lo,
            &CombatTarget::Enemy("e:Wave".into()),
            &cfg,
        );
        let dung_m = analytical_combat_loadout_metrics(
            &catalog,
            &profile,
            &lo,
            &CombatTarget::Dungeon("d:1".into()),
            &cfg,
        );
        // Zero-weight wave falls back to enemies[0], multiplied by wave.count = 5 (so ~5x slower clears).
        assert!(
            dung_m.actions_per_hr > 0.0 && dung_m.actions_per_hr < single_m.actions_per_hr / 4.5,
            "dungeon clears/hr ({}) must scale by wave.count=5 vs single ({})",
            dung_m.actions_per_hr,
            single_m.actions_per_hr
        );
        // Dungeon wave enemies drop NO loot -> only 100 GP chest reward per clear (NOT 10,100 GP!).
        let expected_dung_gp_hr = dung_m.actions_per_hr * 100.0;
        assert!(
            (dung_m.net_gp_per_hr - expected_dung_gp_hr).abs() < 1e-3,
            "dungeon must not count wave enemy drops: got {}, expected {}",
            dung_m.net_gp_per_hr,
            expected_dung_gp_hr
        );
        // Doubling multiplier scales sell EV.
        let ev_doubled =
            analytical_drop_pool_ev_gp(&catalog, &catalog.dungeons["d:1"].rewards, 1.5, 1.0, 1.0);
        assert!((ev_doubled - 150.0).abs() < 1e-9);
    }

    #[test]
    fn equip_item_safely_reconciles_attack_stance_on_weapon_style_swap() {
        use mi2_data::{
            AttackStance, CombatStatsBlock, CurrencyQty, EquipmentCapability, Item,
            ItemCapabilities, WeaponCapability, WeaponType,
        };
        let mut catalog = GameCatalog::default();
        catalog.weapon_types.insert(
            "MelvorBase:Melee".into(),
            WeaponType {
                id: "MelvorBase:Melee".into(),
                display_name: "Melee".into(),
                stances: vec!["MelvorBase:Stab".into(), "MelvorBase:Crush".into()],
            },
        );
        catalog.weapon_types.insert(
            "MelvorBase:Bow".into(),
            WeaponType {
                id: "MelvorBase:Bow".into(),
                display_name: "Bow".into(),
                stances: vec!["MelvorBase:Accurate".into()],
            },
        );
        for (id, style) in [
            ("MelvorBase:Stab", "MelvorBase:Melee"),
            ("MelvorBase:Crush", "MelvorBase:Melee"),
            ("MelvorBase:Accurate", "MelvorBase:Ranged"),
        ] {
            catalog.attack_stances.insert(
                id.into(),
                AttackStance {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    combat_style: style.into(),
                    evasion_stat: String::new(),
                    accuracy_stat: String::new(),
                    bonuses: None,
                    experience_gain: vec![],
                },
            );
        }
        let mk_weapon = |id: &str, wt: &str| Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:CombatEquipment".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: vec![],
                    stats: CombatStatsBlock::default(),
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                weapon: Some(WeaponCapability {
                    weapon_type: wt.into(),
                    damage_type: "MelvorBase:Physical".into(),
                    elements: vec![],
                    required_ammo_type: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        };
        catalog
            .items
            .insert("w:sword1".into(), mk_weapon("w:sword1", "MelvorBase:Melee"));
        catalog
            .items
            .insert("w:sword2".into(), mk_weapon("w:sword2", "MelvorBase:Melee"));
        catalog
            .items
            .insert("w:bow".into(), mk_weapon("w:bow", "MelvorBase:Bow"));
        catalog
            .items
            .insert("w:custom".into(), mk_weapon("w:custom", "CustomWand"));

        let mut base = SkillLoadout::default();
        base.equipment
            .insert("MelvorBase:Weapon".into(), "w:sword1".into());
        base.attack_stance = Some("MelvorBase:Crush".into());

        // Same-style weapon swap preserves existing valid stance (`Crush`).
        let mut lo = base.clone();
        equip_item_safely(&catalog, &mut lo, "MelvorBase:Weapon", "w:sword2", &base);
        assert_eq!(lo.attack_stance.as_deref(), Some("MelvorBase:Crush"));

        // Cross-style swap (`Melee` -> `Bow`) switches stale `Crush` to `Accurate`.
        equip_item_safely(&catalog, &mut lo, "MelvorBase:Weapon", "w:bow", &base);
        assert_eq!(lo.attack_stance.as_deref(), Some("MelvorBase:Accurate"));

        // Swapping back to Melee prefers `base_loadout.attack_stance` (`Crush`).
        equip_item_safely(&catalog, &mut lo, "MelvorBase:Weapon", "w:sword2", &base);
        assert_eq!(lo.attack_stance.as_deref(), Some("MelvorBase:Crush"));

        // Swapping to an unregistered weapon type clears the stale stance so fallback detection applies.
        equip_item_safely(&catalog, &mut lo, "MelvorBase:Weapon", "w:custom", &base);
        assert_eq!(lo.attack_stance, None);

        // Equipping an Offhand shield over a 2H bow evicts the weapon and reconciles the stance back to Melee.
        let mut bow_2h = mk_weapon("w:bow_2h", "MelvorBase:Bow");
        bow_2h
            .capabilities
            .equipment
            .as_mut()
            .unwrap()
            .occupies_slots = vec!["MelvorBase:Weapon".into(), "MelvorBase:Offhand".into()];
        catalog.items.insert("w:bow_2h".into(), bow_2h);
        catalog.items.insert(
            "s:shield".into(),
            Item {
                id: "s:shield".into(),
                display_name: "Shield".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities {
                    equipment: Some(EquipmentCapability {
                        equipment_type: "MelvorBase:Offhand".into(),
                        occupies_slots: vec!["MelvorBase:Offhand".into()],
                        requirements: vec![],
                        stats: CombatStatsBlock::default(),
                        bonuses: None,
                        can_equip_quantity: false,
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
        equip_item_safely(&catalog, &mut lo, "MelvorBase:Weapon", "w:bow_2h", &base);
        assert_eq!(lo.attack_stance.as_deref(), Some("MelvorBase:Accurate"));
        equip_item_safely(&catalog, &mut lo, "MelvorBase:Offhand", "s:shield", &base);
        assert!(!lo.equipment.contains_key("MelvorBase:Weapon"));
        assert_eq!(lo.attack_stance.as_deref(), Some("MelvorBase:Crush"));
        // Without a Melee base stance, unarmed eviction falls back to the first Melee stance (`Stab`).
        let mut ranged_base = base.clone();
        ranged_base.attack_stance = Some("MelvorBase:Accurate".into());
        let mut lo2 = ranged_base.clone();
        equip_item_safely(
            &catalog,
            &mut lo2,
            "MelvorBase:Weapon",
            "w:bow_2h",
            &ranged_base,
        );
        assert_eq!(lo2.attack_stance.as_deref(), Some("MelvorBase:Accurate"));
        equip_item_safely(
            &catalog,
            &mut lo2,
            "MelvorBase:Offhand",
            "s:shield",
            &ranged_base,
        );
        assert!(!lo2.equipment.contains_key("MelvorBase:Weapon"));
        assert_eq!(lo2.attack_stance.as_deref(), Some("MelvorBase:Stab"));
    }

    #[test]
    fn metric_key_partial_eq_and_partial_ord_match_ord() {
        let keys = [
            MetricKey::NegInf,
            MetricKey::LargeNeg(-1e20),
            MetricKey::Quantized(-5),
            MetricKey::Quantized(5),
            MetricKey::LargePos(1e20),
            MetricKey::PosInf,
        ];
        for (i, a) in keys.iter().enumerate() {
            for (j, b) in keys.iter().enumerate() {
                let ord = a.cmp(b);
                assert_eq!(a.partial_cmp(b), Some(ord));
                assert_eq!(*a == *b, i == j);
                assert_eq!(*a < *b, i < j);
            }
        }
    }

    #[test]
    fn cycle2_owned_combat_presets_enforce_spellbook_effective_requirements() {
        let mut c = GameCatalog::default();
        c.skills.insert(
            "MelvorBase:Magic".into(),
            mi2_data::Skill {
                id: "MelvorBase:Magic".into(),
                display_name: "Magic".into(),
                icon: String::new(),
                category: None,
                is_combat: true,
                requirements: vec![],
            },
        );
        c.equipment_slots.insert(
            "MelvorBase:Weapon".into(),
            mi2_data::EquipmentSlot {
                id: "MelvorBase:Weapon".into(),
                display_name: "Weapon".into(),
                fits_type: "MelvorBase:Weapon".into(),
                unlock_requirements: vec![],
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
        c.attack_stances.insert(
            "MelvorBase:Magic".into(),
            mi2_data::AttackStance {
                id: "MelvorBase:Magic".into(),
                display_name: "Standard".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Magic".into(),
                accuracy_stat: "MelvorBase:MagicAccuracyRating".into(),
                evasion_stat: "MelvorBase:MagicEvasionRating".into(),
                experience_gain: vec![],
                bonuses: None,
            },
        );
        c.items.insert(
            "i:Wand".into(),
            Item {
                id: "i:Wand".into(),
                display_name: "Wand".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: mi2_data::ItemCapabilities {
                    equipment: Some(mi2_data::EquipmentCapability {
                        equipment_type: "MelvorBase:Weapon".into(),
                        occupies_slots: vec!["MelvorBase:Weapon".into()],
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
                requirements: vec![mi2_data::requirements::Requirement {
                    is_or: false,
                    kind: mi2_data::requirements::RequirementKind::Level {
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
                        stats: BTreeMap::from([("MelvorBase:SpellMaxHit".into(), max_hit)]),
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

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Magic", 10);
        profile.owned_pool.mark_owned("i:Wand");
        profile.owned_pool.set_consumable_quantity("i:AirRune", 100);
        let mut lo = SkillLoadout::default();
        lo.equipment
            .insert("MelvorBase:Weapon".into(), "i:Wand".into());
        lo.attack_stance = Some("MelvorBase:Magic".into());
        lo.magic_spell = None;
        profile
            .skill_loadouts
            .insert("MelvorBase:Combat".into(), lo);

        let presets = precompute_owned_combat_presets(&c, &profile);
        assert!(
            presets
                .iter()
                .all(|pr| pr.loadout.magic_spell.as_deref() != Some("sp:LockedBig")),
            "CombatPresetInventory must enforce parent SpellBook requirements: {presets:?}"
        );
        assert!(
            presets.iter().any(|pr| pr.style_label == "Magic"
                && pr.loadout.magic_spell.as_deref() == Some("sp:OpenSmall")),
            "Magic preset must select unlocked OpenSmall spell: {presets:?}"
        );
    }

    #[test]
    fn c4_optimizer_analytical_trigger_conditions_lit_lantern_and_wardbreaker() {
        use mi2_data::{
            CombatArea, CombatStatsBlock, CurrencyQty, Dungeon, DungeonWave, DungeonWaveEnemy,
            Enemy, EnemyStanceWeight, Item, ItemCapabilities, ToolbeltCapability, ToolbeltSlot,
            TypedData,
        };
        use serde_json::json;

        let mut c = GameCatalog::default();
        c.toolbelt_slots.insert(
            "MelvorBase:CombatUtility1".into(),
            ToolbeltSlot {
                id: "MelvorBase:CombatUtility1".into(),
                display_name: "Util 1".into(),
                skill_id: Some("MelvorBase:Combat".into()),
                fits_type: "MelvorBase:CombatUtility".into(),
                unlock_requirements: Vec::new(),
            },
        );
        c.toolbelt_slots.insert(
            "MelvorBase:CombatUtility2".into(),
            ToolbeltSlot {
                id: "MelvorBase:CombatUtility2".into(),
                display_name: "Util 2".into(),
                skill_id: Some("MelvorBase:Combat".into()),
                fits_type: "MelvorBase:CombatUtility".into(),
                unlock_requirements: Vec::new(),
            },
        );
        c.items.insert(
            "test:LitLantern".into(),
            Item {
                id: "test:LitLantern".into(),
                display_name: "Lit Lantern".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1000,
                },
                capabilities: ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:CombatUtility".into(),
                        requirements: Vec::new(),
                        bonuses: None,
                        can_equip_quantity: true,
                        consumes_on: vec![TypedData {
                            kind: "MelvorBase:CharacterDefended".into(),
                            data: json!({
                                "Chance": 1.0,
                                "Conditions": [
                                    { "Type": "MelvorBase:CombatInArea", "Data": { "IsOr": false, "Area": null, "Category": "MelvorBase:DarkAreas" } },
                                    { "Type": "MelvorBase:CombatInArea", "Data": { "IsOr": true, "Area": "MelvorBase:MurkwoodLair", "Category": null } }
                                ]
                            }),
                        }],
                    }),
                    ..Default::default()
                },
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        c.items.insert(
            "test:WardBreaker".into(),
            Item {
                id: "test:WardBreaker".into(),
                display_name: "WardBreaker".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1000,
                },
                capabilities: ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:CombatUtility".into(),
                        requirements: Vec::new(),
                        bonuses: None,
                        can_equip_quantity: true,
                        consumes_on: vec![TypedData {
                            kind: "MelvorBase:CharacterTurnEnded".into(),
                            data: json!({
                                "Chance": 1.0,
                                "Conditions": [
                                    { "Type": "MelvorBase:CharacterHasWard", "Data": { "Component": { "Component": "Enemy" }, "MinWard": null, "MaxWard": null } }
                                ]
                            }),
                        }],
                    }),
                    ..Default::default()
                },
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        let mk_enemy = |id: &str, ward: i64| Enemy {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            levels: [("MelvorBase:Hitpoints".into(), 100)].into(),
            stats: CombatStatsBlock {
                stats: if ward > 0 {
                    [("MelvorBase:MaximumWard".into(), ward as f64)].into()
                } else {
                    Default::default()
                },
                ..Default::default()
            },
            damage_type: None,
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: Default::default(),
            attacks: Vec::new(),
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        };
        c.enemies.insert("e:NoWard".into(), mk_enemy("e:NoWard", 0));
        c.enemies
            .insert("e:Warded".into(), mk_enemy("e:Warded", 50));
        c.combat_areas.insert(
            "a:Dark".into(),
            CombatArea {
                id: "a:Dark".into(),
                display_name: "Dark".into(),
                icon: String::new(),
                category: "MelvorBase:DarkAreas".into(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["e:NoWard".into()],
                passives: Vec::new(),
                effect: None,
                rewards: None,
                unlock_requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        c.combat_areas.insert(
            "a:Light".into(),
            CombatArea {
                id: "a:Light".into(),
                display_name: "Light".into(),
                icon: String::new(),
                category: "MelvorBase:StandardAreas".into(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["e:NoWard".into(), "e:Warded".into()],
                passives: Vec::new(),
                effect: None,
                rewards: None,
                unlock_requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        c.dungeons.insert(
            "MelvorBase:MurkwoodLair".into(),
            Dungeon {
                id: "MelvorBase:MurkwoodLair".into(),
                display_name: "Murkwood Lair".into(),
                icon: String::new(),
                category: "MelvorBase:StandardDungeons".into(),
                difficulty: None,
                darkness: 0,
                waves: vec![DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "e:NoWard".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                }],
                rewards: Default::default(),
                passives: Vec::new(),
                effect: None,
                unlock_requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);

        let mut profile = PlayerProfile::default();
        for sid in [
            "MelvorBase:Attack",
            "MelvorBase:Strength",
            "MelvorBase:Defence",
            "MelvorBase:Hitpoints",
        ] {
            profile.set_skill_level(sid, 40);
        }
        profile.owned_pool.set_bank_quantity("test:LitLantern", 100);
        profile
            .owned_pool
            .set_consumable_quantity("test:LitLantern", 100);
        profile
            .owned_pool
            .set_bank_quantity("test:WardBreaker", 100);
        profile
            .owned_pool
            .set_consumable_quantity("test:WardBreaker", 100);
        let lantern_lo = SkillLoadout {
            toolbelt: [("MelvorBase:CombatUtility1".into(), "test:LitLantern".into())].into(),
            ..Default::default()
        };
        let ward_lo = SkillLoadout {
            toolbelt: [(
                "MelvorBase:CombatUtility2".into(),
                "test:WardBreaker".into(),
            )]
            .into(),
            ..Default::default()
        };
        let cfg = CombatSimConfig::default();

        // Lit Lantern: charged in DarkAreas and MurkwoodLair (via Data.IsOr), NOT in Light area.
        let light_base = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &SkillLoadout::default(),
            &CombatTarget::EnemyInArea {
                enemy_id: "e:NoWard".into(),
                area_id: "a:Light".into(),
            },
            &cfg,
        );
        let light_lantern = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &lantern_lo,
            &CombatTarget::EnemyInArea {
                enemy_id: "e:NoWard".into(),
                area_id: "a:Light".into(),
            },
            &cfg,
        );
        let dark_base = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &SkillLoadout::default(),
            &CombatTarget::EnemyInArea {
                enemy_id: "e:NoWard".into(),
                area_id: "a:Dark".into(),
            },
            &cfg,
        );
        let dark_lantern = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &lantern_lo,
            &CombatTarget::EnemyInArea {
                enemy_id: "e:NoWard".into(),
                area_id: "a:Dark".into(),
            },
            &cfg,
        );
        let lair_base = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &SkillLoadout::default(),
            &CombatTarget::Dungeon("MelvorBase:MurkwoodLair".into()),
            &cfg,
        );
        let lair_lantern = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &lantern_lo,
            &CombatTarget::Dungeon("MelvorBase:MurkwoodLair".into()),
            &cfg,
        );
        assert!(
            (light_lantern.net_gp_per_hr - light_base.net_gp_per_hr).abs() < 1e-6,
            "LitLantern must cost 0 GP in StandardAreas"
        );
        assert!(
            dark_lantern.net_gp_per_hr < dark_base.net_gp_per_hr - 1.0,
            "LitLantern must burn GP in DarkAreas (base={}, lantern={})",
            dark_base.net_gp_per_hr,
            dark_lantern.net_gp_per_hr
        );
        assert!(
            lair_lantern.net_gp_per_hr < lair_base.net_gp_per_hr - 1.0,
            "LitLantern must burn GP in MurkwoodLair via Data.IsOr (base={}, lantern={})",
            lair_base.net_gp_per_hr,
            lair_lantern.net_gp_per_hr
        );

        // WardBreaker: 0 GP vs 0-ward enemy, >0 GP vs warded enemy.
        let noward_base = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &SkillLoadout::default(),
            &CombatTarget::EnemyInArea {
                enemy_id: "e:NoWard".into(),
                area_id: "a:Light".into(),
            },
            &cfg,
        );
        let noward_wb = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &ward_lo,
            &CombatTarget::EnemyInArea {
                enemy_id: "e:NoWard".into(),
                area_id: "a:Light".into(),
            },
            &cfg,
        );
        let warded_base = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &SkillLoadout::default(),
            &CombatTarget::EnemyInArea {
                enemy_id: "e:Warded".into(),
                area_id: "a:Light".into(),
            },
            &cfg,
        );
        let warded_wb = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &ward_lo,
            &CombatTarget::EnemyInArea {
                enemy_id: "e:Warded".into(),
                area_id: "a:Light".into(),
            },
            &cfg,
        );
        assert!(
            (noward_wb.net_gp_per_hr - noward_base.net_gp_per_hr).abs() < 1e-6,
            "WardBreaker must cost 0 GP against 0-ward enemy (base={}, wb={})",
            noward_base.net_gp_per_hr,
            noward_wb.net_gp_per_hr
        );
        assert!(
            warded_wb.net_gp_per_hr < warded_base.net_gp_per_hr - 1.0,
            "WardBreaker must burn GP against warded enemy (base={}, wb={})",
            warded_base.net_gp_per_hr,
            warded_wb.net_gp_per_hr
        );
    }

    #[test]
    fn w6_p2_9_analytical_dungeon_zero_weight_wave_uses_uniform_weights() {
        use mi2_data::{
            CombatStatsBlock, Dungeon, DungeonWave, DungeonWaveEnemy, Enemy, EnemyStanceWeight,
        };

        let mut c = GameCatalog::default();
        for sid in [
            "MelvorBase:Attack",
            "MelvorBase:Strength",
            "MelvorBase:Defence",
            "MelvorBase:Hitpoints",
        ] {
            c.skills.insert(
                sid.into(),
                mi2_data::Skill {
                    id: sid.into(),
                    display_name: sid.into(),
                    icon: String::new(),
                    category: None,
                    is_combat: true,
                    requirements: vec![],
                },
            );
        }
        let mk_enemy = |id: &str, hp_lvl: u32| Enemy {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            levels: [("MelvorBase:Hitpoints".into(), hp_lvl)].into(),
            stats: CombatStatsBlock::default(),
            damage_type: None,
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: Default::default(),
            attacks: Vec::new(),
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        };
        c.enemies.insert("e:Weak".into(), mk_enemy("e:Weak", 10));
        c.enemies.insert("e:Tank".into(), mk_enemy("e:Tank", 100));

        let mk_dungeon = |id: &str, w0: f64, w1: f64| Dungeon {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            category: "MelvorBase:StandardDungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                count: 2,
                enemies: vec![
                    DungeonWaveEnemy {
                        enemy_id: "e:Weak".into(),
                        weight: w0,
                    },
                    DungeonWaveEnemy {
                        enemy_id: "e:Tank".into(),
                        weight: w1,
                    },
                ],
            }],
            rewards: Default::default(),
            passives: Vec::new(),
            effect: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        };
        c.dungeons
            .insert("d:ZeroW".into(), mk_dungeon("d:ZeroW", 0.0, 0.0));
        c.dungeons
            .insert("d:EqualW".into(), mk_dungeon("d:EqualW", 1.0, 1.0));
        c.dungeons
            .insert("d:OnlyFirst".into(), mk_dungeon("d:OnlyFirst", 1.0, 0.0));

        let mut profile = PlayerProfile::default();
        for sid in [
            "MelvorBase:Attack",
            "MelvorBase:Strength",
            "MelvorBase:Defence",
            "MelvorBase:Hitpoints",
        ] {
            profile.set_skill_level(sid, 40);
        }
        let lo = SkillLoadout::default();
        let cfg = CombatSimConfig::default();

        let m_zero = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &lo,
            &CombatTarget::Dungeon("d:ZeroW".into()),
            &cfg,
        );
        let m_equal = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &lo,
            &CombatTarget::Dungeon("d:EqualW".into()),
            &cfg,
        );
        let m_first = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &lo,
            &CombatTarget::Dungeon("d:OnlyFirst".into()),
            &cfg,
        );

        assert!(
            (m_zero.actions_per_hr - m_equal.actions_per_hr).abs() < 1e-6
                && (m_zero.xp_per_hr - m_equal.xp_per_hr).abs() < 1e-6,
            "zero-weight wave must match uniform (1,1) weighting: zero={m_zero:?}, equal={m_equal:?}"
        );
        assert!(
            (m_zero.actions_per_hr - m_first.actions_per_hr).abs() > 1.0,
            "zero-weight wave must NOT degenerate to enemies[0] only: zero={m_zero:?}, first={m_first:?}"
        );

        // NaN, +Inf, -Inf, and overflowing weights must never poison probabilities with NaN.
        c.dungeons
            .insert("d:MixedNaN".into(), mk_dungeon("d:MixedNaN", f64::NAN, 1.0));
        c.dungeons
            .insert("d:MixedInf".into(), mk_dungeon("d:MixedInf", f64::INFINITY, 1.0));
        c.dungeons
            .insert("d:OnlySecond".into(), mk_dungeon("d:OnlySecond", 0.0, 1.0));
        c.dungeons.insert(
            "d:AllNonFinite".into(),
            mk_dungeon("d:AllNonFinite", f64::NAN, f64::INFINITY),
        );
        c.dungeons.insert(
            "d:OverflowW".into(),
            mk_dungeon("d:OverflowW", f64::MAX, f64::MAX),
        );

        let m_only_second = analytical_combat_loadout_metrics(
            &c,
            &profile,
            &lo,
            &CombatTarget::Dungeon("d:OnlySecond".into()),
            &cfg,
        );
        for did in ["d:MixedNaN", "d:MixedInf"] {
            let m = analytical_combat_loadout_metrics(
                &c,
                &profile,
                &lo,
                &CombatTarget::Dungeon(did.into()),
                &cfg,
            );
            assert!(
                m.actions_per_hr.is_finite()
                    && m.xp_per_hr.is_finite()
                    && m.net_gp_per_hr.is_finite()
                    && m.death_probability.is_finite(),
                "{did} produced non-finite metrics: {m:?}"
            );
            assert!(
                (m.actions_per_hr - m_only_second.actions_per_hr).abs() < 1e-6
                    && (m.xp_per_hr - m_only_second.xp_per_hr).abs() < 1e-6,
                "{did} must ignore non-finite weight and match OnlySecond: got={m:?}, expected={m_only_second:?}"
            );
        }
        for did in ["d:AllNonFinite", "d:OverflowW"] {
            let m = analytical_combat_loadout_metrics(
                &c,
                &profile,
                &lo,
                &CombatTarget::Dungeon(did.into()),
                &cfg,
            );
            assert!(
                m.actions_per_hr.is_finite()
                    && m.xp_per_hr.is_finite()
                    && m.net_gp_per_hr.is_finite()
                    && m.death_probability.is_finite(),
                "{did} produced non-finite metrics: {m:?}"
            );
            assert!(
                (m.actions_per_hr - m_equal.actions_per_hr).abs() < 1e-6
                    && (m.xp_per_hr - m_equal.xp_per_hr).abs() < 1e-6,
                "{did} must fall back to uniform weights: got={m:?}, expected={m_equal:?}"
            );
        }
    }
}
