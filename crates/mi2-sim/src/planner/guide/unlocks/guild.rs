//! Discover rank paths cheaply. Price only the paths that survive screening.
use super::*;
use crate::mastery::{
    MasteryRushRequest, guild_progress, plan_mastery_with_handoff_cost_and_progress,
};

/// Index real consumers separately from stat rewards. A rank can enable a
/// recipe, priority, slot or shop purchase without granting a modifier.
pub(crate) fn access_ranks(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut access = BTreeMap::<String, BTreeSet<String>>::new();
    let mut record = |reqs: &[mi2_data::requirements::Requirement], consumer: Option<&str>| {
        if evaluate_requirements(reqs, profile, catalog).is_unlocked() {
            return;
        }
        // Respect ConditionGroup AND / OR grouping: skip any individual AND requirement
        // or OR-group that is already satisfied on `profile`.
        for group in reqs.chunk_by(|_, next| next.is_or) {
            if evaluate_requirements(group, profile, catalog).is_unlocked() {
                continue;
            }
            for req in group {
                if let RequirementKind::MasteryGuildRank { skill_id, rank_id } = &req.kind {
                    access
                        .entry(rank_id.clone())
                        .or_default()
                        .insert(consumer.unwrap_or(skill_id).into());
                }
            }
        }
    };
    for shop in catalog.shop_purchases.values() {
        if !DISABLED_SHOP_PURCHASES.contains(&shop.id.as_str()) {
            record(&catalog.effective_shop_purchase_requirements(shop), None);
        }
    }
    for recipe in catalog.artisan_recipes.values() {
        record(
            &catalog.effective_artisan_recipe_requirements(recipe),
            Some(&recipe.skill_id),
        );
    }
    for location in catalog.fishing_locations.values() {
        record(&location.priority_requirements, Some("MelvorBase:Fishing"));
    }
    for event in catalog.astrology_bonuses_events.values() {
        record(&event.requirements, Some("MelvorBase:Astrology"));
    }
    for event in catalog.rare_bonuses_events.values() {
        record(&event.requirements, event.skill_id.as_deref());
    }
    for slot in catalog.toolbelt_slots.values() {
        record(&slot.unlock_requirements, slot.skill_id.as_deref());
    }
    for slot in catalog
        .slayer_masters
        .values()
        .flat_map(|master| &master.block_slots)
    {
        record(&slot.unlock_requirements, Some("MelvorBase:Slayer"));
    }
    access
}

pub(super) fn candidates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    relevant: &BTreeSet<String>,
) -> Vec<CampaignUnlock> {
    let access = access_ranks(catalog, profile);
    let mut bonuses = BTreeMap::<&str, Vec<&mi2_data::MasteryGuildBonus>>::new();
    for bonus in catalog.mastery_guild_bonuses.values() {
        if bonus.rewards.bonuses.is_none() || profile.mastery_guild_bonuses.contains(&bonus.id) {
            continue;
        }
        for req in &bonus.requirements {
            if let RequirementKind::MasteryGuildRank { rank_id, .. } = &req.kind {
                bonuses.entry(rank_id).or_default().push(bonus);
            }
        }
    }
    let mut out = Vec::new();
    for skill_id in relevant {
        let progress = guild_progress(catalog, profile, skill_id);
        if progress.total_points <= 0 {
            continue;
        }
        let owned = progress
            .raw_ranks
            .iter()
            .filter(|r| profile.has_mastery_guild_rank(skill_id, &r.id))
            .map(|r| r.point_percent_required)
            .fold(0., f64::max);
        let mut bonus_ids = Vec::new();
        let mut affected = BTreeSet::from([skill_id.clone()]);
        let mut opens_access = false;
        for rank in &progress.raw_ranks {
            let fraction = rank.point_percent_required;
            if fraction <= owned || !fraction.is_finite() || fraction > 1. {
                continue;
            }
            let rewards = bonuses.get(rank.id.as_str());
            let consumers = access.get(&rank.id);
            if consumers.is_none() && rewards.is_none() {
                continue;
            }
            if let Some(skills) = consumers {
                opens_access = true;
                affected.extend(skills.iter().cloned());
            }
            for bonus in rewards.into_iter().flatten() {
                bonus_ids.push(bonus.id.clone());
                affected.extend(infer_modifier_skills(
                    catalog,
                    bonus.rewards.bonuses.as_ref(),
                    relevant,
                ));
            }
            // One price to the target, including all intervening ranks. The
            // preview and funded replay still check each reward's other gates.
            let required = crate::mastery::rank_points(progress.total_points, rank);
            let name = catalog
                .skills
                .get(skill_id)
                .map_or(skill_id.as_str(), |s| s.display_name.as_str());
            out.push(CampaignUnlock {
                id: format!("guild:{}", rank.id),
                kind: UnlockKind::MasteryGuild,
                label: format!("{name} Mastery · {}", rank.display_name),
                affected_skills: affected.clone(),
                item_costs: Default::default(),
                currency_costs: Default::default(),
                prereq_levels: Default::default(),
                direct_setup_hours: 0.,
                extra_passive_slots: Default::default(),
                extra_passive_bucket_slots: Default::default(),
                enables_columns: Default::default(),
                unblocks_deficit: false,
                effect: UnlockEffect::MasteryGuild {
                    skill_id: skill_id.clone(),
                    rank_id: rank.id.clone(),
                    bonus_ids: bonus_ids.clone(),
                    points_needed: (required - progress.earned_points).max(0),
                    opens_access,
                },
            });
        }
    }
    out
}

pub(in crate::planner::guide) fn price(
    runner: &SimRunner,
    profile: &PlayerProfile,
    unlock: &mut CampaignUnlock,
    excluded: &BTreeSet<String>,
    use_bank_stock: bool,
    token: &SimJobToken,
    quote_limit: f64,
) -> Option<BTreeMap<String, u64>> {
    let UnlockEffect::MasteryGuild {
        skill_id,
        rank_id,
        points_needed,
        ..
    } = &unlock.effect
    else {
        return Some(BTreeMap::new());
    };
    if *points_needed == 0 {
        return Some(BTreeMap::new());
    }
    if quote_limit.is_nan() || quote_limit < 0. {
        return None;
    }
    let lease = runner
        .cache()
        .prices
        .checkout_ref(runner.catalog(), profile, token);
    let base_probes = lease.with_excluded_skills(excluded.clone());
    let probes = crate::planner::mastery::mastery_probes_for_profile(
        runner.catalog(),
        profile,
        skill_id,
        &base_probes,
    );
    let rush = plan_mastery_with_handoff_cost_and_progress(
        runner.catalog(),
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: skill_id.clone(),
            target_rank_id: Some(rank_id.clone()),
            include_locked: false,
            use_bank_stock,
            min_thieving_success_chance: None,
        },
        Some(runner.cache()),
        token,
        0.,
        probes.as_ref(),
        &Default::default(),
        0.,
        quote_limit.is_finite().then_some(quote_limit),
        &|_, _, _| {},
    )
    .ok()?;
    if rush.total_rush_hours > quote_limit + 1e-8
        || !rush.can_reach_target
        || !rush.total_rush_hours.is_finite()
        || rush.total_rush_hours < 0.
    {
        return None;
    }
    unlock.direct_setup_hours = rush.total_rush_hours;
    Some(if use_bank_stock {
        rush.starting_bank_spent
    } else {
        BTreeMap::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::guide::game;
    use mi2_data::profile::MasteryTaskProgress;

    #[test]
    fn priority_columns_require_skilled_angler() {
        use crate::planner::guide::matrix::build_activity_matrix;
        let Some(catalog) = game::real_catalog() else {
            return;
        };
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Woodcutting", 2);
        let runner = SimRunner::new(std::sync::Arc::new(catalog.clone()), profile.clone());
        let sid = "MelvorBase:Fishing";
        let targets = BTreeMap::from([(sid.into(), 5)]);
        let options = |profile: &PlayerProfile| {
            let matrix = build_activity_matrix(
                &runner,
                profile,
                &targets,
                &Default::default(),
                false,
                true,
                false,
                &SimJobToken::new(),
            )
            .unwrap();
            let mut variants = BTreeSet::new();
            for c in matrix.columns {
                if let ColumnAction::Skill {
                    target:
                        crate::skills::SkillActionTarget::Fishing {
                            priority_product_id,
                            ..
                        },
                    ..
                } = c.action
                {
                    variants.insert(priority_product_id);
                }
            }
            variants
        };
        let locked = options(&profile);
        assert_eq!(locked, BTreeSet::from([None]));
        profile.unlock_mastery_guild_rank(sid, "MelvorBase:SkilledAngler");
        let unlocked = options(&profile);
        assert!(unlocked.contains(&None));
        assert!(unlocked.contains(&Some("MelvorBase:RawShrimp".into())));
    }

    #[test]
    fn real_access_paths_include_intermediate_ranks_and_use_weighted_points() {
        let Some(catalog) = game::real_catalog() else {
            return;
        };
        let skills = catalog.skills.keys().cloned().collect();
        let mut profile = PlayerProfile::default();
        let candidates = super::candidates(catalog, &profile, &skills);
        for (skill, missing) in [
            ("Fishing", 73),
            ("Crafting", 75),
            ("Runecrafting", 59),
            ("Cooking", 88),
            ("Astrology", 114),
        ] {
            let sid = format!("MelvorBase:{skill}");
            let rank = catalog
                .mastery_guild_ranks
                .values()
                .find(|r| r.skill_id.as_ref() == Some(&sid) && r.point_percent_required == 0.2)
                .unwrap();
            let path = candidates
                .iter()
                .find(|u| u.id == format!("guild:{}", rank.id))
                .unwrap_or_else(|| panic!("missing {skill}"));
            assert!(
                matches!(&path.effect, UnlockEffect::MasteryGuild {points_needed,opens_access:true,..} if *points_needed==missing),
                "{skill}"
            );
            let mut preview = profile.clone();
            assert!(path.apply_preview_to_profile(catalog, &mut preview));
            assert_eq!(preview.mastery_guild_ranks[&sid].len(), 4);
            assert!(!path.apply_verified_to_profile(catalog, &mut profile));
        }
        let sid = "MelvorBase:Fishing";
        for task in catalog
            .mastery_guild_tasks
            .values()
            .filter(|t| {
                t.skill_id.as_deref() == Some(sid)
                    && t.category == "MelvorBase:Novice"
                    && t.goal.is_some()
                    && t.linked_task.is_none()
            })
            .take(6)
        {
            profile
                .mastery_guild_task_progress
                .entry(sid.into())
                .or_default()
                .insert(
                    task.id.clone(),
                    MasteryTaskProgress {
                        completed: true,
                        ..Default::default()
                    },
                );
        }
        let progress = guild_progress(catalog, &profile, sid);
        assert_eq!((progress.earned_points, progress.total_points), (6, 361));
        let paths = super::candidates(catalog, &profile, &skills);
        let mut apprentice = paths
            .into_iter()
            .find(|u| u.id == "guild:MelvorBase:ApprenticeAngler")
            .unwrap();
        assert!(matches!(
            apprentice.effect,
            UnlockEffect::MasteryGuild {
                points_needed: 13,
                ..
            }
        ));
        profile.set_skill_level("MelvorBase:Woodcutting", 2);
        let runner = SimRunner::new(std::sync::Arc::new(catalog.clone()), profile.clone());
        price(
            &runner,
            &profile,
            &mut apprentice,
            &BTreeSet::new(),
            true,
            &SimJobToken::new(),
            f64::INFINITY,
        )
        .expect("reachable Apprentice Angler");
        assert!(apprentice.direct_setup_hours > 0.05);
    }
}
