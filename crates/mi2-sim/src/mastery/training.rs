//! Guild conditions which need a sequence of studies, laps or one-time actions.
//! Score the full sequence, then give the planner the actual stopping rules.
use super::*;
pub(super) mod brews;
mod discoveries;
use crate::planner::upgrades::{self, UpgradeSlot};
use crate::skills::agility_technique_level_from_xp;
use serde_json::Value;

const MINOR: &str = "MelvorBase:AstrologyTotalMinorNodesUnlocked";
const MAJOR: &str = "MelvorBase:AstrologyTotalMajorNodesUnlocked";

#[derive(Debug, Clone)]
pub(crate) struct Leg {
    pub target: SkillActionTarget,
    pub stop: StopCondition,
    pub setup: Option<SkillLoadout>,
    journal_xp: f64,
    pub label: String,
    pub hours: f64,
    gains: BTreeMap<String, f64>,
    knowledge: f64,
    pub(super) laps: u64,
    minor: Vec<String>,
    major: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Equip {
    pub skill: String,
    pub item: String,
    pub slot: UpgradeSlot,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Work {
    pub legs: Vec<Leg>,
    pub hunting_increments: BTreeMap<String, u64>,
    species: BTreeMap<String, u64>,
    drops: BTreeMap<String, u64>,
    pub equip: Option<Equip>,
}

pub(super) struct Quote {
    pub label: String,
    pub bill: supplies::Bill,
    pub xp_rate: f64,
}

pub(super) fn node_count(profile: &PlayerProfile, stat: &str) -> f64 {
    profile.simple_statistic(stat).unwrap_or_else(|| {
        profile
            .astrology_constellations
            .values()
            .map(|state| match stat {
                MINOR => state.unlocked_minor_nodes.len() as f64,
                MAJOR => state.unlocked_major_nodes.len() as f64,
                _ => 0.,
            })
            .sum()
    })
}

impl Work {
    pub fn apply_nodes(
        &self,
        catalog: &GameCatalog,
        profile: &mut PlayerProfile,
    ) -> Result<(), String> {
        for leg in &self.legs {
            let SkillActionTarget::Astrology { constellation_id } = &leg.target else {
                continue;
            };
            upgrades::apply_astrology(
                catalog,
                profile,
                constellation_id,
                &leg.minor,
                leg.major.first().map(String::as_str),
            )?;
            for id in leg.major.iter().skip(1) {
                upgrades::apply_astrology(catalog, profile, constellation_id, &[], Some(id))?;
            }
        }
        Ok(())
    }

    pub(super) fn project(
        &self,
        catalog: &GameCatalog,
        profile: &mut PlayerProfile,
    ) -> Result<(), String> {
        for leg in &self.legs {
            if let SkillActionTarget::Astrology { constellation_id } = &leg.target {
                let state = profile
                    .astrology_constellations
                    .entry(constellation_id.clone())
                    .or_default();
                state.knowledge += leg.knowledge;
                if let StopCondition::AstrologyKnowledge(required) = leg.stop {
                    state.knowledge = state.knowledge.max(required);
                }
            }
            if let SkillActionTarget::Hunting { animal_id } = &leg.target {
                use crate::skills::{
                    HUNTING_JOURNAL_LEVEL_CAP, hunting_journal_level_from_xp,
                    hunting_journal_xp_for_level,
                };
                if leg.journal_xp > 0. {
                    let j = profile
                        .hunting_journal
                        .entry(animal_id.clone())
                        .or_default();
                    j.journal_xp = j
                        .journal_xp
                        .max(hunting_journal_xp_for_level(j.journal_level))
                        + leg.journal_xp;
                    j.journal_level =
                        hunting_journal_level_from_xp(j.journal_xp, HUNTING_JOURNAL_LEVEL_CAP)
                            .max(j.journal_level);
                }
            }
            if let SkillActionTarget::Agility { course_id, .. } = &leg.target {
                *profile
                    .agility_course_statistics
                    .entry("MelvorBase:AgilityCourseCompleted".into())
                    .or_default()
                    .entry(course_id.clone())
                    .or_default() += leg.laps as f64;
                for (id, xp) in &leg.gains {
                    let cap = catalog
                        .agility_techniques
                        .get(id)
                        .map_or(50, |t| t.level_cap);
                    let state = profile.agility_techniques.entry(id.clone()).or_default();
                    state.xp = state.xp.max(agility_technique_xp_for_level(state.level)) + xp;
                    state.level = state
                        .level
                        .max(agility_technique_level_from_xp(state.xp, cap));
                }
            }
        }
        crate::skills::hunting::credit_species(profile, &self.species);
        for (id, &n) in &self.drops {
            crate::skills::hunting::credit_collectable(catalog, profile, id, n);
        }
        self.apply_nodes(catalog, profile)
    }
}

fn has_self_sustain_item(setup: Option<&SkillLoadout>, item_id: &str) -> bool {
    setup.is_some_and(|lo| {
        lo.potion
            .iter()
            .chain(&lo.bait)
            .chain(&lo.trap)
            .chain(&lo.food)
            .chain(lo.extra_consumables.values())
            .any(|s| {
                s.enabled
                    && s.depletion_mode == mi2_data::profile::DepletionMode::SelfSustain
                    && s.item_id == item_id
            })
    })
}

type PotionSetupKey<'a> = Option<Option<(&'a str, u8)>>;

fn depletion_mode_ord(mode: mi2_data::profile::DepletionMode) -> u8 {
    match mode {
        mi2_data::profile::DepletionMode::Deplete => 0,
        mi2_data::profile::DepletionMode::SelfSustain => 1,
        mi2_data::profile::DepletionMode::Infinite => 2,
    }
}

pub(super) fn potion_setup_key(rate: &ActivityRate) -> PotionSetupKey<'_> {
    rate.action_setup.as_ref().map(|lo| {
        lo.potion
            .as_ref()
            .filter(|p| p.enabled)
            .map(|p| (p.item_id.as_str(), depletion_mode_ord(p.depletion_mode)))
    })
}

fn setup_key_has_potion(key: &PotionSetupKey<'_>) -> bool {
    matches!(key, Some(Some(_)))
}

fn group_rates_by_potion_setup<'a>(
    rates: &'a [ActivityRate],
) -> BTreeMap<PotionSetupKey<'a>, Vec<&'a ActivityRate>> {
    let mut by_setup: BTreeMap<PotionSetupKey<'a>, Vec<&'a ActivityRate>> = BTreeMap::new();
    for rate in rates {
        by_setup
            .entry(potion_setup_key(rate))
            .or_default()
            .push(rate);
    }
    by_setup
}

fn better_setup_quote(
    cand_key: &PotionSetupKey<'_>,
    cand: &Result<Quote, String>,
    cur_key: &PotionSetupKey<'_>,
    cur: &Result<Quote, String>,
) -> bool {
    let time = |r: &Result<Quote, String>| {
        r.as_ref()
            .map_or(f64::INFINITY, |q| q.bill.active_hours + q.bill.hours)
    };
    let tc = time(cand);
    let tb = time(cur);
    if tc < tb {
        true
    } else if tc == tb && tc.is_finite() {
        !setup_key_has_potion(cand_key) && setup_key_has_potion(cur_key)
    } else {
        false
    }
}

fn finish(
    catalog: &GameCatalog,
    legs: Vec<(Leg, &ActivityRate)>,
    prices: &mut supplies::Estimator<'_>,
) -> Result<Quote, String> {
    let mut inputs = supplies::Inputs::default();
    let mut xp = 0.;
    let mut hours = 0.;
    let mut actions = 0.;
    let mut work = Work::default();
    let mut names = Vec::new();
    let mut spent: BTreeMap<String, f64> = BTreeMap::new();
    let mut self_sustain_setups: Vec<Option<SkillLoadout>> = Vec::with_capacity(legs.len());
    for (leg, a) in legs {
        names.push(leg.label.clone());
        self_sustain_setups.push(leg.setup.clone());
        if leg.hours > 0. {
            let (leg_inputs, leg_xp_per_hr) =
                match finite_consumables::blended_with_spent(catalog, a, leg.hours, &mut spent) {
                    finite_consumables::Query::Unreachable => {
                        return Err(
                            "Training becomes unsafe after finite consumables expire".into()
                        );
                    }
                    finite_consumables::Query::Value(bl) => {
                        (std::borrow::Cow::Owned(bl.inputs), bl.xp_per_hr)
                    }
                    finite_consumables::Query::NoProjection => {
                        (std::borrow::Cow::Borrowed(&a.inputs), a.xp_per_hr)
                    }
                };
            let prev_spent = inputs.per_hour.clone();
            for (id, rate) in &leg_inputs.per_hour {
                let spent = rate * leg.hours;
                *inputs.per_hour.entry(id.clone()).or_default() += spent;
                // A spare snare kept after tracking can be consumed on the
                // next leg. Only its unspent balance remains in reserve.
                if leg.setup.is_some()
                    && let Some(spare) = inputs.reserve.get_mut(id)
                {
                    *spare = (*spare - spent).max(0.);
                }
            }
            for (id, &n) in &leg_inputs.minimum {
                let prior = prev_spent.get(id).copied().unwrap_or(0.);
                inputs.per_hour.entry(id.clone()).or_default();
                let start_min = ((prior - 1e-8).ceil().max(0.) as u64).saturating_add(n);
                let min = inputs.minimum.entry(id.clone()).or_default();
                *min = (*min).max(start_min);
            }
            for (id, &n) in &leg_inputs.reserve {
                inputs.per_hour.entry(id.clone()).or_default();
                let reserve = inputs.reserve.entry(id.clone()).or_default();
                *reserve = (*reserve).max(n);
            }
            xp += leg.hours * leg_xp_per_hr;
            hours += leg.hours;
            actions += leg.laps as f64;
        }
        work.legs.push(leg);
    }
    // Defense-in-depth: never allow a multi-leg training plan to spend the same
    // consumable stock both via finite `Deplete` accounting (`spent`) and via a
    // `SelfSustain` supply quote (`inputs`), which would double-spend bank stock.
    if spent.iter().any(|(id, &qty)| {
        !id.starts_with('\0')
            && qty > 1e-6
            && self_sustain_setups
                .iter()
                .any(|setup| has_self_sustain_item(setup.as_ref(), id))
    }) {
        return Err("Conflicting finite and self-sustain consumable usage across legs".into());
    }
    // One shared bill. A remaining stack from one course can fund the next.
    let mut bill = prices
        .quote(&inputs, 1.)
        .ok_or_else(|| "Missing supplies for this training".to_string())?;
    bill.actions = actions;
    bill.active_hours = hours;
    bill.training = Some(std::sync::Arc::new(work));
    Ok(Quote {
        label: names.join(" → "),
        bill,
        xp_rate: if hours > 0. { xp / hours } else { 0. },
    })
}

pub(super) fn quote(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    task: &MasteryGuildTask,
    need: f64,
    rates: &[ActivityRate],
    prices: &mut supplies::Estimator<'_>,
    token: &SimJobToken,
) -> Option<Result<Quote, String>> {
    if let Some(trigger) = catalog.mastery_guild_triggers.get(&task.id)
        && trigger["Data"]["Chance"].is_null()
        && trigger["Data"]["Conditions"].is_null()
        && matches!(
            goal_type(trigger),
            "MelvorBase:EquipmentItemEquipped" | "MelvorBase:ToolbeltItemEquipped"
        )
    {
        return Some(equip(catalog, profile, trigger, prices));
    }
    let cond = task.condition_goal.as_ref()?;
    let single = match goal_type(cond) {
        discoveries::RARE | discoveries::COLLECTABLE => {
            return Some(discoveries::quote(
                catalog, profile, cond, rates, prices, token,
            ));
        }
        "MelvorBase:HuntingMaxLevelAnimals" | "MelvorBase:HuntingAnimalSpecies" => {
            return Some(hunting(catalog, profile, cond, rates, prices, token));
        }
        "MelvorBase:AgilityTechniqueLevel" | "MelvorBase:AgilityNumTechniquesLevel" => {
            // Compare whole multi-leg Agility plans per potion setup so a finite
            // `Deplete` leg and a `SelfSustain` leg cannot double-spend the same
            // banked potion stock, and potion variants do not crowd the beam.
            let by_setup = group_rates_by_potion_setup(rates);
            let mut best: Option<(PotionSetupKey<'_>, Result<Quote, String>)> = None;
            for (key, group) in by_setup {
                let result = techniques(catalog, profile, cond, need as usize, &group, prices);
                if best
                    .as_ref()
                    .is_none_or(|(bk, old)| better_setup_quote(&key, &result, bk, old))
                {
                    best = Some((key, result));
                }
            }
            return Some(
                best.map(|(_, r)| r)
                    .unwrap_or_else(|| Err("No safe, funded Agility courses".into())),
            );
        }
        "MelvorBase:AstrologyMajorNodeUnlockCount" | "MelvorBase:AstrologyMinorNodeUnlockCount" => {
            Some(goal_str(cond, "Constellation")?)
        }
        "MelvorBase:ValueStatistic"
            if matches!(goal_str(cond, "Statistic"), Some(MINOR | MAJOR)) =>
        {
            None
        }
        _ => return None,
    };
    let major = goal_type(cond) == "MelvorBase:AstrologyMajorNodeUnlockCount"
        || goal_str(cond, "Statistic") == Some(MAJOR);
    // One constellation can unlock each node only once. Compare whole
    // orders by setup instead of treating potion variants as extra nodes.
    let by_setup = group_rates_by_potion_setup(rates);
    let mut best: Option<(PotionSetupKey<'_>, Result<Quote, String>)> = None;
    for (key, group) in by_setup {
        let result = nodes(
            catalog,
            profile,
            single,
            major,
            need.ceil() as usize,
            &group,
            prices,
        );
        if best
            .as_ref()
            .is_none_or(|(bk, old)| better_setup_quote(&key, &result, bk, old))
        {
            best = Some((key, result));
        }
    }
    Some(
        best.map(|(_, r)| r)
            .unwrap_or_else(|| Err("No eligible constellations".into())),
    )
}

fn equip(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    trigger: &Value,
    prices: &mut supplies::Estimator<'_>,
) -> Result<Quote, String> {
    let data = &trigger["Data"];
    let skill = data["Component"]["Entity"]
        .as_str()
        .ok_or("Missing equip skill")?;
    let item = data["Item"]
        .as_str()
        .and_then(|id| catalog.items.get(id))
        .ok_or("Missing equip item")?;
    let equipment = goal_type(trigger) == "MelvorBase:EquipmentItemEquipped";
    let slot = if equipment {
        catalog
            .equipment_slots
            .keys()
            .cloned()
            .map(UpgradeSlot::Equipment)
            .find(|slot| upgrades::gear_requirements_met(catalog, profile, skill, item, slot))
    } else {
        catalog
            .toolbelt_slots
            .keys()
            .cloned()
            .map(UpgradeSlot::Toolbelt)
            .find(|slot| upgrades::gear_requirements_met(catalog, profile, skill, item, slot))
    }
    .ok_or_else(|| {
        format!(
            "{} needs an unlocked compatible slot and its equip requirements",
            item.display_name
        )
    })?;
    let mut bill = supplies::Bill::default();
    let owned = upgrades::profile_owns(profile, &item.id);
    if !owned {
        let mut inputs = supplies::Inputs::default();
        inputs.per_hour.insert(item.id.clone(), 1.);
        bill = prices
            .quote(&inputs, 1.)
            .ok_or_else(|| format!("Obtain {} to equip it", item.display_name))?;
        // Equip and restore. This item remains available for later guilds.
        *bill.returned.entry(item.id.clone()).or_default() += 1;
    }
    let kit = profile.loadout_for_skill(skill);
    let worn = if equipment {
        &kit.equipment
    } else {
        &kit.toolbelt
    };
    let action = if worn.values().any(|v| v == &item.id) {
        "Unequip and re-equip"
    } else if owned {
        "Equip"
    } else {
        "Obtain and equip"
    };
    let label = format!(
        "{action} {} in {} and restore your setup",
        item.display_name,
        short_id(skill)
    );
    bill.training = Some(std::sync::Arc::new(Work {
        equip: Some(Equip {
            skill: skill.into(),
            item: item.id.clone(),
            slot,
        }),
        ..Default::default()
    }));
    Ok(Quote {
        label,
        bill,
        xp_rate: 0.,
    })
}

// Each constellation offers a prefix of eligible nodes. Use the cheapest
// combination reaching exactly the outstanding count, including already open
// slots and the minor slots required for the next major node.
fn nodes(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    single: Option<&str>,
    major: bool,
    need: usize,
    rates: &[&ActivityRate],
    prices: &mut supplies::Estimator<'_>,
) -> Result<Quote, String> {
    let locked = || {
        format!(
            "Need {need} more eligible {} nodes{}",
            if major { "major" } else { "minor" },
            single.map_or_else(String::new, |id| format!(
                " in {}",
                recipe_or_entity_name(catalog, id)
            ))
        )
    };
    let max = catalog
        .astrology_constellations
        .values()
        .map(|c| {
            if major {
                c.major_nodes.len()
            } else {
                c.minor_nodes.len()
            }
        })
        .sum::<usize>();
    if need == 0 || need > max {
        return Err(locked());
    }
    let eligible = |id: &str| {
        catalog.astrology_nodes.get(id).is_some_and(|n| {
            evaluate_requirements_with_lookup(
                &n.unlock_requirements,
                profile,
                catalog.acquisition_index.lookup(),
            )
            .is_unlocked()
        })
    };
    let mut groups = Vec::new();
    for &rate in rates {
        let ChainTarget::SkillAction(
            target @ SkillActionTarget::Astrology {
                constellation_id: id,
            },
        ) = &rate.target
        else {
            continue;
        };
        if single.is_some_and(|v| v != id) || rate.actions_per_hr <= 0. {
            continue;
        }
        let c = &catalog.astrology_constellations[id];
        let state = profile.astrology_constellations.get(id);
        let have_minor = state.map_or(0, |s| s.unlocked_minor_nodes.len());
        let have_major = state.map_or(0, |s| s.unlocked_major_nodes.len());
        let knowledge = state.map_or(0., |s| s.knowledge);
        let minors: Vec<_> = c
            .minor_nodes
            .iter()
            .filter(|x| !state.is_some_and(|s| s.unlocked_minor_nodes.contains(*x)) && eligible(x))
            .cloned()
            .collect();
        let majors: Vec<_> = c
            .major_nodes
            .iter()
            .filter(|x| !state.is_some_and(|s| s.unlocked_major_nodes.contains(*x)) && eligible(x))
            .cloned()
            .collect();
        let mut thresholds = c.minor_node_unlock_knowledge.clone();
        thresholds.sort_unstable();
        let mut group = Vec::new();
        for take in 1..=need.min(if major { majors.len() } else { minors.len() }) {
            let count = if major {
                if c.minor_nodes_per_major_node == 0 {
                    break;
                }
                ((have_major + take) * c.minor_nodes_per_major_node as usize)
                    .saturating_sub(have_minor)
            } else {
                take
            };
            if count > minors.len() {
                break;
            }
            let required = if count == 0 {
                knowledge
            } else {
                let Some(&threshold) = thresholds.get(have_minor + count - 1) else {
                    break;
                };
                threshold as f64
            };
            let missing = (required - knowledge).max(0.);
            let (laps, hours, knowledge_gained) = if missing > 0. {
                let empty_spent = BTreeMap::new();
                match finite_consumables::astrology_leg_with_spent(
                    catalog,
                    rate,
                    missing,
                    &empty_spent,
                ) {
                    finite_consumables::Query::Unreachable => break,
                    finite_consumables::Query::Value((l, h, k, _)) => (l, h, k),
                    finite_consumables::Query::NoProjection => {
                        let gain = rate.astrology_knowledge_per_hr / rate.actions_per_hr;
                        if gain <= 0. {
                            break;
                        }
                        let laps = (missing / gain - 1e-10).ceil().max(1.) as u64;
                        (laps, laps as f64 / rate.actions_per_hr, laps as f64 * gain)
                    }
                }
            } else {
                (0, 0.0, 0.0)
            };
            let names = minors
                .iter()
                .take(count)
                .chain(majors.iter().take(if major { take } else { 0 }))
                .map(|id| catalog.astrology_nodes[id].display_name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let label = if laps > 0 {
                format!(
                    "Study {} ×{laps} to {required:.0} Knowledge, unlock {names}",
                    rate.display_name
                )
            } else {
                format!("Unlock {names} in {}", c.display_name)
            };
            group.push((
                Leg {
                    target: target.clone(),
                    setup: rate.action_setup.clone(),
                    journal_xp: 0.,
                    stop: StopCondition::AstrologyKnowledge(required),
                    label,
                    hours,
                    laps,
                    gains: BTreeMap::new(),
                    knowledge: knowledge_gained,
                    minor: minors[..count].to_vec(),
                    major: if major {
                        majors[..take].to_vec()
                    } else {
                        Vec::new()
                    },
                },
                rate,
            ));
        }
        if !group.is_empty() {
            groups.push(group);
        }
    }
    let any_finite = groups
        .iter()
        .flatten()
        .any(|(_, rate)| rate.payouts.finite_consumables.is_some());
    if any_finite && groups.len() > 1 && need > 1 {
        // Multi-constellation Astrology tasks share finite `Deplete` consumables and bonus events
        // across legs: prune prefixes whose remaining constellation capacity cannot reach `need`,
        // bucket states by `unlocked` count so feasible high-progress routes are never evicted,
        // and finish any post-depletion suffix immediately via exact tail-rate knapsack DP.
        #[derive(Clone)]
        struct AstroState {
            unlocked: usize,
            used_groups: Vec<bool>,
            legs: Vec<(usize, usize, u64, f64, f64)>,
            hours: f64,
            spent: BTreeMap<String, f64>,
        }
        let missing_for = |tpl_leg: &Leg| -> f64 {
            match tpl_leg.stop {
                StopCondition::AstrologyKnowledge(req_k) => {
                    let cur_k = match &tpl_leg.target {
                        SkillActionTarget::Astrology { constellation_id } => profile
                            .astrology_constellations
                            .get(constellation_id)
                            .map_or(0.0, |s| s.knowledge),
                        _ => 0.0,
                    };
                    (req_k - cur_k).max(0.0)
                }
                _ => 0.0,
            }
        };
        let mut total_finite_initial: BTreeMap<String, f64> = BTreeMap::new();
        for group in &groups {
            for (_, rate) in group {
                if let Some(fc) = rate.payouts.finite_consumables.as_deref() {
                    for (id, &init) in &fc.initial_stock {
                        let e = total_finite_initial.entry(id.clone()).or_insert(0.0);
                        *e = (*e).max(init);
                    }
                }
            }
        }
        let has_remaining_finite = |spent: &BTreeMap<String, f64>| -> bool {
            total_finite_initial
                .iter()
                .any(|(id, &init)| (init - spent.get(id).copied().unwrap_or(0.0)) > 1e-5)
        };
        let depleted_spent: BTreeMap<String, f64> = total_finite_initial
            .iter()
            .map(|(id, &init)| (id.clone(), init + 1.0))
            .collect();
        let tail_legs: Vec<Vec<Option<(u64, f64, f64)>>> = groups
            .iter()
            .map(|group| {
                group
                    .iter()
                    .map(|(tpl_leg, rate)| {
                        let missing = missing_for(tpl_leg);
                        if missing <= 0.0 {
                            Some((0, 0.0, 0.0))
                        } else {
                            match finite_consumables::astrology_leg_with_spent(
                                catalog,
                                rate,
                                missing,
                                &depleted_spent,
                            ) {
                                finite_consumables::Query::Unreachable => None,
                                finite_consumables::Query::Value((l, h, k, _)) => Some((l, h, k)),
                                finite_consumables::Query::NoProjection => {
                                    Some((tpl_leg.laps, tpl_leg.hours, tpl_leg.knowledge))
                                }
                            }
                        }
                    })
                    .collect()
            })
            .collect();
        let complete_with_tail_dp = |st: &AstroState| -> Option<AstroState> {
            let rem_need = need.saturating_sub(st.unlocked);
            if rem_need == 0 {
                return Some(st.clone());
            }
            let unused: Vec<usize> = (0..groups.len()).filter(|&g| !st.used_groups[g]).collect();
            let mut dp = vec![f64::INFINITY; rem_need + 1];
            dp[0] = 0.0;
            let mut back: Vec<(usize, Vec<usize>)> = Vec::with_capacity(unused.len());
            for g_idx in unused {
                let mut picks = vec![0usize; rem_need + 1];
                let tgroup = &tail_legs[g_idx];
                for i in (1..=rem_need).rev() {
                    for (j, opt) in tgroup.iter().take(i).enumerate() {
                        let Some((_, h, _)) = *opt else {
                            continue;
                        };
                        let cost = dp[i - j - 1] + h;
                        if cost < dp[i] {
                            dp[i] = cost;
                            picks[i] = j + 1;
                        }
                    }
                }
                back.push((g_idx, picks));
            }
            if !dp[rem_need].is_finite() {
                return None;
            }
            let mut n = rem_need;
            let mut tail_chosen = Vec::new();
            for (g_idx, picks) in back.into_iter().rev() {
                let take = picks[n];
                if take > 0 {
                    let j = take - 1;
                    let (laps, hours, knowledge) = tail_legs[g_idx][j]?;
                    tail_chosen.push((g_idx, j, laps, hours, knowledge));
                    n -= take;
                }
            }
            tail_chosen.reverse();
            let mut done = st.clone();
            for (g_idx, j, laps, hours, knowledge) in tail_chosen {
                done.used_groups[g_idx] = true;
                done.unlocked += j + 1;
                done.hours += hours;
                done.legs.push((g_idx, j, laps, hours, knowledge));
            }
            Some(done)
        };

        let mut frontier = vec![AstroState {
            unlocked: 0,
            used_groups: vec![false; groups.len()],
            legs: Vec::new(),
            hours: 0.0,
            spent: BTreeMap::new(),
        }];
        let mut done_paths = Vec::new();
        for _ in 0..groups.len() {
            let mut by_unlocked: BTreeMap<usize, Vec<AstroState>> = BTreeMap::new();
            for st in &frontier {
                let rem = need - st.unlocked;
                let rem_unused_cap: usize = groups
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !st.used_groups[*i])
                    .map(|(_, g)| g.len())
                    .sum();
                if rem_unused_cap < rem {
                    continue;
                }
                for (g_idx, group) in groups.iter().enumerate() {
                    if st.used_groups[g_idx] {
                        continue;
                    }
                    let other_unused_cap = rem_unused_cap - group.len();
                    let min_take = rem.saturating_sub(other_unused_cap).max(1);
                    let max_take = group.len().min(rem);
                    if min_take > max_take {
                        continue;
                    }
                    for take in min_take..=max_take {
                        let j = take - 1;
                        let (tpl_leg, rate) = &group[j];
                        let missing = missing_for(tpl_leg);
                        let (laps, hours, knowledge, step_spent) = if missing > 0.0 {
                            match finite_consumables::astrology_leg_with_spent(
                                catalog, rate, missing, &st.spent,
                            ) {
                                finite_consumables::Query::Unreachable => continue,
                                finite_consumables::Query::Value(v) => v,
                                finite_consumables::Query::NoProjection => (
                                    tpl_leg.laps,
                                    tpl_leg.hours,
                                    tpl_leg.knowledge,
                                    BTreeMap::new(),
                                ),
                            }
                        } else {
                            (0, 0.0, 0.0, BTreeMap::new())
                        };
                        let mut after = st.clone();
                        after.used_groups[g_idx] = true;
                        after.unlocked += take;
                        after.hours += hours;
                        after.legs.push((g_idx, j, laps, hours, knowledge));
                        for (id, qty) in step_spent {
                            *after.spent.entry(id).or_default() += qty;
                        }
                        if after.unlocked >= need {
                            done_paths.push(after);
                        } else if !has_remaining_finite(&after.spent) {
                            if let Some(done) = complete_with_tail_dp(&after) {
                                done_paths.push(done);
                            }
                        } else {
                            by_unlocked.entry(after.unlocked).or_default().push(after);
                        }
                    }
                }
            }
            let per_bucket = if by_unlocked.len() > 64 { 2 } else { 4 };
            let mut next = Vec::new();
            for (_, mut bucket) in by_unlocked {
                bucket.sort_by(|a, b| a.hours.total_cmp(&b.hours));
                bucket.truncate(per_bucket);
                next.extend(bucket);
            }
            frontier = next;
            if frontier.is_empty() {
                break;
            }
        }
        done_paths.sort_by(|a, b| a.hours.total_cmp(&b.hours));
        let mut winning: Option<Quote> = None;
        for path in done_paths {
            if winning
                .as_ref()
                .is_some_and(|q| q.bill.hours + q.bill.active_hours <= path.hours)
            {
                break;
            }
            let legs = path
                .legs
                .into_iter()
                .map(|(g_idx, j, laps, hours, knowledge)| {
                    let (tpl_leg, rate) = &groups[g_idx][j];
                    let mut leg = tpl_leg.clone();
                    leg.laps = laps;
                    leg.hours = hours;
                    leg.knowledge = knowledge;
                    (leg, *rate)
                })
                .collect();
            if let Ok(q) = finish(catalog, legs, prices)
                && winning.as_ref().is_none_or(|best| {
                    q.bill.hours + q.bill.active_hours < best.bill.hours + best.bill.active_hours
                })
            {
                winning = Some(q);
            }
        }
        return winning.ok_or_else(locked);
    }

    let mut dp = vec![f64::INFINITY; need + 1];
    dp[0] = 0.;
    let mut back = Vec::new();
    for group in &groups {
        let mut picks = vec![0; need + 1];
        for i in (1..=need).rev() {
            for (j, (leg, _)) in group.iter().take(i).enumerate() {
                let cost = dp[i - j - 1] + leg.hours;
                if cost < dp[i] {
                    dp[i] = cost;
                    picks[i] = j + 1;
                }
            }
        }
        back.push(picks);
    }
    if !dp[need].is_finite() {
        return Err(locked());
    }
    let mut n = need;
    let mut legs = Vec::new();
    for (mut group, picks) in groups.into_iter().zip(back).rev() {
        let take = picks[n];
        if take > 0 {
            legs.push(group.swap_remove(take - 1));
            n -= take;
        }
    }
    legs.reverse();
    finish(catalog, legs, prices)
}

// Up to five live techniques. Each edge ends when a technique crosses its
// threshold, while applying every other technique's XP from the same laps.
// Limit the number of intermediate paths, not the final replay's precision.
fn techniques(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    condition: &Value,
    missing: usize,
    rates: &[&ActivityRate],
    prices: &mut supplies::Estimator<'_>,
) -> Result<Quote, String> {
    let only = goal_str(condition, "Technique");
    let level = goal_f64(condition, "Level").ok_or("Missing technique level")? as u32;
    let need = if only.is_some() { 1 } else { missing };
    let eligible = if let Some(id) = only {
        vec![id]
    } else {
        catalog
            .agility_techniques
            .keys()
            .map(String::as_str)
            .collect()
    };
    let eligible = eligible
        .into_iter()
        .filter(|id| {
            level
                <= catalog
                    .agility_techniques
                    .get(*id)
                    .map_or(50, |t| t.level_cap)
                && profile.agility_technique_level(id) < level
        })
        .collect::<Vec<_>>();
    let locked =
        || format!("Need safe, funded courses for {need} more techniques at level {level}");
    if need == 0 || eligible.len() < need {
        return Err(locked());
    }
    let goal = agility_technique_xp_for_level(level);
    let left = eligible
        .iter()
        .map(|t| {
            let now = profile
                .agility_techniques
                .get(*t)
                .map_or(0., |p| p.xp.max(agility_technique_xp_for_level(p.level)));
            (goal - now).max(0.)
        })
        .collect::<Vec<_>>();
    let mut best = vec![0.0_f64; left.len()];
    let choices = rates
        .iter()
        .filter_map(|&rate| {
            let ChainTarget::SkillAction(target @ SkillActionTarget::Agility { .. }) = &rate.target
            else {
                return None;
            };
            if rate.actions_per_hr <= 0. || !rate.is_safe_combat {
                return None;
            }
            let gains = eligible
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let per_hour = rate
                        .agility_technique_xp_per_hr
                        .get(*t)
                        .copied()
                        .unwrap_or(0.);
                    best[i] = best[i].max(per_hour);
                    per_hour / rate.actions_per_hr
                })
                .collect::<Vec<_>>();
            gains
                .iter()
                .any(|&v| v > 0.)
                .then_some((rate, target, gains))
        })
        .collect::<Vec<_>>();
    if best.iter().filter(|&&v| v > 0.).count() < need {
        return Err(locked());
    }
    type AgilityStep = (usize, usize, u64, f64, BTreeMap<String, f64>);
    #[derive(Clone)]
    struct State {
        left: Vec<f64>,
        steps: Vec<AgilityStep>,
        hours: f64,
        score: f64,
        /// Cumulative finite `Deplete` consumable charges burned by prior legs along this path.
        spent: BTreeMap<String, f64>,
    }
    let mut paths = vec![State {
        left,
        steps: Vec::new(),
        hours: 0.,
        score: 0.,
        spent: BTreeMap::new(),
    }];
    let mut completed = Vec::new();
    for _ in 0..need {
        let mut next = Vec::new();
        for state in &paths {
            for (idx, (rate, _, gains)) in choices.iter().enumerate() {
                type ChosenLeg = (
                    f64,
                    u64,
                    usize,
                    BTreeMap<String, f64>,
                    BTreeMap<String, f64>,
                );
                let mut chosen: Option<ChosenLeg> = None;
                for (i, (deficit, gain)) in state.left.iter().zip(gains).enumerate() {
                    if *deficit <= 0. || *gain <= 0. {
                        continue;
                    }
                    let (laps, step_h, step_gains, step_spent) =
                        match finite_consumables::agility_leg_for_tech_with_spent(
                            catalog,
                            rate,
                            eligible[i],
                            *deficit,
                            &state.spent,
                        ) {
                            finite_consumables::Query::Unreachable => continue,
                            finite_consumables::Query::Value(v) => v,
                            finite_consumables::Query::NoProjection => {
                                let laps = ((deficit / gain - 1e-9).ceil() as u64).max(1);
                                let step_h = laps as f64 / rate.actions_per_hr;
                                let step_gains = rate
                                    .agility_technique_xp_per_hr
                                    .iter()
                                    .map(|(k, v)| (k.clone(), v * step_h))
                                    .collect();
                                (laps, step_h, step_gains, BTreeMap::new())
                            }
                        };
                    if chosen.as_ref().is_none_or(|(best_h, best_l, _, _, _)| {
                        step_h
                            .total_cmp(best_h)
                            .then_with(|| laps.cmp(best_l))
                            .is_lt()
                    }) {
                        chosen = Some((step_h, laps, i, step_gains, step_spent));
                    }
                }
                let Some((step_h, laps, tech, step_gains, step_spent)) = chosen else {
                    continue;
                };
                let mut after = state.clone();
                after
                    .steps
                    .push((idx, tech, laps, step_h, step_gains.clone()));
                after.hours += step_h;
                for (id, qty) in step_spent {
                    *after.spent.entry(id).or_default() += qty;
                }
                for (i, deficit) in after.left.iter_mut().enumerate() {
                    let g = step_gains.get(eligible[i]).copied().unwrap_or(0.0);
                    *deficit = (*deficit - g).max(0.);
                    if *deficit < 1e-7 {
                        *deficit = 0.;
                    }
                }
                if after.left.iter().filter(|&&xp| xp == 0.).count() >= need {
                    completed.push(after);
                } else {
                    let mut bounds = after
                        .left
                        .iter()
                        .zip(&best)
                        .map(|(xp, h)| if *xp == 0. { 0. } else { *xp / h })
                        .collect::<Vec<_>>();
                    bounds.sort_by(f64::total_cmp);
                    after.score = after.hours + bounds[need - 1];
                    next.push(after);
                }
            }
        }
        next.sort_by(|a, b| {
            a.score
                .total_cmp(&b.score)
                .then(a.hours.total_cmp(&b.hours))
        });
        next.dedup_by(|a, b| a.left == b.left && a.hours == b.hours);
        next.truncate(24);
        paths = next;
        if paths.is_empty() {
            break;
        }
    }
    completed.sort_by(|a, b| {
        a.hours
            .total_cmp(&b.hours)
            .then(a.steps.len().cmp(&b.steps.len()))
    });
    let mut winning: Option<Quote> = None;
    for path in completed {
        if winning
            .as_ref()
            .is_some_and(|q| q.bill.hours + q.bill.active_hours <= path.hours)
        {
            break;
        }
        let legs = path
            .steps
            .into_iter()
            .map(|(idx, i, laps, hours, gains)| {
                let (rate, target, _) = &choices[idx];
                let tech = eligible[i];
                let name = catalog
                    .agility_techniques
                    .get(tech)
                    .map_or(short_id(tech), |t| t.display_name.as_str());
                let leg = Leg {
                    target: (*target).clone(),
                    setup: rate.action_setup.clone(),
                    journal_xp: 0.,
                    stop: StopCondition::AgilityTechnique {
                        technique_id: tech.into(),
                        level,
                    },
                    label: format!(
                        "{} ×{laps} to reach {} level {level}",
                        rate.display_name, name
                    ),
                    laps,
                    hours,
                    gains,
                    knowledge: 0.,
                    minor: Vec::new(),
                    major: Vec::new(),
                };
                (leg, *rate)
            })
            .collect();
        if let Ok(q) = finish(catalog, legs, prices)
            && winning.as_ref().is_none_or(|old| {
                q.bill.active_hours + q.bill.hours < old.bill.active_hours + old.bill.hours
            })
        {
            winning = Some(q);
        }
    }
    winning.ok_or_else(locked)
}

// Order setups by funded pilot time. Re-run the selected hunts to their
// actual event boundaries before combining their costs against a shared bank.
fn hunting(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    cond: &Value,
    rates: &[ActivityRate],
    prices: &mut supplies::Estimator<'_>,
    token: &SimJobToken,
) -> Result<Quote, String> {
    use crate::skills::{HUNTING_JOURNAL_LEVEL_CAP, hunting, hunting_journal_xp_for_level};
    let locked = || "No funded hunt reaches this journal milestone".to_string();
    let (current, count) = hunting::journal_condition(
        profile,
        goal_type(cond),
        cond["Data"].as_object().ok_or_else(locked)?,
    )
    .ok_or_else(locked)?;
    let remaining = count.saturating_sub(current);
    let (stop, need, description) = if goal_type(cond) == "MelvorBase:HuntingAnimalSpecies" {
        if goal_str(cond, "Statistic").is_some_and(|s| s != hunting::TRAPPED) {
            return Err(locked());
        }
        let id = goal_str(cond, "Species").ok_or_else(locked)?;
        let species = catalog.hunting_animal_species.get(id).ok_or_else(locked)?;
        (
            StopCondition::HuntingSpecies {
                species_id: id.into(),
                count,
            },
            1,
            format!("trap {} ×{remaining}", species.display_name),
        )
    } else {
        let level = goal_f64(cond, "Level").ok_or_else(locked)?.ceil() as u32;
        if !(2..=HUNTING_JOURNAL_LEVEL_CAP).contains(&level) {
            return Err(locked());
        }
        (
            StopCondition::HuntingJournalLevel(level),
            remaining as usize,
            format!("reach journal level {level}"),
        )
    };
    let mut options = Vec::new();
    for rate in rates {
        let Some(_) = &rate.action_setup else {
            continue;
        };
        let hours = match &stop {
            StopCondition::HuntingJournalLevel(level) => {
                let j = profile.hunting_journal.get(&rate.target_id);
                if j.is_some_and(|j| j.journal_level >= *level) || rate.journal_xp_per_hr <= 0. {
                    continue;
                }
                let xp = j.map_or(0., |j| {
                    j.journal_xp
                        .max(hunting_journal_xp_for_level(j.journal_level))
                });
                (hunting_journal_xp_for_level(*level) - xp) / rate.journal_xp_per_hr
            }
            StopCondition::HuntingSpecies { species_id, .. } => {
                let Some(per_hour) = hunts::species_rate(catalog, profile, rate, species_id) else {
                    continue;
                };
                remaining as f64 / per_hour
            }
            _ => unreachable!(),
        };
        if hours.is_finite() && hours > 0. {
            let prep = prices
                .quote(&rate.inputs, hours)
                .map_or(f64::INFINITY, |b| b.hours);
            options.push((hours + prep, hours, rate));
        }
    }
    options.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut selected = Vec::new();
    let mut animals = HashSet::new();
    let mut increments = BTreeMap::<String, u64>::new();
    let mut species = BTreeMap::new();
    let mut drops = BTreeMap::new();
    for (_, hours, rate) in options {
        if token.is_cancelled() {
            return Err(locked());
        }
        if animals.contains(&rate.target_id) {
            continue;
        }
        let ChainTarget::SkillAction(target) = &rate.target else {
            continue;
        };
        let setup = rate.action_setup.as_ref().unwrap();
        let (stop_is_species, stop_species_id, stop_count_or_level) = match &stop {
            StopCondition::HuntingSpecies { species_id, count } => {
                (true, species_id.clone(), *count)
            }
            StopCondition::HuntingJournalLevel(lvl) => (false, String::new(), *lvl as u64),
            _ => unreachable!(),
        };
        let trial_key = supplies::HuntingTrialKey {
            animal_id: rate.target_id.clone(),
            setup: setup.clone(),
            stop_is_species,
            stop_species_id,
            stop_count_or_level,
        };
        let out = if let Some(cached) = prices.orders.get_hunting_trial(&trial_key) {
            match cached {
                Some(o) => o,
                None => continue,
            }
        } else {
            // Never hold any lock across nested Rayon parallel trials.
            let cfg = SkillSimConfig {
                stop_condition: stop.clone(),
                cancel_token: Some(token.clone()),
                max_duration_hours: (hours * 12.).clamp(8., 10_000.),
                progression_mode: ProgressionMode::Dynamic,
                time_weather: Some(profile.time_weather.clone()),
                ..Default::default()
            };
            // A lucky first rare catch can give a guard shorter than a normal
            // replay. Keep a complete observed trace close to the sample mean,
            // so elapsed time, consumables, discoveries and XP stay paired.
            let n = if matches!(stop, StopCondition::HuntingSpecies { .. }) {
                16
            } else {
                1
            };
            let group =
                crate::skills::SkillTrials::new(catalog, profile, setup.clone(), target, cfg);
            let trials: Vec<_> = (0..n)
                .into_par_iter()
                .map(|i| {
                    group.run(&mut Xoshiro256PlusPlus::seed_from_u64(
                        0x4855_4e54_4c56_4c53 + i,
                    ))
                })
                .collect();
            if trials.iter().any(|out| {
                out.stop_reason != crate::skills::StopReason::ActionsReached
                    || out.elapsed_hours <= 0.
            }) {
                if !token.is_cancelled() {
                    prices.orders.put_hunting_trial(trial_key, None);
                }
                continue;
            }
            let mean = trials.iter().map(|out| out.elapsed_hours).sum::<f64>() / n as f64;
            let chosen = trials
                .into_iter()
                .min_by(|a, b| {
                    (a.elapsed_hours - mean)
                        .abs()
                        .total_cmp(&(b.elapsed_hours - mean).abs())
                })
                .unwrap();
            if !token.is_cancelled() {
                prices
                    .orders
                    .put_hunting_trial(trial_key, Some(chosen.clone()));
            }
            chosen
        };
        let mut measured = ActivityRate {
            inputs: supplies::Inputs::from_trial(&out, None, true, false, out.elapsed_hours),
            xp_per_hr: out
                .xp_gained
                .get(target.skill_id())
                .copied()
                .unwrap_or_default()
                / out.elapsed_hours,
            ..Default::default()
        };
        for slot in [&setup.trap, &setup.bait].into_iter().flatten() {
            measured
                .inputs
                .per_hour
                .entry(slot.item_id.clone())
                .or_default();
            measured.inputs.minimum.insert(slot.item_id.clone(), 1);
        }
        let leg = Leg {
            target: target.clone(),
            stop: stop.clone(),
            setup: Some(setup.clone()),
            journal_xp: out
                .hunting_journal_xp_gained
                .get(&rate.target_id)
                .copied()
                .unwrap_or_default(),
            label: format!("{} · {description}", rate.display_name),
            hours: out.elapsed_hours,
            laps: out.actions_completed,
            gains: BTreeMap::new(),
            knowledge: 0.,
            minor: vec![],
            major: vec![],
        };
        selected.push((leg, measured));
        let quote = finish(
            catalog,
            selected
                .iter()
                .map(|(leg, rate)| (leg.clone(), rate))
                .collect(),
            prices,
        );
        if let Ok(mut q) = quote {
            animals.insert(rate.target_id.clone());
            crate::stock::add(&mut increments, &out.mastery_increments);
            crate::stock::add(&mut species, &out.hunting_traps_by_species);
            crate::stock::add(&mut drops, &out.byproducts_produced);
            if selected.len() == need {
                let work = q
                    .bill
                    .training
                    .as_mut()
                    .expect("finish creates training work");
                let work = std::sync::Arc::make_mut(work);
                work.hunting_increments = increments;
                work.species = species;
                work.drops = drops;
                return Ok(q);
            }
        } else {
            selected.pop();
        }
    }
    Err(locked())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn w6_p2_2_finish_combines_minimum_with_prior_leg_spend() {
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "test:Snare".into(),
            mi2_data::Item {
                id: "test:Snare".into(),
                display_name: "Snare".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: Default::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("test:Snare", 20);
        let token = SimJobToken::new();
        let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);

        let mut act1 = ActivityRate::default();
        act1.inputs.per_hour.insert("test:Snare".into(), 10.0);
        act1.xp_per_hr = 100.0;

        let mut act2 = ActivityRate::default();
        act2.inputs.per_hour.insert("test:Snare".into(), 0.0);
        act2.inputs.minimum.insert("test:Snare".into(), 2);
        act2.xp_per_hr = 100.0;

        let mk_leg = |label: &str| Leg {
            target: SkillActionTarget::Hunting {
                animal_id: "test:Animal".into(),
            },
            stop: StopCondition::DurationHours(1.0),
            setup: None,
            journal_xp: 0.0,
            label: label.into(),
            hours: 1.0,
            gains: BTreeMap::new(),
            knowledge: 0.0,
            laps: 10,
            minor: vec![],
            major: vec![],
        };

        let q = finish(
            &catalog,
            vec![(mk_leg("leg1"), &act1), (mk_leg("leg2"), &act2)],
            &mut prices,
        )
        .expect("quote must succeed with 20 banked snares");

        assert_eq!(
            q.bill.needs.get("test:Snare").copied(),
            Some(12),
            "startup stock must cover 10 spent on leg 1 + 2 minimum gate on leg 2"
        );
        assert_eq!(
            q.bill.returned.get("test:Snare").copied(),
            Some(2),
            "2 unconsumed gate snares must be returned after leg 2"
        );
    }
}
