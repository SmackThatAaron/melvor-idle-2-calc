use super::*;
use mi2_data::acquisition::SourceKind;
use mi2_data::availability::DISABLED_SHOP_PURCHASES;
use mi2_data::requirements::{
    Requirement, RequirementKind, RequirementStatus, evaluate_requirements,
};
use mi2_data::{CurrencyQty, ItemQty, ShopPurchase};

const MAX_OR_PLANS: usize = 32;

#[derive(Clone)]
pub(super) struct Purchase {
    pub(super) label: String,
    pub(super) id: String,
    pub(super) levels: BTreeMap<String, u32>,
    // Claiming an earned bundle is a prerequisite, not a purchased tier.
    // Keep it out of the user's upgrade allowance and share it across tiers.
    claims: BTreeSet<String>,
    steps: Vec<Entry>,
    distraction: Option<String>,
    required: bool,
}

#[derive(Clone)]
enum Entry {
    // Absolute counts let two branches share a prerequisite.
    Shop(String, u32),
    Shortcut(String),
}

impl Entry {
    fn key(&self) -> String {
        match self {
            Self::Shop(id, n) => format!("shop:{id}:{n}"),
            Self::Shortcut(id) => format!("shortcut:{id}"),
        }
    }

    fn owned(&self, profile: &PlayerProfile) -> bool {
        match self {
            Self::Shop(id, n) => profile.shop_purchase_count(id) >= *n,
            Self::Shortcut(id) => profile.agility_shortcuts.contains(id),
        }
    }

    fn apply(&self, profile: &mut PlayerProfile) {
        match self {
            Self::Shop(id, n) => profile.set_shop_purchase(id, *n),
            Self::Shortcut(id) => {
                profile.agility_shortcuts.insert(id.clone());
            }
        }
    }
}

fn allowed(shop: &ShopPurchase, n: u32) -> bool {
    !DISABLED_SHOP_PURCHASES.contains(&shop.id.as_str())
        && (shop.default_buy_limit <= 0 || i64::from(n) <= shop.default_buy_limit)
}

struct Discovery<'a> {
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    limit: usize,
}

fn plan_rank(p: &Purchase) -> (usize, u64) {
    (
        p.steps.len() + p.levels.len(),
        p.levels.values().copied().map(u64::from).sum::<u64>(),
    )
}

fn canonical_key(p: &Purchase) -> (Vec<String>, Vec<(String, u32)>) {
    let mut steps: Vec<String> = p.steps.iter().map(Entry::key).collect();
    steps.extend(p.claims.iter().map(|id| format!("quest:{id}")));
    steps.sort();
    let levels: Vec<(String, u32)> = p.levels.iter().map(|(k, &v)| (k.clone(), v)).collect();
    (steps, levels)
}

fn dominates(a: &Purchase, b: &Purchase) -> bool {
    if a.distraction != b.distraction
        || !a.claims.is_subset(&b.claims)
        || a.steps.len() > b.steps.len()
        || a.levels.len() > b.levels.len()
    {
        return false;
    }
    let b_steps: BTreeSet<String> = b.steps.iter().map(Entry::key).collect();
    a.steps.iter().all(|s| b_steps.contains(&s.key()))
        && a.levels
            .iter()
            .all(|(skill, &lvl)| b.levels.get(skill).is_some_and(|&bl| bl >= lvl))
}

fn prune_plans(mut plans: Vec<Purchase>) -> Vec<Purchase> {
    plans.sort_by(|a, b| {
        plan_rank(a)
            .cmp(&plan_rank(b))
            .then_with(|| canonical_key(a).cmp(&canonical_key(b)))
    });
    let mut kept: Vec<Purchase> = Vec::new();
    for plan in plans {
        if kept.iter().any(|existing| dominates(existing, &plan)) {
            continue;
        }
        kept.retain(|existing| !dominates(&plan, existing));
        kept.push(plan);
        if kept.len() >= MAX_OR_PLANS {
            break;
        }
    }
    kept
}

fn finalize_ids(plans: &mut [Purchase]) {
    if plans.len() <= 1 {
        return;
    }
    for plan in plans {
        let (steps, levels) = canonical_key(plan);
        let mut suffix = String::new();
        for (skill, lvl) in levels {
            suffix.push('|');
            suffix.push_str(&skill);
            suffix.push('=');
            suffix.push_str(&lvl.to_string());
        }
        for step in steps {
            if step != plan.id {
                suffix.push('|');
                suffix.push_str(&step);
            }
        }
        if !suffix.is_empty() {
            plan.id.push_str(&suffix);
        }
    }
}

impl Discovery<'_> {
    fn shop_plans(
        &self,
        plan: Purchase,
        id: &str,
        target: u32,
        stack: &mut Vec<String>,
    ) -> Vec<Purchase> {
        let current = plan
            .steps
            .iter()
            .rev()
            .find_map(|s| match s {
                Entry::Shop(key, n) if key == id => Some(*n),
                _ => None,
            })
            .unwrap_or_else(|| self.profile.shop_purchase_count(id));
        if current >= target {
            return vec![plan];
        }
        let Some(shop) = self.catalog.shop_purchases.get(id) else {
            return Vec::new();
        };
        if !allowed(shop, target)
            || stack.iter().any(|key| key == id)
            || stack.len() + plan.steps.len() >= self.limit
        {
            return Vec::new();
        }
        stack.push(id.to_owned());
        let resolved = self.gate_plans(
            vec![plan],
            &self.catalog.effective_shop_purchase_requirements(shop),
            stack,
        );
        stack.pop();
        let needed = (target - current) as usize;
        let mut out = Vec::new();
        for mut candidate in resolved {
            if needed <= self.limit.saturating_sub(candidate.steps.len()) {
                candidate
                    .steps
                    .extend((current + 1..=target).map(|n| Entry::Shop(id.to_owned(), n)));
                out.push(candidate);
            }
        }
        prune_plans(out)
    }

    fn gate_plans(
        &self,
        mut frontier: Vec<Purchase>,
        mut reqs: &[Requirement],
        stack: &mut Vec<String>,
    ) -> Vec<Purchase> {
        while !reqs.is_empty() && !frontier.is_empty() {
            let len = 1 + reqs[1..].iter().take_while(|r| r.is_or).count();
            let (group, rest) = reqs.split_at(len);
            reqs = rest;
            if evaluate_requirements(group, self.profile, self.catalog).is_unlocked() {
                continue;
            }
            let mut next = Vec::new();
            for plan in frontier {
                for req in group {
                    match &req.kind {
                        RequirementKind::Level { skill_id, level } if *level <= 99 => {
                            let mut trial = plan.clone();
                            let gate = trial.levels.entry(skill_id.clone()).or_default();
                            *gate = (*gate).max(*level);
                            next.push(trial);
                        }
                        RequirementKind::ShopPurchase {
                            purchase_id,
                            amount,
                        } => {
                            next.extend(self.shop_plans(plan.clone(), purchase_id, *amount, stack));
                        }
                        RequirementKind::QuestComplete { quest_id }
                            if self.profile.claimable_quests.contains(quest_id) =>
                        {
                            let mut trial = plan.clone();
                            trial.claims.insert(quest_id.clone());
                            next.push(trial);
                        }
                        _ => continue,
                    }
                }
            }
            frontier = prune_plans(next);
        }
        frontier
    }
}

fn has_instant_source(catalog: &GameCatalog, profile: &PlayerProfile, id: &str) -> bool {
    let is_curr = catalog.currencies.contains_key(id)
        || crate::chain::is_gp_currency(id)
        || id == "MelvorBase:PrayerPoints"
        || profile.owned_pool.currencies.contains_key(id);
    let lookup = if is_curr
        && crate::chain::is_gp_currency(id)
        && catalog.currencies.contains_key("MelvorBase:GoldPieces")
    {
        "MelvorBase:GoldPieces"
    } else {
        id
    };
    let sources = if is_curr {
        catalog
            .acquisition_index
            .sources_for_currency(lookup, profile, true)
    } else {
        catalog
            .acquisition_index
            .planning_sources_for_item(lookup, profile)
    };
    sources.iter().any(|s| {
        (s.status.is_unlocked() && matches!(s.kind, SourceKind::QuestReward { .. }))
            || matches!(
                &s.kind,
                SourceKind::ShopPurchase { .. }
                    | SourceKind::Openable { .. }
                    | SourceKind::BuryItem { .. }
            )
            || matches!(
                &s.kind,
                SourceKind::Recipe { skill_id, .. } if skill_id == "MelvorBase:ItemUpgrade"
            )
    })
}

impl Purchase {
    fn new(label: String, entry: &Entry) -> Self {
        Self {
            label,
            id: entry.key(),
            levels: BTreeMap::new(),
            claims: BTreeSet::new(),
            steps: Vec::new(),
            distraction: None,
            required: false,
        }
    }

    pub(super) fn priority(
        &self,
        ctx: &Context<'_>,
        p: &Path,
        skills: &BTreeSet<String>,
        counters: &BTreeSet<String>,
        area: Option<&str>,
    ) -> Option<f64> {
        let catalog = ctx.catalog();
        let mut score = 0.0;
        let mut available = true;
        let mut needs = Stock::new();
        for entry in &self.steps {
            let costs = match entry {
                Entry::Shop(id, _) => {
                    let shop = catalog.shop_purchases.get(id)?;
                    if let Some(bundle) = &shop.provides.bonuses {
                        // A counter for some other area's penalty cannot improve this fight.
                        let unrelated = area.is_some_and(|area| {
                            !bundle.component.is_empty()
                                && bundle.component.iter().all(|m| {
                                    m.stat.stats_type == "MelvorBase:CombatAreas"
                                        && m.local_context
                                            .as_ref()
                                            .and_then(|o| o.get("Area"))
                                            .and_then(|v| v.as_str())
                                            .is_some_and(|id| id != area)
                                })
                        });
                        if !unrelated {
                            score += skills
                                .iter()
                                .map(|skill| upgrades::scoped_bundle_weight(catalog, bundle, skill))
                                .fold(0., f64::max);
                        }
                    }
                    if counters.contains(id) {
                        score += 0.5;
                    }
                    &shop.costs
                }
                Entry::Shortcut(id) => {
                    if !skills.contains("MelvorBase:Agility") {
                        return None;
                    }
                    score += 0.2;
                    catalog.agility_obstacles.get(id)?.shortcut_costs.as_ref()?
                }
            };
            for (id, n) in costs.items.iter().map(|i| (&i.item_id, i.quantity)).chain(
                costs
                    .currencies
                    .iter()
                    .map(|c| (&c.currency_id, c.quantity)),
            ) {
                let total = needs.entry(id.clone()).or_default();
                *total = total.checked_add_signed(n)?;
                if *total > ctx.balance(&p.ledger.profile, id) {
                    available = false;
                }
            }
        }
        if self.distraction.is_some() && skills.contains("MelvorBase:Thieving") {
            score += 0.2;
        }
        let setup_used = p.current_setup_hours();
        if score <= 0. || setup_used > ctx.req.setup_hours + 1e-9 {
            return None;
        }
        let mut side_skills = 0;
        for (skill, level) in &self.levels {
            if p.ledger.profile.skill_level(skill) >= *level {
                continue;
            }
            if let Goal::Level {
                skill_id,
                level: target,
                ..
            } = &ctx.req.goal
                && skill == skill_id
            {
                if level >= target {
                    return None;
                }
                continue;
            }
            if upgrades::excludes_training(ctx.catalog(), &ctx.req.excluded_skills, skill)
                || setup_used >= ctx.req.setup_hours - 1e-9
            {
                return None;
            }
            side_skills += 1;
        }
        let unowned_steps = self
            .steps
            .iter()
            .filter(|step| !step.owned(&p.ledger.profile))
            .count();
        if side_skills + unowned_steps + p.upgrade_count() > ctx.req.max_upgrades {
            return None;
        }
        if !available
            && setup_used >= ctx.req.setup_hours - 1e-9
            && needs.iter().any(|(id, &qty)| {
                qty > ctx.balance(&p.ledger.profile, id)
                    && !has_instant_source(catalog, &p.ledger.profile, id)
            })
        {
            return None;
        }
        // Priorities only choose which candidates to simulate. A winning route
        // always pays the real costs and uses re-evaluated stats and requirements.
        Some(score * if available { 2. } else { 1. } / (unowned_steps + side_skills).max(1) as f64)
    }

    pub(super) fn unowned_keys(&self, profile: &PlayerProfile) -> Vec<String> {
        self.steps
            .iter()
            .filter(|step| !step.owned(profile))
            .map(Entry::key)
            .collect()
    }

    pub(super) fn preview(&self, profile: &mut PlayerProfile) {
        for id in &self.claims {
            profile.complete_quest(id);
        }
        for step in &self.steps {
            if !step.owned(profile) {
                step.apply(profile);
            }
        }
    }

    pub(super) fn claim_pending(&self, ctx: &Context<'_>, path: &mut Path) -> Result<()> {
        for id in &self.claims {
            ctx.advance(path, &Op::Claim(id.clone()), SEED)?;
        }
        Ok(())
    }
}

/// Reconstruct the *absolute* counters for one method and all its prerequisites.
/// Resolving the group as one order prevents a shared tier being charged twice.
pub(super) fn for_gates_options(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    status: &RequirementStatus,
    required: bool,
    remaining: usize,
) -> Result<Vec<Purchase>> {
    // Required unlocks do not use the optional budget. Guard malformed, unbounded
    // counter requests independently of the user's side-trip limit.
    let d = Discovery {
        catalog,
        profile,
        limit: if required {
            catalog.shop_purchases.len().max(256)
        } else {
            remaining
        },
    };
    let mut orders: Option<Vec<Purchase>> = None;
    for unmet in status.unmet().iter().filter(|r| r.kind == "ShopPurchase") {
        let id = unmet
            .target_id
            .as_deref()
            .ok_or_else(|| invalid(&unmet.description))?;
        let target = unmet.required.unwrap_or(1.).ceil() as u32;
        if profile.shop_purchase_count(id) >= target {
            continue;
        }
        let shop = catalog
            .shop_purchases
            .get(id)
            .ok_or_else(|| invalid(&unmet.description))?;
        let seed_plans = orders.take().unwrap_or_else(|| {
            let mut p = Purchase::new(
                format!("Buy {}", shop.display_name),
                &Entry::Shop(id.into(), target),
            );
            p.required = required;
            vec![p]
        });
        let mut next = Vec::new();
        for plan in seed_plans {
            next.extend(d.shop_plans(plan, id, target, &mut vec![]));
        }
        let pruned = prune_plans(next);
        if pruned.is_empty() {
            let gates = evaluate_requirements(
                &catalog.effective_shop_purchase_requirements(shop),
                profile,
                catalog,
            );
            let why = gates
                .unmet()
                .iter()
                .map(|m| m.description.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(invalid(if why.is_empty() {
                format!(
                    "{} is unavailable or exceeds the upgrade limit",
                    shop.display_name
                )
            } else {
                format!("{} requires {why}", shop.display_name)
            }));
        }
        orders = Some(pruned);
    }
    let mut result = orders.unwrap_or_default();
    finalize_ids(&mut result);
    Ok(result)
}

pub(super) fn discover(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    max_upgrades: usize,
) -> Vec<Purchase> {
    discover_including(catalog, profile, max_upgrades, &BTreeSet::new())
}

/// A rank detour owns the setup budget and pays for exactly one new tier.
/// Keep the inner purchase and any training together on that paid path.
pub(super) fn rank_bonuses(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
) -> Vec<Purchase> {
    let d = Discovery {
        catalog,
        profile,
        limit: 1,
    };
    let mut orders = Vec::new();
    let action = format!("{skill}Action");
    for shop in catalog.shop_purchases.values() {
        let Some(bundle) = &shop.provides.bonuses else {
            continue;
        };
        if !bundle
            .component
            .iter()
            .any(|m| m.stat.stats_type == action && upgrades::beneficial_modifier_value(m) > 0.)
            || upgrades::scoped_bundle_weight(catalog, bundle, skill) <= 0.
        {
            continue;
        }
        let Some(n) = profile.shop_purchase_count(&shop.id).checked_add(1) else {
            continue;
        };
        let mut seed = Purchase::new(
            format!("Buy {}", shop.display_name),
            &Entry::Shop(shop.id.clone(), n),
        );
        seed.required = true;
        // Train side skills when profitable, but let the guild order itself
        // reach the next tier of the skill being trained.
        orders.extend(
            d.shop_plans(seed, &shop.id, n, &mut vec![])
                .into_iter()
                .filter(|o| {
                    o.levels
                        .get(skill)
                        .is_none_or(|&v| v <= profile.skill_level(skill))
                }),
        );
    }
    orders
}

pub(super) fn discover_including(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    max_upgrades: usize,
    counters: &BTreeSet<String>,
) -> Vec<Purchase> {
    let mut out = Vec::new();
    if max_upgrades == 0 {
        return out;
    }
    let d = Discovery {
        catalog,
        profile,
        limit: max_upgrades,
    };
    // Stats derives distraction effects from the linked counter and its
    // own requirements. Never persist an unconditional distraction flag.
    let mut linked = BTreeMap::new();
    for dist in catalog.thieving_distractions.values() {
        if let Some(id) = &dist.linked_shop_purchase
            && profile.shop_purchase_count(id) == 0
            && !profile.thieving_distractions.contains(&dist.id)
        {
            linked.entry(id).or_insert_with(Vec::new).push(dist);
        }
    }
    for shop in catalog.shop_purchases.values() {
        if shop.provides.bonuses.is_none()
            && !linked.contains_key(&shop.id)
            && !counters.contains(&shop.id)
        {
            continue;
        }
        let Some(n) = profile.shop_purchase_count(&shop.id).checked_add(1) else {
            continue;
        };
        let seed = Purchase::new(
            format!("Buy {}", shop.display_name),
            &Entry::Shop(shop.id.clone(), n),
        );
        let mut plans = d.shop_plans(seed, &shop.id, n, &mut vec![]);
        if plans.is_empty() {
            continue;
        }
        if shop.provides.bonuses.is_some() || counters.contains(&shop.id) {
            finalize_ids(&mut plans);
            out.extend(plans);
        } else if let Some(distractions) = linked.get(&shop.id) {
            for dist in distractions {
                let mut candidates = d.gate_plans(plans.clone(), &dist.requirements, &mut vec![]);
                if !candidates.is_empty() {
                    for candidate in &mut candidates {
                        candidate.distraction = Some(dist.id.clone());
                    }
                    finalize_ids(&mut candidates);
                    out.extend(candidates);
                    break;
                }
            }
        }
    }
    for obs in catalog.agility_obstacles.values() {
        if obs.shortcut_costs.is_none() || profile.agility_shortcuts.contains(&obs.id) {
            continue;
        }
        let entry = Entry::Shortcut(obs.id.clone());
        let seed = Purchase::new(format!("Create {} shortcut", obs.display_name), &entry);
        let mut plans: Vec<Purchase> = d
            .gate_plans(vec![seed], &obs.shortcut_requirements, &mut vec![])
            .into_iter()
            .filter_map(|mut plan| {
                (plan.steps.len() < max_upgrades).then(|| {
                    plan.steps.push(entry.clone());
                    plan
                })
            })
            .collect();
        finalize_ids(&mut plans);
        out.extend(plans);
    }
    out
}

pub(super) fn quantities(items: &[ItemQty], currencies: &[CurrencyQty]) -> Result<(Stock, Stock)> {
    fn totals<'a>(rows: impl Iterator<Item = (&'a String, i64)>) -> Result<Stock> {
        let mut result = Stock::new();
        for (id, qty) in rows {
            let total = result.entry(id.clone()).or_default();
            *total = total
                .checked_add_signed(qty)
                .filter(|_| qty >= 0)
                .ok_or_else(|| invalid("Invalid purchase quantity"))?;
        }
        Ok(result)
    }
    Ok((
        totals(items.iter().map(|i| (&i.item_id, i.quantity)))?,
        totals(currencies.iter().map(|c| (&c.currency_id, c.quantity)))?,
    ))
}

/// A missing pen is a prerequisite. An extra pen or faster tier is optional
/// and competes with other upgrades under the same time and count limits.
pub(super) fn invest(
    ctx: &Context<'_>,
    p: &mut Path,
    order: &ranch::Investment,
    required: bool,
    seed: u64,
) -> Result<()> {
    let nested = p.optional_depth > 0;
    let optional = !required || nested;
    let catalog = ctx.catalog();
    let start = p.ledger.steps.len();
    let before = p.ready();
    let mut keys = vec![order.id.clone()];
    if order.count == 2 {
        keys.push(format!("ranch:land:{}", order.land));
    }
    if optional
        && (p.upgrade_count() + keys.len() > ctx.req.max_upgrades
            || keys
                .iter()
                .any(|id| p.upgrades.contains(id) || p.reserved_upgrades.contains(id))
            || upgrades::excludes_training(
                catalog,
                &ctx.req.excluded_skills,
                "MelvorBase:Ranching",
            ))
    {
        return Err(invalid(
            "Ranching construction exceeds the selected setup limits",
        ));
    }
    let (inputs, currencies_spent) = quantities(&order.costs.items, &order.costs.currencies)?;
    let mut needs = inputs.clone();
    needs.extend(currencies_spent.clone());
    if !p.acquiring.insert(order.id.clone()) {
        return Err(invalid("Circular Ranching construction costs"));
    }
    let funded = p.during_setup(optional, before, keys.iter().cloned(), |p| {
        ctx.procure(p, &needs, seed)
    });
    p.acquiring.remove(&order.id);
    funded?;
    let build = p.ledger.steps.len();
    // Check gates against the inventory before paying. The transaction and
    // the new pen only become visible to the next planner operation together.
    order
        .apply(catalog, &mut p.ledger.profile)
        .map_err(invalid)?;
    let step = TimedStep {
        activity_id: order.id.clone(),
        skill_id: "MelvorBase:Ranching".into(),
        label: order.label.clone(),
        setup_key: order.id.clone(),
        actions: order.count as u64,
        inputs,
        currencies_spent,
        complete: true,
        ..Default::default()
    };
    if !p.ledger.apply_timed(catalog, step)? {
        return Err(invalid(format!("Cannot pay for {}", order.label)));
    }
    if order.keeps_animals()
        && let Some(assignment) = p.ledger.profile.ranching.enclosures.get(&order.land)
    {
        p.ledger
            .ranching
            .upgrade_pen(&order.land, &assignment.enclosure_id);
    }
    if optional {
        p.upgrades.extend(keys);
        if !nested {
            p.setup_hours += (p.ready() - before).max(0.);
        }
        if p.upgrade_count() > ctx.req.max_upgrades
            || p.current_setup_hours() > ctx.req.setup_hours + 1e-9
            || p.ledger.steps[start..]
                .iter()
                .any(|s| upgrades::excludes_step(catalog, &ctx.req.excluded_skills, &s.step))
        {
            return Err(invalid(format!(
                "{} exceeds the optional setup limits",
                order.label
            )));
        }
    }
    p.phase(
        build,
        if optional { "Upgrade" } else { "Prepare" },
        order.label.clone(),
    );
    Ok(())
}

pub(super) fn buy(ctx: &Context<'_>, p: &mut Path, c: &Purchase, seed: u64) -> Result<()> {
    let catalog = ctx.catalog();
    let time = p.ready();
    let start = p.ledger.steps.len();
    let phases = p.phases.len();
    let nested = p.optional_depth > 0;
    let optional = !c.required || nested;
    for (i, entry) in c.steps.iter().enumerate() {
        ctx.check()?;
        if entry.owned(&p.ledger.profile) {
            continue;
        }
        let key = entry.key();
        let extra = usize::from(!p.reserved_upgrades.contains(&key));
        if optional
            && (p.upgrades.contains(&key) || p.upgrade_count() + extra > ctx.req.max_upgrades)
        {
            return Err(invalid("Optional upgrade limit reached"));
        }
        let mut step = TimedStep {
            activity_id: key.clone(),
            setup_key: key.clone(),
            actions: 1,
            complete: true,
            ..Default::default()
        };
        let (costs, reqs) = match entry {
            Entry::Shop(id, n) => {
                let shop = catalog
                    .shop_purchases
                    .get(id)
                    .filter(|sp| allowed(sp, *n))
                    .ok_or_else(|| invalid("Unavailable shop purchase"))?;
                if p.ledger.profile.shop_purchase_count(id).checked_add(1) != Some(*n) {
                    return Err(invalid("Missing earlier shop purchase"));
                }
                step.label = format!("Buy {}", shop.display_name);
                step.skill_id = "MelvorBase:Shop".into();
                (step.outputs, step.currencies_gained) =
                    quantities(&shop.provides.items, &shop.provides.currencies)?;
                (
                    &shop.costs,
                    catalog.effective_shop_purchase_requirements(shop),
                )
            }
            Entry::Shortcut(id) => {
                let obs = catalog
                    .agility_obstacles
                    .get(id)
                    .ok_or_else(|| invalid("Missing obstacle"))?;
                step.label = format!("Create {} shortcut", obs.display_name);
                step.skill_id = "MelvorBase:Agility".into();
                (
                    obs.shortcut_costs
                        .as_ref()
                        .ok_or_else(|| invalid("Unavailable shortcut"))?,
                    obs.shortcut_requirements.clone(),
                )
            }
        };
        (step.inputs, step.currencies_spent) = quantities(&costs.items, &costs.currencies)?;
        let mut needs = step.inputs.clone();
        needs.extend(step.currencies_spent.clone());
        if !p.acquiring.insert(key.clone()) {
            return Err(invalid(format!("Circular prerequisite for {}", step.label)));
        }
        let pending: Vec<_> = c.steps[i..]
            .iter()
            .filter(|e| optional && !e.owned(&p.ledger.profile))
            .map(Entry::key)
            .collect();
        let funding = p.during_setup(optional, time, pending, |p| {
            ctx.procure(p, &needs, seed.wrapping_add(i as u64))
        });
        p.acquiring.remove(&key);
        funding.map_err(|e| match e {
            SimError::Cancelled | SimError::UnsafeRoute(_) => e,
            _ => invalid(format!("Cannot fund {}. {e}", step.label)),
        })?;
        if !entry.owned(&p.ledger.profile) {
            if !evaluate_requirements(&reqs, &p.ledger.profile, catalog).is_unlocked()
                || !p.ledger.apply_timed(catalog, step)?
            {
                return Err(invalid(format!("Cannot complete {}", c.label)));
            }
            entry.apply(&mut p.ledger.profile);
        }
        if !optional {
            continue;
        }
        p.upgrades.insert(key);
        let elapsed_setup = if nested {
            p.current_setup_hours()
        } else {
            p.setup_hours + (p.ready() - time).max(0.)
        };
        if p.upgrade_count() > ctx.req.max_upgrades
            || elapsed_setup > ctx.req.setup_hours + 1e-9
            || p.ledger.steps[start..]
                .iter()
                .any(|s| upgrades::excludes_step(ctx.catalog(), &ctx.req.excluded_skills, &s.step))
        {
            return Err(invalid(format!(
                "{} exceeds optional setup limits or uses an excluded skill",
                c.label
            )));
        }
    }
    if let Some(id) = &c.distraction {
        let dist = catalog
            .thieving_distractions
            .get(id)
            .ok_or_else(|| invalid("Missing distraction"))?;
        if !evaluate_requirements(&dist.requirements, &p.ledger.profile, catalog).is_unlocked() {
            return Err(invalid("Distraction requirements unmet"));
        }
    }
    if !optional {
        p.phases.truncate(phases);
        p.phase(start, "Prepare", c.label.clone());
        return Ok(());
    }
    if !nested && p.ledger.steps.len() == start {
        return Err(invalid("Purchase already owned"));
    }
    if !nested {
        p.setup_hours += (p.ready() - time).max(0.);
    }
    p.phases.truncate(phases);
    p.phase(start, "Upgrade", c.label.clone());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{CostBundle, Currency, ShopProvides};

    #[test]
    fn dependent_tiers_charge_each_copy_once_and_recheck_level() {
        let mut catalog = GameCatalog::default();
        let gp = "MelvorBase:GoldPieces";
        catalog.currencies.insert(
            gp.into(),
            Currency {
                id: gp.into(),
                display_name: "Gold".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        for id in ["basic", "advanced"] {
            let kind = if id == "basic" {
                RequirementKind::Level {
                    skill_id: "Fishing".into(),
                    level: 10,
                }
            } else {
                RequirementKind::ShopPurchase {
                    purchase_id: "basic".into(),
                    amount: 2,
                }
            };
            catalog.shop_purchases.insert(
                id.into(),
                ShopPurchase {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    description: None,
                    subcategory: String::new(),
                    allow_bulk_purchase: false,
                    default_buy_limit: if id == "basic" { 2 } else { 1 },
                    requirements: vec![Requirement { kind, is_or: false }],
                    display_requirements: vec![],
                    provides: ShopProvides {
                        bonuses: (id == "advanced").then(Default::default),
                        ..Default::default()
                    },
                    costs: CostBundle {
                        items: vec![ItemQty {
                            item_id: "wood".into(),
                            quantity: 1,
                        }],
                        currencies: vec![CurrencyQty {
                            currency_id: gp.into(),
                            quantity: 5,
                        }],
                    },
                },
            );
        }
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_currency(gp, 15);
        profile.owned_pool.set_bank_quantity("wood", 3);
        assert!(discover(&catalog, &profile, 2).is_empty());
        let plan = discover(&catalog, &profile, 3).pop().unwrap();
        assert_eq!(plan.levels["Fishing"], 10);
        let runner = SimRunner::new(catalog.into(), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Next {},
            max_upgrades: 3,
            setup_hours: 1.,
            excluded_skills: Default::default(),
            deep: false,
        };
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let mut path = Path::new(&req);
        assert!(buy(&ctx, &mut path, &plan, 0).is_err());
        path.ledger.profile.set_skill_level("Fishing", 10);
        buy(&ctx, &mut path, &plan, 0).unwrap();
        assert_eq!(path.upgrades.len(), 3);
        assert_eq!(path.ledger.profile.shop_purchase_count("basic"), 2);
        assert_eq!(path.ledger.profile.shop_purchase_count("advanced"), 1);
        assert_eq!(ctx.balance(&path.ledger.profile, gp), 0);
        assert_eq!(ctx.balance(&path.ledger.profile, "wood"), 0);
        assert!(buy(&ctx, &mut path, &plan, 0).is_err());
        assert_eq!(path.ledger.steps.len(), 3);
    }

    fn test_skill(id: &str) -> mi2_data::Skill {
        mi2_data::Skill {
            id: id.into(),
            display_name: id.rsplit(':').next().unwrap_or(id).into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        }
    }

    fn test_xp_bonus(skill: &str) -> mi2_data::ModifierBundle {
        mi2_data::ModifierBundle {
            component: vec![mi2_data::ComponentModifier {
                stat: mi2_data::StatKey {
                    stats_type: "MelvorBase:Experience".into(),
                    name: "PercentXPGained".into(),
                },
                value: 25.0,
                local_context: Some(serde_json::json!({
                    "Component": { "Entity": skill, "Component": "Experience" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }
    }

    fn test_shop(
        id: &str,
        reqs: Vec<Requirement>,
        bonus: Option<mi2_data::ModifierBundle>,
    ) -> ShopPurchase {
        ShopPurchase {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: reqs,
            display_requirements: vec![],
            provides: ShopProvides {
                bonuses: bonus,
                ..Default::default()
            },
            costs: CostBundle::default(),
        }
    }

    #[test]
    fn or_requirements_enumerate_non_dominated_branches_with_distinct_ids() {
        let mut catalog = GameCatalog::default();
        catalog
            .shop_purchases
            .insert("prereq".into(), test_shop("prereq", vec![], None));
        catalog.shop_purchases.insert(
            "multi".into(),
            test_shop(
                "multi",
                vec![
                    Requirement {
                        kind: RequirementKind::Level {
                            skill_id: "MelvorBase:Mining".into(),
                            level: 20,
                        },
                        is_or: false,
                    },
                    // Dominated by Mining 20; should be pruned.
                    Requirement {
                        kind: RequirementKind::Level {
                            skill_id: "MelvorBase:Mining".into(),
                            level: 40,
                        },
                        is_or: true,
                    },
                    Requirement {
                        kind: RequirementKind::Level {
                            skill_id: "MelvorBase:Smithing".into(),
                            level: 50,
                        },
                        is_or: true,
                    },
                    Requirement {
                        kind: RequirementKind::ShopPurchase {
                            purchase_id: "prereq".into(),
                            amount: 1,
                        },
                        is_or: true,
                    },
                ],
                Some(test_xp_bonus("MelvorBase:Smithing")),
            ),
        );
        let profile = PlayerProfile::default();
        let plans = discover(&catalog, &profile, 3);
        assert_eq!(plans.len(), 3, "expected 3 non-dominated OR branches");
        let ids: BTreeSet<&str> = plans.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        assert!(plans.iter().all(|p| p.id.starts_with("shop:multi:1|")));
        assert!(
            plans
                .iter()
                .any(|p| p.levels.get("MelvorBase:Mining") == Some(&20) && p.steps.len() == 1)
        );
        assert!(
            !plans
                .iter()
                .any(|p| p.levels.get("MelvorBase:Mining") == Some(&40))
        );
        assert!(
            plans
                .iter()
                .any(|p| p.levels.get("MelvorBase:Smithing") == Some(&50) && p.steps.len() == 1)
        );
        assert!(
            plans
                .iter()
                .any(|p| p.levels.is_empty() && p.steps.len() == 2)
        );

        let status = evaluate_requirements(
            &[Requirement {
                kind: RequirementKind::ShopPurchase {
                    purchase_id: "multi".into(),
                    amount: 1,
                },
                is_or: false,
            }],
            &profile,
            &catalog,
        );
        let gate_opts = for_gates_options(&catalog, &profile, &status, false, 3).unwrap();
        assert_eq!(gate_opts.len(), 3);
    }

    fn test_item(id: &str, gp: &str) -> mi2_data::Item {
        mi2_data::Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: gp.into(),
                quantity: 1,
            },
            capabilities: Default::default(),
            bank_tags: vec![],
            ignore_completion: false,
        }
    }

    fn test_mining(id: &str, interval_ms: f64, item_id: &str) -> mi2_data::MiningRecipe {
        mi2_data::MiningRecipe {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            category: Some("MelvorBase:Ore".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: interval_ms,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: item_id.into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        }
    }

    #[test]
    fn priority_respects_exclusions_free_goal_checkpoints_and_zero_setup_hours() {
        let gp = "MelvorBase:GoldPieces";
        let smithing = "MelvorBase:Smithing";
        let mining = "MelvorBase:Mining";
        let woodcutting = "MelvorBase:Woodcutting";
        let mut catalog = GameCatalog::default();
        for sk in [smithing, mining, woodcutting] {
            catalog.skills.insert(sk.into(), test_skill(sk));
        }
        catalog.currencies.insert(
            gp.into(),
            Currency {
                id: gp.into(),
                display_name: "Gold".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        for id in ["test:Token", "test:Ore"] {
            catalog.items.insert(id.into(), test_item(id, gp));
        }
        // Instant shop pack providing test:Token; test:Ore has only a timed gathering source.
        let mut pack = test_shop("test:TokenPack", vec![], None);
        pack.costs.currencies.push(CurrencyQty {
            currency_id: gp.into(),
            quantity: 10,
        });
        pack.provides.items.push(ItemQty {
            item_id: "test:Token".into(),
            quantity: 1,
        });
        catalog.shop_purchases.insert(pack.id.clone(), pack);
        catalog.mining_recipes.insert(
            "test:OreNode".into(),
            test_mining("test:OreNode", 1000.0, "test:Ore"),
        );

        let mut token_upgrade = test_shop(
            "test:TokenUpgrade",
            vec![
                Requirement {
                    kind: RequirementKind::Level {
                        skill_id: mining.into(),
                        level: 20,
                    },
                    is_or: false,
                },
                Requirement {
                    kind: RequirementKind::Level {
                        skill_id: smithing.into(),
                        level: 50,
                    },
                    is_or: true,
                },
                Requirement {
                    kind: RequirementKind::Level {
                        skill_id: woodcutting.into(),
                        level: 20,
                    },
                    is_or: true,
                },
            ],
            Some(test_xp_bonus(smithing)),
        );
        token_upgrade.costs.items.push(ItemQty {
            item_id: "test:Token".into(),
            quantity: 1,
        });
        catalog
            .shop_purchases
            .insert(token_upgrade.id.clone(), token_upgrade);

        let mut ore_upgrade = test_shop("test:OreUpgrade", vec![], Some(test_xp_bonus(smithing)));
        ore_upgrade.costs.items.push(ItemQty {
            item_id: "test:Ore".into(),
            quantity: 1,
        });
        catalog
            .shop_purchases
            .insert(ore_upgrade.id.clone(), ore_upgrade);
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level(smithing, 1);
        profile.set_skill_level(mining, 1);
        profile.set_skill_level(woodcutting, 1);
        profile.owned_pool.set_currency(gp, 10);

        let runner = SimRunner::new(catalog.clone().into(), profile.clone());
        let mut excluded = BTreeSet::new();
        excluded.insert(mining.to_string());
        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: smithing.into(),
                level: 99,
                pin: None,
            },
            max_upgrades: 2,
            setup_hours: 0.0,
            excluded_skills: excluded,
            deep: false,
        };
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let path = Path::new(&req);
        let skills = BTreeSet::from([smithing.to_string()]);
        let empty = BTreeSet::new();

        let plans = discover(&catalog, &profile, 2);
        let mining_branch = plans
            .iter()
            .find(|p| p.id.starts_with("shop:test:TokenUpgrade:1") && p.levels.contains_key(mining))
            .unwrap();
        let checkpoint_branch = plans
            .iter()
            .find(|p| {
                p.id.starts_with("shop:test:TokenUpgrade:1") && p.levels.contains_key(smithing)
            })
            .unwrap();
        let side_branch = plans
            .iter()
            .find(|p| {
                p.id.starts_with("shop:test:TokenUpgrade:1") && p.levels.contains_key(woodcutting)
            })
            .unwrap();
        let ore_plan = plans
            .iter()
            .find(|p| p.id == "shop:test:OreUpgrade:1")
            .unwrap();

        assert!(
            mining_branch
                .priority(&ctx, &path, &skills, &empty, None)
                .is_none()
        );
        assert!(
            side_branch
                .priority(&ctx, &path, &skills, &empty, None)
                .is_none()
        );
        // Goal checkpoint (< 99) + instant shop-pack source is eligible at setup_hours == 0.0.
        assert!(
            checkpoint_branch
                .priority(&ctx, &path, &skills, &empty, None)
                .is_some()
        );
        // Non-instant-only missing item is filtered out at setup_hours == 0.0.
        assert!(
            ore_plan
                .priority(&ctx, &path, &skills, &empty, None)
                .is_none()
        );
    }

    #[test]
    fn required_purchase_overrides_excluded_skills_while_optional_avoids_them() {
        let gp = "MelvorBase:GoldPieces";
        let mining = "MelvorBase:Mining";
        let woodcutting = "MelvorBase:Woodcutting";
        let mut catalog = GameCatalog::default();
        for sk in [mining, woodcutting] {
            catalog.skills.insert(sk.into(), test_skill(sk));
        }
        catalog.currencies.insert(
            gp.into(),
            Currency {
                id: gp.into(),
                display_name: "Gold".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        catalog
            .items
            .insert("test:Shard".into(), test_item("test:Shard", gp));
        // Fast excluded Mining source (1s) vs slower allowed Woodcutting source (3s).
        catalog.mining_recipes.insert(
            "test:FastMine".into(),
            test_mining("test:FastMine", 1000.0, "test:Shard"),
        );
        catalog.woodcutting_recipes.insert(
            "test:SlowTree".into(),
            mi2_data::WoodcuttingRecipe {
                id: "test:SlowTree".into(),
                display_name: "SlowTree".into(),
                icon: String::new(),
                category: Some("MelvorBase:Trees".into()),
                subcategory: None,
                base_experience: 1.0,
                base_interval: 3000.0,
                product: ItemQty {
                    item_id: "test:Shard".into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut shop = test_shop("test:Unlock", vec![], Some(test_xp_bonus(woodcutting)));
        shop.costs.items.push(ItemQty {
            item_id: "test:Shard".into(),
            quantity: 2,
        });
        catalog.shop_purchases.insert(shop.id.clone(), shop);
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level(mining, 1);
        profile.set_skill_level(woodcutting, 1);

        let runner = SimRunner::new(catalog.clone().into(), profile.clone());
        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Next {},
            max_upgrades: 2,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::from([mining.to_string()]),
            deep: false,
        };
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let opt_plan = discover(&catalog, &profile, 2).pop().unwrap();
        let mut opt_path = Path::new(&req);
        buy(&ctx, &mut opt_path, &opt_plan, 0).unwrap();
        assert!(
            opt_path
                .ledger
                .steps
                .iter()
                .any(|s| s.step.skill_id == woodcutting),
            "optional purchase must fall back to allowed Woodcutting source"
        );
        assert!(
            !opt_path
                .ledger
                .steps
                .iter()
                .any(|s| s.step.skill_id == mining),
            "optional purchase must not use excluded Mining source"
        );

        let mut req_plan = opt_plan;
        req_plan.required = true;
        let mut req_path = Path::new(&req);
        buy(&ctx, &mut req_path, &req_plan, 0).unwrap();
        assert!(
            req_path
                .ledger
                .steps
                .iter()
                .any(|s| s.step.skill_id == mining),
            "required setup must still override excluded_skills and pick faster Mining source"
        );
    }

    #[test]
    fn buy_preserves_unsafe_route_error_from_funding_chain() {
        let gp = "MelvorBase:GoldPieces";
        let combat = "MelvorBase:Combat";
        let mut catalog = GameCatalog::default();
        catalog.currencies.insert(
            gp.into(),
            mi2_data::Currency {
                id: gp.into(),
                display_name: "GP".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        catalog.skills.insert(
            combat.into(),
            mi2_data::Skill {
                id: combat.into(),
                display_name: "Combat".into(),
                icon: String::new(),
                category: None,
                is_combat: true,
                requirements: vec![],
            },
        );
        catalog
            .items
            .insert("test:Trophy".into(), test_item("test:Trophy", gp));
        catalog.attacks.insert(
            "test:Oneshot".into(),
            mi2_data::Attack {
                id: "test:Oneshot".into(),
                display_name: "Oneshot".into(),
                damage_type: Some("MelvorBase:Normal".into()),
                hits: vec![serde_json::json!({
                    "Count": 1,
                    "Interval": 1,
                    "Damage": [{
                        "Character": "Attacker",
                        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 99_999 } }
                    }]
                })],
                is_avoidable: false,
                pre_hit_effects: vec![],
                on_hit_effects: vec![],
            },
        );
        catalog.enemies.insert(
            "test:Deadly".into(),
            mi2_data::Enemy {
                id: "test:Deadly".into(),
                display_name: "Deadly".into(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 1000)]),
                stats: mi2_data::CombatStatsBlock {
                    stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 1000.0)]),
                    ..Default::default()
                },
                damage_type: None,
                element: None,
                stances: vec![],
                drops: mi2_data::DropPool {
                    fixed_items: vec![mi2_data::ItemRange {
                        item_id: "test:Trophy".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                    }],
                    ..Default::default()
                },
                attacks: vec![mi2_data::AttackChance {
                    attack_id: "test:Oneshot".into(),
                    chance: 1.0,
                }],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.combat_areas.insert(
            "test:Arena".into(),
            mi2_data::CombatArea {
                id: "test:Arena".into(),
                display_name: "Arena".into(),
                icon: String::new(),
                category: "MelvorBase:Combat".into(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["test:Deadly".into()],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut shop = test_shop("test:UnsafeUnlock", vec![], None);
        shop.costs.items.push(ItemQty {
            item_id: "test:Trophy".into(),
            quantity: 1,
        });
        catalog.shop_purchases.insert(shop.id.clone(), shop);
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Hitpoints", 10);
        let runner = SimRunner::new(catalog.clone().into(), profile.clone());
        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Item {
                item_id: "test:Trophy".into(),
                quantity: 1,
                final_bank: false,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let plan = Purchase {
            id: "shop:test:UnsafeUnlock".into(),
            label: "UnsafeUnlock".into(),
            levels: BTreeMap::new(),
            claims: BTreeSet::new(),
            steps: vec![Entry::Shop("test:UnsafeUnlock".into(), 1)],
            distraction: None,
            required: false,
        };
        let mut path = Path::new(&req);
        let err = buy(&ctx, &mut path, &plan, 0).expect_err("fatal funding must fail");
        assert!(
            matches!(err, SimError::UnsafeRoute(_)),
            "expected SimError::UnsafeRoute, got {err:?}"
        );
    }
}
