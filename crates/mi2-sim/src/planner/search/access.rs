//! Pay the actual navigation requirements before probing a locked skill.
//! The pilot chooses sources, never inventory or credit for later trials.
use super::*;
use mi2_data::acquisition::CandidateSource;
use mi2_data::requirements::{
    Requirement, RequirementKind, evaluate_requirements, partition_condition_group,
};

#[derive(Clone)]
pub(in crate::planner) struct Earn {
    requirement: Requirement,
    pub(super) target: ChainTarget,
    source: Option<String>,
    // Selected by the access pilot when a direct recipe cannot fund a
    // locked ingredient. Replay the same strategy against the live bank.
    prepare_inputs: Option<Box<CandidateSource>>,
}

impl Earn {
    pub(in crate::planner) fn run(
        &self,
        ctx: &Context<'_>,
        path: &mut Path,
        seed: u64,
    ) -> Result<()> {
        let status = |p: &Path| {
            evaluate_requirements(
                std::slice::from_ref(&self.requirement),
                &p.ledger.profile,
                ctx.catalog(),
            )
        };
        let before = status(path);
        let Some(missing) = before.unmet().first() else {
            return Ok(());
        };
        let mut count = (missing.required.ok_or_else(|| invalid(reason(&before)))?
            - missing.current.unwrap_or_default())
        .ceil() as u64;
        let start = path.ledger.steps.len();
        if let Some(recipe) = &self.prepare_inputs {
            let inputs = ctx.recipe_inputs(recipe, count)?;
            let key = target_key(&self.target);
            if !path.acquiring.insert(key.to_owned()) {
                return Err(invalid(format!("Circular recipe prerequisite for {key}")));
            }
            let result = ctx.procure(path, &inputs, seed.wrapping_add(0x696e707574));
            path.acquiring.remove(key);
            result?;
            // A supplier can itself earn credit. Only the live statistic
            // counts here, even when the bank already holds the product.
            let after_prep = status(path);
            if let Some(left) = after_prep.unmet().first() {
                count = (left.required.ok_or_else(|| invalid(reason(&after_prep)))?
                    - left.current.unwrap_or_default())
                .ceil() as u64;
            } else {
                path.chain_phases(
                    start,
                    format!("Meet prerequisite · {}", missing.description),
                );
                return Ok(());
            }
        }
        match &self.target {
            ChainTarget::Currency { currency_id } if self.source.is_none() => {
                ctx.sell_in_stages(path, currency_id, count, seed)?;
            }
            ChainTarget::Passive(crate::passive::PassiveTarget::Farming { recipe_id }) => {
                let costs = &ctx.catalog().farming_recipes[recipe_id].ingredients;
                let (mut needs, fees) = purchases::quantities(&costs.items, &costs.currencies)?;
                needs.extend(fees);
                // The gate counts harvest events, not the size of the pile
                // harvested. Concurrent plots can satisfy it in fewer waves.
                for wave in 0..count {
                    ctx.check()?;
                    let wave_seed = seed.wrapping_add(wave);
                    ctx.procure(path, &needs, wave_seed.wrapping_add(0x73656564))?;
                    ctx.chain(
                        path,
                        &self.target,
                        &CalcMode::TargetQuantity(1),
                        None,
                        None,
                        wave_seed,
                    )?;
                    if status(path).is_unlocked() {
                        break;
                    }
                }
            }
            ChainTarget::Combat(target @ CombatTarget::EnemyInArea { enemy_id, .. }) => {
                let profile = &path.ledger.profile;
                let mut candidate = profile.loadout_for_enemy(enemy_id);
                if !candidate.equipment.contains_key("MelvorBase:Weapon")
                    && profile.owned_pool.bank_quantity("MelvorBase:StoneSword") > 0
                {
                    candidate
                        .equipment
                        .insert("MelvorBase:Weapon".into(), "MelvorBase:StoneSword".into());
                }
                let excluded = if path.optional_depth > 0 {
                    &ctx.req.excluded_skills
                } else {
                    &ctx.plans.probes.excluded_skills
                };
                let mut setup = guide::validate::sanitize_loadout_for_ledger(
                    ctx.catalog(),
                    profile,
                    "MelvorBase:Combat",
                    excluded,
                    Some(&candidate),
                );
                let preferred = match &ctx.req.goal {
                    Goal::Guide { targets, .. } => targets
                        .keys()
                        .find(|id| ctx.catalog().skills.get(*id).is_some_and(|s| s.is_combat))
                        .map_or("", String::as_str),
                    _ => "",
                };
                if !guide::matrix::ensure_legal_combat_stance(
                    ctx.catalog(),
                    excluded,
                    preferred,
                    &mut setup,
                ) {
                    return Err(invalid("No permitted combat stance for this prerequisite"));
                }
                let style = setup
                    .attack_stance
                    .as_deref()
                    .and_then(|id| ctx.catalog().attack_stances.get(id))
                    .and_then(|s| {
                        s.experience_gain
                            .iter()
                            .find(|g| g.experience_per_damage > 0.)
                    })
                    .map_or("MelvorBase:Attack", |g| g.skill_id.as_str());
                let mut request = combat::CombatBlockRequest {
                    target: target.clone(),
                    loadout_override: Some(setup),
                    include_owned_alternatives: false,
                    duration_hours: Some((count as f64 / 60.).max(0.1)),
                    seed: SEED.wrapping_add(0x6669676874),
                    ..Default::default()
                };
                let stop = crate::combat::CombatStopCondition::Kills(count);
                let checked = &ctx.plans.fight_checks.measure(
                    ctx.catalog(),
                    profile,
                    &request,
                    style,
                    &stop,
                    1,
                    &Default::default(),
                    ctx.token,
                )?;
                ctx.prepare_combat(path, checked, seed.wrapping_add(0x70726570))?;
                request.seed = seed;
                let fight = combat::replay_goal(
                    ctx.catalog(),
                    &path.ledger.profile,
                    &request,
                    ctx.token,
                    checked,
                    style,
                    stop,
                )?;
                if !path.ledger.apply_observed_combat(
                    ctx.catalog(),
                    target,
                    fight.step,
                    fight.completions,
                    &fight.mastery,
                )? {
                    return Err(invalid("Could not pay for prerequisite combat"));
                }
            }
            _ => ctx.chain(
                path,
                &self.target,
                &CalcMode::TargetQuantity(count.max(1)),
                self.source.as_deref(),
                None,
                seed,
            )?,
        }
        let after = status(path);
        if !after.is_unlocked() {
            return Err(invalid(reason(&after)));
        }
        path.chain_phases(
            start,
            format!("Meet prerequisite · {}", missing.description),
        );
        Ok(())
    }
}

impl Context<'_> {
    // Reprice the remaining sale threshold after an action unlock.
    // Only freshly gathered goods may be sold. The published operation
    // repeats this policy on its current level, inventory and check-ins.
    fn sell_in_stages(
        &self,
        path: &mut Path,
        currency: &str,
        mut remaining: u64,
        seed: u64,
    ) -> Result<()> {
        let catalog = self.catalog();
        let stat = "MelvorBase:BankCurrencyFromSale";
        let target = ChainTarget::Currency {
            currency_id: currency.into(),
        };
        for stage in 0..=6_u64 {
            self.check()?;
            let profile = &path.ledger.profile;
            let prior = profile.currency_statistic(stat, currency);
            let mut order = ChainRequest::new(profile.clone(), target.clone());
            order.mode = CalcMode::TargetQuantity(remaining);
            order.fund_gp = true;
            let mut chosen: Option<(String, Path)> = None;
            for source in crate::chain::sales::sale_sources(catalog, &order, currency) {
                if !self.source_permitted(path, &source.source_id) {
                    continue;
                }
                let mut pilot = path.clone();
                match self.chain(
                    &mut pilot,
                    &target,
                    &order.mode,
                    Some(&source.source_id),
                    None,
                    SEED,
                ) {
                    Ok(())
                        if chosen
                            .as_ref()
                            .is_none_or(|(_, p)| path_order(&pilot, p).is_lt()) =>
                    {
                        chosen = Some((source.source_id, pilot))
                    }
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    _ => {}
                }
            }
            let (source, pilot) =
                chosen.ok_or_else(|| invalid("No eligible harvest for the sale requirement"))?;
            let mut amount = remaining;
            if stage < 6 {
                for step in &pilot.ledger.steps[path.ledger.steps.len()..] {
                    let skill = &step.step.skill_id;
                    let Some(&xp) = step.step.xp_by_skill.get(skill).filter(|&&n| n > 0.) else {
                        continue;
                    };
                    let before = profile.skill_level(skill);
                    let after = pilot.ledger.profile.skill_level(skill);
                    if after <= before {
                        continue;
                    }
                    let current = profile
                        .skills
                        .get(skill)
                        .map_or(0., |s| s.xp)
                        .max(standard_xp_for_level(before));
                    if let Some(gate) = self
                        .training_candidates(profile, Some(skill), true)
                        .iter()
                        .filter_map(|c| reachable_level(&c.requirement_status, skill))
                        .filter(|&n| n > before && n <= after)
                        .min()
                    {
                        let fraction = (standard_xp_for_level(gate) - current) / xp;
                        amount = amount.min((fraction * remaining as f64).ceil().max(1.) as u64);
                    }
                }
            }
            self.chain(
                path,
                &target,
                &CalcMode::TargetQuantity(amount),
                Some(&source),
                None,
                seed.wrapping_add(stage),
            )?;
            let earned = (path.ledger.profile.currency_statistic(stat, currency) - prior) as u64;
            if earned == 0 {
                return Err(invalid("Harvest did not advance sale history"));
            }
            remaining = remaining.saturating_sub(earned);
            if remaining == 0 {
                return Ok(());
            }
        }
        Err(invalid("Sale history still falls short"))
    }

    pub(in crate::planner) fn open_training(&self, prefix: &Path, skill: &str) -> Result<Path> {
        let path = self.open_skill(prefix, skill)?;
        match skill {
            "MelvorBase:Farming" => self.farming_plot(&path, None),
            "MelvorBase:Ranching" => self.starter_pen(&path),
            "MelvorBase:Magic" | "MelvorBase:Ranged"
                if matches!(self.req.goal, Goal::Guide { .. } | Goal::Mastery { .. }) =>
            {
                let armed = self.training_weapon(&path, skill)?;
                if skill == "MelvorBase:Ranged" {
                    self.training_ammo(&armed, skill)
                } else {
                    Ok(armed)
                }
            }
            _ => Ok(path),
        }
    }

    /// An unlocked combat skill still needs a compatible weapon. Pay its
    /// recipe (including support levels) before the matrix quotes any XP.
    fn training_weapon(&self, prefix: &Path, skill: &str) -> Result<Path> {
        let catalog = self.catalog();
        let profile = &prefix.ledger.profile;
        let slot = upgrades::UpgradeSlot::Equipment("MelvorBase:Weapon".into());
        let mut starters = Vec::new();
        for item in catalog.items.values() {
            let Some(weapon) = item.capabilities.weapon.as_ref() else {
                continue;
            };
            if !catalog
                .weapon_types
                .get(&weapon.weapon_type)
                .is_some_and(|ty| {
                    ty.stances.iter().any(|id| {
                        guide::matrix::training_stance(
                            catalog,
                            &self.req.excluded_skills,
                            id,
                            skill,
                        )
                    })
                })
                || !upgrades::gear_requirements_met(
                    catalog,
                    profile,
                    "MelvorBase:Combat",
                    item,
                    &slot,
                )
            {
                continue;
            }
            if upgrades::gear_owned(profile, item, &slot) {
                return Ok(prefix.clone());
            }
            let sources = catalog
                .acquisition_index
                .planning_sources_for_item(&item.id, profile);
            let Some(rank) = sources
                .iter()
                .filter(|s| self.source_permitted(prefix, &s.source_id))
                .map(|s| {
                    (
                        !matches!(
                            s.kind,
                            SourceKind::Recipe { .. } | SourceKind::ShopPurchase { .. }
                        ),
                        s.status
                            .unmet()
                            .iter()
                            .filter_map(|r| r.required.map(|v| v as u32))
                            .max()
                            .unwrap_or(0),
                    )
                })
                .min()
            else {
                continue;
            };
            let tier = item
                .capabilities
                .equipment
                .as_ref()
                .into_iter()
                .flat_map(|e| &e.requirements)
                .filter_map(|r| {
                    if let RequirementKind::Level { level, .. } = r.kind {
                        Some(level)
                    } else {
                        None
                    }
                })
                .max()
                .unwrap_or(1);
            starters.push((rank.0, tier, rank.1, &item.id));
        }
        starters.sort();
        let mut why = format!("Missing a usable {} weapon", short(skill));
        for (_, _, _, id) in starters.into_iter().take(4) {
            self.check()?;
            if let Some(direct) = self.direct_starter(prefix, id, &slot)? {
                return Ok(direct);
            }
            let op = Op::BulkRaw {
                items: vec![id.clone()],
                target: BTreeMap::from([(id.clone(), 1)]),
            };
            match run_ops(self, prefix, &[op], SEED) {
                Ok(p) if self.starter_owned(&p.ledger.profile, id, Some(&slot)) => return Ok(p),
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(e) => why = format!("{}: {}", short(id), message(e)),
                _ => {}
            }
        }
        Err(invalid(why))
    }

    pub(super) fn starter_owned(
        &self,
        profile: &PlayerProfile,
        id: &str,
        slot: Option<&upgrades::UpgradeSlot>,
    ) -> bool {
        let catalog = self.catalog();
        let Some(item) = catalog.items.get(id) else {
            return upgrades::profile_owns(profile, id);
        };
        if let Some(slot) = slot {
            return upgrades::gear_owned(profile, item, slot);
        }
        let inferred = item.capabilities.equipment.as_ref().map(|eq| {
            let slot_id = if eq.ammo_type.is_some()
                || catalog
                    .equipment_slots
                    .get("MelvorBase:Ammo")
                    .is_some_and(|s| s.fits_type == eq.equipment_type)
            {
                "MelvorBase:Ammo"
            } else {
                "MelvorBase:Weapon"
            };
            upgrades::UpgradeSlot::Equipment(slot_id.into())
        });
        if let Some(slot) = inferred {
            upgrades::gear_owned(profile, item, &slot)
        } else {
            upgrades::profile_owns(profile, id)
        }
    }

    // A visible drop does not imply a sustainable supply. Try a legal
    // crafting route first, including navigation and nested ingredient gates.
    fn direct_starter(
        &self,
        prefix: &Path,
        id: &str,
        slot: &upgrades::UpgradeSlot,
    ) -> Result<Option<Path>> {
        let profile = &prefix.ledger.profile;
        let sources = self
            .catalog()
            .acquisition_index
            .planning_sources_for_item(id, profile);
        for source in sources.iter().filter(|s| {
            matches!(
                s.kind,
                SourceKind::Recipe { .. } | SourceKind::ShopPurchase { .. }
            ) && profile
                .preferred_sources
                .get(id)
                .is_none_or(|pin| pin == &s.source_id)
                && self.source_permitted(prefix, &s.source_id)
        }) {
            self.check()?;
            let opened = match self.open_source(prefix, id, source, true) {
                Ok(p) => p,
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(_) => continue,
            };
            let op = Op::Starter {
                item: id.to_owned(),
                source: source.source_id.clone(),
            };
            match run_ops(self, &opened, &[op], SEED) {
                Ok(p) if self.starter_owned(&p.ledger.profile, id, Some(slot)) => {
                    return Ok(Some(p));
                }
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                _ => {}
            }
        }
        Ok(None)
    }

    pub(in crate::planner) fn make_starter(
        &self,
        p: &mut Path,
        id: &str,
        source: &str,
        seed: u64,
    ) -> Result<()> {
        if self.starter_owned(&p.ledger.profile, id, None) {
            return Ok(());
        }
        let option = self
            .catalog()
            .acquisition_index
            .sources_for_item(id, &p.ledger.profile, false)
            .into_iter()
            .find(|s| {
                s.source_id == source
                    && self.source_permitted(p, &s.source_id)
                    && p.ledger
                        .profile
                        .preferred_sources
                        .get(id)
                        .is_none_or(|pin| pin == source)
            })
            .ok_or_else(|| invalid(format!("No permitted recipe for {}", short(id))))?;
        if !p.acquiring.insert(id.to_owned()) {
            return Err(invalid("Circular equipment order"));
        }
        self.finish_supply(
            p,
            &option,
            &ChainTarget::Item {
                item_id: id.to_owned(),
            },
            1,
            seed,
        )?;
        p.acquiring.remove(id);
        if !self.starter_owned(&p.ledger.profile, id, None) {
            return Err(invalid(format!("Did not acquire {}", short(id))));
        }
        Ok(())
    }

    // A bow alone never enters the owned-only guild shortlist. Pay for one
    // compatible round first. Later combat orders price their entire demand.
    pub(super) fn training_ammo(&self, prefix: &Path, skill: &str) -> Result<Path> {
        let catalog = self.catalog();
        let profile = &prefix.ledger.profile;
        let weapon_slot = upgrades::UpgradeSlot::Equipment("MelvorBase:Weapon".into());
        let ammo_slot = upgrades::UpgradeSlot::Equipment("MelvorBase:Ammo".into());
        let mut types = BTreeSet::new();
        for item in catalog.items.values() {
            let Some(w) = &item.capabilities.weapon else {
                continue;
            };
            if !upgrades::gear_owned(profile, item, &weapon_slot)
                || !upgrades::gear_requirements_met(
                    catalog,
                    profile,
                    "MelvorBase:Combat",
                    item,
                    &weapon_slot,
                )
                || !catalog.weapon_types.get(&w.weapon_type).is_some_and(|ty| {
                    ty.stances.iter().any(|id| {
                        guide::matrix::training_stance(
                            catalog,
                            &self.req.excluded_skills,
                            id,
                            skill,
                        )
                    })
                })
            {
                continue;
            }
            let Some(required) = &w.required_ammo_type else {
                return Ok(prefix.clone());
            };
            if item
                .capabilities
                .equipment
                .as_ref()
                .and_then(|e| e.ammo_type.as_ref())
                == Some(required)
            {
                return Ok(prefix.clone());
            }
            types.insert(required);
        }
        let mut options = Vec::new();
        for item in catalog.items.values() {
            let Some(e) = item.capabilities.equipment.as_ref() else {
                continue;
            };
            if !e.ammo_type.as_ref().is_some_and(|id| types.contains(id))
                || !upgrades::gear_requirements_met(
                    catalog,
                    profile,
                    "MelvorBase:Combat",
                    item,
                    &ammo_slot,
                )
            {
                continue;
            }
            if upgrades::gear_owned(profile, item, &ammo_slot) {
                return Ok(prefix.clone());
            }
            let ready = crate::optimizer::ammo::refill(
                catalog,
                profile,
                &item.id,
                &self.plans.probes.excluded_skills,
            )
            .is_some_and(|s| s.ready);
            options.push(((!ready, crate::optimizer::ammo::tier(e)), &item.id));
        }
        options.sort();
        // A single random arrow can hide the Fletching gate and force
        // thousands of later kills for ammunition. Price the actual recipe
        // with its ingredients before falling back to a one-off drop.
        for &(_, id) in &options {
            if let Some(direct) = self.direct_starter(prefix, id, &ammo_slot)? {
                return Ok(direct);
            }
        }
        for (_, id) in options {
            self.check()?;
            let op = Op::BulkRaw {
                items: vec![id.clone()],
                target: BTreeMap::from([(id.clone(), 1)]),
            };
            match run_ops(self, prefix, &[op], SEED) {
                Ok(p) if self.starter_owned(&p.ledger.profile, id, Some(&ammo_slot)) => {
                    return Ok(p);
                }
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                _ => {}
            }
        }
        Err(invalid(
            "No compatible ammunition could be supplied for Ranged training",
        ))
    }

    pub(in crate::planner) fn buy_plot(&self, path: &mut Path, id: &str, seed: u64) -> Result<()> {
        let catalog = self.catalog();
        if path.ledger.profile.is_farming_plot_unlocked(id) {
            return Ok(());
        }
        let plot = catalog
            .farming_plots
            .get(id)
            .ok_or_else(|| invalid("Missing farming plot"))?;
        let status = evaluate_requirements(
            &catalog.effective_farming_plot_requirements(plot),
            &path.ledger.profile,
            catalog,
        );
        if !status.is_unlocked() || plot.category == "MelvorBase:Distillery" {
            return Err(invalid("Farming plot unavailable"));
        }
        let (inputs, currencies_spent) =
            purchases::quantities(&plot.costs.items, &plot.costs.currencies)?;
        let mut needs = inputs.clone();
        needs.extend(currencies_spent.clone());
        let key = format!("farming_plot:{id}");
        if !path.acquiring.insert(key.clone()) {
            return Err(invalid("Circular plot costs"));
        }
        self.procure(path, &needs, seed)?;
        path.acquiring.remove(&key);
        let start = path.ledger.steps.len();
        let label = format!("Unlock Farming Plot · {}", plot.display_name);
        if !path.ledger.apply_timed(
            catalog,
            TimedStep {
                activity_id: key.clone(),
                skill_id: "MelvorBase:Farming".into(),
                label: label.clone(),
                setup_key: key,
                actions: 1,
                inputs,
                currencies_spent,
                complete: true,
                ..Default::default()
            },
        )? {
            return Err(invalid("Cannot pay farming plot costs"));
        }
        if path.ledger.profile.farming.unlocked_plots.is_empty()
            && !path.ledger.profile.unlocked_farming_plots.is_empty()
        {
            path.ledger.profile.farming.unlocked_plots =
                path.ledger.profile.unlocked_farming_plots.clone();
        }
        path.ledger.profile.farming.unlocked_plots.insert(id.into());
        path.ledger.profile.unlocked_farming_plots =
            path.ledger.profile.farming.unlocked_plots.clone();
        path.phase(start, "Prepare", label);
        Ok(())
    }

    pub(in crate::planner) fn farming_plot(
        &self,
        path: &Path,
        category: Option<&str>,
    ) -> Result<Path> {
        let catalog = self.catalog();
        let profile = &path.ledger.profile;
        let usable: BTreeSet<_> = catalog
            .farming_recipes
            .values()
            .filter(|r| {
                category.is_none_or(|c| c == r.category)
                    && evaluate_requirements(
                        &catalog.effective_farming_recipe_requirements(r),
                        profile,
                        catalog,
                    )
                    .is_unlocked()
            })
            .map(|r| r.category.as_str())
            .collect();
        let mut plots = vec![];
        for plot in catalog.farming_plots.values() {
            if !usable.contains(plot.category.as_str()) || plot.category == "MelvorBase:Distillery"
            {
                continue;
            }
            if profile.is_farming_plot_unlocked(&plot.id) {
                if profile.farming.displace_global_buffs
                    || crate::passive::detect_farming_plot_global_buff(catalog, profile, &plot.id)
                        .is_none()
                {
                    return Ok(path.clone());
                }
            } else if evaluate_requirements(
                &catalog.effective_farming_plot_requirements(plot),
                profile,
                catalog,
            )
            .is_unlocked()
            {
                plots.push(plot);
            }
        }
        plots.sort_by_key(|plot| guide::access::plot_cost(plot));
        let mut best = None;
        for plot in plots.into_iter().take(4) {
            self.keep_access(
                &mut best,
                run_ops(self, path, &[Op::Plot(plot.id.clone())], SEED)
                    .and_then(Path::checked_rank_setup),
            )?;
        }
        best.ok_or_else(|| invalid("No usable or affordable farming plot"))
    }

    pub(in crate::planner) fn open_skill(&self, prefix: &Path, skill: &str) -> Result<Path> {
        self.check()?;
        let catalog = self.catalog();
        let Some(status) = crate::mastery::locked_skill(catalog, &prefix.ledger.profile, skill)
        else {
            return Ok(prefix.clone());
        };
        let mut path = prefix.clone();
        let key = format!("nav:{skill}");
        if !path.acquiring.insert(key.clone()) {
            return Err(invalid(format!(
                "Circular skill prerequisite for {}",
                short(skill)
            )));
        }
        let (all, any) = partition_condition_group(&catalog.skills[skill].requirements);
        for req in all {
            path = self.open_requirement(&path, req)?;
        }
        for group in any {
            if group.iter().any(|r| {
                evaluate_requirements(std::slice::from_ref(r), &path.ledger.profile, catalog)
                    .is_unlocked()
            }) {
                continue;
            }
            let mut best = None;
            for req in group {
                self.keep_access(&mut best, self.open_requirement(&path, req))?;
            }
            path = best.ok_or_else(|| invalid(reason(&status)))?;
        }
        path.acquiring.remove(&key);
        if let Some(locked) = crate::mastery::locked_skill(catalog, &path.ledger.profile, skill) {
            return Err(invalid(reason(&locked)));
        }
        path.checked_rank_setup()
    }

    fn keep_access(&self, best: &mut Option<Path>, trial: Result<Path>) -> Result<()> {
        match trial {
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            Ok(p)
                if best
                    .as_ref()
                    .is_none_or(|prior| path_order(&p, prior).is_lt()) =>
            {
                *best = Some(p)
            }
            _ => {}
        }
        Ok(())
    }

    pub(in crate::planner) fn locked_producer<'a>(
        &self,
        path: &Path,
        source: &'a CandidateSource,
    ) -> Option<&'a str> {
        let skill = match &source.kind {
            SourceKind::CombatDrop { .. }
            | SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. } => "MelvorBase:Attack",
            _ => source.skill_id.as_deref()?,
        };
        crate::mastery::locked_skill(self.catalog(), &path.ledger.profile, skill).map(|_| skill)
    }

    pub(in crate::planner) fn open_source(
        &self,
        prefix: &Path,
        item: &str,
        source: &CandidateSource,
        required: bool,
    ) -> Result<Path> {
        let mut search = Search::default();
        let Some(skill) = self.locked_producer(prefix, source) else {
            // An open recipe still has a bill. There is no lock to train
            // through, so leave the caller to pay just that bill.
            if source.status.is_unlocked() {
                return Ok(prefix.clone());
            }
            return search.train_gates(self, prefix, &source.status, required, None);
        };
        let opened = self.open_skill(prefix, skill)?;
        let profile = &opened.ledger.profile;
        let choices = self
            .catalog()
            .acquisition_index
            .planning_sources_for_item(item, profile);
        let mut best = None;
        let mut limited = false;
        for candidate in choices.iter().filter(|c| c.source_id == source.source_id) {
            if candidate.status.is_unlocked() {
                return Ok(opened);
            }
            if plannable_gates(&candidate.status, profile) {
                let trial = search.train_gates(self, &opened, &candidate.status, required, None);
                limited |= trial.as_ref().is_err_and(|e| *e == rank_setup_limit());
                self.keep_access(&mut best, trial)?;
            }
        }
        best.ok_or_else(|| {
            if limited {
                rank_setup_limit()
            } else {
                invalid(reason(&source.status))
            }
        })
    }

    /// Use the same trap and bait access order for ordinary leveling and
    /// a history prerequisite. Never train Crafting 92 for a single rabbit
    /// when the player already has a usable basic snare.
    pub(super) fn hunting_setup_gap(
        &self,
        path: &Path,
        lo: &SkillLoadout,
        access: &mut BTreeMap<String, u64>,
    ) -> u64 {
        let profile = &path.ledger.profile;
        [lo.trap.as_ref(), lo.bait.as_ref()]
            .into_iter()
            .flatten()
            .filter(|slot| slot.enabled)
            .map(|slot| {
                *access.entry(slot.item_id.clone()).or_insert_with(|| {
                    if profile.owned_pool.consumable_quantity(&slot.item_id) > 0 {
                        return 0;
                    }
                    self.catalog()
                        .acquisition_index
                        .sources_for_item(&slot.item_id, profile, true)
                        .into_iter()
                        .filter(|s| {
                            !matches!(
                                s.kind,
                                SourceKind::UseBankStock
                                    | SourceKind::QuestReward { .. }
                                    | SourceKind::MasteryGuildReward { .. }
                            ) && self.source_permitted(path, &s.source_id)
                                && profile
                                    .preferred_sources
                                    .get(&slot.item_id)
                                    .is_none_or(|id| id == &s.source_id)
                        })
                        .map(|s| {
                            if s.status.is_unlocked() {
                                0
                            } else {
                                s.status
                                    .unmet()
                                    .iter()
                                    .map(|r| {
                                        r.required
                                            .zip(r.current)
                                            .filter(|_| r.kind == "Level")
                                            .map_or(1_000_000, |(n, v)| (n - v).max(1.) as u64)
                                    })
                                    .sum::<u64>()
                                    .max(1)
                            }
                        })
                        .min()
                        .unwrap_or(1_000_000)
                })
            })
            .sum()
    }

    fn activity_gates(&self, prefix: &Path, requirements: &[Requirement]) -> Result<Path> {
        let status = evaluate_requirements(requirements, &prefix.ledger.profile, self.catalog());
        if status.is_unlocked() {
            return Ok(prefix.clone());
        }
        if !plannable_gates(&status, &prefix.ledger.profile) {
            return Err(invalid(reason(&status)));
        }
        let opened = Search::default().train_gates(self, prefix, &status, true, None)?;
        if !evaluate_requirements(requirements, &opened.ledger.profile, self.catalog())
            .is_unlocked()
        {
            return Err(invalid(reason(&status)));
        }
        Ok(opened)
    }

    fn open_requirement(&self, prefix: &Path, req: &Requirement) -> Result<Path> {
        let catalog = self.catalog();
        let status =
            evaluate_requirements(std::slice::from_ref(req), &prefix.ledger.profile, catalog);
        if status.is_unlocked() {
            return Ok(prefix.clone());
        }
        let earn = |mut path: Path, target: ChainTarget, source: Option<String>| {
            let op = Op::Earn(Box::new(Earn {
                requirement: req.clone(),
                target,
                source,
                prepare_inputs: None,
            }));
            let seed = SEED.wrapping_add(path.ops.len() as u64);
            self.advance(&mut path, &op, seed)?;
            Ok(path)
        };
        match &req.kind {
            RequirementKind::Level { .. }
            | RequirementKind::ShopPurchase { .. }
            | RequirementKind::QuestComplete { .. }
                if plannable_gates(&status, &prefix.ledger.profile) =>
            {
                Search::default().train_gates(self, prefix, &status, true, None)
            }
            RequirementKind::ItemStatistic {
                statistic_id,
                item_id,
                value,
            } => {
                let producer = statistic_id
                    .strip_suffix("ItemGained")
                    .filter(|id| catalog.skills.contains_key(*id));
                if producer.is_none() && statistic_id != "MelvorBase:BankItemFound" {
                    return Err(invalid(reason(&status)));
                }
                let start = if let Some(id) = producer {
                    // An ItemGained prerequisite counts products earned with
                    // the specified skill. Bank stock cannot substitute.
                    let excluded = if prefix.optional_depth > 0 {
                        &self.req.excluded_skills
                    } else {
                        &self.plans.probes.excluded_skills
                    };
                    if upgrades::excludes_training(catalog, excluded, id) {
                        let skill = &catalog.skills[id].display_name;
                        let item = catalog.items.get(item_id).map_or(item_id.as_str(), |i| i.display_name.as_str());
                        let current = prefix.ledger.profile.item_statistic(statistic_id, item_id);
                        return Err(invalid(format!(
                            "{skill} is excluded. This unlock requires earning {item} through {skill} ({current}/{value}). Bank stock does not count."
                        )));
                    }
                    self.open_skill(prefix, id)?
                } else {
                    prefix.clone()
                };
                let mut best = None;
                let index = &catalog.acquisition_index;
                let profile = &start.ledger.profile;
                for source in index.planning_sources_for_item(item_id, profile) {
                    self.check()?;
                    if matches!(source.kind, SourceKind::UseBankStock)
                        || producer.is_some_and(|id| source.skill_id.as_deref() != Some(id))
                        || profile
                            .preferred_sources
                            .get(item_id)
                            .is_some_and(|pin| pin != &source.source_id)
                        || !self.source_permitted(&start, &source.source_id)
                    {
                        continue;
                    }
                    let mut path = start.clone();
                    if !source.status.is_unlocked() {
                        if !plannable_gates(&source.status, profile)
                            && self.locked_producer(&path, &source).is_none()
                        {
                            continue;
                        }
                        match self.open_source(&path, item_id, &source, true) {
                            Ok(prepared) => path = prepared,
                            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                            Err(_) => continue,
                        }
                    }
                    let target = ChainTarget::Item { item_id: item_id.clone() };
                    let alternative = (producer.is_some() && matches!(source.kind, SourceKind::Recipe { .. }))
                        .then(|| path.clone());
                    let direct = earn(path, target.clone(), Some(source.source_id.clone()));
                    if matches!(direct, Err(SimError::InvalidTarget(_)))
                        && let Some(mut path) = alternative
                    {
                        let op = Op::Earn(Box::new(Earn {
                            requirement: req.clone(),
                            target,
                            source: Some(source.source_id.clone()),
                            prepare_inputs: Some(Box::new(source)),
                        }));
                        let seed = SEED.wrapping_add(path.ops.len() as u64);
                        let trial = self.advance(&mut path, &op, seed).map(|()| path);
                        self.keep_access(&mut best, trial)?;
                    } else {
                        self.keep_access(&mut best, direct)?;
                    }
                }
                best.ok_or_else(|| invalid(reason(&status)))
            }
            RequirementKind::HuntingAnimalStatistic {
                statistic_id,
                animal_id,
                ..
            } if statistic_id == "MelvorBase:HuntingAnimalTrapped" => {
                let start = self.open_skill(prefix, "MelvorBase:Hunting")?;
                let animal = catalog
                    .hunting_animals
                    .get(animal_id)
                    .ok_or_else(|| invalid(reason(&status)))?;
                let start = self.activity_gates(
                    &start,
                    &catalog.effective_hunting_animal_requirements(animal),
                )?;
                let current = evaluate_requirements(
                    std::slice::from_ref(req),
                    &start.ledger.profile,
                    catalog,
                );
                let Some(missing) = current.unmet().first() else {
                    return Ok(start);
                };
                let qty = (missing.required.unwrap_or(1.) - missing.current.unwrap_or_default())
                    .ceil() as u64;
                let mut best = None;
                let mut access = BTreeMap::new();
                let mut choices = hunting_setups(catalog, &start.ledger.profile, animal)
                    .into_iter()
                    .map(|(label, setup)| {
                        (
                            self.hunting_setup_gap(&start, &setup, &mut access),
                            label,
                            setup,
                        )
                    })
                    .collect::<Vec<_>>();
                choices.sort_by_key(|(gap, _, _)| *gap);
                for (gap, label, setup) in choices {
                    if gap > 0 && best.is_some() {
                        break;
                    }
                    self.check()?;
                    let mut batch = supplies::Batch {
                        target: SkillActionTarget::Hunting {
                            animal_id: animal_id.clone(),
                        },
                        setup,
                        label: format!("{} · {label}", animal.display_name),
                        stop: StopCondition::Actions(qty.max(1)),
                        buffer: None,
                        item_statistic: None,
                        mastery: None,
                        guard_hours: None,
                    };
                    let trial = batch
                        .calibrate(self, &start.ledger.profile)
                        .and_then(|_| run_ops(self, &start, &[Op::Skill(Box::new(batch))], SEED));
                    self.keep_access(&mut best, trial)?;
                }
                best.ok_or_else(|| invalid(reason(&status)))
            }
            RequirementKind::EnemyStatistic {
                statistic_id,
                enemy_id,
                ..
            } if statistic_id == "MelvorBase:CombatEnemyKilled" => {
                let start = self.open_skill(prefix, "MelvorBase:Attack")?;
                let enemy = catalog
                    .enemies
                    .get(enemy_id)
                    .ok_or_else(|| invalid(reason(&status)))?;
                let start =
                    self.activity_gates(&start, &catalog.effective_enemy_requirements(enemy))?;
                let mut best = None;
                for area in catalog
                    .combat_areas
                    .values()
                    .filter(|a| a.enemies.contains(enemy_id))
                {
                    let trial = self
                        .activity_gates(&start, &catalog.effective_combat_area_requirements(area))
                        .and_then(|opened| {
                            earn(
                                opened,
                                ChainTarget::Combat(CombatTarget::EnemyInArea {
                                    enemy_id: enemy_id.clone(),
                                    area_id: area.id.clone(),
                                }),
                                None,
                            )
                        });
                    self.keep_access(&mut best, trial)?;
                }
                best.ok_or_else(|| invalid(reason(&status)))
            }
            RequirementKind::FarmingRecipeStatistic {
                statistic_id,
                recipe_id,
                ..
            } if statistic_id == "MelvorBase:FarmingRecipeHarvested" => {
                let start = self.open_skill(prefix, "MelvorBase:Farming")?;
                let recipe = catalog
                    .farming_recipes
                    .get(recipe_id)
                    .ok_or_else(|| invalid(reason(&status)))?;
                let start = self.activity_gates(
                    &start,
                    &catalog.effective_farming_recipe_requirements(recipe),
                )?;
                let start = self.farming_plot(&start, Some(&recipe.category))?;
                earn(
                    start,
                    ChainTarget::Passive(crate::passive::PassiveTarget::Farming {
                        recipe_id: recipe_id.clone(),
                    }),
                    None,
                )
            }
            RequirementKind::CurrencyStatistic {
                statistic_id,
                currency_id,
                ..
            // A purpose-grown sale is a prerequisite, independent of the
            // optional liquidation of leftover stock.
            } if statistic_id == "MelvorBase:BankCurrencyFromSale" =>
            {
                let target = ChainTarget::Currency {
                    currency_id: currency_id.clone(),
                };
                let mut order = ChainRequest::new(prefix.ledger.profile.clone(), target.clone());
                order.fund_gp = true;
                order.mode = CalcMode::TargetQuantity(1);
                let mut best = None;
                for source in crate::chain::sales::sale_sources(catalog, &order, currency_id) {
                    if self.source_permitted(prefix, &source.source_id) {
                        self.keep_access(
                            &mut best,
                            earn(prefix.clone(), target.clone(), Some(source.source_id)),
                        )?;
                    }
                }
                self.keep_access(&mut best, earn(prefix.clone(), target, None))?;
                best.ok_or_else(|| invalid(reason(&status)))
            }
            _ => Err(invalid(reason(&status))),
        }
    }

    pub(in crate::planner) fn source_permitted(&self, path: &Path, id: &str) -> bool {
        let excluded = if path.optional_depth > 0 {
            &self.req.excluded_skills
        } else {
            &self.plans.probes.excluded_skills
        };
        excluded.is_empty()
            || !crate::chain::probes::source_uses_excluded_skill(
                self.catalog(),
                &path.ledger.profile,
                excluded,
                id,
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{
        CostBundle, Currency, CurrencyQty, FarmingCategory, FarmingPlot, GameCatalog, Skill,
    };
    use std::sync::Arc;

    #[test]
    fn w6_01_buy_plot_syncs_legacy_farming_plots_before_insert() {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Farming".into(),
            Skill {
                id: "MelvorBase:Farming".into(),
                display_name: "Farming".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        catalog.currencies.insert(
            "MelvorBase:GoldPieces".into(),
            Currency {
                id: "MelvorBase:GoldPieces".into(),
                display_name: "GP".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        catalog.farming_categories.insert(
            "test:Cat".into(),
            FarmingCategory {
                id: "test:Cat".into(),
                display_name: "Cat".into(),
                icon: String::new(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                can_water: false,
                can_compost: false,
                attracts_disease: false,
                attracts_pests: false,
                watering_modifier_template: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        for id in ["plot:Legacy", "plot:New"] {
            catalog.farming_plots.insert(
                id.into(),
                FarmingPlot {
                    id: id.into(),
                    display_name: id.into(),
                    category: "test:Cat".into(),
                    costs: CostBundle {
                        items: vec![],
                        currencies: vec![CurrencyQty {
                            currency_id: "MelvorBase:GoldPieces".into(),
                            quantity: 10,
                        }],
                    },
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Farming", 1);
        profile
            .owned_pool
            .set_currency("MelvorBase:GoldPieces", 100);
        // Legacy-only plot unlock: canonical `farming.unlocked_plots` starts empty!
        profile.unlocked_farming_plots.insert("plot:Legacy".into());
        assert!(profile.farming.unlocked_plots.is_empty());

        let runner = crate::runner::SimRunner::new(Arc::new(catalog), profile.clone());
        let req = crate::planner::PlannerRequest {
            profile: profile.clone(),
            goal: crate::planner::Goal::Level {
                skill_id: "MelvorBase:Farming".into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let token = crate::runner::SimJobToken::new();
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: Default::default(),
        };
        let mut path = Path::new(&req);
        ctx.buy_plot(&mut path, "plot:New", 1)
            .expect("buy_plot succeeds");
        path.ledger.profile.sync_unlock_mirrors();

        assert!(
            path.ledger
                .profile
                .farming
                .unlocked_plots
                .contains("plot:Legacy"),
            "legacy plot must survive sync_unlock_mirrors in canonical farming.unlocked_plots"
        );
        assert!(
            path.ledger
                .profile
                .farming
                .unlocked_plots
                .contains("plot:New"),
            "newly bought plot must be in canonical farming.unlocked_plots"
        );
        assert!(
            path.ledger
                .profile
                .unlocked_farming_plots
                .contains("plot:Legacy")
                && path
                    .ledger
                    .profile
                    .unlocked_farming_plots
                    .contains("plot:New"),
            "both plots must remain in legacy mirror unlocked_farming_plots"
        );
    }
}
