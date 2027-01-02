//! Compare upgrades over the remaining account, separately from the short batch
//! ranking. Rate probes can nominate a detour, but only a funded replay may win.
use super::*;
use mi2_data::requirements::RequirementKind;
use upgrades::UpgradeSetup;

type Training = BTreeMap<String, supplies::Batch>;
type Levels = BTreeMap<String, u32>;

/// A continuation and a way to train each prerequisite, chosen from methods
/// that actually ran on this account, including their ingredient chains.
pub(super) fn training_methods(pilots: &[(Path, Progress)]) -> Training {
    let mut best = Amounts::new();
    let mut training = Training::new();
    for (p, progress) in pilots {
        let Some(Op::Skill(b)) = p.ops.last() else {
            continue;
        };
        let skill = b.target.skill_id();
        let rate = progress.training_xp / progress.hours;
        if rate > best.get(skill).copied().unwrap_or(0.) {
            best.insert(skill.into(), rate);
            training.insert(skill.into(), *b.clone());
        }
    }
    training
}

// Retain the animal-specific kit that made the hunting pilot possible.
fn setup(profile: &PlayerProfile, b: &supplies::Batch) -> SkillLoadout {
    let mut lo = profile.loadout_for_skill(b.target.skill_id());
    if matches!(b.target, SkillActionTarget::Hunting { .. }) {
        lo.trap = b.setup.trap.clone();
        lo.bait = b.setup.bait.clone();
        lo.trapless_enabled = b.setup.trapless_enabled;
    }
    lo
}

#[derive(Clone, Copy)]
struct Pace {
    xp: f64,
    hours: f64,
}
impl Pace {
    fn cost(self, xp: f64) -> f64 {
        (xp / self.xp).ceil() * self.hours
    }
    fn rate(self) -> f64 {
        self.xp / self.hours
    }
}

fn pace(
    ctx: &Context<'_>,
    profile: &PlayerProfile,
    lo: &SkillLoadout,
    target: &SkillActionTarget,
    actions: u64,
    seed: u64,
) -> Option<Pace> {
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(actions),
        cancel_token: Some(ctx.token.clone()),
        progression_mode: ProgressionMode::FrozenSnapshot,
        time_weather: Some(profile.time_weather.clone()),
        max_duration_hours: 24.,
        ..Default::default()
    };
    let out = simulate_skill_trial(
        ctx.catalog(),
        profile,
        lo,
        target,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(seed),
    );
    let n = out.actions_completed as f64;
    let xp = *out.xp_gained.get(target.skill_id())?;
    (out.deaths == 0 && n > 0. && xp > 0. && out.elapsed_hours > 0.).then_some(Pace {
        xp: xp / n,
        hours: out.elapsed_hours / n,
    })
}

struct Tier {
    level: u32,
    start: f64,
    target: SkillActionTarget,
    pace: Pace,
}
type Curves = BTreeMap<String, Vec<Tier>>;

fn required_toolbelt_items(catalog: &GameCatalog) -> std::collections::BTreeSet<String> {
    crate::planner::guide::matrix::required_toolbelt_access_items(catalog, None)
}

// Temporary events and optional stacks must not last to 99. They remain on
// the actual ledger. A new consumable is valued only for its finite batch.
// Preserve survival food and required toolbelt access consumables (e.g.
// lockpicks/keys) so Thieving/Agility curves do not collapse to 0 from deaths.
fn permanent_with_required(
    catalog: &GameCatalog,
    required_toolbelt: &std::collections::BTreeSet<String>,
    profile: &mut PlayerProfile,
) {
    profile.active_astrology_bonus_event = None;
    profile.active_rare_bonus_events.clear();
    for lo in profile.skill_loadouts.values_mut() {
        crate::optimizer::strip_toolbelt_potion_slots(catalog, lo);
        lo.potion = None;
        let remove_slots: Vec<String> = lo
            .extra_consumables
            .iter()
            .filter(|(_, c)| !required_toolbelt.contains(&c.item_id))
            .map(|(k, _)| k.clone())
            .collect();
        for id in remove_slots {
            lo.equipment.remove(&id);
            lo.toolbelt.remove(&id);
            lo.extra_consumables.remove(&id);
        }
    }
}

const SCREEN: u64 = 32;
const SCREEN_SEED: u64 = SEED + 41000;

// A piecewise training estimate, not an extrapolation of the first recipe
// all the way to 99. Include future actions gated solely on this skill.
// Measure only the active training time here. Pricing the gathering again
// inside every artisan skill would double count the same hours.
fn curves(
    ctx: &Context<'_>,
    rows: &[RankingCandidate],
    training: &Training,
    base: &PlayerProfile,
) -> Curves {
    let mut tiers: Vec<_> = rows
        .par_iter()
        .filter_map(|row| {
            let ChainTarget::SkillAction(target) = &row.target else {
                return None;
            };
            let id = target.skill_id();
            let batch = training.get(id)?;
            if ctx.token.is_cancelled()
                || row
                    .requirement_status
                    .unmet()
                    .iter()
                    .any(|r| r.kind != "Level" || r.target_id.as_deref() != Some(id))
            {
                return None;
            }
            let level = gate(&row.requirement_status, id).unwrap_or_else(|| base.skill_level(id));
            if level >= 99 {
                return None;
            }
            let start = xp(base, id).max(standard_xp_for_level(level));
            let mut projected = base.clone();
            projected.set_skill_progress(id, level, start);
            let lo = setup(&projected, batch);
            let pace = pace(ctx, &projected, &lo, target, SCREEN, SCREEN_SEED)?;
            Some(Tier {
                level,
                start,
                target: target.clone(),
                pace,
            })
        })
        .collect();
    tiers.sort_by(|a, b| {
        a.level
            .cmp(&b.level)
            .then_with(|| b.pace.rate().total_cmp(&a.pace.rate()))
            .then_with(|| a.target.target_id().cmp(b.target.target_id()))
    });
    let mut result = Curves::new();
    for tier in tiers {
        let list = result.entry(tier.target.skill_id().to_owned()).or_default();
        if list
            .last()
            .is_none_or(|prev| prev.pace.rate() < tier.pace.rate())
        {
            list.push(tier);
        }
    }
    result
}

type PaceCacheKey = (String, usize, u32, u64, u64, u64);
type PaceCache = std::sync::Mutex<rustc_hash::FxHashMap<PaceCacheKey, Option<Pace>>>;

#[allow(clippy::too_many_arguments)]
fn gross_for(
    ctx: &Context<'_>,
    base_reference: &PlayerProfile,
    pace_cache: &PaceCache,
    after: &PlayerProfile,
    batch: &supplies::Batch,
    tiers: &[Tier],
    bundled: f64,
    finite: bool,
    refine: bool,
) -> f64 {
    let id = batch.target.skill_id();
    let cap = standard_xp_for_level(99);
    let start = xp(after, id) + bundled;
    if start >= cap {
        return 0.;
    }
    // Compare actual finite stacks over at most the executable block. The
    // depleted portion of the probe earns no additional speedup.
    if finite {
        let n = match &batch.stop {
            StopCondition::Actions(n) => *n,
            _ => (combat::block_hours(after, None).unwrap_or(1.) / tiers[0].pace.hours)
                .ceil()
                .max(1.) as u64,
        };
        let level = after.skill_level(id);
        let after_xp = xp(after, id);
        let old_key = (
            id.to_owned(),
            usize::MAX,
            level,
            after_xp.to_bits(),
            n,
            SCREEN_SEED,
        );
        let cached = pace_cache
            .lock()
            .ok()
            .and_then(|g| g.get(&old_key).copied());
        let old = match cached {
            Some(cached) => cached,
            None => {
                let mut reference = ctx.req.profile.clone();
                reference.set_skill_progress(id, level, after_xp);
                let measured = pace(
                    ctx,
                    &reference,
                    &setup(&reference, batch),
                    &batch.target,
                    n,
                    SCREEN_SEED,
                );
                if !ctx.token.is_cancelled() {
                    let mut map = match pace_cache.lock() {
                        Ok(g) => g,
                        Err(e) => {
                            let mut g = e.into_inner();
                            g.clear();
                            pace_cache.clear_poison();
                            g
                        }
                    };
                    map.insert(old_key, measured);
                }
                measured
            }
        };
        let new = pace(
            ctx,
            after,
            &setup(after, batch),
            &batch.target,
            n,
            SCREEN_SEED,
        );
        let (Some(old), Some(new)) = (old, new) else {
            return 0.;
        };
        let amount = (n as f64 * new.xp).min(cap - start);
        return old.cost(amount) - new.cost(amount);
    }
    let mut upgraded = after.clone();
    let lo = setup(&upgraded, batch);
    let mut reference = base_reference.clone();
    let base_lo = setup(&reference, batch);
    // Extra drop rolls can change the random stream even for a tool that
    // only changes loot. Require agreement on independent pairs before
    // projecting a small measured difference across millions of XP.
    let mut samples = [0.; 5];
    let attempts = if refine { samples.len() } else { 1 };
    for (i, tier) in tiers.iter().enumerate() {
        let from = tier.start.max(start);
        let until = tiers.get(i + 1).map_or(cap, |t| t.start);
        if until <= from || ctx.token.is_cancelled() {
            continue;
        }
        let level = tier.level.max(after.skill_level(id));
        upgraded.set_skill_progress(id, level, from);
        reference.set_skill_progress(id, level, from);
        for (j, saved) in samples.iter_mut().enumerate().take(attempts) {
            let (n, seed) = if refine {
                (256, SCREEN_SEED + 7000 + j as u64 * 223)
            } else {
                (SCREEN, SCREEN_SEED)
            };
            let old = if refine || level != tier.level {
                let key = (id.to_owned(), i, level, from.to_bits(), n, seed);
                let cached = pace_cache.lock().ok().and_then(|g| g.get(&key).copied());
                let value = match cached {
                    Some(v) => v,
                    None => {
                        let v = pace(ctx, &reference, &base_lo, &tier.target, n, seed);
                        if !ctx.token.is_cancelled() {
                            let mut map = match pace_cache.lock() {
                                Ok(g) => g,
                                Err(e) => {
                                    let mut g = e.into_inner();
                                    g.clear();
                                    pace_cache.clear_poison();
                                    g
                                }
                            };
                            map.insert(key, v);
                        }
                        v
                    }
                };
                let Some(value) = value else {
                    continue;
                };
                value
            } else {
                tier.pace
            };
            let Some(new) = pace(ctx, &upgraded, &lo, &tier.target, n, seed) else {
                return 0.;
            };
            *saved += old.cost(until - from) - new.cost(until - from);
        }
    }
    if !refine {
        return samples[0];
    }
    samples.sort_by(f64::total_cmp);
    if samples[1] <= 0. && samples[2] > 0. {
        return 0.;
    }
    samples[2]
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum Kind {
    Owned,
    Astrology,
    Gear,
    Shop,
    Guild,
    Consumable,
}

const ASTROLOGY: &str = "MelvorBase:Astrology";

struct Offer {
    levels: Levels,
    ops: Vec<Op>,
    skills: BTreeSet<String>,
    kind: Kind,
}

impl Offer {
    fn study(&self) -> Option<&String> {
        self.ops.iter().find_map(|op| match op {
            Op::Equip(c) => match c.prep.first()? {
                UpgradePrep::Study {
                    constellation_id, ..
                } => Some(constellation_id),
                _ => None,
            },
            _ => None,
        })
    }

    // Apply only to a throwaway profile used to estimate the possible payoff.
    // No item, XP, Knowledge or purchase from this screen enters a replay.
    fn preview(&self, ctx: &Context<'_>) -> Option<PlayerProfile> {
        let mut profile = ctx.req.profile.clone();
        for (id, &level) in &self.levels {
            profile.set_skill_progress(id, level, standard_xp_for_level(level));
        }
        for op in &self.ops {
            match op {
                Op::Purchase(c) => c.preview(&mut profile),
                Op::Guild { skill, rank, .. } => profile.unlock_mastery_guild_rank(skill, rank),
                Op::Equip(c) => {
                    for prep in &c.prep {
                        match prep {
                            UpgradePrep::Chain {
                                target: ChainTarget::Item { item_id },
                                ..
                            } => {
                                profile.owned_pool.set_bank_quantity(item_id, 1);
                                profile.owned_pool.set_consumable_quantity(item_id, 1);
                            }
                            UpgradePrep::Study {
                                constellation_id,
                                target_knowledge,
                            } => {
                                profile
                                    .astrology_constellations
                                    .entry(constellation_id.clone())
                                    .or_default()
                                    .knowledge = *target_knowledge;
                            }
                            _ => return None,
                        }
                    }
                    c.apply(ctx.catalog(), &mut profile).ok()?;
                }
                _ => return None,
            }
        }
        Some(profile)
    }
}

// Each minor may improve Knowledge gain for the rest of the same study.
// When the player can interact immediately, take it at its own threshold.
// For AFK schedules keep the uninterrupted study and one check-in.
fn study_stages(catalog: &GameCatalog, profile: &PlayerProfile, c: &UpgradeCandidate) -> Vec<Op> {
    let UpgradeSetup::AstrologyNodes {
        constellation_id,
        minor_nodes,
        major_node,
    } = &c.setup
    else {
        return vec![];
    };
    let constellation = &catalog.astrology_constellations[constellation_id];
    let state = profile.astrology_constellations.get(constellation_id);
    let already = state.map_or(0, |s| s.unlocked_minor_nodes.len());
    let mut thresholds = constellation.minor_node_unlock_knowledge.clone();
    thresholds.sort_unstable();
    let mut stages = Vec::new();
    let mut first = 0;
    loop {
        let end = if profile.afk_schedule.is_continuous() {
            (first + 1).min(minor_nodes.len())
        } else {
            minor_nodes.len()
        };
        let last = end == minor_nodes.len();
        let major = if last { major_node.clone() } else { None };
        let minors = minor_nodes[first..end].to_vec();
        let nodes = minors
            .iter()
            .chain(major.iter())
            .map(|id| catalog.astrology_nodes[id].display_name.as_str())
            .collect::<Vec<_>>();
        let name = &constellation.display_name;
        let mut stage = c.clone();
        stage.prep.clear();
        stage.label = format!("Unlock {} in {name}", nodes.join(" → "));
        if end > 0 {
            let knowledge = thresholds[already + end - 1] as f64;
            if knowledge > state.map_or(0., |s| s.knowledge) {
                stage.label = format!("Study {name} to {knowledge} Knowledge · {}", stage.label);
                stage.prep.push(UpgradePrep::Study {
                    constellation_id: constellation_id.clone(),
                    target_knowledge: knowledge,
                });
            }
        }
        stage.setup = UpgradeSetup::AstrologyNodes {
            constellation_id: constellation_id.clone(),
            minor_nodes: minors,
            major_node: major,
        };
        stages.push(Op::Equip(Box::new(stage)));
        if last {
            break;
        }
        first = end;
    }
    stages
}

// A telescope can make a profitable node reachable inside the setup budget
// even when the telescope itself grants zero XP or Astrology is already 99.
fn knowledge_rate(ctx: &Context<'_>, p: &PlayerProfile, constellation: &str) -> f64 {
    let out = simulate_skill_trial(
        ctx.catalog(),
        p,
        &p.loadout_for_skill(ASTROLOGY),
        &SkillActionTarget::Astrology {
            constellation_id: constellation.into(),
        },
        &SkillSimConfig {
            cancel_token: Some(ctx.token.clone()),
            stop_condition: StopCondition::Actions(12),
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(SCREEN_SEED),
    );
    out.astrology_knowledge_gained
        .get(constellation)
        .copied()
        .unwrap_or(0.)
        / out.elapsed_hours.max(1e-9)
}

fn discover(ctx: &Context<'_>, skills: &BTreeSet<String>) -> Vec<Offer> {
    let req = ctx.req;
    let catalog = ctx.catalog();
    let mut out = Vec::<Offer>::new();
    let mut shared = BTreeMap::new();
    for (mut c, levels) in
        upgrades::account_upgrades(catalog, &req.profile, skills, &req.excluded_skills)
    {
        let mut kind = if c.prep.is_empty() {
            Kind::Owned
        } else {
            Kind::Gear
        };
        let mut count = usize::from(c.counts_as_upgrade());
        match &c.setup {
            UpgradeSetup::AstrologyNodes {
                minor_nodes,
                major_node,
                ..
            } => {
                kind = Kind::Astrology;
                count = minor_nodes.len() + usize::from(major_node.is_some());
            }
            UpgradeSetup::Gear {
                item_id,
                slot,
                skill_id,
            } => {
                if upgrades::needs_stock(&catalog.items[item_id], slot) {
                    kind = Kind::Consumable;
                } else {
                    // The same nondepleting tool can be selected in several
                    // skill loadouts. Pay its source and prerequisites once.
                    let source = c.prep.first().and_then(|prep| match prep {
                        UpgradePrep::Chain { source_id, .. } => source_id.clone(),
                        _ => None,
                    });
                    let key = (item_id.clone(), slot.clone(), source, levels.clone());
                    if let Some(&index) = shared.get(&key) {
                        let offer: &mut Offer = &mut out[index];
                        c.prep.clear();
                        c.label = format!(
                            "Equip {} for {}",
                            catalog.items[item_id].display_name,
                            catalog.skills[skill_id].display_name
                        );
                        offer.skills.insert(skill_id.clone());
                        offer.ops.push(Op::Equip(Box::new(c)));
                        continue;
                    }
                    if count + levels.len() <= req.max_upgrades
                        && (c.prep.is_empty() || req.setup_hours > 0.)
                    {
                        shared.insert(key, out.len());
                    }
                }
                c.label
                    .push_str(&format!(" for {}", catalog.skills[skill_id].display_name));
            }
            _ => continue,
        }
        if count + levels.len() > req.max_upgrades || (!c.prep.is_empty() && req.setup_hours <= 0.)
        {
            continue;
        }
        let skills = c.target_skill_ids.clone();
        let ops = if kind == Kind::Astrology {
            study_stages(catalog, &req.profile, &c)
        } else {
            vec![Op::Equip(Box::new(c))]
        };
        out.push(Offer {
            skills,
            levels,
            kind,
            ops,
        });
    }
    for p in purchases::discover(catalog, &req.profile, req.max_upgrades) {
        let scope = if p.id.starts_with("shortcut:") {
            BTreeSet::from(["MelvorBase:Agility".into()])
        } else {
            skills.clone()
        };
        out.push(Offer {
            levels: p.levels.clone(),
            skills: scope,
            kind: Kind::Shop,
            ops: vec![Op::Purchase(Box::new(p))],
        });
    }
    let mut seen = BTreeSet::new();
    if req.max_upgrades > 0 && req.setup_hours > 0. {
        for bonus in catalog.mastery_guild_bonuses.values() {
            if bonus.rewards.bonuses.is_none()
                || req.profile.mastery_guild_bonuses.contains(&bonus.id)
            {
                continue;
            }
            for gate in &bonus.requirements {
                let RequirementKind::MasteryGuildRank { skill_id, rank_id } = &gate.kind else {
                    continue;
                };
                if !skills.contains(skill_id)
                    || upgrades::excludes_training(catalog, &req.excluded_skills, skill_id)
                    || crate::mastery::owns_rank(catalog, &req.profile, skill_id, rank_id)
                    || !catalog.mastery_guild_ranks.contains_key(rank_id)
                    // A distant rank may involve a whole guild campaign.
                    // Price the immediate promotion and reconsider later
                    // bonuses after those tasks have actually been completed.
                    || catalog.mastery_guild_ranks.values().any(|r|
                        r.skill_id.as_ref() == Some(skill_id)
                        && r.point_percent_required < catalog.mastery_guild_ranks[rank_id].point_percent_required
                        && !crate::mastery::owns_rank(catalog, &req.profile, skill_id, &r.id))
                    || !seen.insert(rank_id)
                {
                    continue;
                }
                out.push(Offer {
                    levels: Levels::new(),
                    skills: skills.clone(),
                    kind: Kind::Guild,
                    ops: vec![Op::Guild {
                        skill: skill_id.clone(),
                        rank: rank_id.clone(),
                        batch: None,
                    }],
                });
            }
        }
    }
    out
}

struct Forecast<'a> {
    training: &'a Training,
    curves: Curves,
    bundled: Amounts,
    required_toolbelt: std::collections::BTreeSet<String>,
    reference: PlayerProfile,
    pace_cache: PaceCache,
}

impl Forecast<'_> {
    fn savings(
        &self,
        ctx: &Context<'_>,
        profile: &PlayerProfile,
        skills: &BTreeSet<String>,
        finite: bool,
        refine: bool,
    ) -> Amounts {
        let stripped = (!finite).then(|| {
            let mut copy = profile.clone();
            permanent_with_required(ctx.catalog(), &self.required_toolbelt, &mut copy);
            copy
        });
        let after = stripped.as_ref().unwrap_or(profile);
        let mut gains = Amounts::new();
        for id in skills {
            if let Some(tiers) = self.curves.get(id) {
                let saved = gross_for(
                    ctx,
                    &self.reference,
                    &self.pace_cache,
                    after,
                    &self.training[id],
                    tiers,
                    self.bundled.get(id).copied().unwrap_or_default(),
                    finite,
                    refine,
                );
                if saved.is_finite() && saved.abs() > 1e-9 {
                    gains.insert(id.clone(), saved);
                }
            }
        }
        gains
    }

    fn affordable_gates(&self, ctx: &Context<'_>, levels: &Levels) -> bool {
        let mut hours = 0.;
        for (id, level) in levels {
            if upgrades::excludes_training(ctx.catalog(), &ctx.req.excluded_skills, id)
                || *level > 99
            {
                return false;
            }
            let Some(tiers) = self.curves.get(id) else {
                return false;
            };
            let gap = (standard_xp_for_level(*level) - xp(&ctx.req.profile, id)).max(0.);
            hours += gap / tiers.last().unwrap().pace.rate();
        }
        hours <= ctx.req.setup_hours
    }

    fn prepare(&self, ctx: &Context<'_>, start: &Path, offer: &Offer) -> Result<Path> {
        let mut p = start.clone();
        for op in &offer.ops {
            if let Op::Purchase(order) = op {
                order.claim_pending(ctx, &mut p)?;
            }
        }
        for (skill, &level) in &offer.levels {
            let profile = &p.ledger.profile;
            if profile.skill_level(skill) >= level {
                continue;
            }
            let mut b = self.training[skill].clone();
            b.setup = setup(profile, &b);
            b.stop = StopCondition::TargetLevel {
                skill_id: Some(skill.clone()),
                target_level: level,
            };
            b.guard_hours = Some((ctx.req.setup_hours - p.current_setup_hours()).max(0.));
            if !profile.afk_schedule.is_continuous()
                || matches!(b.target, SkillActionTarget::Hunting { .. })
            {
                b.calibrate(ctx, profile)?;
            }
            let op = Op::Gate {
                skill: skill.clone(),
                level,
                required: false,
                actions: vec![Op::Skill(Box::new(b))],
            };
            p = run_ops(ctx, &p, &[op], SEED)?;
        }
        if let [Op::Guild { skill, rank, .. }] = offer.ops.as_slice() {
            // Already earned on import, or within one real training batch.
            if let Ok(ready) = run_ops(ctx, &p, &offer.ops, SEED) {
                return Ok(ready);
            }
            let mut b = self
                .training
                .get(skill)
                .ok_or_else(|| invalid("No training for this rank"))?
                .clone();
            let op = |b| Op::Guild {
                skill: skill.clone(),
                rank: rank.clone(),
                batch: Some(Box::new(b)),
            };
            let trial = run_ops(ctx, &p, &[op(b.clone())], SEED)?;
            if !p.ledger.profile.afk_schedule.is_continuous()
                || matches!(b.target, SkillActionTarget::Hunting { .. })
            {
                b.calibrate(ctx, &p.ledger.profile)?;
                run_ops(ctx, &p, &[op(b)], SEED)
            } else {
                Ok(trial)
            }
        } else {
            run_ops(ctx, &p, &offer.ops, SEED)
        }
    }
}

struct Detour {
    offers: Vec<usize>,
    path: Path,
    skills: BTreeSet<String>,
    gains: Amounts,
    net: f64,
}

fn order(a: &Detour, b: &Detour) -> std::cmp::Ordering {
    b.net
        .total_cmp(&a.net)
        .then_with(|| a.path.setup_hours.total_cmp(&b.path.setup_hours))
        .then_with(|| a.offers.len().cmp(&b.offers.len()))
        .then_with(|| a.offers.cmp(&b.offers))
}

// Reserve replay slots by family. This lets an immediately available tool
// compete even when many very expensive late-game boosts have a high ceiling.
fn shortlist(mut scores: Vec<(usize, f64)>, offers: &[Offer]) -> Vec<usize> {
    scores.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut by_kind = BTreeMap::new();
    let mut out = vec![];
    for (i, _) in scores {
        let kind = offers[i].kind;
        let count = by_kind.entry(kind).or_insert(0);
        let slots = match kind {
            Kind::Guild => 2,
            Kind::Consumable => 4,
            Kind::Owned | Kind::Astrology => 12,
            Kind::Shop | Kind::Gear => 8,
        };
        if *count < slots {
            *count += 1;
            out.push(i);
        }
    }
    out
}

fn continue_training(ctx: &Context<'_>, prefix: &Path, b: &supplies::Batch) -> Result<Path> {
    let mut b = b.clone();
    let profile = &prefix.ledger.profile;
    b.setup = setup(profile, &b);
    let skill = b.target.skill_id();
    // Preparation may itself train this skill. Stop when the goal is
    // reached instead of finishing an obsolete number of boosted crafts.
    if profile.afk_schedule.is_continuous()
        && let StopCondition::Actions(n) = b.stop
    {
        let remaining = standard_xp_for_level(99) - xp(profile, skill);
        if remaining <= 0. {
            return Err(invalid("Setup already reached 99"));
        }
        if let Some(rate) = pace(ctx, profile, &b.setup, &b.target, SCREEN, SCREEN_SEED)
            && n as f64 * rate.xp >= remaining
        {
            b.stop = StopCondition::TargetLevel {
                skill_id: Some(skill.into()),
                target_level: 99,
            };
        }
    }
    run_ops(ctx, prefix, &[Op::Skill(Box::new(b))], SEED)
}

pub(super) fn compare(
    ctx: &Context<'_>,
    rows: &[RankingCandidate],
    training: &Training,
    gaps: &Amounts,
    search: &mut Search,
    advice: &mut NextAdvice,
    baseline: Option<&(Route, Progress, Vec<Op>)>,
) -> Result<Option<(Route, Progress, UpgradePayback)>> {
    let mut skills: BTreeSet<_> = training.keys().cloned().collect();
    if ctx.catalog().skills.contains_key(ASTROLOGY)
        && !upgrades::excludes_training(ctx.catalog(), &ctx.req.excluded_skills, ASTROLOGY)
    {
        skills.insert(ASTROLOGY.into());
    }
    let mut offers = discover(ctx, &skills);
    ctx.check()?;
    if offers.is_empty() {
        return Ok(None);
    }
    let finish = baseline.and_then(|(route, p, _)| p.finished.then_some(route.hours));
    // The baseline may already train a supplier in the course of making
    // something else. Don't sell a separate Mining grind for XP that will
    // be earned anyway while supplying Smithing.
    let shared = baseline.and_then(|(_, progress, ops)| {
        let Op::Skill(b) = ops.last()? else {
            return None;
        };
        (progress.xp.len() > 1).then_some((b.as_ref(), &progress.xp))
    });
    let bundled = shared.map_or_else(Amounts::new, |(b, gains)| {
        let mut covered = gains.clone();
        covered.remove(b.target.skill_id());
        covered
    });
    let required_toolbelt = required_toolbelt_items(ctx.catalog());
    let mut reference = ctx.req.profile.clone();
    permanent_with_required(ctx.catalog(), &required_toolbelt, &mut reference);
    let curves = curves(ctx, rows, training, &reference);
    let forecast = Forecast {
        training,
        curves,
        bundled,
        required_toolbelt,
        reference,
        pace_cache: std::sync::Mutex::new(rustc_hash::FxHashMap::default()),
    };
    let study = offers
        .iter()
        .filter(|o| o.levels.is_empty())
        .find_map(Offer::study)
        .cloned();
    let current = study
        .as_deref()
        .map_or(0., |id| knowledge_rate(ctx, &ctx.req.profile, id));
    let screened_raw = offers
        .par_iter()
        .enumerate()
        .filter_map(|(i, offer)| {
            if ctx.token.is_cancelled() || !forecast.affordable_gates(ctx, &offer.levels) {
                return None;
            }
            let profile = offer.preview(ctx)?;
            let projected = forecast.savings(
                ctx,
                &profile,
                &offer.skills,
                offer.kind == Kind::Consumable,
                false,
            );
            let faster = if let Some(id) = study.as_deref()
                && current > 0.
                && offer.skills.contains(ASTROLOGY)
                && matches!(offer.kind, Kind::Shop | Kind::Owned | Kind::Gear)
            {
                knowledge_rate(ctx, &profile, id) - current
            } else {
                0.
            };
            // For multi-op gear offers, prune any Op::Equip with non-positive per-skill
            // savings before preparing/comparing, transferring prep from ops[0] onto the
            // first retained Op::Equip when ops[0] is pruned.
            let pruned_offer =
                if matches!(offer.kind, Kind::Owned | Kind::Gear) && offer.ops.len() > 1 {
                    let orig_prep = match offer.ops.first() {
                        Some(Op::Equip(c)) => c.prep.clone(),
                        _ => Vec::new(),
                    };
                    let mut kept_ops = Vec::with_capacity(offer.ops.len());
                    let mut kept_skills = BTreeSet::new();
                    let mut kept_first = false;
                    for (op_idx, op) in offer.ops.iter().enumerate() {
                        if let Op::Equip(c) = op
                            && let UpgradeSetup::Gear { skill_id, .. } = &c.setup
                        {
                            let skill_saved = projected.get(skill_id).copied().unwrap_or(0.0);
                            let helps_study = skill_id == ASTROLOGY && faster > 1e-9;
                            if skill_saved > 1e-9 || helps_study {
                                if op_idx == 0 {
                                    kept_first = true;
                                }
                                kept_skills.insert(skill_id.clone());
                                kept_ops.push(op.clone());
                            }
                        } else {
                            if op_idx == 0 {
                                kept_first = true;
                            }
                            kept_ops.push(op.clone());
                        }
                    }
                    if kept_ops.is_empty() {
                        return None;
                    }
                    if !kept_first
                        && !orig_prep.is_empty()
                        && let Some(Op::Equip(first_c)) = kept_ops.first_mut()
                    {
                        first_c.prep = orig_prep;
                    }
                    let positive_gain: f64 = kept_skills
                        .iter()
                        .filter_map(|sid| projected.get(sid).copied())
                        .filter(|&v| v > 1e-9)
                        .sum();
                    Some((kept_ops, kept_skills, positive_gain))
                } else {
                    None
                };
            let total_gain = pruned_offer
                .as_ref()
                .map_or_else(|| projected.values().sum::<f64>(), |(_, _, g)| *g);
            Some((i, total_gain, faster, pruned_offer))
        })
        .collect::<Vec<_>>();
    ctx.check()?;
    let mut screened = Vec::with_capacity(screened_raw.len());
    for (i, gain, faster, pruned_offer) in screened_raw {
        if let Some((kept_ops, kept_skills, _)) = pruned_offer {
            offers[i].ops = kept_ops;
            offers[i].skills = kept_skills;
        }
        screened.push((i, gain, faster));
    }
    advice.upgrades_checked = screened.len();
    let mut helpers: Vec<_> = screened.iter().copied().filter(|x| x.2 > 1e-9).collect();
    helpers.sort_by(|a, b| b.2.total_cmp(&a.2));
    helpers.truncate(3);
    let mut ids = shortlist(
        screened
            .into_iter()
            .filter_map(|(id, gain, _)| (gain > 1e-9).then_some((id, gain)))
            .collect(),
        &offers,
    );
    let studies: Vec<_> = ids
        .iter()
        .copied()
        .filter(|&i| offers[i].study().is_some())
        .take(4)
        .collect();
    for &(id, ..) in &helpers {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let start = Path::new(ctx.req);
    let prepare = |idx: usize, prev: Option<&Detour>| -> Result<Detour> {
        let offer = &offers[idx];
        let root = prev.map_or(&start, |p| &p.path);
        let path = forecast.prepare(ctx, root, offer)?;
        let mut skills = offer.skills.clone();
        let mut seq = vec![];
        if let Some(before) = prev {
            skills.extend(before.skills.iter().cloned());
            seq.extend(&before.offers);
        }
        seq.push(idx);
        // Re-measure the combined state, rather than adding two gains for
        // the same skill or assuming that the two items use different slots.
        let finite = offer.kind == Kind::Consumable;
        let screen = forecast.savings(ctx, &path.ledger.profile, &skills, finite, false);
        // Confirm every promising single before combining them. Otherwise a
        // lucky early roll can fill the shortlist with pairs that all contain
        // the same ineffective item and displace the better single.
        let affected = screen.keys().cloned().collect();
        let gains = forecast.savings(ctx, &path.ledger.profile, &affected, finite, true);
        let net = gains.values().sum::<f64>() - path.setup_hours;
        Ok(Detour {
            offers: seq,
            path,
            skills,
            gains,
            net,
        })
    };
    let trials: Vec<_> = ids.par_iter().map(|&i| prepare(i, None)).collect();
    let mut detours = vec![];
    for r in trials {
        ctx.check()?;
        search.evaluated += 1;
        if let Ok(d) = r {
            detours.push(d);
        }
    }
    detours.sort_by(order);
    // Try both orders. A tool bought first can accelerate the work needed
    // for a second upgrade. Let replay enforce the limits because two
    // offers can share prerequisite training or purchases.
    let pairable: Vec<_> = detours
        .iter()
        .filter(|d| {
            let kind = offers[d.offers[0]].kind;
            !matches!(kind, Kind::Consumable | Kind::Guild)
        })
        .take(5)
        .collect();
    let mut pairs = vec![];
    for (i, a) in pairable.iter().enumerate() {
        for b in pairable.iter().skip(i + 1) {
            pairs.push((*a, b.offers[0], a.net.max(b.net)));
            pairs.push((*b, a.offers[0], a.net.max(b.net)));
        }
    }
    for a in &detours {
        if !helpers.iter().any(|h| h.0 == a.offers[0]) {
            continue;
        }
        for &id in &studies {
            if pairs
                .iter()
                .any(|(d, i, _)| d.offers == a.offers && *i == id)
            {
                continue;
            }
            let single = detours
                .iter()
                .find(|d| d.offers[0] == id)
                .map_or(0., |d| d.net);
            pairs.push((a, id, a.net.max(single)));
        }
    }
    let trials: Vec<_> = pairs
        .par_iter()
        .map(|(a, id, single)| {
            let pair = prepare(*id, Some(a))?;
            Ok::<_, SimError>((pair, *single))
        })
        .collect();
    drop(pairs);
    for r in trials {
        ctx.check()?;
        search.evaluated += 1;
        if let Ok((d, single)) = r
            && d.net > single + 1e-9
        {
            detours.push(d);
        }
    }
    detours.retain(|d| d.net > 1e-9);
    detours.sort_by(order);
    let mut best = None;
    let mut best_net = 0.;
    for d in detours.into_iter().take(10) {
        let gains = &d.gains;
        ctx.check()?;
        let gross = gains.values().sum::<f64>();
        let mut targets: Vec<_> = gains.iter().filter(|(_, n)| **n > 0.).collect();
        targets.sort_by(|a, b| b.1.total_cmp(a.1));
        for (id, _) in &targets {
            let mut progress = Progress::default();
            let mut mean_setup = 0.;
            let batch = shared
                .filter(|(_, xp)| {
                    xp.contains_key(*id) && offers[d.offers[0]].kind != Kind::Consumable
                })
                .map_or(&training[*id], |(b, _)| b);
            let validation = continue_training(ctx, &d.path, batch)
                .and_then(|p| calibrate(ctx, &p))
                .and_then(|p| {
                    validate_with(ctx, &p, |paths| {
                        progress = Progress::measure(gaps, paths);
                        mean_setup =
                            paths.iter().map(|p| p.setup_hours).sum::<f64>() / paths.len() as f64;
                    })
                });
            let route = match validation {
                Ok(r) => r,
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(_) => continue,
            };
            if !progress.xp.contains_key(*id)
                || finish.is_some_and(|hours| !progress.finished || route.hours >= hours)
            {
                continue;
            }
            let net = gross - mean_setup;
            if net > best_net + 1e-9 {
                best_net = net;
                let payback = UpgradePayback {
                    labels: route.upgrades.clone(),
                    affected_skills: targets.iter().map(|(id, _)| (*id).clone()).collect(),
                    setup_hours: mean_setup,
                    saved_hours: gross,
                    net_hours: net,
                };
                best = Some((route, progress, payback));
            }
            break;
        }
        if best.is_some() && best_net >= d.net - 1e-9 {
            break;
        }
    }
    ctx.check()?;
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gross_for_finite_aligns_baseline_level_so_prereq_training_is_not_credited_to_consumable() {
        const THIEVING: &str = "MelvorBase:Thieving";
        const TARGET: &str = "MelvorBase:Pickpocket";

        let mut catalog = GameCatalog::default();
        catalog.thieving_recipes.insert(
            TARGET.into(),
            mi2_data::ThievingRecipe {
                id: TARGET.into(),
                display_name: "Pickpocket".into(),
                icon: String::new(),
                category: String::new(),
                recipe_type: None,
                base_experience: 40.0,
                base_interval: 2000.0,
                stages: 1,
                damage: 0,
                perception: 50.0,
                base_currency_loot_chance: 0.0,
                currency_reward: None,
                base_common_loot_chance: 0.0,
                common_drop_table: vec![],
                base_rare_loot_chance: 0.0,
                rare_drop_table: vec![],
                completion_drop_table: vec![],
                heist_bonuses: vec![],
                requirements: vec![],
                access_requirements: vec![],
                display_requirements: vec![],
            },
        );

        let mut base_profile = PlayerProfile::default();
        base_profile.set_skill_level(THIEVING, 10);
        let mut after_profile = base_profile.clone();
        after_profile.set_skill_level(THIEVING, 20);

        let req = PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Next {},
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let runner = SimRunner::new(catalog.into(), base_profile.clone());
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let target = SkillActionTarget::Thieving {
            recipe_id: TARGET.into(),
        };
        let batch = supplies::Batch {
            setup: SkillLoadout::default(),
            target: target.clone(),
            stop: StopCondition::Actions(64),
            label: "Pickpocket".into(),
            buffer: None,
            item_statistic: None,
            mastery: None,
            guard_hours: None,
        };

        // Sanity check: Thieving level 20 genuinely has faster XP/h than level 10, so an
        // unaligned baseline would falsely credit that level speedup to a zero-effect consumable.
        let pace_10 = pace(
            &ctx,
            &base_profile,
            &SkillLoadout::default(),
            &target,
            64,
            SCREEN_SEED,
        )
        .expect("pace at level 10");
        let pace_20 = pace(
            &ctx,
            &after_profile,
            &SkillLoadout::default(),
            &target,
            64,
            SCREEN_SEED,
        )
        .expect("pace at level 20");
        assert!(
            pace_20.rate() > pace_10.rate(),
            "test precondition: level 20 pace ({}) must exceed level 10 pace ({})",
            pace_20.rate(),
            pace_10.rate()
        );

        let tiers = vec![Tier {
            level: 10,
            start: xp(&base_profile, THIEVING),
            target,
            pace: pace_10,
        }];
        let pace_cache = PaceCache::default();
        let gross = gross_for(
            &ctx,
            &base_profile,
            &pace_cache,
            &after_profile,
            &batch,
            &tiers,
            0.0,
            true,
            false,
        );
        assert!(
            gross.abs() < 1e-9,
            "gross_for(finite=true) must align baseline skill level to after and return ~0 for an identical loadout; got {gross}"
        );
    }
}
