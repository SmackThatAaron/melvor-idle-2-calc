//! Exhaustive setup screening for account goals. Training, acquisition and study
//! remain explicit obligations for the caller to replay.
use super::*;
use mi2_data::requirements::MAX_LIVE_SKILL_LEVEL;

type Levels = BTreeMap<String, u32>;
type Proposal = (UpgradeCandidate, Levels);

fn trainable(catalog: &GameCatalog, excluded: &BTreeSet<String>, skill: &str, level: u32) -> bool {
    level <= MAX_LIVE_SKILL_LEVEL
        && !skill_excluded(excluded, skill)
        && skill != COMBAT
        && !(skill_excluded(excluded, COMBAT)
            && catalog.skills.get(skill).is_some_and(|s| s.is_combat))
}

fn require(levels: &mut Levels, skill: &str, level: u32) {
    let known = levels.entry(skill.into()).or_default();
    *known = (*known).max(level);
}

// Keep one deterministic level alternative per OR group, preferring training
// already required by another gate. Never assume non-level conditions are met.
fn gates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    excluded: &BTreeSet<String>,
    mut reqs: &[Requirement],
    levels: &mut Levels,
) -> Option<()> {
    while !reqs.is_empty() {
        let end = 1 + reqs[1..].iter().take_while(|r| r.is_or).count();
        let (group, rest) = reqs.split_at(end);
        reqs = rest;
        if unlocked(catalog, profile, group) {
            continue;
        }
        let (skill, level) = group
            .iter()
            .filter_map(|r| match &r.kind {
                RequirementKind::Level { skill_id, level }
                    if trainable(catalog, excluded, skill_id, *level) =>
                {
                    Some((skill_id, *level))
                }
                _ => None,
            })
            .min_by_key(|(skill, level)| {
                level.saturating_sub(
                    levels
                        .get(*skill)
                        .copied()
                        .unwrap_or_else(|| profile.skill_level(skill)),
                )
            })?;
        require(levels, skill, level);
    }
    Some(())
}

fn slot_gates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    excluded: &BTreeSet<String>,
    item: &Item,
    slot: &UpgradeSlot,
) -> Option<Levels> {
    // gear_options already matched the equipment type and skill context.
    let mut levels = Levels::new();
    let (slot_reqs, item_reqs) = match slot {
        UpgradeSlot::Food => return Some(levels),
        UpgradeSlot::Equipment(id) => {
            if DISABLED_EQUIPMENT_SLOTS.contains(&id.as_str()) {
                return None;
            }
            (
                &catalog.equipment_slots.get(id)?.unlock_requirements,
                &item.capabilities.equipment.as_ref()?.requirements,
            )
        }
        UpgradeSlot::Potion(id) | UpgradeSlot::Toolbelt(id) => (
            &catalog.toolbelt_slots.get(id)?.unlock_requirements,
            &item.capabilities.toolbelt.as_ref()?.requirements,
        ),
    };
    gates(catalog, profile, excluded, slot_reqs, &mut levels)?;
    gates(catalog, profile, excluded, item_reqs, &mut levels)?;
    Some(levels)
}

// The index intentionally hides the alternatives behind OR and area gates.
// For these uncommon sources only, use the index itself as the eligibility
// check. Lower each projected level to the minimum preserving that source.
// The resulting map is one feasible route, not necessarily the cheapest.
fn alternative_levels(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    excluded: &BTreeSet<String>,
    item: &Item,
    source: &CandidateSource,
) -> Option<Levels> {
    let mut probe = profile.clone();
    let mut skills = Vec::new();
    for skill in catalog.skills.keys() {
        if profile.skill_level(skill) < MAX_LIVE_SKILL_LEVEL
            && trainable(catalog, excluded, skill, MAX_LIVE_SKILL_LEVEL)
        {
            probe.set_skill_level(skill, MAX_LIVE_SKILL_LEVEL);
            skills.push(skill);
        }
    }
    let available = |p: &PlayerProfile| {
        catalog
            .acquisition_index
            .sources_for_item(&item.id, p, false)
            .iter()
            .any(|s| s.source_id == source.source_id)
    };
    if !available(&probe) {
        return None;
    }
    let mut levels = Levels::new();
    for skill in skills {
        let current = profile.skill_level(skill);
        probe.set_skill_level(skill, current);
        if available(&probe) {
            continue;
        }
        let (mut low, mut high) = (current + 1, MAX_LIVE_SKILL_LEVEL);
        while low < high {
            let mid = low + (high - low) / 2;
            probe.set_skill_level(skill, mid);
            if available(&probe) {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        probe.set_skill_level(skill, low);
        levels.insert(skill.clone(), low);
    }
    Some(levels)
}

fn sources(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    excluded: &BTreeSet<String>,
    item: &Item,
) -> Vec<(CandidateSource, Levels)> {
    catalog
        .acquisition_index
        .sources_for_item(&item.id, profile, true)
        .into_iter()
        .filter(|s| permitted_source(s, excluded))
        .filter_map(|source| {
            if source
                .status
                .unmet()
                .iter()
                .any(|gate| matches!(gate.kind.as_str(), "OrGroup" | "AreaUnlock"))
            {
                let levels = alternative_levels(catalog, profile, excluded, item, &source)?;
                return Some((source, levels));
            }
            let mut levels = Levels::new();
            for gate in source.status.unmet() {
                let skill = gate.target_id.as_deref()?;
                let level = gate.required? as u32;
                if gate.kind != "Level" || !trainable(catalog, excluded, skill, level) {
                    return None;
                }
                require(&mut levels, skill, level);
            }
            Some((source, levels))
        })
        .collect()
}

// Shared Artisan actions and reductions in step counts also change XP/hour.
fn weight(
    catalog: &GameCatalog,
    bonus: Option<&ModifierBundle>,
    skill: &str,
    artisan: bool,
) -> f64 {
    let Some(bundle) = bonus else { return 0.0 };
    let score = scoped_bundle_weight(catalog, bundle, skill);
    if score > 0.0 {
        return score;
    }
    bundle
        .component
        .iter()
        .filter(|m| {
            let ty = m.stat.stats_type.as_str();
            let shared = artisan && ty == "MelvorBase:ArtisanAction";
            let local = ty == skill || ty.strip_prefix(skill) == Some("Action");
            let faster = super::beneficial_modifier_value(m) > 0.0
                && (m.stat.name.contains("Interval")
                    || m.stat.name.ends_with("Steps")
                    || m.stat.name.contains("Cost"));
            (shared && (faster || super::beneficial_modifier_value(m) > 0.0)) || (local && faster)
        })
        .map(|m| m.value.abs().ln_1p())
        .sum()
}

pub(super) fn discover(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skills: &BTreeSet<String>,
    excluded: &BTreeSet<String>,
) -> Vec<Proposal> {
    let mut result = Vec::new();
    let mut cache = BTreeMap::new();
    let artisans: BTreeSet<_> = catalog
        .artisan_recipes
        .values()
        .map(|r| r.skill_id.as_str())
        .collect();
    for skill in skills {
        let loadout = profile.loadout_for_skill(skill);
        let artisan = artisans.contains(skill.as_str());
        let score = |bonus: Option<&ModifierBundle>| weight(catalog, bonus, skill, artisan);
        for item in catalog.items.values() {
            for (slot, _) in gear_options(catalog, skill, item, score, false) {
                let owned = gear_owned(profile, item, &slot);
                if owned && is_current_gear(&loadout, &slot, &item.id) {
                    continue;
                }
                let Some(levels) = slot_gates(catalog, profile, excluded, item, &slot) else {
                    continue;
                };
                let key = match &slot {
                    UpgradeSlot::Food => "food",
                    UpgradeSlot::Potion(_) => "potion",
                    UpgradeSlot::Toolbelt(id) | UpgradeSlot::Equipment(id) => id,
                };
                if owned {
                    result.push((gear_candidate(skill, item, &slot, key, None), levels));
                } else {
                    let paths = cache
                        .entry(&item.id)
                        .or_insert_with(|| sources(catalog, profile, excluded, item));
                    for (source, required) in paths.iter() {
                        let mut combined = levels.clone();
                        for (id, level) in required {
                            require(&mut combined, id, *level);
                        }
                        result.push((
                            gear_candidate(skill, item, &slot, key, Some(source)),
                            combined,
                        ));
                    }
                }
            }
        }
    }
    if !skill_excluded(excluded, ASTROLOGY) {
        let node_score = |bonus: Option<&ModifierBundle>| {
            let mut total = 0.0;
            let mut relevant = BTreeSet::new();
            for skill in skills {
                let score = weight(catalog, bonus, skill, artisans.contains(skill.as_str()));
                if score > 0.0 {
                    total += score;
                    relevant.insert(skill.clone());
                }
            }
            (total, relevant)
        };
        for c in catalog.astrology_constellations.values() {
            astrology(catalog, profile, &node_score, excluded, c, &mut result);
        }
    }
    // Several compatible potion slots represent the same active potion.
    result.sort_by(|(a, x), (b, y)| {
        a.id.cmp(&b.id)
            .then_with(|| x.len().cmp(&y.len()))
            .then_with(|| x.cmp(y))
    });
    result.dedup_by(|a, b| a.0.id == b.0.id);
    result
}

// Walk one ranked sequence of minor prerequisites. At every depth offer all
// newly reachable choices, including majors whose own count gate exceeds the
// constellation's ordinary slot requirement.
fn astrology(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    node_score: &impl Fn(Option<&ModifierBundle>) -> (f64, BTreeSet<String>),
    excluded: &BTreeSet<String>,
    c: &AstrologyConstellation,
    result: &mut Vec<Proposal>,
) {
    let mut levels = Levels::new();
    if gates(
        catalog,
        profile,
        excluded,
        &catalog.effective_astrology_constellation_requirements(c),
        &mut levels,
    )
    .is_none()
    {
        return;
    }
    let mut projected = profile.clone();
    let state = projected
        .astrology_constellations
        .entry(c.id.clone())
        .or_default();
    let current = state.knowledge;
    let mut thresholds = c.minor_node_unlock_knowledge.clone();
    thresholds.sort_unstable();
    let (_, shared) = node_score(c.per_minor_node_bonuses.as_ref());
    let mut scores = BTreeMap::new();
    let mut prereqs = Vec::new();
    let mut prerequisite_skills = BTreeSet::<String>::new();
    let mut emitted = BTreeSet::new();
    let mut knowledge = current;
    loop {
        let state = &projected.astrology_constellations[&c.id];
        let count = state.unlocked_minor_nodes.len();
        let major_available = count
            .checked_div(c.minor_nodes_per_major_node as usize)
            .is_some_and(|slots| slots > state.unlocked_major_nodes.len());
        let mut best = None;
        for (major, ids) in [(false, &c.minor_nodes), (true, &c.major_nodes)] {
            let target = if major {
                if !major_available {
                    continue;
                }
                knowledge
            } else {
                let Some(&threshold) = thresholds.get(count) else {
                    continue;
                };
                knowledge.max(threshold as f64)
            };
            if target > current && c.base_knowledge <= 0.0 {
                continue;
            }
            for id in ids {
                if state.unlocked_minor_nodes.contains(id)
                    || state.unlocked_major_nodes.contains(id)
                {
                    continue;
                }
                let Some(node) = catalog.astrology_nodes.get(id) else {
                    continue;
                };
                let mut required = levels.clone();
                if gates(
                    catalog,
                    &projected,
                    excluded,
                    &node.unlock_requirements,
                    &mut required,
                )
                .is_none()
                {
                    continue;
                }
                let (score, mut relevant) = scores
                    .entry(id)
                    .or_insert_with(|| node_score(node.bonuses.as_ref()))
                    .clone();
                if !major {
                    relevant.extend(shared.iter().cloned());
                    if best
                        .as_ref()
                        .is_none_or(|(weight, _, _, _)| score > *weight)
                    {
                        best = Some((score, id, required.clone(), target));
                    }
                }
                if relevant.is_empty() || !emitted.insert(id) {
                    continue;
                }
                // A prerequisite can speed up a different skill from the
                // final node. Price the full path on all of those skills.
                relevant.extend(prerequisite_skills.iter().cloned());
                let mut minor_nodes = prereqs.clone();
                if !major {
                    minor_nodes.push(id.clone());
                }
                let prep = if target > current {
                    vec![UpgradePrep::Study {
                        constellation_id: c.id.clone(),
                        target_knowledge: target,
                    }]
                } else {
                    vec![]
                };
                result.push((
                    UpgradeCandidate {
                        id: format!("astrology:{}:{}", c.id, id),
                        label: format!("Unlock {} in {}", node.display_name, c.display_name),
                        prep,
                        setup: UpgradeSetup::AstrologyNodes {
                            constellation_id: c.id.clone(),
                            minor_nodes,
                            major_node: major.then(|| id.clone()),
                        },
                        target_skill_ids: relevant,
                    },
                    required,
                ));
            }
        }
        let Some((_, id, required, target)) = best else {
            break;
        };
        levels = required;
        knowledge = target;
        prerequisite_skills.extend(shared.iter().cloned());
        prerequisite_skills.extend(scores[id].1.iter().cloned());
        prereqs.push(id.clone());
        projected
            .astrology_constellations
            .get_mut(&c.id)
            .unwrap()
            .unlocked_minor_nodes
            .insert(id.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{
        AstrologyNode, CostBundle, CurrencyQty, GlobalModifier, ItemCapabilities, ItemUpgrade,
        ToolbeltCapability, ToolbeltSlot, acquisition::AcquisitionIndex,
    };

    fn level(skill: &str, level: u32) -> Requirement {
        Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: skill.into(),
                level,
            },
        }
    }

    fn xp() -> ModifierBundle {
        ModifierBundle {
            global: vec![GlobalModifier {
                stat_group: "GlobalPercentXpGained".into(),
                value: 0.1,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn uncapped_potions_require_source_slot_item_and_stock() {
        let mut catalog = GameCatalog::default();
        let mut profile = PlayerProfile::default();
        let slot = "test:Potion";
        catalog.toolbelt_slots.insert(
            slot.into(),
            ToolbeltSlot {
                id: slot.into(),
                display_name: slot.into(),
                skill_id: Some(HUNTING.into()),
                fits_type: slot.into(),
                unlock_requirements: vec![level(HUNTING, 4)],
            },
        );
        for n in 0..8 {
            let id = format!("test:Boost{n}");
            catalog.items.insert(
                id.clone(),
                Item {
                    id: id.clone(),
                    display_name: id.clone(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: CurrencyQty {
                        currency_id: String::new(),
                        quantity: 0,
                    },
                    capabilities: ItemCapabilities {
                        toolbelt: Some(ToolbeltCapability {
                            fits_in_slot: slot.into(),
                            requirements: vec![level(HUNTING, 6)],
                            bonuses: Some(xp()),
                            can_equip_quantity: true,
                            consumes_on: vec![],
                        }),
                        ..Default::default()
                    },
                    bank_tags: vec![],
                    ignore_completion: false,
                },
            );
            if n == 0 {
                catalog.item_upgrades.insert(
                    id.clone(),
                    ItemUpgrade {
                        id: id.clone(),
                        upgraded_item: id,
                        costs: CostBundle::default(),
                        quantity_per_upgrade: 1,
                        root_items: vec![],
                        requirements: vec![level(ASTROLOGY, 3)],
                        display_requirements: vec![],
                    },
                );
            } else {
                profile.owned_pool.set_consumable_quantity(&id, 1);
            }
        }
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let skills = BTreeSet::from([HUNTING.into()]);
        let results = account_upgrades(&catalog, &profile, &skills, &BTreeSet::new());
        assert_eq!(results.len(), 8);
        assert_eq!(
            account_upgrades(
                &catalog,
                &profile,
                &skills,
                &BTreeSet::from(["Astrology".into()])
            )
            .len(),
            7
        );
        let (candidate, levels) = results.iter().find(|(c, _)| !c.prep.is_empty()).unwrap();
        assert_eq!(
            levels,
            &Levels::from([(HUNTING.into(), 6), (ASTROLOGY.into(), 3)])
        );
        assert!(matches!(
            &candidate.prep[..],
            [UpgradePrep::Chain {
                source_id: Some(_),
                ..
            }]
        ));
        for (skill, level) in levels {
            profile.set_skill_level(skill, *level);
        }
        assert!(candidate.apply(&catalog, &mut profile).is_err());
        profile.owned_pool.set_consumable_quantity("test:Boost0", 1);
        candidate.apply(&catalog, &mut profile).unwrap();

        // The acquisition index exposes OR groups as opaque locks. With
        // Astrology excluded, the other branch must be earned in full.
        let recipe = catalog.item_upgrades.get_mut("test:Boost0").unwrap();
        let mut alternative = level(HUNTING, 12);
        alternative.is_or = true;
        recipe.requirements.push(alternative);
        for skill in [HUNTING, ASTROLOGY] {
            catalog.skills.insert(
                skill.into(),
                mi2_data::Skill {
                    id: skill.into(),
                    display_name: skill.into(),
                    icon: String::new(),
                    category: None,
                    is_combat: false,
                    requirements: vec![],
                },
            );
        }
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let alternatives = account_upgrades(
            &catalog,
            &PlayerProfile::default(),
            &skills,
            &BTreeSet::from(["Astrology".into()]),
        );
        assert_eq!(alternatives.len(), 1);
        assert_eq!(alternatives[0].1, Levels::from([(HUNTING.into(), 12)]));
    }

    #[test]
    fn major_requires_levels_study_and_unrewarded_minors() {
        let mut catalog = GameCatalog::default();
        for id in ["a", "b", "major"] {
            catalog.astrology_nodes.insert(
                id.into(),
                AstrologyNode {
                    id: id.into(),
                    display_name: id.into(),
                    node_type: String::new(),
                    description: None,
                    bonuses: (id == "major").then(xp),
                    unlock_requirements: vec![level(HUNTING, 5)],
                },
            );
        }
        catalog.astrology_constellations.insert(
            "c".into(),
            AstrologyConstellation {
                id: "c".into(),
                display_name: "c".into(),
                icon: String::new(),
                category: None,
                base_experience: 1.0,
                base_interval: 1000.0,
                base_knowledge: 1.0,
                minor_node_unlock_knowledge: vec![30, 10],
                minor_nodes: vec!["a".into(), "b".into()],
                minor_nodes_per_major_node: 2,
                major_nodes: vec!["major".into()],
                star_nodes: vec![],
                events: vec![],
                entities: vec![],
                per_minor_node_bonuses: None,
                requirements: vec![level(ASTROLOGY, 8)],
                secondary_requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut profile = PlayerProfile::default();
        let results = account_upgrades(
            &catalog,
            &profile,
            &BTreeSet::from([HUNTING.into()]),
            &BTreeSet::new(),
        );
        assert_eq!(results.len(), 1);
        let (candidate, levels) = &results[0];
        assert_eq!(
            levels,
            &Levels::from([(HUNTING.into(), 5), (ASTROLOGY.into(), 8)])
        );
        assert!(matches!(
            candidate.prep[..],
            [UpgradePrep::Study {
                target_knowledge: 30.0,
                ..
            }]
        ));
        for (skill, level) in levels {
            profile.set_skill_level(skill, *level);
        }
        assert!(candidate.apply(&catalog, &mut profile).is_err());
        profile
            .astrology_constellations
            .entry("c".into())
            .or_default()
            .knowledge = 30.0;
        candidate.apply(&catalog, &mut profile).unwrap();
        assert_eq!(
            profile.astrology_constellations["c"]
                .unlocked_minor_nodes
                .len(),
            2
        );
        assert!(
            profile.astrology_constellations["c"]
                .unlocked_major_nodes
                .contains("major")
        );
    }
}
