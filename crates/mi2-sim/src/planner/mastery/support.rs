//! Optional setup for a rank that already has a route. Use the existing
//! access and purchase operations, then reprice the remaining guild tasks.
use super::*;
use crate::mastery::MasteryRushReport;
use mi2_data::acquisition::{CandidateSource, SourceKind};

#[derive(Clone)]
pub(in crate::planner) struct Detour {
    pub(in crate::planner) summary: guide::UnlockMilestone,
    actions: Vec<Op>,
}

impl Detour {
    pub(in crate::planner) fn apply(
        &self,
        ctx: &Context<'_>,
        path: &mut Path,
        seed: u64,
    ) -> Result<()> {
        let paid = path.setup_hours;
        let start = path.ledger.steps.len();
        let len = path.ops.len();
        let phase = path.phases.len();
        let offset = path.bulk_offset;
        for (i, op) in self.actions.iter().enumerate() {
            ctx.advance(path, op, seed.wrapping_add(i as u64))?;
        }
        path.ops.truncate(len);
        path.op_step_starts.truncate(len);
        path.phases.truncate(phase);
        path.bulk_offset = offset;
        path.phase(start, "Upgrade", self.summary.label.clone());
        path.setup_hours = paid + setup_span(&path.ledger.steps[start..]);
        if start == path.ledger.steps.len()
            || !path.upgrades.insert(self.summary.id.clone())
            || path.upgrade_count() > path.rank_budget.count
            || path.current_setup_hours() > path.rank_budget.hours + 1e-9
        {
            return Err(invalid(
                "Rank preparation exceeded setup limits or was already paid",
            ));
        }
        Ok(())
    }
}

struct OptionPlan {
    kind: &'static str,
    id: String,
    label: String,
    actions: Vec<Op>,
}

// Production tasks can depend on another skill even when the current
// bank and starter recipe are enough for a much slower route.
pub(in crate::planner) fn uses_suppliers(c: &GameCatalog, skill: &str) -> bool {
    matches!(
        skill,
        "MelvorBase:Cooking" | "MelvorBase:Herblore" | "MelvorBase:Firemaking"
    ) || c.artisan_recipes.values().any(|r| r.skill_id == skill)
}

fn producer_hours_left(path: &Path) -> f64 {
    (path.rank_budget.hours - path.current_setup_hours()).max(0.)
}

fn prepare_producer(
    ctx: &Context<'_>,
    path: &Path,
    id: &str,
    source: &CandidateSource,
) -> Result<Path> {
    let c = ctx.catalog();
    let opened = ctx.open_source(&path.rank_preview(), id, source, true)?;
    match &source.kind {
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Farming" => {
            let recipe = c
                .farming_recipes
                .get(recipe_id)
                .ok_or_else(|| invalid("Unknown Farming producer"))?;
            ctx.farming_plot(&opened, Some(&recipe.category))
        }
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Ranching" => ctx.producer_pen(&opened, recipe_id),
        SourceKind::CombatDrop { enemy_id, area_ids } => {
            let profile = &opened.ledger.profile;
            let kit = profile.loadout_for_enemy(enemy_id);
            // Only propose a safe, unlocked area. Procurement subsequently
            // prices the actual finite food, ammunition and kill orders.
            let safe = area_ids.iter().any(|area_id| {
                c.combat_areas.get(area_id).is_some_and(|area| {
                    evaluate_requirements(&c.effective_combat_area_requirements(area), profile, c)
                        .is_unlocked()
                }) && crate::combat::build_encounter_summary(
                    c,
                    profile,
                    &kit,
                    enemy_id,
                    Some(area_id),
                    false,
                )
                .is_some_and(|summary| !summary.lethal_oneshot_warning)
            });
            if !safe {
                return Err(invalid("No safe area for the proposed supplier"));
            }
            Ok(opened)
        }
        _ => Ok(opened),
    }
}

fn producer_choices(
    ctx: &Context<'_>,
    path: &Path,
    skill: &str,
    blocked_inputs: &BTreeSet<Vec<String>>,
) -> Result<Vec<OptionPlan>> {
    producer_trials(ctx, path, skill, blocked_inputs, |id, src| {
        prepare_producer(ctx, path, id, src)
    })
}

fn producer_trials(
    ctx: &Context<'_>,
    path: &Path,
    skill: &str,
    blocked_inputs: &BTreeSet<Vec<String>>,
    mut prepare: impl FnMut(&str, &CandidateSource) -> Result<Path>,
) -> Result<Vec<OptionPlan>> {
    let c = ctx.catalog();
    let p = &path.ledger.profile;
    let mut blocked = BTreeMap::new();
    for item in blocked_inputs.iter().flatten() {
        *blocked.entry(item).or_insert(0usize) += 1;
    }
    let mut choices = Vec::new();
    for (id, count) in blocked {
        if !c.items.contains_key(id) {
            continue;
        }
        for source in c.acquisition_index.planning_sources_for_item(id, p) {
            let eligible = match &source.kind {
                SourceKind::Gathering { .. } | SourceKind::Recipe { .. } => {
                    !crate::chain::can_take_damage(&source.kind)
                }
                SourceKind::Passive { .. } | SourceKind::CombatDrop { .. } => true,
                _ => false,
            };
            if !eligible
                || !source.skill_id.as_deref().is_some_and(|s| {
                    s != skill && !upgrades::excludes_training(c, &ctx.req.excluded_skills, s)
                })
                || !ctx.source_permitted(path, &source.source_id)
                || p.preferred_sources
                    .get(id)
                    .is_some_and(|pin| pin != &source.source_id)
                || path
                    .upgrades
                    .contains(&format!("source:{}", source.source_id))
                || source.status.is_unlocked()
                    && ctx.locked_producer(path, &source).is_none()
                    && !matches!(source.kind, SourceKind::Passive { .. })
            {
                continue;
            }
            let mut gap = 0_u32;
            let mut exposed = true;
            for gate in source.status.unmet().iter().filter(|g| g.kind == "Level") {
                let level = gate.required.unwrap_or_default().ceil() as u32;
                let current = gate.target_id.as_deref().map_or(1, |s| p.skill_level(s));
                exposed &= level <= mi2_data::requirements::MAX_LIVE_SKILL_LEVEL;
                gap = gap.saturating_add(level.saturating_sub(current));
            }
            if exposed {
                choices.push((gap, std::cmp::Reverse(count), id, source));
            }
        }
    }
    // A common endgame ingredient should not hide an inexpensive supplier.
    // Rank remaining levels from the live state, then how many goals benefit.
    choices.sort_by(|a, b| (a.0, a.1, a.2, &a.3.source_id).cmp(&(b.0, b.1, b.2, &b.3.source_id)));
    let mut gates = BTreeSet::new();
    let mut over_budget: Vec<(&str, BTreeMap<&str, u32>)> = Vec::new();
    let mut selected = BTreeSet::new();
    let mut out = Vec::new();
    // Consider independent suppliers before a second tier of a single skill.
    // Keep a fallback tier when only one producer can help this order.
    for fallback in [false, true] {
        for (_, _, id, source) in &choices {
            ctx.check()?;
            let Some(producer) = source.skill_id.as_deref() else {
                continue;
            };
            if !fallback && selected.contains(producer) {
                continue;
            }

            let unmet = source.status.unmet();
            // A fresh miner must also unlock Mining with Woodcutting.
            // Skip a harder source only if it needs every level that already
            // broke this producer's budget. Never infer a limit from a failed
            // shop, area safety check, plot or enclosure.
            let mut levels = BTreeMap::<&str, u32>::new();
            for r in unmet {
                if r.kind == "Level"
                    && let (Some(id), Some(n)) = (r.target_id.as_deref(), r.required)
                {
                    let entry = levels.entry(id).or_default();
                    *entry = (*entry).max(n.ceil() as u32);
                }
            }
            if over_budget.iter().any(|(skill, failed)| {
                *skill == producer
                    && failed
                        .iter()
                        .all(|(id, n)| levels.get(id).is_some_and(|m| m >= n))
            }) {
                continue;
            }
            let access = match &source.kind {
                SourceKind::Passive {
                    skill_id,
                    recipe_id,
                } if skill_id == "MelvorBase:Farming" => Some(
                    c.farming_recipes
                        .get(recipe_id)
                        .map_or(recipe_id.as_str(), |r| r.category.as_str()),
                ),
                SourceKind::Passive { recipe_id, .. } => Some(recipe_id.as_str()),
                SourceKind::CombatDrop { .. } => Some(source.source_id.as_str()),
                _ => None,
            };
            let gate = (
                producer,
                access,
                unmet
                    .iter()
                    .map(|r| {
                        (
                            r.kind.as_str(),
                            r.target_id.as_deref(),
                            r.required.map(f64::to_bits),
                        )
                    })
                    .collect::<BTreeSet<_>>(),
            );
            if !gates.insert(gate) {
                continue;
            }

            let mut trained = match prepare(id, source) {
                Ok(t) => t,
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(err) => {
                    if err == rank_setup_limit()
                        && !levels.is_empty()
                        && levels.len() == unmet.len()
                    {
                        over_budget.push((producer, levels));
                    }
                    continue;
                }
            };
            if trained.ops.len() == path.ops.len()
                || setup_span(&trained.ledger.steps[path.ledger.steps.len()..])
                    > producer_hours_left(path) + 1e-9
            {
                continue;
            }
            selected.insert(producer);
            out.push(OptionPlan {
                kind: "Training",
                id: format!("source:{}", source.source_id),
                label: format!("Unlock {} for {}", c.items[*id].display_name, short(skill)),
                actions: trained.ops.split_off(path.ops.len()),
            });
            if out.len() >= 2 {
                return Ok(out);
            }
        }
        if out.is_empty() {
            break;
        }
    }
    Ok(out)
}

fn projected_level(report: &MasteryRushReport) -> Option<u32> {
    report
        .recommended_steps
        .first()
        .filter(|r| r.incremental_hours >= 1.0)
        .and_then(|r| r.level_after_step)
}

/// A long bridge can hide the common supplier for multiple recipes.
/// Project only the consumer's level to discover those inputs. A real
/// access search must still pay for the supplier, stock and any gates.
fn future_producer(
    ctx: &Context<'_>,
    path: &Path,
    report: &MasteryRushReport,
) -> Result<Option<OptionPlan>> {
    let catalog = ctx.catalog();
    let profile = &path.ledger.profile;
    let skill = &report.skill_id;
    let current = profile.skill_level(skill);
    let Some(level) = projected_level(report).filter(|&level| level > current) else {
        return Ok(None);
    };
    let mut projected = profile.clone();
    projected.set_skill_progress(skill, level, crate::skills::standard_xp_for_level(level));
    let mut demand = BTreeMap::new();
    for r in catalog
        .artisan_recipes
        .values()
        .filter(|r| &r.skill_id == skill)
    {
        let reqs = catalog.effective_artisan_recipe_requirements(r);
        if !evaluate_requirements(&reqs, &projected, catalog).is_unlocked()
            || evaluate_requirements(&reqs, profile, catalog).is_unlocked()
        {
            continue;
        }
        for i in &r.ingredients.items {
            if i.quantity > 0
                && profile.owned_pool.consumable_quantity(&i.item_id) < i.quantity as u64
            {
                *demand.entry(&i.item_id).or_insert(0usize) += 1;
            }
        }
    }
    let mut common = demand
        .into_iter()
        .filter(|(id, n)| *n >= 2 && !report.blocked_inputs.iter().flatten().any(|k| k == *id))
        .collect::<Vec<_>>();
    common.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (id, _) in common {
        if !catalog
            .acquisition_index
            .planning_sources_for_item(id, profile)
            .iter()
            .any(|s| {
                matches!(&s.kind, SourceKind::Recipe {skill_id,..} if skill_id!=skill)
                    && !s.status.is_unlocked()
            })
        {
            continue;
        }
        let mut options = producer_trials(
            ctx,
            path,
            skill,
            &BTreeSet::from([vec![id.clone()]]),
            |id, src| {
                if !matches!(src.kind, SourceKind::Recipe { .. }) {
                    return Err(invalid("Expected a producer recipe"));
                }
                prepare_producer(ctx, path, id, src)
            },
        )?;
        if let Some(option) = options.pop() {
            return Ok(Some(option));
        }
    }
    Ok(None)
}

fn candidates(ctx: &Context<'_>, path: &Path, r: &MasteryRushReport) -> Result<Vec<OptionPlan>> {
    let c = ctx.catalog();
    let p = &path.ledger.profile;
    let skill = r.skill_id.as_str();
    let mut out = Vec::new();
    if uses_suppliers(c, skill) {
        out.extend(producer_choices(ctx, path, skill, &r.blocked_inputs)?);
        if let Some(option) = future_producer(ctx, path, r)? {
            out.push(option);
        }
    }
    // The shop has skill-specific stations, tools and similar permanent
    // action bonuses. Their real prices include materials and gate training.
    if !c.skills.get(skill).is_some_and(|s| s.is_combat) {
        for order in purchases::rank_bonuses(c, p, skill) {
            if path.upgrades.contains(&order.id) {
                continue;
            }
            let (id, label) = (order.id.clone(), order.label.clone());
            match ctx.rank_purchase(path, order) {
                Ok(mut bought) if bought.ops.len() > path.ops.len() => out.push(OptionPlan {
                    kind: "Shop",
                    id,
                    label,
                    actions: bought.ops.split_off(path.ops.len()),
                }),
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                _ => {}
            }
        }
    }
    if skill == "MelvorBase:Ranching" {
        let animals = r
            .recommended_steps
            .iter()
            .filter_map(|row| match &row.best_activity_target {
                Some(ChainTarget::Passive(crate::passive::PassiveTarget::Ranching {
                    animal_id,
                    ..
                })) => Some(animal_id.clone()),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        if !animals.is_empty() {
            for order in ranch::options(c, p, &animals)
                .into_iter()
                .filter(|o| o.count == 1 && o.keeps_animals())
                .take(2)
            {
                out.push(OptionPlan {
                    kind: "Ranching",
                    id: order.id.clone(),
                    label: order.label.clone(),
                    actions: vec![Op::Ranch {
                        order: Box::new(order),
                        required: true,
                    }],
                });
            }
        }
    } else if c.skills.get(skill).is_some_and(|s| s.is_combat) {
        // A different style can open entire families of damage, kill and
        // evasion tasks. Only consider a setup that needs an actual purchase.
        if matches!(
            skill,
            "MelvorBase:Defence" | "MelvorBase:Slayer" | "MelvorBase:Hitpoints"
        ) {
            for style in ["MelvorBase:Ranged", "MelvorBase:Magic"] {
                if upgrades::excludes_training(c, &ctx.req.excluded_skills, style)
                    || path.upgrades.contains(&format!("style:{style}"))
                {
                    continue;
                }
                match ctx.open_training(path, style) {
                    Ok(mut bought) if bought.ops.len() > path.ops.len() => out.push(OptionPlan {
                        kind: "Gear",
                        id: format!("style:{style}"),
                        label: format!(
                            "Prepare {} equipment for {} tasks",
                            short(style),
                            short(skill)
                        ),
                        actions: bought.ops.split_off(path.ops.len()),
                    }),
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    _ => {}
                }
            }
        }
        if skill == "MelvorBase:Slayer"
            && !upgrades::excludes_training(c, &ctx.req.excluded_skills, "MelvorBase:Hitpoints")
            && let Some(level) = guide::validate::combat_training::next_slayer_gate(c, p)
        {
            out.push(OptionPlan {
                kind: "Training",
                id: format!("slayer:hp:{level}"),
                label: format!("Train Hitpoints to {level} for another Slayer master"),
                actions: vec![Op::CombatLevel {
                    skill: "MelvorBase:Hitpoints",
                    level,
                }],
            });
        }
        if skill == "MelvorBase:Defence" {
            out.extend(defence_training(ctx, path));
        }
        out.extend(weapon_options(ctx, path, skill)?);
    }
    Ok(out)
}

// A defensive stance can earn Defence without ever raising melee damage
// or accuracy. Consider those levels on their own, even when no new weapon
// is available. Each option costs one upgrade and is paid by CombatLevel.
// The same rank replan as gear must recover the whole detour. A second
// skill can win on a later pass only if budget remains after the first.
fn defence_training(ctx: &Context<'_>, path: &Path) -> Vec<OptionPlan> {
    let mut out = Vec::new();
    if !path.can_expand_rank() {
        return out;
    }
    let excluded =
        |skill| upgrades::excludes_training(ctx.catalog(), &ctx.req.excluded_skills, skill);
    if excluded("MelvorBase:Defence") || excluded("MelvorBase:Hitpoints") {
        return out;
    }
    // Bound discovery to early tiers. Smaller gates remain available if
    // the player cannot afford the entire level or supply order.
    for (skill, cap) in [("MelvorBase:Strength", 30), ("MelvorBase:Attack", 20)] {
        if excluded(skill) {
            continue;
        }
        let current = path.ledger.profile.skill_level(skill);
        for level in [10, 20, 30] {
            if level <= current || level > cap {
                continue;
            }
            out.push(OptionPlan {
                kind: "Training",
                id: format!("defence:{skill}:{level}"),
                label: format!("Train {} to {level} for Defence tasks", short(skill)),
                actions: vec![Op::CombatLevel { skill, level }],
            });
        }
    }
    out
}

fn weapon_options(ctx: &Context<'_>, path: &Path, skill: &str) -> Result<Vec<OptionPlan>> {
    let c = ctx.catalog();
    let p = &path.ledger.profile;
    let mut out = Vec::new();
    let slot = upgrades::UpgradeSlot::Equipment("MelvorBase:Weapon".into());
    const ATTACK: &str = "MelvorBase:Attack";
    let attack = p.skill_level(ATTACK);
    let attack_limit = (attack + 20).min(mi2_data::requirements::MAX_LIVE_SKILL_LEVEL);
    let preview = (skill != ATTACK
        && attack < attack_limit
        && !upgrades::excludes_training(c, &ctx.req.excluded_skills, ATTACK))
    .then(|| {
        let mut future = p.clone();
        future.set_skill_level(ATTACK, attack_limit);
        future
    });
    struct Weapon<'a> {
        id: &'a String,
        family: (&'a String, &'a Vec<String>),
        source: Option<mi2_data::acquisition::CandidateSource>,
        train: Option<u32>,
        tier: u32,
        crafting_level: u32,
        offense: f64,
    }
    let mut owned = BTreeMap::new();
    let mut options = BTreeMap::<_, Vec<_>>::new();
    for item in c.items.values() {
        let Some(w) = &item.capabilities.weapon else {
            continue;
        };
        let can_equip =
            |profile| upgrades::gear_requirements_met(c, profile, "MelvorBase:Combat", item, &slot);
        // The preview admits only gear that becomes usable by raising
        // Attack alone. The paid path must train and meet the real gates.
        let train = if can_equip(p) {
            None
        } else {
            if !preview.as_ref().is_some_and(can_equip) {
                continue;
            }
            let Some(level) = item
                .capabilities
                .equipment
                .iter()
                .flat_map(|e| &e.requirements)
                .filter_map(|r| match &r.kind {
                    RequirementKind::Level { skill_id, level }
                        if skill_id == ATTACK && *level > attack && *level <= attack_limit =>
                    {
                        Some(*level)
                    }
                    _ => None,
                })
                .max()
            else {
                continue;
            };
            Some(level)
        };
        let Some(ty) = c.weapon_types.get(&w.weapon_type) else {
            continue;
        };
        let offense = |s: &mi2_data::AttackStance| {
            crate::optimizer::style_offense_score(item, short(&s.combat_style), Some(s))
        };
        let Some(stance) = ty
            .stances
            .iter()
            .filter_map(|id| c.attack_stances.get(id))
            .filter(|s| {
                !guide::matrix::stance_trains_excluded_skill(c, &ctx.req.excluded_skills, &s.id)
                    && (matches!(skill, "MelvorBase:Slayer" | "MelvorBase:Prayer")
                        || guide::matrix::training_stance(
                            c,
                            &ctx.req.excluded_skills,
                            &s.id,
                            skill,
                        ))
            })
            .max_by(|a, b| offense(a).total_cmp(&offense(b)))
        else {
            continue;
        };
        // A crossbow is not a bow upgrade. Staff and wand elements
        // also determine which spells can be cast with the weapon.
        let family = (&w.weapon_type, &w.elements);
        let tier = item
            .capabilities
            .equipment
            .iter()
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
        let in_bank = upgrades::profile_owns(p, &item.id);
        if in_bank && train.is_none() {
            let best = owned.entry(family).or_insert(0u32);
            *best = (*best).max(tier);
            continue;
        }
        let sources = c.acquisition_index.planning_sources_for_item(&item.id, p);
        let source = sources
            .into_iter()
            .filter(|s| {
                matches!(s.kind, SourceKind::Recipe { .. })
                    && (s.status.unmet().iter().all(|m| m.kind == "Level")
                        || ctx.locked_producer(path, s).is_some())
                    && ctx.source_permitted(path, &s.source_id)
                    && p.preferred_sources
                        .get(&item.id)
                        .is_none_or(|pin| pin == &s.source_id)
            })
            .min_by_key(|s| s.status.unmet().len());
        if !in_bank && source.is_none() {
            continue;
        }
        let source = source.filter(|_| !in_bank);
        let crafting_level = source
            .as_ref()
            .and_then(|s| {
                s.status
                    .unmet()
                    .iter()
                    .filter_map(|m| m.required.map(|v| v as u32))
                    .max()
            })
            .unwrap_or(0);
        // A self-consuming throwing weapon should not crowd every bow
        // out of the shortlist at the same Ranged tier.
        let ammo_family = w.required_ammo_type.as_deref().filter(|_| {
            !item
                .capabilities
                .equipment
                .as_ref()
                .is_some_and(|e| e.ammo_type.is_some())
        });
        options
            .entry((&stance.combat_style, ammo_family))
            .or_default()
            .push(Weapon {
                id: &item.id,
                family,
                source,
                train,
                tier,
                crafting_level,
                offense: offense(stance),
            });
    }
    for group in options.values_mut() {
        group.retain(|w| {
            w.tier > owned.get(&w.family).copied().unwrap_or(0)
                && !path.upgrades.contains(&format!("weapon:{}", w.id))
        });
        // Keep both the cheapest gate and the strongest legal option.
        // Equal equipment levels need not mean equal combat stats. The
        // paid fight simulation decides between them, including speed.
        let cost = |w: &Weapon<'_>| {
            (
                w.source.is_some(),
                w.crafting_level.max(w.train.unwrap_or(0)),
                w.crafting_level,
            )
        };
        let strength = |a: &Weapon<'_>, b: &Weapon<'_>| {
            a.tier
                .cmp(&b.tier)
                .then_with(|| a.offense.total_cmp(&b.offense))
        };
        let Some(cheap) = group.iter().min_by(|a, b| {
            cost(a)
                .cmp(&cost(b))
                .then_with(|| strength(b, a))
                .then_with(|| a.id.cmp(b.id))
        }) else {
            continue;
        };
        // Compare affordable tiers separately for weapons we can equip now
        // and weapons unlocked by Attack training. A failed Mithril gate is
        // no reason to jump straight to Copper.
        let preview = path.rank_preview();
        let prepare = |weapon: &Weapon<'_>| -> Result<OptionPlan> {
            let Weapon {
                id, source, train, ..
            } = weapon;
            let mut opened = if let Some(source) = source {
                ctx.open_source(&preview, id, source, true)?
            } else {
                preview.clone()
            };
            let mut actions = opened.ops[path.ops.len()..].to_vec();
            let mut tail = Vec::new();
            if let Some(source) = source {
                tail.push(Op::Starter {
                    item: (*id).clone(),
                    source: source.source_id.clone(),
                });
            }
            if let Some(level) = train {
                tail.push(Op::CombatLevel {
                    skill: ATTACK,
                    level: *level,
                });
            }
            // Crafting materials and the actual fights can also put a
            // weapon out of reach after its Smithing gate was affordable.
            if path.rank_budget.active() {
                for (i, op) in tail.iter().enumerate() {
                    ctx.advance(
                        &mut opened,
                        op,
                        SEED.wrapping_add((actions.len() + i) as u64),
                    )?;
                    opened = opened.checked_rank_setup()?;
                }
            }
            actions.extend(tail);
            Ok(OptionPlan {
                kind: "Gear",
                id: format!("weapon:{id}"),
                label: format!(
                    "Prepare {} for {} tasks",
                    c.items[*id].display_name,
                    short(skill)
                ),
                actions,
            })
        };
        let cheap_ready = match prepare(cheap) {
            Ok(plan) => {
                out.push(plan);
                true
            }
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            Err(_) => false,
        };
        let mut ranked: Vec<_> = group.iter().collect();
        ranked.sort_by(|a, b| {
            strength(b, a)
                .then_with(|| cost(a).cmp(&cost(b)))
                .then_with(|| a.id.cmp(b.id))
        });
        for needs_attack in [false, true] {
            // A weapon's equip level is not its crafting cost. A single
            // Attack tier can span seven Smithing levels and different
            // material bills. Stop only after a funded option succeeds.
            for weapon in ranked.iter().filter(|w| w.train.is_some() == needs_attack) {
                if weapon.id == cheap.id {
                    if cheap_ready {
                        break;
                    }
                    continue;
                }
                match prepare(weapon) {
                    Ok(plan) => {
                        out.push(plan);
                        break;
                    }
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(_) => continue,
                }
            }
        }
    }
    Ok(out)
}

pub(super) fn checkpoint(skill: &str, level: u32) -> u32 {
    crate::mastery::support_checkpoint(skill, level)
}

#[derive(Default)]
struct CheckedBand {
    blocked_inputs: BTreeSet<Vec<String>>,
    plots: BTreeSet<(String, bool)>,
}

#[derive(Default)]
pub(super) struct Checks {
    bands: BTreeMap<u32, CheckedBand>,
}

impl Checks {
    pub(super) fn has_unchecked_plot(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        skill: &str,
        plots: &[String],
    ) -> bool {
        if plots.is_empty() {
            return false;
        }
        let key = checkpoint(skill, profile.skill_level(skill));
        let Some(band) = self.bands.get(&key) else {
            return true;
        };
        plots.iter().any(|id| {
            let affordable = catalog
                .farming_plots
                .get(id)
                .is_some_and(|p| guide::access::plot_affordable_now(profile, p));
            !band.plots.contains(&(id.clone(), affordable))
        })
    }
}

pub(super) fn choose(
    ctx: &Context<'_>,
    path: &Path,
    r: &MasteryRushReport,
    checked: &mut Checks,
) -> Result<Option<Path>> {
    if !path.can_expand_rank()
        || !r.can_reach_target
        || r.total_rush_hours <= 0.
        || r.rush_points_gained == 0
    {
        return Ok(None);
    }
    let level = path.ledger.profile.skill_level(&r.skill_id);
    // A single partial task has no comparable finish time. Record a
    // completed search only when it found nothing worth purchasing.
    // Re-run inside the same band if a newly opened blocked supplier or
    // newly unlocked/affordable Farming plot appeared.
    let key = checkpoint(&r.skill_id, level);
    let plot_ids =
        guide::access::rank_plot_candidates(ctx, path, path.ops.len(), &r.recommended_steps);
    let plot_keys: Vec<(String, bool)> = plot_ids
        .iter()
        .map(|id| {
            let affordable = ctx
                .catalog()
                .farming_plots
                .get(id)
                .is_some_and(|p| guide::access::plot_affordable_now(&path.ledger.profile, p));
            (id.clone(), affordable)
        })
        .collect();
    if let Some(band) = checked.bands.get(&key)
        && r.blocked_inputs.is_subset(&band.blocked_inputs)
        && plot_keys.iter().all(|pk| band.plots.contains(pk))
    {
        return Ok(None);
    }

    let canon_bits = |v: f64| {
        if v == 0.0 {
            0.0f64.to_bits()
        } else {
            v.to_bits()
        }
    };
    let cache_key = if path.bulk_prep.is_none()
        && path.buffers.is_empty()
        && let Some(ledger_state) = path.ledger.support_cache_state()
    {
        let ranching_animals = if r.skill_id == "MelvorBase:Ranching" {
            r.recommended_steps
                .iter()
                .filter_map(|row| match &row.best_activity_target {
                    Some(ChainTarget::Passive(crate::passive::PassiveTarget::Ranching {
                        animal_id,
                        ..
                    })) => Some(animal_id.clone()),
                    _ => None,
                })
                .collect()
        } else {
            BTreeSet::new()
        };
        Some(ledger::SupportChoiceKey {
            ledger: ledger_state,
            ready_bits: canon_bits(path.ready()),
            rank_budget_count: path.rank_budget.count,
            rank_budget_hours_bits: canon_bits(path.rank_budget.hours),
            upgrade_count: path.upgrade_count(),
            current_setup_hours_bits: canon_bits(path.current_setup_hours()),
            upgrades: path.upgrades.clone(),
            reserved_upgrades: path.reserved_upgrades.clone(),
            acquiring: path.acquiring.clone(),
            optional_depth: path.optional_depth,
            optional_start_bits: path.optional_start.map(canon_bits),
            rank_setup_window: path.rank_setup_window.map(|(n, h)| (n, canon_bits(h))),
            plot_ids: plot_ids.clone(),
            skill_id: r.skill_id.clone(),
            target_rank_id: r.target_rank.as_ref().map(|x| x.id.clone()),
            total_rush_hours_bits: canon_bits(r.total_rush_hours),
            rush_points_gained: r.rush_points_gained,
            blocked_inputs: r.blocked_inputs.clone(),
            future_level: projected_level(r),
            ranching_animals,
            excluded_skills: ctx.req.excluded_skills.clone(),
            avoided_sources: ctx.plans.probes.avoided_sources.clone(),
            reserved_outputs: ctx.plans.probes.reserved_outputs.clone(),
            excluded_fights: ctx.plans.probes.guild.excluded.clone(),
            deep: ctx.req.deep,
            next_step: ctx.plans.next_step,
            screen_supplies: ctx.plans.screen_supplies,
            observe_mastery: ctx.plans.observe_mastery,
        })
    } else {
        None
    };

    let compute_best = || -> Result<Option<(Path, Op)>> {
        let mut best: Option<(Path, f64)> = None;
        let eval_trial = |pilot: &Path, best: &Option<(Path, f64)>| -> Result<Option<(f64, f64)>> {
            let cost = pilot.current_setup_hours() - path.current_setup_hours();
            // A candidate must beat the best net saving already seen.
            // Give the staged solver that full remaining time, including
            // any paid producer training, and stop when it cannot win.
            let limit = r.total_rush_hours - cost - best.as_ref().map_or(0.05, |(_, net)| *net);
            if limit <= 0. {
                return Ok(None);
            }
            let mastery_probes = super::mastery_probes_for_profile(
                ctx.catalog(),
                &pilot.ledger.profile,
                &r.skill_id,
                &ctx.plans.probes,
            );
            let next = crate::mastery::plan_mastery_with_handoff_cost_and_progress(
                ctx.catalog(),
                &MasteryRushRequest {
                    profile: pilot.ledger.profile.clone(),
                    skill_id: r.skill_id.clone(),
                    target_rank_id: r.target_rank.as_ref().map(|v| v.id.clone()),
                    use_bank_stock: true,
                    include_locked: true,
                    min_thieving_success_chance: None,
                },
                Some(ctx.runner.cache()),
                ctx.token,
                0.,
                mastery_probes.as_ref(),
                &pilot.ledger.ranching,
                pilot.ready(),
                Some(limit),
                &|_, _, _| {},
            )?;
            if !next.can_reach_target
                || next.target_rank.as_ref().map(|x| &x.id) != r.target_rank.as_ref().map(|x| &x.id)
            {
                return Ok(None);
            }
            let saved = r.total_rush_hours - next.total_rush_hours;
            let net = saved - cost;
            if net <= 0.05
                || !net.is_finite()
                || best.as_ref().is_some_and(|(_, n)| net <= *n)
                || !guide::access::budget_screen(ctx, path, pilot, path.rank_budget.hours)?
            {
                return Ok(None);
            }
            Ok(Some((saved, net)))
        };

        // An additional plot competes for the same budget as tools and
        // supplier training. Evaluate it with the same real mastery replan
        // so single-harvest crops and overlapped bundles never distort `best`.
        for plot_id in &plot_ids {
            ctx.check()?;
            let op = Op::ExtraPlot {
                id: plot_id.clone(),
                setup_limit: path.rank_budget.hours,
                saved_hours: 0.,
            };
            let mut pilot = match search::run_ops(ctx, path, &[op], SEED) {
                Ok(trial) => trial,
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(_) => continue,
            };
            if let Some((saved, net)) = eval_trial(&pilot, &best)? {
                if let Some(Op::ExtraPlot { saved_hours, .. }) = pilot.ops.last_mut() {
                    *saved_hours = saved;
                }
                best = Some((pilot, net));
            }
        }

        for candidate in candidates(ctx, path, r)? {
            ctx.check()?;
            if path.upgrades.contains(&candidate.id) {
                continue;
            }
            let check_items = candidate
                .id
                .strip_prefix("weapon:")
                .map(str::to_owned)
                .into_iter()
                .collect();
            let mut prep = Detour {
                summary: guide::UnlockMilestone {
                    id: candidate.id,
                    kind: candidate.kind.into(),
                    label: candidate.label,
                    affected_skills: vec![r.skill_id.clone()],
                    budget_exempt: false,
                    setup_hours: 0.,
                    saved_hours: 0.,
                    net_hours: 0.,
                    prereq_levels: BTreeMap::new(),
                    check_items,
                },
                actions: candidate.actions,
            };
            let op = Op::RankSetup(Box::new(prep.clone()));
            let mut pilot = match search::run_ops(ctx, path, &[op], SEED) {
                Ok(trial) => trial,
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(_) => continue,
            };
            if let Some((saved, net)) = eval_trial(&pilot, &best)? {
                prep.summary.saved_hours = saved;
                if let Some(last) = pilot.ops.last_mut() {
                    *last = Op::RankSetup(Box::new(prep));
                }
                best = Some((pilot, net));
            }
        }
        Ok(best.and_then(|(pilot, _)| {
            let winning_op = pilot.ops.last()?.clone();
            Some((pilot, winning_op))
        }))
    };

    let chosen = if let Some(ck) = cache_key {
        let mut computed_pilot: Option<Path> = None;
        let winning_op = ctx
            .plans
            .probes
            .guild
            .planner_cache
            .get_or_compute_support_choice(ck, ctx.token, || {
                let res = compute_best()?;
                match res {
                    Some((pilot, op)) => {
                        computed_pilot = Some(pilot);
                        Ok(Some(op))
                    }
                    None => Ok(None),
                }
            })?;
        match (computed_pilot, winning_op) {
            (Some(pilot), Some(_)) => Some(pilot),
            (None, Some(op)) => {
                // Cache hit: replay only the single winning op on the caller's path so
                // prior `ops` and `ledger.steps` stay exact without re-evaluating candidates.
                match search::run_ops(ctx, path, &[op], SEED) {
                    Ok(pilot) => Some(pilot),
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(_) => None,
                }
            }
            _ => None,
        }
    } else {
        compute_best()?.map(|(pilot, _)| pilot)
    };
    if chosen.is_none() {
        let band = checked.bands.entry(key).or_default();
        band.blocked_inputs.extend(r.blocked_inputs.iter().cloned());
        band.plots.extend(plot_keys);
    }
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(profile: PlayerProfile, skill: &str) -> PlannerRequest {
        PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: skill.into(),
                rank_id: None,
                min_thieving_success_chance: None,
            },
            max_upgrades: 2,
            setup_hours: 2.,
            deep: false,
            excluded_skills: BTreeSet::new(),
        }
    }

    #[test]
    fn preparation_needs_the_actual_level_and_charges_training_and_one_purchase() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let skill = "MelvorBase:Herblore";
        let cooking = "MelvorBase:Cooking";
        let shop = "MelvorBase:PreparationI";
        let gp = "MelvorBase:GoldPieces";
        let tier = |profile: &PlayerProfile| {
            purchases::rank_bonuses(c, profile, skill)
                .into_iter()
                .find(|order| order.id == format!("shop:{shop}:1"))
        };
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_currency(gp, 20_000);
        let set_level = |p: &mut PlayerProfile, id: &str, level| {
            p.set_skill_progress(
                id.to_owned(),
                level,
                crate::skills::standard_xp_for_level(level),
            );
        };
        set_level(&mut profile, skill, 14);
        assert!(tier(&profile).is_none());
        assert_ne!(checkpoint(skill, 14), checkpoint(skill, 15));
        set_level(&mut profile, skill, 15);
        set_level(&mut profile, cooking, 14);
        let order = tier(&profile).expect("one exposed Preparation tier");
        assert_eq!(order.levels[cooking], 15);
        let mut req = request(profile, skill);
        req.max_upgrades = 0;
        req.setup_hours = 0.;
        let runner = SimRunner::new(c.clone().into(), req.profile.clone());
        let token = SimJobToken::new();
        for excluded in [true, false] {
            if excluded {
                req.excluded_skills.insert(cooking.into());
            } else {
                req.excluded_skills.clear();
            }
            let ctx = Context {
                runner: &runner,
                req: &req,
                token: &token,
                plans: ledger::Plans::for_guide(&req.goal, &token, &req.excluded_skills),
            };
            let mut path = Path::new(&req);
            path.rank_budget = guide::access::SetupBudget {
                count: 1,
                hours: 5.,
            };
            let result = ctx.rank_purchase(&path, order.clone());
            if excluded {
                assert!(result.is_err());
                continue;
            }
            let mut paid = result.unwrap();
            let op = Op::RankSetup(Box::new(Detour {
                summary: guide::UnlockMilestone {
                    id: order.id.clone(),
                    kind: "Shop".into(),
                    label: order.label.clone(),
                    affected_skills: vec![skill.into()],
                    budget_exempt: false,
                    setup_hours: 0.,
                    saved_hours: 0.,
                    net_hours: 0.,
                    prereq_levels: order.levels.clone(),
                    check_items: vec![],
                },
                actions: paid.ops.split_off(path.ops.len()),
            }));
            let replay = search::run_ops(&ctx, &path, std::slice::from_ref(&op), SEED).unwrap();
            assert_eq!(replay.upgrade_count(), 1);
            assert!(replay.setup_hours > 0.);
            assert_eq!(replay.ledger.profile.shop_purchase_count(shop), 1);
            assert!(replay.ledger.profile.skill_level(cooking) >= 15);
            assert_eq!(replay.ledger.profile.owned_pool.currency(gp), 0);
            assert!(tier(&replay.ledger.profile).is_none());
            assert_eq!(
                guide::access::milestones(&replay)[0].setup_hours,
                replay.setup_hours
            );
            path.rank_budget.hours = replay.setup_hours * 0.5;
            assert!(search::run_ops(&ctx, &path, &[op], SEED).is_err());
            assert_eq!(path.ledger.profile.shop_purchase_count(shop), 0);
        }
    }

    #[test]
    fn periodic_setup_charges_only_the_span_reported_at_the_milestone() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let skill = "MelvorBase:Woodcutting";
        let mut req = request(PlayerProfile::default(), skill);
        req.profile.afk_schedule = mi2_data::profile::AfkSchedule::SingleWindow {
            hours: 12.,
            offline_cap_hours: None,
        };
        let runner = SimRunner::new(c.clone().into(), req.profile.clone());
        let token = SimJobToken::new();
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let mut path = Path::new(&req);
        path.rank_budget = guide::access::SetupBudget {
            count: 2,
            hours: 2.,
        };
        let train = |n| {
            Op::Skill(Box::new(supplies::Batch {
                target: crate::skills::SkillActionTarget::Woodcutting {
                    recipe_id: "MelvorBase:NormalTree".into(),
                },
                setup: Default::default(),
                stop: StopCondition::Actions(n),
                label: "Cut logs".into(),
                buffer: None,
                item_statistic: None,
                mastery: None,
                guard_hours: None,
            }))
        };
        let detour = |n| {
            Op::RankSetup(Box::new(Detour {
                summary: guide::UnlockMilestone {
                    id: format!("source:logs:{n}"),
                    kind: "Training".into(),
                    label: "Logs".into(),
                    affected_skills: vec![skill.into()],
                    budget_exempt: false,
                    setup_hours: 0.,
                    saved_hours: 10.,
                    net_hours: 0.,
                    prereq_levels: BTreeMap::new(),
                    check_items: Vec::new(),
                },
                actions: vec![train(n)],
            }))
        };
        let paid = search::run_ops(&ctx, &path, &[detour(240)], 429).unwrap();
        assert!(paid.ready() >= 12.);
        assert!(paid.setup_hours > 0. && paid.setup_hours < 1.);
        let milestones = guide::access::milestones(&paid);
        assert_eq!(milestones[0].setup_hours, paid.setup_hours);
        let prefix = search::run_ops(&ctx, &path, &[train(1200)], 22).unwrap();
        assert!(search::run_ops(&ctx, &prefix, &[detour(4800)], 23).is_err());
        assert_eq!(prefix.setup_hours, 0.);
        assert!(prefix.upgrades.is_empty());
    }

    #[test]
    fn defence_support_prices_real_training_and_honors_budgets_and_exclusions() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let strength = "MelvorBase:Strength";
        let attack = "MelvorBase:Attack";
        let skill = "MelvorBase:Defence";
        let mut p = PlayerProfile::default();
        p.set_item_statistic("MelvorBase:FishingItemGained", "MelvorBase:RawShrimp", 20.);
        p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
        p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
        for (id, level) in [
            ("Hitpoints", 25),
            ("Strength", 9),
            ("Attack", 9),
            ("Defence", 20),
        ] {
            p.set_skill_progress(
                format!("MelvorBase:{id}"),
                level,
                crate::skills::standard_xp_for_level(level),
            );
        }
        p.owned_pool.set_bank_quantity("MelvorBase:StoneSword", 1);
        p.owned_pool.set_bank_quantity("MelvorBase:Shrimp", 3000);
        let req = request(p, skill);
        let runner = SimRunner::new(c.clone().into(), req.profile.clone());
        let token = SimJobToken::new();
        let mut path = Path::new(&req);
        let context = |req| Context {
            runner: &runner,
            req,
            token: &token,
            plans: ledger::Plans::for_goal(&req.goal),
        };
        assert!(defence_training(&context(&req), &path).is_empty());
        path.rank_budget = guide::access::SetupBudget {
            count: 1,
            hours: 2.,
        };
        let options = defence_training(&context(&req), &path);
        for sid in [strength, attack] {
            let candidate = options.iter().find(|o| matches!(&o.actions[..], [Op::CombatLevel { skill, level: 10 }] if *skill == sid)).unwrap();
            let paid = search::run_ops(&context(&req), &path, &candidate.actions, SEED).unwrap();
            assert!(paid.ledger.elapsed_hours > 0.);
            assert!(paid.ledger.profile.skill_level(sid) >= 10);
            assert_eq!(path.ledger.profile.skill_level(sid), 9);
        }
        let mut filtered_req = req.clone();
        filtered_req.excluded_skills.insert(strength.into());
        let filtered = defence_training(&context(&filtered_req), &path);
        assert!(!filtered.is_empty());
        assert!(filtered.iter().all(
            |o| matches!(&o.actions[..], [Op::CombatLevel { skill, .. }] if *skill == attack)
        ));
        let mut none = req.clone();
        none.excluded_skills
            .extend([attack.into(), strength.into()]);
        assert!(defence_training(&context(&none), &path).is_empty());
    }

    #[test]
    fn an_owned_weapon_can_pay_for_attack_training_unless_excluded() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let skill = "MelvorBase:Strength";
        let attack = "MelvorBase:Attack";
        let mut p = PlayerProfile::default();
        p.set_item_statistic("MelvorBase:FishingItemGained", "MelvorBase:RawShrimp", 20.);
        p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
        p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
        for (id, level) in [
            ("Hitpoints", 25),
            ("Attack", 9),
            ("Strength", 20),
            ("Woodcutting", 5),
            ("Fishing", 5),
            ("Cooking", 5),
        ] {
            p.set_skill_progress(
                format!("MelvorBase:{id}"),
                level,
                crate::skills::standard_xp_for_level(level),
            );
        }
        for (id, qty) in [("StoneSword", 1), ("CopperSword", 1), ("Shrimp", 3000)] {
            p.owned_pool
                .set_bank_quantity(format!("MelvorBase:{id}"), qty);
        }
        let mut req = request(p, skill);
        let runner = SimRunner::new(c.clone().into(), req.profile.clone());
        let token = SimJobToken::new();
        for excluded in [false, true] {
            if excluded {
                req.excluded_skills.insert(attack.into());
            }
            let ctx = Context {
                runner: &runner,
                req: &req,
                token: &token,
                plans: ledger::Plans::for_goal(&req.goal),
            };
            let path = Path::new(&req);
            let opts = weapon_options(&ctx, &path, skill).unwrap();
            let candidate = opts
                .iter()
                .find(|o| o.id == "weapon:MelvorBase:CopperSword");
            if excluded {
                assert!(candidate.is_none());
                continue;
            }
            let candidate = candidate
                .unwrap_or_else(|| panic!("{:?}", opts.iter().map(|o| &o.id).collect::<Vec<_>>()));
            assert!(matches!(
                &candidate.actions[..],
                [Op::CombatLevel { level: 10, .. }]
            ));
            let paid = search::run_ops(&ctx, &path, &candidate.actions, 63).unwrap();
            assert!(paid.ledger.profile.skill_level(attack) >= 10);
            assert!(paid.ledger.elapsed_hours > 0.);
            assert_eq!(path.ledger.profile.skill_level(attack), 9);
        }
    }

    #[test]
    fn a_long_crafting_bridge_surfaces_a_payable_smithing_gate() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let skill = "MelvorBase:Crafting";
        let mut p = PlayerProfile::default();
        p.set_skill_progress(
            "MelvorBase:Hitpoints",
            10,
            crate::skills::standard_xp_for_level(10),
        );
        for (id, lvl) in [("MelvorBase:Woodcutting", 5), ("MelvorBase:Mining", 2)] {
            p.set_skill_progress(id, lvl, crate::skills::standard_xp_for_level(lvl));
        }
        let req = request(p.clone(), skill);
        let runner = SimRunner::new(c.clone().into(), p.clone());
        let token = SimJobToken::new();
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let mut path = Path::new(&req);
        path.rank_budget = guide::access::SetupBudget {
            count: 4,
            hours: 10.,
        };
        let mut preview = crate::mastery::plan_mastery_rush(
            c,
            &MasteryRushRequest {
                profile: p,
                skill_id: skill.into(),
                target_rank_id: Some("MelvorBase:ApprenticeCrafter".into()),
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            Some(runner.cache()),
            &token,
        )
        .unwrap();
        let option = future_producer(&ctx, &path, &preview)
            .unwrap()
            .expect("supplier ahead of a long bridge");
        assert!(option.id.ends_with(":IronBar"), "{}", option.id);
        assert!(!option.actions.is_empty());
        assert_eq!(path.ledger.profile.skill_level("MelvorBase:Smithing"), 1);
        preview.recommended_steps[0].incremental_hours = 0.1;
        assert!(future_producer(&ctx, &path, &preview).unwrap().is_none());
    }

    #[test]
    fn cheap_producers_are_not_displaced_by_frequent_endgame_inputs() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let skill = "MelvorBase:Crafting";
        let p = PlayerProfile::default();
        let req = request(p, skill);
        let runner = SimRunner::new(c.clone().into(), req.profile.clone());
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let mut path = Path::new(&req);
        path.rank_budget = guide::access::SetupBudget {
            count: 2,
            hours: 10.,
        };
        let order = |ids: &[&str]| {
            ids.iter()
                .map(|i| format!("MelvorBase:{i}"))
                .collect::<Vec<_>>()
        };
        let blocked = BTreeSet::from([
            order(&["IronBar"]),
            order(&["SilverBar"]),
            order(&["DragoniteBar"]),
            order(&["DragoniteBar", "DawnsteelBar"]),
            order(&["DawnsteelBar"]),
        ]);
        let choices = producer_choices(&ctx, &path, skill, &blocked).unwrap();
        assert!(
            choices.iter().any(|q| q.id.ends_with(":IronBar")),
            "{:?}",
            choices.iter().map(|q| &q.id).collect::<Vec<_>>()
        );
        assert!(choices.iter().all(|q| !q.id.ends_with(":DragoniteBar")));
        assert_eq!(path.ledger.profile.skill_level("MelvorBase:Smithing"), 1);
    }

    #[test]
    fn failed_supplier_gates_are_shared_and_one_skill_cannot_crowd_out_fishing() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let skill = "MelvorBase:Cooking";
        let mut p = PlayerProfile::default();
        p.set_item_statistic(
            "MelvorBase:WoodcuttingItemGained",
            "MelvorBase:BirdNest",
            1.,
        );
        p.set_item_statistic("MelvorBase:BankItemFound", "MelvorBase:PotatoSeed", 3.);
        let req = request(p, skill);
        let runner = SimRunner::new(c.clone().into(), req.profile.clone());
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let mut path = Path::new(&req);
        path.rank_budget = guide::access::SetupBudget {
            count: 2,
            hours: 2.,
        };
        let items = |ids: &[&str]| {
            ids.iter()
                .map(|i| vec![format!("MelvorBase:{i}")])
                .collect()
        };
        let mut mining = Vec::new();
        producer_trials(
            &ctx,
            &path,
            skill,
            &items(&["IronOre", "SilverOre", "GoldOre", "Coal"]),
            |id, src| {
                if src.skill_id.as_deref() == Some("MelvorBase:Mining") {
                    mining.push(id.to_owned());
                    return Err(rank_setup_limit());
                }
                Err(invalid("unavailable"))
            },
        )
        .unwrap();
        assert_eq!(mining.len(), 1, "{mining:?}");
        let choices = producer_trials(
            &ctx,
            &path,
            skill,
            &items(&["Onion", "Cabbage", "RawWhale"]),
            |id, src| {
                if !matches!(
                    src.skill_id.as_deref(),
                    Some("MelvorBase:Fishing" | "MelvorBase:Farming")
                ) {
                    return Err(invalid("unavailable"));
                }
                let mut paid = path.clone();
                paid.ops.push(Op::Claim(id.to_owned()));
                Ok(paid)
            },
        )
        .unwrap();
        assert_eq!(choices.len(), 2);
        assert!(
            choices.iter().any(|o| o.label.contains("Whale")),
            "{:?}",
            choices.iter().map(|o| &o.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn preparing_a_passive_supplier_pays_for_the_matching_plot_only_once() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let mut p = PlayerProfile::default();
        let farm = "MelvorBase:Farming";
        p.set_item_statistic(
            "MelvorBase:WoodcuttingItemGained",
            "MelvorBase:BirdNest",
            1.,
        );
        p.set_item_statistic("MelvorBase:BankItemFound", "MelvorBase:PotatoSeed", 3.);
        p.set_skill_progress(farm, 5, crate::skills::standard_xp_for_level(5));
        let gp = "MelvorBase:GoldPieces";
        let plot = "MelvorBase:Herb1";
        let price = c.farming_plots[plot]
            .costs
            .currencies
            .iter()
            .find(|v| v.currency_id == gp)
            .unwrap()
            .quantity;
        p.owned_pool.set_currency(gp, price);
        let req = request(p, "MelvorBase:Herblore");
        let runner = SimRunner::new(c.clone().into(), req.profile.clone());
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let mut path = Path::new(&req);
        path.rank_budget = guide::access::SetupBudget {
            count: 1,
            hours: 2.,
        };
        let item = "MelvorBase:PenrilHerb";
        let source = c
            .acquisition_index
            .planning_sources_for_item(item, &path.ledger.profile)
            .into_iter()
            .find(|v| matches!(&v.kind, SourceKind::Passive { .. }))
            .unwrap();
        let paid = prepare_producer(&ctx, &path, item, &source).unwrap();
        assert!(paid.ledger.profile.is_farming_plot_unlocked(plot));
        assert_eq!(paid.ledger.profile.owned_pool.currency(gp), 0);
        let twice = prepare_producer(&ctx, &paid, item, &source).unwrap();
        assert_eq!(twice.ops.len(), paid.ops.len());
    }

    #[test]
    fn mid_tier_weapons_survive_an_unaffordable_end_of_the_ladder() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let skill = "MelvorBase:Strength";
        let mut p = PlayerProfile::default();
        for id in ["Attack", "Strength", "Hitpoints"] {
            p.set_skill_progress(
                format!("MelvorBase:{id}"),
                40,
                crate::skills::standard_xp_for_level(40),
            );
        }
        p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
        let req = request(p, skill);
        let runner = SimRunner::new(c.clone().into(), req.profile.clone());
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let mut path = Path::new(&req);
        path.rank_budget = guide::access::SetupBudget {
            count: 1,
            hours: 1.5,
        };
        let options = weapon_options(&ctx, &path, skill).unwrap();
        let iron = options
            .iter()
            .find(|o| o.id == "weapon:MelvorBase:IronMallet")
            .unwrap_or_else(|| {
                panic!(
                    "options {:?}",
                    options.iter().map(|o| &o.id).collect::<Vec<_>>()
                )
            });
        let paid = search::run_ops(&ctx, &path, &iron.actions, SEED).unwrap();
        assert!(
            paid.ledger
                .profile
                .owned_pool
                .bank_quantity("MelvorBase:IronMallet")
                > 0
        );
        assert!(setup_span(&paid.ledger.steps) <= 1.5);
        assert_eq!(path.ledger.profile.skill_level("MelvorBase:Smithing"), 1);
    }

    #[test]
    fn cheaper_weapon_at_the_same_attack_tier_is_still_considered() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let skill = "MelvorBase:Attack";
        let mut p = PlayerProfile::default();
        for (id, level) in [("Attack", 40), ("Mining", 35), ("Woodcutting", 2)] {
            p.set_skill_progress(
                format!("MelvorBase:{id}"),
                level,
                crate::skills::standard_xp_for_level(level),
            );
        }
        p.set_skill_progress(
            "MelvorBase:Smithing".to_owned(),
            34,
            crate::skills::standard_xp_for_level(35) - 1.,
        );
        p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
        p.owned_pool.set_bank_quantity("MelvorBase:MithrilBar", 1);
        p.owned_pool.set_bank_quantity("MelvorBase:SteelBar", 10);
        let req = request(p, skill);
        let runner = SimRunner::new(c.clone().into(), req.profile.clone());
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let mut path = Path::new(&req);
        path.rank_budget = guide::access::SetupBudget {
            count: 1,
            hours: 0.04,
        };
        let options = weapon_options(&ctx, &path, skill).unwrap();
        let dagger = options
            .iter()
            .find(|o| o.id == "weapon:MelvorBase:MithrilDagger")
            .unwrap_or_else(|| {
                panic!(
                    "options {:?}",
                    options.iter().map(|o| &o.id).collect::<Vec<_>>()
                )
            });
        let paid = search::run_ops(&ctx, &path, &dagger.actions, SEED).unwrap();
        assert_eq!(
            paid.ledger
                .profile
                .owned_pool
                .bank_quantity("MelvorBase:MithrilDagger"),
            1
        );
        assert_eq!(paid.ledger.profile.skill_level("MelvorBase:Smithing"), 35);
        assert!(setup_span(&paid.ledger.steps) <= path.rank_budget.hours);
        assert!(
            !options
                .iter()
                .any(|o| o.id == "weapon:MelvorBase:Mithril2HSword")
        );
    }

    #[test]
    fn same_tier_weapons_compete_on_legal_stances_and_offense() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        for (attack, skill, strong) in [
            (1, "MelvorBase:Strength", "IronMallet"),
            (20, "MelvorBase:Strength", "IronMallet"),
            (20, "MelvorBase:Attack", "Iron2HSword"),
        ] {
            let mut p = PlayerProfile::default();
            for (id, level) in [("Attack", attack), ("Strength", 20), ("Hitpoints", 25)] {
                p.set_skill_progress(
                    format!("MelvorBase:{id}"),
                    level,
                    crate::skills::standard_xp_for_level(level),
                );
            }
            p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
            let req = request(p, skill);
            let runner = SimRunner::new(c.clone().into(), req.profile.clone());
            let ctx = Context {
                runner: &runner,
                req: &req,
                token: &SimJobToken::new(),
                plans: ledger::Plans::for_goal(&req.goal),
            };
            let options = weapon_options(&ctx, &Path::new(&req), skill).unwrap();
            let ids = options.iter().map(|v| v.id.as_str()).collect::<Vec<_>>();
            assert!(
                ids.contains(&format!("weapon:MelvorBase:{strong}").as_str()),
                "{skill} at Attack {attack}: {ids:?}"
            );
            if skill == "MelvorBase:Attack" {
                assert!(!ids.contains(&"weapon:MelvorBase:IronMallet"));
            }
        }
    }

    #[test]
    fn owning_a_crossbow_does_not_hide_an_affordable_bow() {
        let Some(c) = guide::game::real_catalog() else {
            return;
        };
        let skill = "MelvorBase:Ranged";
        let mut p = PlayerProfile::default();
        for (id, level) in [
            ("Ranged", 30),
            ("Fletching", 15),
            ("Woodcutting", 15),
            ("Mining", 5),
            ("Smithing", 2),
        ] {
            p.set_skill_progress(
                format!("MelvorBase:{id}"),
                level,
                crate::skills::standard_xp_for_level(level),
            );
        }
        p.enemy_statistics
            .entry("MelvorBase:CombatEnemyKilled".into())
            .or_default()
            .insert("MelvorBase:Golbin".into(), 1.);
        p.owned_pool
            .set_bank_quantity("MelvorBase:SteelCrossbow", 1);
        let req = request(p, skill);
        let runner = SimRunner::new(c.clone().into(), req.profile.clone());
        let token = SimJobToken::new();
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let path = Path::new(&req);
        let options = weapon_options(&ctx, &path, skill).unwrap();
        let bow = options
            .iter()
            .find(|o| o.id == "weapon:MelvorBase:OakBow")
            .unwrap_or_else(|| {
                panic!(
                    "weapon options {:?}",
                    options.iter().map(|o| &o.id).collect::<Vec<_>>()
                )
            });
        let paid = search::run_ops(&ctx, &path, &bow.actions, 340).unwrap();
        assert!(upgrades::profile_owns(
            &paid.ledger.profile,
            "MelvorBase:OakBow"
        ));
        assert!(paid.ledger.elapsed_hours > 0.);
    }

    #[test]
    fn level_bridge_keeps_stage_one_blocked_inputs_and_opens_supplier() {
        let Some(base) = guide::game::real_catalog() else {
            return;
        };
        let mut c = base.clone();
        let skill = "MelvorBase:Crafting";
        let rank_id = "test:BridgeRank";
        // Retain only one Lv 2 recipe task whose ingredient (IronOre) requires Mining Lv 15.
        // At Crafting Lv 1, Stage 0 earns 0 points and takes a LevelBridge Lv 1 -> Lv 2;
        // Stage 1 at Lv 2 must retain blocked_inputs so unlock_guild_inputs trains Mining.
        let bridge_recipe_id = "test:IronTrinket".to_string();
        c.artisan_recipes.insert(
            bridge_recipe_id.clone(),
            mi2_data::ArtisanRecipe {
                id: bridge_recipe_id.clone(),
                skill_id: skill.into(),
                display_name: "Iron Trinket".into(),
                icon: String::new(),
                category: Some("MelvorBase:Leather".into()),
                subcategory: None,
                base_experience: 20.,
                base_interval: 2000.,
                steps: 1,
                ingredients: mi2_data::CostBundle {
                    items: vec![mi2_data::ItemQty {
                        item_id: "MelvorBase:IronOre".into(),
                        quantity: 1,
                    }],
                    currencies: Vec::new(),
                },
                products: vec![mi2_data::ChanceItemQty {
                    item_id: "MelvorBase:Stone".into(),
                    quantity: 1,
                    chance: 1.,
                    is_collectable: false,
                }],
                requirements: vec![mi2_data::requirements::Requirement {
                    kind: RequirementKind::Level {
                        skill_id: skill.into(),
                        level: 2,
                    },
                    is_or: false,
                }],
                display_requirements: Vec::new(),
                goal_categories: Vec::new(),
            },
        );
        c.mastery_guild_tasks
            .retain(|_, t| t.skill_id.as_deref() != Some(skill));
        c.mastery_guild_tasks.insert(
            "test:CraftIronTrinket".into(),
            mi2_data::MasteryGuildTask {
                id: "test:CraftIronTrinket".into(),
                skill_id: Some(skill.into()),
                category: "MelvorBase:Novice".into(),
                custom_description: None,
                goal: Some(serde_json::json!({
                    "Type": "MelvorBase:ArtisanCreateRecipe",
                    "Data": { "Recipe": bridge_recipe_id, "MaxProgress": 1 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        c.mastery_guild_ranks
            .retain(|_, r| r.skill_id.as_deref() != Some(skill));
        c.mastery_guild_ranks.insert(
            rank_id.into(),
            mi2_data::MasteryGuildRank {
                id: rank_id.into(),
                skill_id: Some(skill.into()),
                display_name: "Bridge Rank".into(),
                point_percent_required: 1.0,
            },
        );
        c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);

        let mut p = PlayerProfile::default();
        p.set_skill_progress(
            "MelvorBase:Woodcutting",
            5,
            crate::skills::standard_xp_for_level(5),
        );
        p.set_skill_progress(
            "MelvorBase:Mining",
            2,
            crate::skills::standard_xp_for_level(2),
        );
        p.owned_pool.set_bank_quantity("MelvorBase:Flax", 100);
        let mut req = request(p.clone(), skill);
        req.goal = Goal::Mastery {
            skill_id: skill.into(),
            rank_id: Some(rank_id.into()),
            min_thieving_success_chance: None,
        };
        req.max_upgrades = 0;
        req.setup_hours = 0.;
        let runner = SimRunner::new(c.clone().into(), p.clone());
        let token = SimJobToken::new();
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let preview = crate::mastery::plan_mastery_rush(
            &c,
            &crate::mastery::MasteryRushRequest {
                profile: p,
                skill_id: skill.into(),
                target_rank_id: Some(rank_id.into()),
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            Some(runner.cache()),
            &token,
        )
        .unwrap();
        assert!(
            preview
                .blocked_inputs
                .iter()
                .flatten()
                .any(|id| id == "MelvorBase:IronOre"),
            "Stage 1 after 0-point LevelBridge must surface IronOre in blocked_inputs: {:?}",
            preview.blocked_inputs
        );
        let paid = ctx
            .mastery_path_seeded(Path::new(&req), skill, Some(rank_id), None, 0., Some(7))
            .expect("LevelBridge into locked supplier should unlock Mining and complete rank");
        assert!(paid.ledger.profile.has_mastery_guild_rank(skill, rank_id));
        assert!(paid.ledger.profile.skill_level("MelvorBase:Mining") >= 10);
    }

    #[test]
    fn intra_band_stage_blocked_inputs_surface_at_stage_zero() {
        let Some(base) = guide::game::real_catalog() else {
            return;
        };
        let mut c = base.clone();
        let skill = "MelvorBase:Crafting";
        let rank_id = "test:IntraBandRank";
        // Lv 1 and Lv 4 both sit in checkpoint band 0 (`level / 10 == 0`).
        // Rank needs 2 of 3 points:
        // - Task 1 (1 pt): reach Crafting Lv 4 (Stage 0 completes this -> Stage 1 at Lv 4).
        // - Task 2 (1 pt): slow Lv 1 fallback (so Stage 1 is still reachable).
        // - Task 3 (1 pt): fast Lv 4 recipe requiring IronOre (Mining Lv 10).
        // At Stage 0 (Lv 1), Task 3 is skill-level-locked so IronOre is not seen yet;
        // at Stage 1 (Lv 4, still band 0), Task 3 unlocks and blocks on IronOre.
        // Stage 0's report must retain Stage 1's intra-band blocked_inputs.
        let fast_recipe_id = "test:IntraBandFast".to_string();
        c.artisan_recipes.insert(
            fast_recipe_id.clone(),
            mi2_data::ArtisanRecipe {
                id: fast_recipe_id.clone(),
                skill_id: skill.into(),
                display_name: "Fast Intra-Band Craft".into(),
                icon: String::new(),
                category: Some("MelvorBase:Leather".into()),
                subcategory: None,
                base_experience: 10.,
                base_interval: 1000.,
                steps: 1,
                ingredients: mi2_data::CostBundle {
                    items: vec![mi2_data::ItemQty {
                        item_id: "MelvorBase:IronOre".into(),
                        quantity: 1,
                    }],
                    currencies: Vec::new(),
                },
                products: vec![mi2_data::ChanceItemQty {
                    item_id: "MelvorBase:Stone".into(),
                    quantity: 1,
                    chance: 1.,
                    is_collectable: false,
                }],
                requirements: vec![mi2_data::requirements::Requirement {
                    kind: RequirementKind::Level {
                        skill_id: skill.into(),
                        level: 4,
                    },
                    is_or: false,
                }],
                display_requirements: Vec::new(),
                goal_categories: Vec::new(),
            },
        );
        c.mastery_guild_tasks
            .retain(|_, t| t.skill_id.as_deref() != Some(skill));
        c.mastery_guild_tasks.insert(
            "test:LevelTo4".into(),
            mi2_data::MasteryGuildTask {
                id: "test:LevelTo4".into(),
                skill_id: Some(skill.into()),
                category: "MelvorBase:Novice".into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(serde_json::json!({
                    "Type": "MelvorBase:Level",
                    "Data": {
                        "Component": { "Entity": skill, "Component": "Experience" },
                        "Level": 4
                    }
                })),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        c.mastery_guild_tasks.insert(
            "test:SlowFallback".into(),
            mi2_data::MasteryGuildTask {
                id: "test:SlowFallback".into(),
                skill_id: Some(skill.into()),
                category: "MelvorBase:Novice".into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(serde_json::json!({
                    "Type": "MelvorBase:ItemStatistic",
                    "Data": {
                        "Statistic": "MelvorBase:CraftingItemGained",
                        "Item": "MelvorBase:Bowstring",
                        "Value": 50_000
                    }
                })),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        c.mastery_guild_tasks.insert(
            "test:FastLv4Iron".into(),
            mi2_data::MasteryGuildTask {
                id: "test:FastLv4Iron".into(),
                skill_id: Some(skill.into()),
                category: "MelvorBase:Novice".into(),
                custom_description: None,
                goal: Some(serde_json::json!({
                    "Type": "MelvorBase:ArtisanCreateRecipe",
                    "Data": { "Recipe": fast_recipe_id, "MaxProgress": 1 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        c.mastery_guild_ranks
            .retain(|_, r| r.skill_id.as_deref() != Some(skill));
        c.mastery_guild_ranks.insert(
            rank_id.into(),
            mi2_data::MasteryGuildRank {
                id: rank_id.into(),
                skill_id: Some(skill.into()),
                display_name: "Intra Band Rank".into(),
                point_percent_required: 0.65,
            },
        );
        c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);

        let mut p = PlayerProfile::default();
        p.set_skill_progress(
            "MelvorBase:Woodcutting",
            5,
            crate::skills::standard_xp_for_level(5),
        );
        p.set_skill_progress(
            "MelvorBase:Mining",
            2,
            crate::skills::standard_xp_for_level(2),
        );
        p.owned_pool.set_bank_quantity("MelvorBase:Flax", 60_000);
        let runner = SimRunner::new(c.clone().into(), p.clone());
        let token = SimJobToken::new();
        let preview = crate::mastery::plan_mastery_rush(
            &c,
            &crate::mastery::MasteryRushRequest {
                profile: p,
                skill_id: skill.into(),
                target_rank_id: Some(rank_id.into()),
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            Some(runner.cache()),
            &token,
        )
        .unwrap();
        assert!(preview.can_reach_target);
        assert_eq!(checkpoint(skill, 1), checkpoint(skill, 4));
        assert!(
            preview
                .blocked_inputs
                .iter()
                .flatten()
                .any(|id| id == "MelvorBase:IronOre"),
            "Intra-band Stage 1 (Lv 4) must keep IronOre in blocked_inputs: {:?}",
            preview.blocked_inputs
        );
    }

    #[test]
    fn single_harvest_cabbage_buys_zero_plots_and_lets_shop_upgrade_win() {
        let Some(base) = guide::game::real_catalog() else {
            return;
        };
        let mut c = base.clone();
        let skill = "MelvorBase:Farming";
        let rank_id = "test:CabbageRank";
        let shop_id = "test:FastWateringCan".to_string();
        // Add an unlocked permanent Farming shop bonus saving 2h on an 8h Cabbage harvest.
        c.shop_purchases.insert(
            shop_id.clone(),
            mi2_data::ShopPurchase {
                id: shop_id.clone(),
                display_name: "Fast Watering Can".into(),
                icon: String::new(),
                description: None,
                subcategory: "MelvorBase:SkillUpgrades".into(),
                costs: mi2_data::CostBundle {
                    items: Vec::new(),
                    currencies: vec![mi2_data::CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 1000,
                    }],
                },
                allow_bulk_purchase: false,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                default_buy_limit: 1,
                provides: mi2_data::ShopProvides {
                    items: Vec::new(),
                    currencies: Vec::new(),
                    bonuses: Some(mi2_data::ModifierBundle {
                        global: Vec::new(),
                        component: vec![mi2_data::ComponentModifier {
                            stat: mi2_data::StatKey {
                                stats_type: "MelvorBase:FarmingAction".into(),
                                name: "PercentInterval".into(),
                            },
                            value: -0.25,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        combat_effect: Vec::new(),
                    }),
                },
            },
        );
        c.mastery_guild_tasks
            .retain(|_, t| t.skill_id.as_deref() != Some(skill));
        c.mastery_guild_tasks.insert(
            "test:HarvestOneCabbage".into(),
            mi2_data::MasteryGuildTask {
                id: "test:HarvestOneCabbage".into(),
                skill_id: Some(skill.into()),
                category: "MelvorBase:Novice".into(),
                custom_description: None,
                goal: Some(serde_json::json!({
                    "Type": "MelvorBase:FarmingHarvestRecipe",
                    "Data": { "Recipe": "MelvorBase:Cabbage", "MaxProgress": 1 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        c.mastery_guild_ranks
            .retain(|_, r| r.skill_id.as_deref() != Some(skill));
        c.mastery_guild_ranks.insert(
            rank_id.into(),
            mi2_data::MasteryGuildRank {
                id: rank_id.into(),
                skill_id: Some(skill.into()),
                display_name: "Cabbage Rank".into(),
                point_percent_required: 1.0,
            },
        );
        c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);

        let mut p = PlayerProfile::default();
        p.set_skill_progress(skill, 80, crate::skills::standard_xp_for_level(80));
        p.set_item_statistic(
            "MelvorBase:WoodcuttingItemGained",
            "MelvorBase:BirdNest",
            1.,
        );
        p.set_item_statistic("MelvorBase:BankItemFound", "MelvorBase:PotatoSeed", 3.);
        p.owned_pool.set_bank_quantity("MelvorBase:CabbageSeed", 10);
        p.owned_pool.set_currency("MelvorBase:GoldPieces", 100_000);
        // Allotment1 owned; Allotment2 (3k GP) and Allotment3 (40k GP) are unlocked & affordable.
        p.farming
            .unlocked_plots
            .insert("MelvorBase:Allotment1".into());
        let mut req = request(p.clone(), skill);
        req.goal = Goal::Mastery {
            skill_id: skill.into(),
            rank_id: Some(rank_id.into()),
            min_thieving_success_chance: None,
        };
        req.max_upgrades = 2;
        req.setup_hours = 4.;
        let runner = SimRunner::new(c.clone().into(), p);
        let token = SimJobToken::new();
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let mut path = Path::new(&req);
        path.rank_budget = guide::access::SetupBudget {
            count: 2,
            hours: 4.,
        };
        let paid = ctx
            .mastery_path_seeded(path, skill, Some(rank_id), None, 0., Some(7))
            .unwrap();
        assert!(paid.ledger.profile.has_mastery_guild_rank(skill, rank_id));
        assert!(
            !paid
                .ledger
                .profile
                .is_farming_plot_unlocked("MelvorBase:Allotment2"),
            "1-harvest Cabbage must not buy Allotment2"
        );
        assert!(
            !paid
                .ledger
                .profile
                .is_farming_plot_unlocked("MelvorBase:Allotment3"),
            "1-harvest Cabbage must not buy Allotment3"
        );
        assert_eq!(
            paid.ledger.profile.shop_purchase_count(&shop_id),
            1,
            "the +2h shop upgrade must win instead of being pruned by a fake plot saving"
        );
        assert!(
            paid.ledger.elapsed_hours <= 6.05,
            "expected ~6h with -25% interval shop upgrade, got {}",
            paid.ledger.elapsed_hours
        );
    }
}
