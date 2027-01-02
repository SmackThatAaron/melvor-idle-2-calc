//! Price a task's expected input batch, once, at the current bank state.
//! Keep hunting setup and procurement separate from the successful-catch rate.
use super::*;
use crate::chain::{is_gp_currency, remaining_shop_purchases, shop_purchase_yield};
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, currency_balance_key};
use rustc_hash::FxHashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

#[derive(Debug, Clone, Default)]
pub(super) struct Inputs {
    pub per_hour: BTreeMap<String, f64>,
    pub ranch_start: Option<f64>,
    // A tool or ingredient kept by preservation is a startup requirement
    // even for a batch with no net consumption. Do not multiply it by hours.
    pub minimum: Stock,
    pub reserve: BTreeMap<String, f64>,
    pub clean: f64,
    pub baited: f64,
    pub species: BTreeMap<String, f64>,
    pub(super) qualified: Option<(crate::skills::hunting::Catches, f64)>,
}

impl Inputs {
    pub(super) fn require_potion(&mut self, setup: Option<&SkillLoadout>) {
        // Even a pilot with no consumption proc needs one bottle to activate.
        if let Some(potion) = setup
            .and_then(|lo| lo.potion.as_ref())
            .filter(|p| p.enabled && p.depletion_mode == DepletionMode::SelfSustain)
        {
            self.per_hour.entry(potion.item_id.clone()).or_default();
            self.minimum.entry(potion.item_id.clone()).or_insert(1);
        }
    }

    pub fn from_trial(
        res: &SkillTrialOutcome,
        loadout: Option<&SkillLoadout>,
        include_all_consumables: bool,
        hazardous: bool,
        hours: f64,
    ) -> Self {
        let rates = |m: &BTreeMap<String, u64>| {
            m.iter()
                .map(|(k, &v)| (k.clone(), v as f64 / hours))
                .collect()
        };
        let mut per_hour: BTreeMap<_, _> = rates(&res.ingredients_consumed);
        per_hour.extend(rates(&res.currency_spent));
        let self_sustain_ids: BTreeSet<&str> = if !include_all_consumables && let Some(lo) = loadout
        {
            lo.bait
                .iter()
                .chain(&lo.potion)
                .chain(&lo.trap)
                .chain(lo.food.iter().filter(|_| !hazardous))
                .chain(lo.extra_consumables.values())
                .filter(|s| s.enabled && s.depletion_mode == DepletionMode::SelfSustain)
                .map(|s| s.item_id.as_str())
                .collect()
        } else {
            BTreeSet::new()
        };
        if include_all_consumables || !self_sustain_ids.is_empty() {
            for (id, &n) in &res.consumables_consumed {
                if include_all_consumables || self_sustain_ids.contains(id.as_str()) {
                    *per_hour.entry(id.clone()).or_default() += n as f64 / hours;
                }
            }
        }
        let mut minimum = Stock::new();
        let mut reserve = BTreeMap::new();
        for (id, &peak) in &res.preserved_cost_peaks {
            per_hour.entry(id.clone()).or_default();
            let (spent, set) = if let Some(saved) = res.preserved_items.get(id) {
                let spent = res.ingredients_consumed.get(id).copied().unwrap_or(0);
                (
                    spent,
                    spent
                        .saturating_add(*saved)
                        .div_ceil(res.actions_completed.max(1)),
                )
            } else {
                // An unfinished artisan step reserves an entire ingredient
                // set without rolling preservation or paying for that step.
                let spent = res
                    .ingredients_consumed
                    .get(id)
                    .or_else(|| res.currency_spent.get(id))
                    .copied()
                    .unwrap_or(0);
                (spent, peak.saturating_sub(spent))
            };
            minimum.insert(id.clone(), set);
            reserve.insert(id.clone(), peak.saturating_sub(spent) as f64);
        }
        if include_all_consumables || !self_sustain_ids.is_empty() {
            for (id, &peak) in &res.preserved_consumable_peaks {
                if include_all_consumables || self_sustain_ids.contains(id.as_str()) {
                    let spent = res.consumables_consumed.get(id).copied().unwrap_or(0);
                    per_hour.entry(id.clone()).or_default();
                    minimum.insert(id.clone(), 1);
                    reserve.insert(id.clone(), peak.saturating_sub(spent) as f64);
                }
            }
        }
        Self {
            per_hour,
            minimum,
            reserve,
            clean: res.hunting_traps_without_fail as f64 / hours,
            baited: res.hunting_traps_with_bait as f64 / hours,
            species: rates(&res.hunting_traps_by_species),
            qualified: (res.skill_id == "MelvorBase:Hunting")
                .then(|| (res.hunting_catches.clone(), hours)),
            ranch_start: None,
        }
    }

    fn quantities(&self, id: &str, rate: f64, hours: f64) -> (u64, u64) {
        if hours <= 0.0 {
            return (0, 0);
        }
        let use_estimate = rate * hours;
        let spent = (use_estimate - 1e-8).ceil() as u64;
        let needed =
            (use_estimate + self.reserve.get(id).copied().unwrap_or(0.) - 1e-8).ceil() as u64;
        let required = needed.max(self.minimum.get(id).copied().unwrap_or(0));
        (required, required.saturating_sub(spent))
    }

    pub fn catches(&self, goal: &serde_json::Value, all: f64) -> f64 {
        let species = goal_str(goal, "Species");
        let clean = goal_bool(goal, "WithoutFail");
        let bait = goal_bool(goal, "UsingBait");
        if (species.is_some() && (clean || bait)) || (clean && bait) {
            return self.qualified.as_ref().map_or(0., |(c, hours)| {
                c.qualifying(species, clean, bait) as f64 / hours
            });
        }
        if let Some(id) = goal_str(goal, "Species") {
            self.species.get(id).copied().unwrap_or_default()
        } else if goal_bool(goal, "WithoutFail") {
            self.clean
        } else if goal_bool(goal, "UsingBait") {
            self.baited
        } else {
            all
        }
    }
}

pub(crate) fn hunting_kit_name(catalog: &GameCatalog, kit: &SkillLoadout) -> String {
    let mut name = match kit
        .trap
        .as_ref()
        .filter(|slot| slot.enabled && !kit.trapless_enabled)
    {
        Some(trap) => item_name(catalog, &trap.item_id),
        None => "Trapless".to_owned(),
    };
    if let Some(bait) = kit.bait.as_ref().filter(|slot| slot.enabled) {
        name.push_str(" · ");
        name.push_str(&item_name(catalog, &bait.item_id));
    }
    name
}

pub(crate) fn hunting_setups(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    animal: &mi2_data::HuntingAnimal,
) -> Vec<(String, SkillLoadout)> {
    hunting_setups_with_preview(catalog, profile, animal, false)
}

pub(crate) fn hunting_setups_with_preview(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    animal: &mi2_data::HuntingAnimal,
    preview: bool,
) -> Vec<(String, SkillLoadout)> {
    let mut variants = vec![];
    let base = profile.loadout_for_skill("MelvorBase:Hunting");
    let mut add = |trap: Option<&str>| {
        let mut lo = base.clone();
        let slot = |id: &str| ConsumableSlotConfig::new(id, DepletionMode::SelfSustain);
        lo.trapless_enabled = trap.is_none();
        lo.trap = trap.map(slot);
        lo.bait = None;
        variants.push((hunting_kit_name(catalog, &lo), lo.clone()));
        if let Some(bait) = animal.preferred_bait.as_deref() {
            lo.bait = Some(slot(bait));
            variants.push((hunting_kit_name(catalog, &lo), lo));
        }
    };
    if animal.trap_type.is_none()
        || (animal.enable_trapless
            && (preview
                || evaluate_requirements(&animal.trapless_requirements, profile, catalog)
                    .is_unlocked()))
    {
        add(None);
    }
    if let Some(kind) = &animal.trap_type {
        for (id, item) in &catalog.items {
            if item
                .capabilities
                .hunting_trap
                .as_ref()
                .is_some_and(|t| &t.trap_type == kind)
            {
                add(Some(id));
            }
        }
    }
    variants
}

type Stock = BTreeMap<String, u64>;

// Supplier forecasts carry only charges that already exist. A random
// observation cannot grant a new bonus to a later ingredient.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SupplierCharge {
    Astrology(String),
    RareTicks(String),
}

impl SupplierCharge {
    fn debit(event: &crate::skills::BonusUpdate) -> Option<(Self, u64)> {
        use crate::skills::BonusUpdate;
        match event {
            BonusUpdate::AstrologySpent(id, n) => {
                Some((Self::Astrology(id.clone()), (*n).max(0) as u64))
            }
            BonusUpdate::RareTicks(skill, n) => Some((Self::RareTicks(skill.clone()), *n)),
            BonusUpdate::Observed(..) | BonusUpdate::Pending(_) => None,
        }
    }

    fn spend(&self, profile: &mut PlayerProfile, n: u64) {
        use crate::skills::BonusUpdate;
        match self {
            Self::Astrology(id) => {
                BonusUpdate::AstrologySpent(id.clone(), n.min(i64::MAX as u64) as i64)
            }
            Self::RareTicks(skill) => BonusUpdate::RareTicks(skill.clone(), n),
        }
        .apply(profile);
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Bill {
    pub training: Option<std::sync::Arc<training::Work>>,
    // None disables treats. An empty set uses only existing bank stock.
    pub supplied_treats: Option<BTreeSet<String>>,
    pub(super) pens: Option<super::ranching::Pens>,
    pub parallel_pen: bool,
    pub passive_result: Option<std::sync::Arc<PassiveTrialOutcome>>,
    pub needs: Stock,
    pub setup: Option<SkillLoadout>,
    pub actions: f64,
    // Retain the unrounded consumption rate for a self-supplied level order.
    pub(crate) bridge_xp_per_input: f64,
    pub active_hours: f64,
    pub hours: f64,
    // Changes from producing supplies are separate from the root action.
    // Linked tasks carry cumulative bills, so credit only their differences.
    pub(super) supplier_xp: BTreeMap<String, f64>,
    pub(super) supplier_journals: BTreeMap<String, f64>,
    pub(super) supplier_charges: BTreeMap<SupplierCharge, u64>,
    pub(super) supplier_levels: BTreeMap<String, u32>,
    pub(super) supplier_journal_levels: BTreeMap<String, u32>,
    pub(super) passive_tail: f64,
    // Only simple roots with known slots may share their growing time.
    pub(super) growth_slots: BTreeSet<String>,
    pub(super) growth_inputs: BTreeSet<String>,
    // A new plot saves no time while another ingredient is still running.
    pub(crate) overlapped_hours: BTreeMap<String, f64>,
    pub(super) independent_inputs: Option<BTreeSet<String>>,
    pub stock: Stock,
    pub returned: Stock,
    pub purchases: Stock,
    pub detail: Vec<String>,
    pub bank_inputs: Vec<MasteryBankInput>,
    pub carryover_inputs: Vec<MasteryBankInput>,
    pub(super) direct_carryover: Stock,
    pub prep_steps: Vec<MasteryPrepStep>,
    pub journal: Option<(String, f64)>,
}

fn entity_name(catalog: &GameCatalog, id: &str) -> String {
    catalog
        .currencies
        .get(id)
        .map(|c| c.display_name.clone())
        .unwrap_or_else(|| item_name(catalog, id))
}

fn entity_icon(catalog: &GameCatalog, id: &str) -> String {
    catalog
        .currencies
        .get(id)
        .map(|c| c.icon.clone())
        .or_else(|| catalog.items.get(id).map(|i| i.icon.clone()))
        .unwrap_or_default()
}

fn prep_step_kind(source: &mi2_data::acquisition::SourceKind) -> &'static str {
    use mi2_data::acquisition::SourceKind;
    match source {
        SourceKind::UseBankStock
        | SourceKind::QuestReward { .. }
        | SourceKind::MasteryGuildReward { .. } => "bank",
        SourceKind::ShopPurchase { .. } => "shop",
        SourceKind::Passive { .. } => "passive",
        SourceKind::CombatDrop { .. }
        | SourceKind::DungeonReward { .. }
        | SourceKind::CombatAreaReward { .. }
        | SourceKind::SlayerMaster { .. } => "combat",
        SourceKind::Recipe { skill_id, .. } | SourceKind::Gathering { skill_id, .. }
            if skill_id == "MelvorBase:Cooking" =>
        {
            "cook"
        }
        SourceKind::Recipe { .. } | SourceKind::RewardMode { .. } => "craft",
        SourceKind::Gathering { .. }
        | SourceKind::Openable { .. }
        | SourceKind::BuryItem { .. }
        | SourceKind::SellItem { .. }
        | SourceKind::AgilityReward { .. } => "gather",
    }
}

fn prep_step_key(step: &MasteryPrepStep) -> (&str, &str, &str, u8, Option<&str>) {
    (
        step.item_id.as_str(),
        step.source_label.as_str(),
        step.kind.as_str(),
        step.depth,
        step.parent_item_id.as_deref(),
    )
}

fn merge_prep_steps(dest: &mut Vec<MasteryPrepStep>, incoming: Vec<MasteryPrepStep>) {
    for step in incoming {
        if let Some(existing) = dest
            .iter_mut()
            .find(|cur| prep_step_key(cur) == prep_step_key(&step))
        {
            existing.qty_needed = existing.qty_needed.saturating_add(step.qty_needed);
            existing.qty_from_bank = existing.qty_from_bank.saturating_add(step.qty_from_bank);
            existing.qty_to_produce = existing.qty_to_produce.saturating_add(step.qty_to_produce);
            existing.hours += step.hours;
            existing.gp_cost += step.gp_cost;
            existing.is_passive |= step.is_passive;
        } else {
            dest.push(step);
        }
    }
}

fn collect_prep_steps(
    catalog: &GameCatalog,
    plan: &crate::chain::ResolvedDagPlan,
    sample: &crate::chain::ChainTrialSample,
    scale_factor: f64,
) -> Vec<MasteryPrepStep> {
    use mi2_data::acquisition::SourceKind;
    struct Ctx<'a> {
        catalog: &'a GameCatalog,
        plan: &'a crate::chain::ResolvedDagPlan,
        sample: &'a crate::chain::ChainTrialSample,
        scale_factor: f64,
    }
    fn visit(
        ctx: &Ctx<'_>,
        node_idx: usize,
        depth: u8,
        parent: Option<(&str, &str)>,
        visited: &mut [bool],
        out: &mut Vec<MasteryPrepStep>,
    ) {
        let Ctx {
            catalog,
            plan,
            sample,
            scale_factor,
        } = *ctx;
        if node_idx >= plan.nodes.len()
            || node_idx >= sample.node_samples.len()
            || visited[node_idx]
        {
            return;
        }
        visited[node_idx] = true;
        let node = &plan.nodes[node_idx];
        let result = &sample.node_samples[node_idx];
        let qty_needed = (result.qty_demanded * scale_factor).round().max(0.0) as u64;
        let qty_from_bank = (result.qty_from_bank * scale_factor).round().max(0.0) as u64;
        let qty_to_produce =
            ((result.qty_produced - result.qty_from_bank - result.qty_from_side_drops).max(0.0)
                * scale_factor)
                .round()
                .max(0.0) as u64;
        let hours = result.active_hours.max(result.passive_wall_hours) * scale_factor;
        let gp_cost = result.direct_gp_cost * scale_factor;
        let is_bank = matches!(node.source_kind, SourceKind::UseBankStock);
        let is_bank_only_leaf = is_bank
            || (depth > 0
                && qty_to_produce == 0
                && hours <= 0.0
                && gp_cost <= 0.0
                && qty_from_bank > 0);
        let should_emit = qty_to_produce > 0 || qty_from_bank > 0 || hours > 0.0 || gp_cost > 0.0;
        let label = entity_name(catalog, &node.item_id);
        if should_emit {
            let skill_name = node.skill_id.as_deref().map(|sid| {
                catalog
                    .skills
                    .get(sid)
                    .map_or_else(|| short_id(sid).to_string(), |s| s.display_name.clone())
            });
            let target = if node.is_currency {
                Some(ChainTarget::Currency {
                    currency_id: node.item_id.clone(),
                })
            } else if catalog.items.contains_key(&node.item_id) {
                Some(ChainTarget::Item {
                    item_id: node.item_id.clone(),
                })
            } else {
                None
            };
            let source_label = if is_bank_only_leaf {
                format!("{label} (from bank)")
            } else if node.source_label.trim().is_empty() {
                label.clone()
            } else {
                node.source_label.clone()
            };
            out.push(MasteryPrepStep {
                item_id: node.item_id.clone(),
                item_name: label.clone(),
                icon: entity_icon(catalog, &node.item_id),
                source_label,
                skill_id: node.skill_id.clone(),
                skill_name,
                kind: if is_bank_only_leaf {
                    "bank".to_string()
                } else {
                    prep_step_kind(&node.source_kind).to_string()
                },
                qty_needed,
                qty_from_bank,
                qty_to_produce,
                hours,
                is_passive: result.passive_wall_hours > result.active_hours
                    || matches!(node.source_kind, SourceKind::Passive { .. }),
                gp_cost,
                depth,
                parent_item_id: parent.map(|(id, _)| id.to_owned()),
                parent_item_name: parent.map(|(_, name)| name.to_owned()),
                target,
            });
        }
        let next_depth = depth.saturating_add(1);
        for &child_idx in &node.children {
            visit(
                ctx,
                child_idx,
                next_depth,
                Some((&node.item_id, &label)),
                visited,
                out,
            );
        }
    }
    let mut visited = vec![false; plan.nodes.len()];
    let mut out = Vec::new();
    let ctx = Ctx {
        catalog,
        plan,
        sample,
        scale_factor,
    };
    visit(&ctx, plan.root_idx, 0, None, &mut visited, &mut out);
    out
}

pub(crate) struct SupplierLevels<'a> {
    pub(super) skills: BTreeMap<&'a str, u32>,
    journals: BTreeMap<String, u32>,
}

impl SupplierLevels<'_> {
    pub(crate) fn diverged(&self, profile: &PlayerProfile) -> bool {
        self.skills
            .iter()
            .any(|(id, &lv)| profile.skill_level(id) != lv)
            || self.journals.iter().any(|(id, &lv)| {
                profile
                    .hunting_journal
                    .get(id)
                    .map_or(1, |entry| entry.journal_level.max(1))
                    != lv
            })
            || profile
                .hunting_journal
                .iter()
                .any(|(id, entry)| entry.journal_level > 1 && !self.journals.contains_key(id))
    }
}

impl Bill {
    pub(crate) fn direct_ingredient(&self, skill: &str) -> Option<&MasteryPrepStep> {
        let mut steps = self
            .prep_steps
            .iter()
            .filter(|step| step.skill_id.as_deref() == Some(skill) && step.qty_to_produce > 0);
        let step = steps.next()?;
        // An aggregate XP quote cannot distinguish two same-skill suppliers.
        (step.depth == 0
            && step.kind == "craft"
            && steps.next().is_none()
            && self.needs.contains_key(&step.item_id))
        .then_some(step)
    }

    pub(crate) fn supplier_xp_for(&self, skill: &str) -> f64 {
        self.supplier_xp.get(skill).copied().unwrap_or_default()
    }

    pub fn subtract_breakdown(&mut self, previous: &Self) {
        for (id, hours) in &mut self.overlapped_hours {
            *hours = (*hours
                - previous
                    .overlapped_hours
                    .get(id)
                    .copied()
                    .unwrap_or_default())
            .max(0.);
        }
        for prev in &previous.bank_inputs {
            let mut rem_needed = prev.qty_needed;
            let mut rem_from_bank = prev.qty_from_bank;
            for cur in &mut self.bank_inputs {
                if cur.item_id != prev.item_id || (rem_needed == 0 && rem_from_bank == 0) {
                    continue;
                }
                let dn = cur.qty_needed.min(rem_needed);
                cur.qty_needed -= dn;
                rem_needed -= dn;
                let db = cur.qty_from_bank.min(rem_from_bank);
                cur.qty_from_bank -= db;
                rem_from_bank -= db;
            }
        }
        self.bank_inputs.retain(|entry| entry.qty_from_bank > 0);
        struct Rem {
            needed: u64,
            from_bank: u64,
            to_produce: u64,
            hours: f64,
            gp: f64,
        }
        impl Rem {
            fn has_any(&self) -> bool {
                self.needed > 0
                    || self.from_bank > 0
                    || self.to_produce > 0
                    || self.hours > 1e-12
                    || self.gp > 1e-12
            }
            fn deduct_from(&mut self, cur: &mut MasteryPrepStep) {
                let dn = cur.qty_needed.min(self.needed);
                cur.qty_needed -= dn;
                self.needed -= dn;
                let db = cur.qty_from_bank.min(self.from_bank);
                cur.qty_from_bank -= db;
                self.from_bank -= db;
                let dp = cur.qty_to_produce.min(self.to_produce);
                cur.qty_to_produce -= dp;
                self.to_produce -= dp;
                let dh = cur.hours.min(self.hours).max(0.0);
                cur.hours = (cur.hours - dh).max(0.0);
                self.hours = (self.hours - dh).max(0.0);
                let dg = cur.gp_cost.min(self.gp).max(0.0);
                cur.gp_cost = (cur.gp_cost - dg).max(0.0);
                self.gp = (self.gp - dg).max(0.0);
            }
        }
        for prev in &previous.prep_steps {
            let mut rem = Rem {
                needed: prev.qty_needed,
                from_bank: prev.qty_from_bank,
                to_produce: prev.qty_to_produce,
                hours: prev.hours,
                gp: prev.gp_cost,
            };
            for pass in 0..3 {
                if !rem.has_any() {
                    break;
                }
                for cur in &mut self.prep_steps {
                    if !rem.has_any() {
                        break;
                    }
                    let matches = match pass {
                        0 => prep_step_key(cur) == prep_step_key(prev),
                        1 => {
                            cur.item_id == prev.item_id
                                && cur.depth == prev.depth
                                && cur.parent_item_id == prev.parent_item_id
                        }
                        _ => cur.item_id == prev.item_id,
                    };
                    if matches {
                        rem.deduct_from(cur);
                    }
                }
            }
        }
        self.prep_steps.retain(|entry| {
            entry.qty_to_produce > 0
                || entry.qty_from_bank > 0
                || entry.hours > 1e-9
                || entry.gp_cost > 1e-9
        });
    }
    /// Captures finite equipment costs on the activities used to make
    /// supplies. A self-sustained input already has its own funded node.
    fn charge_active_consumables(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        funded: &BTreeSet<String>,
        consumed: &BTreeMap<String, f64>,
    ) {
        for (id, &qty) in consumed {
            if funded.contains(id) || qty <= 0. {
                continue;
            }
            let finite = if id == "MelvorBase:PrayerPoints" {
                loadout.prayer_depletion_mode == DepletionMode::Deplete
            } else {
                crate::chain::is_deplete_consumable_on_loadout_with_unlocks(
                    catalog,
                    Some(profile),
                    loadout,
                    id,
                    false,
                )
            };
            if finite {
                let stock = self.stock.entry(id.clone()).or_default();
                *stock = stock.saturating_add(qty.round() as u64);
            }
        }
    }

    pub(super) fn remember_supplier_levels(&mut self, profile: &PlayerProfile, target: &str) {
        self.supplier_journal_levels = self
            .supplier_journals
            .keys()
            .map(|id| {
                (
                    id.clone(),
                    profile
                        .hunting_journal
                        .get(id)
                        .map_or(1, |entry| entry.journal_level.max(1)),
                )
            })
            .collect();
        self.supplier_levels = self
            .supplier_xp
            .iter()
            .filter(|(s, xp)| s.as_str() != target && **xp > 0.)
            .map(|(s, _)| (s.clone(), profile.skill_level(s)))
            .collect();
    }

    /// Start with the opening levels to detect unexpected restocks too.
    /// A later row replaces only the skills it actually projected.
    pub(crate) fn expected_supplier_levels<'a>(
        catalog: &'a GameCatalog,
        before: &PlayerProfile,
        target: &str,
        bills: impl IntoIterator<Item = &'a Self>,
    ) -> SupplierLevels<'a> {
        let mut journals: BTreeMap<_, _> = before
            .hunting_journal
            .iter()
            .map(|(id, entry)| (id.clone(), entry.journal_level.max(1)))
            .collect();
        let mut skills = catalog
            .skills
            .keys()
            .filter(|s| s.as_str() != target)
            .map(|s| (s.as_str(), before.skill_level(s)))
            .collect::<BTreeMap<_, _>>();
        for bill in bills {
            journals.extend(bill.supplier_journal_levels.clone());
            skills.extend(
                bill.supplier_levels
                    .iter()
                    .map(|(s, level)| (s.as_str(), *level)),
            );
        }
        SupplierLevels { skills, journals }
    }

    pub(super) fn project_suppliers(
        &self,
        profile: &mut PlayerProfile,
        previous: &Self,
        target: &str,
    ) -> bool {
        let mut unlocked = false;
        for (animal, &gain) in &self.supplier_journals {
            let delta = gain
                - previous
                    .supplier_journals
                    .get(animal)
                    .copied()
                    .unwrap_or_default();
            unlocked |= crate::skills::hunting::credit_journal(profile, animal, delta);
        }
        for (skill, &gain) in &self.supplier_xp {
            if skill == target {
                continue;
            }
            let delta = gain - previous.supplier_xp.get(skill).copied().unwrap_or_default();
            if !delta.is_finite() || delta <= 0. {
                continue;
            }
            let level = profile.skill_level(skill);
            let xp = profile
                .skills
                .get(skill)
                .map_or(0., |s| s.xp)
                .max(standard_xp_for_level(level))
                + delta;
            let next = standard_level_from_xp(xp, MAX_LIVE_SKILL_LEVEL).max(level);
            unlocked |= next != level;
            profile.set_skill_progress(skill, next, xp);
        }
        unlocked
    }

    pub fn commit(&self, catalog: &GameCatalog, profile: &mut PlayerProfile, previous: &Self) {
        for (charge, &total) in &self.supplier_charges {
            let prior = previous
                .supplier_charges
                .get(charge)
                .copied()
                .unwrap_or_default();
            if total > prior {
                charge.spend(profile, total - prior);
            }
        }
        for (id, count) in &self.purchases {
            let delta = count.saturating_sub(previous.purchases.get(id).copied().unwrap_or(0));
            let purchased = profile.shop_purchases.entry(id.clone()).or_default();
            *purchased = purchased.saturating_add(u32::try_from(delta).unwrap_or(u32::MAX));
        }
        if let Some((animal, xp)) = &self.journal {
            let prev = previous
                .journal
                .as_ref()
                .filter(|(id, _)| id == animal)
                .map_or(0.0, |(_, v)| *v);
            crate::skills::hunting::credit_journal(profile, animal, xp - prev);
        }
        let mut touched = self
            .stock
            .keys()
            .chain(self.returned.keys())
            .collect::<BTreeSet<_>>();
        touched.extend(previous.returned.keys());
        for id in touched {
            // Linked milestones quote cumulative needs. Charge only the net
            // change, including any preserved stack left by the earlier step.
            let delta = self
                .stock
                .get(id)
                .copied()
                .unwrap_or(0)
                .saturating_sub(previous.stock.get(id).copied().unwrap_or(0));
            let prior_return = previous.returned.get(id).copied().unwrap_or(0);
            let returned = self.returned.get(id).copied().unwrap_or(0);
            let pool = &mut profile.owned_pool;
            if catalog.currencies.contains_key(id) || is_gp_currency(id) {
                let left = (pool.currency(id).max(0) as u64)
                    .saturating_add(returned)
                    .saturating_sub(prior_return)
                    .saturating_sub(delta);
                pool.set_currency(id, left.min(i64::MAX as u64) as i64);
                continue;
            }
            let left = pool
                .consumable_quantity(id)
                .saturating_add(returned)
                .saturating_sub(prior_return)
                .saturating_sub(delta);
            if pool.consumable_quantities.contains_key(id) {
                pool.set_consumable_quantity(id, left);
            }
            if left > 0 || pool.bank_quantities.contains_key(id) {
                pool.set_bank_quantity(id, left);
            }
            let net_debit = delta.saturating_add(prior_return).saturating_sub(returned);
            if net_debit > 0 {
                for lo in profile.skill_loadouts.values_mut() {
                    let dec = |slot: &mut Option<ConsumableSlotConfig>| {
                        if let Some(s) = slot
                            && s.enabled
                            && s.item_id == *id
                            && s.depletion_mode == DepletionMode::Deplete
                            && let Some(q) = s.quantity_override.as_mut()
                        {
                            *q = q.saturating_sub(net_debit).min(left);
                        }
                    };
                    dec(&mut lo.food);
                    dec(&mut lo.potion);
                    dec(&mut lo.ammo);
                    dec(&mut lo.trap);
                    dec(&mut lo.bait);
                    for s in lo.extra_consumables.values_mut() {
                        if s.enabled
                            && s.item_id == *id
                            && s.depletion_mode == DepletionMode::Deplete
                            && let Some(q) = s.quantity_override.as_mut()
                        {
                            *q = q.saturating_sub(net_debit).min(left);
                        }
                    }
                }
            }
        }
    }
    pub fn annotate(&self, detail: &mut String) {
        if !self.detail.is_empty() {
            detail.push_str(" · ");
            detail.push_str(&self.detail.join(" · "));
            if self.hours > 0.0 {
                detail.push_str(&format!(" · {:.1} min prep", self.hours * 60.0));
            }
        }
    }

    /// Reconcile `bank_inputs` and `prep_steps[*].qty_from_bank` against the true
    /// remaining starting bank stock so in-plan carryover (preservation reserves and
    /// lot/pack surplus from earlier steps) is never reported as starting bank stock.
    /// Returns `true` if any carryover adjustment occurred.
    pub fn reconcile_starting_bank(
        &mut self,
        wallet: &BTreeMap<String, i64>,
        remaining_starting_bank: &mut BTreeMap<String, u64>,
        stock_delta: &BTreeMap<String, u64>,
    ) -> bool {
        let mut adjusted = false;
        let mut allocated: BTreeMap<String, u64> = BTreeMap::new();
        let mut carryover_map: BTreeMap<String, MasteryBankInput> = BTreeMap::new();

        for bi in &mut self.bank_inputs {
            if bi.qty_from_bank == 0 {
                continue;
            }
            let key = currency_balance_key(wallet, &bi.item_id).to_owned();
            let avail = remaining_starting_bank
                .get(&key)
                .copied()
                .unwrap_or(0)
                .saturating_sub(allocated.get(&key).copied().unwrap_or(0));
            let actual = bi.qty_from_bank.min(avail);
            let carryover = bi.qty_from_bank.saturating_sub(actual);
            if actual > 0 {
                *allocated.entry(key).or_default() += actual;
            }
            if carryover > 0 {
                adjusted = true;
                bi.qty_from_bank = actual;
                let direct_entry = self.direct_carryover.entry(bi.item_id.clone()).or_insert(0);
                *direct_entry = direct_entry.saturating_add(carryover);
                let entry =
                    carryover_map
                        .entry(bi.item_id.clone())
                        .or_insert_with(|| MasteryBankInput {
                            item_id: bi.item_id.clone(),
                            item_name: bi.item_name.clone(),
                            icon: bi.icon.clone(),
                            qty_needed: 0,
                            qty_from_bank: 0,
                        });
                entry.qty_needed = entry.qty_needed.saturating_add(carryover);
                entry.qty_from_bank = entry.qty_from_bank.saturating_add(carryover);
            }
        }
        self.bank_inputs.retain(|bi| bi.qty_from_bank > 0);

        for ps in &mut self.prep_steps {
            if ps.qty_from_bank == 0 {
                continue;
            }
            let key = currency_balance_key(wallet, &ps.item_id).to_owned();
            let avail = remaining_starting_bank
                .get(&key)
                .copied()
                .unwrap_or(0)
                .saturating_sub(allocated.get(&key).copied().unwrap_or(0));
            let actual = ps.qty_from_bank.min(avail);
            let carryover = ps.qty_from_bank.saturating_sub(actual);
            if actual > 0 {
                *allocated.entry(key).or_default() += actual;
            }
            if carryover > 0 {
                adjusted = true;
                ps.qty_from_bank = actual;
                ps.qty_needed = ps.qty_needed.saturating_sub(carryover);
                let entry =
                    carryover_map
                        .entry(ps.item_id.clone())
                        .or_insert_with(|| MasteryBankInput {
                            item_id: ps.item_id.clone(),
                            item_name: ps.item_name.clone(),
                            icon: ps.icon.clone(),
                            qty_needed: 0,
                            qty_from_bank: 0,
                        });
                entry.qty_needed = entry.qty_needed.saturating_add(carryover);
                entry.qty_from_bank = entry.qty_from_bank.saturating_add(carryover);
            }
        }
        self.prep_steps.retain(|ps| {
            ps.qty_to_produce > 0 || ps.qty_from_bank > 0 || ps.hours > 1e-9 || ps.gp_cost > 1e-9
        });
        for item in carryover_map.into_values() {
            if let Some(existing) = self
                .carryover_inputs
                .iter_mut()
                .find(|e| e.item_id == item.item_id)
            {
                existing.qty_needed = existing.qty_needed.saturating_add(item.qty_needed);
                existing.qty_from_bank = existing.qty_from_bank.saturating_add(item.qty_from_bank);
            } else {
                self.carryover_inputs.push(item);
            }
        }

        // Debit the true starting-bank pool by the greater of breakdown allocations
        // and committed stock delta (which also covers indirect bank draws).
        let mut keys: BTreeSet<String> = allocated.keys().cloned().collect();
        keys.extend(stock_delta.keys().cloned());
        for key in keys {
            let used = allocated
                .get(&key)
                .copied()
                .unwrap_or(0)
                .max(stock_delta.get(&key).copied().unwrap_or(0));
            if used > 0
                && let Some(rem) = remaining_starting_bank.get_mut(&key)
            {
                *rem = rem.saturating_sub(used);
            }
        }
        adjusted
    }

    /// Rebuilds human-readable supply summary lines from the incremental `needs`,
    /// `bank_inputs`, and `carryover_inputs` after linked-step subtraction or
    /// starting-bank carryover reconciliation.
    pub fn rebuild_detail_lines(&mut self, catalog: &GameCatalog) {
        if self.needs.is_empty() && self.bank_inputs.is_empty() && self.carryover_inputs.is_empty()
        {
            self.detail.clear();
            return;
        }
        let mut lines = Vec::new();
        for (id, &qty) in &self.needs {
            if qty == 0 {
                continue;
            }
            let have = self
                .bank_inputs
                .iter()
                .filter(|b| b.item_id == *id)
                .fold(0u64, |acc, b| acc.saturating_add(b.qty_from_bank))
                .min(qty);
            let carry = self
                .direct_carryover
                .get(id)
                .copied()
                .unwrap_or(0)
                .min(qty.saturating_sub(have));
            let need = qty.saturating_sub(have).saturating_sub(carry);
            if carry > 0 {
                lines.push(format!(
                    "{} ×{qty} ({have} bank, {carry} carried, {need} to get)",
                    item_name(catalog, id)
                ));
            } else {
                lines.push(format!(
                    "{} ×{qty} ({have} bank, {need} to get)",
                    item_name(catalog, id)
                ));
            }
        }
        self.detail = lines;
    }
}

pub(super) fn starting_bank_snapshot(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
) -> BTreeMap<String, u64> {
    let mut bank = BTreeMap::new();
    for (id, &qty) in &profile.owned_pool.bank_quantities {
        if qty > 0 && !profile.owned_pool.consumable_quantities.contains_key(id) {
            bank.insert(id.clone(), qty);
        }
    }
    for (id, &qty) in &profile.owned_pool.consumable_quantities {
        if qty > 0 {
            bank.insert(id.clone(), qty);
        }
    }
    let wallet = &profile.owned_pool.currencies;
    for (id, &qty) in wallet {
        if qty > 0 {
            let key = currency_balance_key(wallet, id).to_owned();
            let entry = bank.entry(key).or_insert(0);
            *entry = (*entry).max(qty as u64);
        }
    }
    for cid in catalog.currencies.keys() {
        let qty = profile.owned_pool.currency(cid);
        if qty > 0 {
            let key = currency_balance_key(wallet, cid).to_owned();
            let entry = bank.entry(key).or_insert(0);
            *entry = (*entry).max(qty as u64);
        }
    }
    bank
}

// One estimator owns one immutable scoring state. Reuse a pilot only
// when the resolved route, sampled units and all scaled balances agree.
// Even non-node balances can affect a trial (e.g. equipped consumables).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Pilot {
    item: String,
    units: u64,
    balances: Vec<u64>,
}
#[derive(Clone)]
struct PilotBill {
    bill: Bill,
    // The fixed lot measured by the skill, after per-item modifiers.
    lot_size: Option<u64>,
}
#[derive(Clone)]
enum Route<P = Box<crate::chain::ResolvedDagPlan>> {
    Stable(P),
    Competing,
    Unavailable,
}
#[derive(Default)]
pub(super) struct Pilots {
    pub blocked_inputs: BTreeSet<Vec<String>>,
    pricing: crate::chain::OrderPrices,
    samples: HashMap<Pilot, Option<PilotBill>>,
    routes: HashMap<String, Route>,
}

fn failing_auto_source(
    plan: &crate::chain::ResolvedDagPlan,
    sample: &crate::chain::ChainTrialSample,
) -> Option<String> {
    use crate::chain::SourceSelectionReason;
    use mi2_data::acquisition::SourceKind;
    let is_auto = |node: &crate::chain::ResolvedDagNode| {
        node.selection_reason == SourceSelectionReason::AutoOptimized
            && !matches!(node.source_kind, SourceKind::UseBankStock)
    };
    plan.nodes
        .iter()
        .zip(&sample.node_samples)
        .rev()
        .find(|(node, res)| is_auto(node) && (res.died || res.lethal_oneshot_warning))
        .or_else(|| {
            plan.nodes
                .iter()
                .zip(&sample.node_samples)
                .rev()
                .find(|(node, res)| is_auto(node) && res.qty_produced + 1e-8 < res.qty_demanded)
        })
        .map(|(node, _)| node.source_id.clone())
}

fn route(
    catalog: &GameCatalog,
    req: &ChainRequest,
    probes: Option<&ProbeBook>,
    pricing: Option<&mut crate::chain::OrderPrices>,
) -> Option<crate::chain::ResolvedDagPlan> {
    use mi2_data::acquisition::SourceKind;
    let plan = crate::chain::resolve_order(catalog, req, probes, pricing).ok()?;
    if matches!(
        plan.nodes[plan.root_idx].source_kind,
        SourceKind::UseBankStock
            | SourceKind::QuestReward { .. }
            | SourceKind::MasteryGuildReward { .. }
    ) {
        return None;
    }
    Some(plan)
}

/// Retain only guaranteed, unused deliveries. Side credits have already
/// funded a sibling and cannot also be returned to the working bank.
/// For a single sampled recipe, keep its whole delivery until scaling.
/// The actual order, which can be larger than the sample, pays once below.
fn guaranteed_change(
    catalog: &GameCatalog,
    plan: &crate::chain::ResolvedDagPlan,
    sample: &crate::chain::ChainTrialSample,
    returned: &mut Stock,
) {
    use mi2_data::acquisition::SourceKind;
    for (node, result) in plan.nodes.iter().zip(&sample.node_samples) {
        let actions = result.actions_completed as u64;
        if actions == 0 {
            continue;
        }
        let mut bought = Stock::new();
        let delivered = match &node.source_kind {
            SourceKind::ShopPurchase { purchase_id } => {
                if let Some(pack) = catalog.shop_purchases.get(purchase_id) {
                    for line in &pack.provides.items {
                        let n = actions.saturating_mul(line.quantity.max(0) as u64);
                        let count = bought.entry(line.item_id.clone()).or_default();
                        *count = count.saturating_add(n);
                    }
                }
                &bought
            }
            SourceKind::Recipe { .. } => &result.guaranteed_artisan_products,
            _ => continue,
        };
        for (item, &n) in delivered {
            let change = if item == &node.item_id {
                let used = if plan.nodes.len() == 1 {
                    0
                } else {
                    (result.qty_demanded - result.qty_from_bank - result.qty_from_side_drops)
                        .max(0.) as u64
                };
                let made = (result.qty_produced - result.qty_from_bank - result.qty_from_side_drops)
                    .max(0.) as u64;
                made.min(n).saturating_sub(used)
            } else {
                n.min(
                    result
                        .byproducts_produced
                        .get(item)
                        .copied()
                        .unwrap_or_default() as u64,
                )
            };
            if change > 0 {
                let count = returned.entry(item.clone()).or_default();
                *count = count.saturating_add(change);
            }
        }
    }
    returned.retain(|id, qty| {
        *qty = qty.saturating_sub(
            sample
                .side_drops_credited
                .get(id)
                .copied()
                .unwrap_or_default() as u64,
        );
        *qty > 0
    });
}

// These cells live for exactly one scoring state. Two activities can order
// the same inputs concurrently. A reservation changes the usable balance,
// even if it is not an ingredient of the final recipe.
type Order = (String, u64, Stock);
#[derive(Default)]
enum Price {
    #[default]
    Empty,
    // Only smaller or equal budgets may reuse a stopped trial.
    OverBudget(f64),
    Complete(Option<Arc<Bill>>),
}

type PriceCell = Arc<Mutex<Price>>;
type HuntingTrialBucket = Vec<(HuntingTrialKey, Option<SkillTrialOutcome>)>;

type SharedRoute = Route<Arc<crate::chain::ResolvedDagPlan>>;

#[derive(PartialEq, Eq)]
pub(super) struct HuntingTrialKey {
    pub animal_id: String,
    pub setup: SkillLoadout,
    pub stop_is_species: bool,
    pub stop_species_id: String,
    pub stop_count_or_level: u64,
}

fn hash_hunting_trial_key(key: &HuntingTrialKey) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    key.animal_id.hash(&mut h);
    crate::chain::probes::hash_loadout_bucket(&key.setup, &mut h);
    key.stop_is_species.hash(&mut h);
    key.stop_species_id.hash(&mut h);
    key.stop_count_or_level.hash(&mut h);
    h.finish()
}

const MAX_RESERVED_PRICINGS: usize = 32;
const MAX_RETRY_PRICINGS: usize = 32;

type RetryPricingMap = FxHashMap<(Stock, BTreeSet<String>), Arc<crate::chain::SharedOrderPrices>>;

#[derive(Default)]
struct SupplyCache {
    pricing: Arc<crate::chain::SharedOrderPrices>,
    skill_caches: Arc<crate::chain::SharedNodeSkillCaches>,
    reserved_pricing: RwLock<FxHashMap<Stock, Arc<crate::chain::SharedOrderPrices>>>,
    retry_pricing: RwLock<RetryPricingMap>,
}

impl SupplyCache {
    fn shared_reserved_pricing(&self, reserved: &Stock) -> Arc<crate::chain::SharedOrderPrices> {
        if let Ok(guard) = self.reserved_pricing.read()
            && let Some(p) = guard.get(reserved)
        {
            return Arc::clone(p);
        }
        let mut map = match self.reserved_pricing.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.reserved_pricing.clear_poison();
                g
            }
        };
        if let Some(p) = map.get(reserved) {
            return Arc::clone(p);
        }
        let shared = Arc::new(crate::chain::SharedOrderPrices::default());
        if map.len() < MAX_RESERVED_PRICINGS {
            map.insert(reserved.clone(), Arc::clone(&shared));
        }
        shared
    }

    fn shared_retry_pricing(
        &self,
        reserved: &Stock,
        avoided: &BTreeSet<String>,
    ) -> Arc<crate::chain::SharedOrderPrices> {
        let key = (reserved.clone(), avoided.clone());
        if let Ok(guard) = self.retry_pricing.read()
            && let Some(p) = guard.get(&key)
        {
            return Arc::clone(p);
        }
        let mut map = match self.retry_pricing.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.retry_pricing.clear_poison();
                g
            }
        };
        if let Some(p) = map.get(&key) {
            return Arc::clone(p);
        }
        let shared = Arc::new(crate::chain::SharedOrderPrices::default());
        if map.len() < MAX_RETRY_PRICINGS {
            map.insert(key, Arc::clone(&shared));
        }
        shared
    }
}

/// Preparing a supply fight can replace finite ammo or select a new
/// weapon, food and preferred source. Its nested ingredient prices are
/// valid only for this prepared profile, even in the same scoring pass.
struct PreparedSupply {
    profile: PlayerProfile,
    cache: SupplyCache,
}

#[derive(Clone)]
struct ShortfallInfo {
    usable: bool,
    has_bury: bool,
    min_gate: Option<(String, u64)>,
}

// Only a hint for selecting the initial bound. A full quote determines
// the winner, including any costs, stock and other available sources.
#[derive(Clone, Copy, Default)]
pub(super) struct SeedInput {
    pub direct: bool,
    pub passive_or_cooking: bool,
}

#[derive(Default)]
pub(super) struct Orders {
    seed_inputs: RwLock<FxHashMap<String, SeedInput>>,
    prepared: RwLock<FxHashMap<String, Option<Arc<PreparedSupply>>>>,
    /// Deduplicates `PreparedSupply` instances across items whose prepared
    /// profile is identical so they share prices and skill caches.
    prepared_by_profile: RwLock<FxHashMap<u64, Vec<Arc<PreparedSupply>>>>,
    shortfall_info: RwLock<FxHashMap<(String, bool), ShortfallInfo>>,
    orders: RwLock<FxHashMap<Order, PriceCell>>,
    samples: RwLock<FxHashMap<Pilot, Option<PilotBill>>>,
    routes: RwLock<FxHashMap<String, SharedRoute>>,
    cache: SupplyCache,
    template_req: OnceLock<Arc<ChainRequest>>,
    hunting_trials: RwLock<FxHashMap<u64, HuntingTrialBucket>>,
}

impl Orders {
    fn get_order(&self, key: Order) -> PriceCell {
        if let Ok(guard) = self.orders.read()
            && let Some(cell) = guard.get(&key)
        {
            return Arc::clone(cell);
        }
        let mut map = match self.orders.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.orders.clear_poison();
                g
            }
        };
        Arc::clone(map.entry(key).or_default())
    }

    fn intern_prepared(&self, prepared: PlayerProfile) -> Arc<PreparedSupply> {
        use std::hash::Hasher;
        let mut h = rustc_hash::FxHasher::default();
        crate::chain::probes::hash_profile_bucket(&prepared, &mut h);
        let hash = h.finish();
        if let Ok(guard) = self.prepared_by_profile.read()
            && let Some(found) = guard
                .get(&hash)
                .and_then(|bucket| bucket.iter().find(|p| p.profile == prepared))
        {
            return Arc::clone(found);
        }
        let mut map = match self.prepared_by_profile.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.prepared_by_profile.clear_poison();
                g
            }
        };
        if let Some(found) = map
            .get(&hash)
            .and_then(|bucket| bucket.iter().find(|p| p.profile == prepared))
        {
            return Arc::clone(found);
        }
        let entry = Arc::new(PreparedSupply {
            profile: prepared,
            cache: SupplyCache::default(),
        });
        map.entry(hash).or_default().push(Arc::clone(&entry));
        entry
    }

    fn get_sample(&self, key: &Pilot) -> Option<Option<PilotBill>> {
        self.samples.read().ok().and_then(|g| g.get(key).cloned())
    }

    fn put_sample(&self, key: Pilot, val: Option<PilotBill>) {
        let mut map = match self.samples.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.samples.clear_poison();
                g
            }
        };
        map.insert(key, val);
    }

    fn unavailable(&self, id: &str) -> bool {
        self.routes
            .read()
            .is_ok_and(|routes| matches!(routes.get(id), Some(SharedRoute::Unavailable)))
    }

    fn get_route(&self, id: &str) -> Option<Route> {
        let route = self.routes.read().ok()?.get(id)?.clone();
        match route {
            SharedRoute::Stable(p) => Some(Route::Stable(Box::new((*p).clone()))),
            SharedRoute::Competing => Some(Route::Competing),
            SharedRoute::Unavailable => Some(Route::Unavailable),
        }
    }

    fn publish_route(&self, id: &str, route: SharedRoute) {
        let mut map = match self.routes.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.routes.clear_poison();
                g
            }
        };
        // Once a quantity needs a retry, a racing first quote must not
        // republish a stable template over that finding.
        if matches!(route, SharedRoute::Competing) {
            map.insert(id.to_owned(), route);
        } else {
            map.entry(id.to_owned()).or_insert(route);
        }
    }

    pub(super) fn get_hunting_trial(
        &self,
        key: &HuntingTrialKey,
    ) -> Option<Option<SkillTrialOutcome>> {
        let hash = hash_hunting_trial_key(key);
        self.hunting_trials.read().ok().and_then(|guard| {
            guard.get(&hash).and_then(|bucket| {
                bucket
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
            })
        })
    }

    pub(super) fn put_hunting_trial(&self, key: HuntingTrialKey, val: Option<SkillTrialOutcome>) {
        let hash = hash_hunting_trial_key(&key);
        let mut map = match self.hunting_trials.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.hunting_trials.clear_poison();
                g
            }
        };
        let bucket = map.entry(hash).or_default();
        if !bucket.iter().any(|(k, _)| k == &key) {
            bucket.push((key, val));
        }
    }
}

pub(super) struct Estimator<'a> {
    pub pilots: Pilots,
    req: Option<ChainRequest>,
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    use_bank: bool,
    cache: Option<&'a MicroBracketCache>,
    token: &'a SimJobToken,
    pub(super) orders: Arc<Orders>,
    probes: Option<&'a ProbeBook>,
}

/// Price whole orders against one opening inventory. Each alternative gets
/// its own bill. Only the fixed-seed supplier estimates are shared.
pub(crate) fn price_guide_orders<'a>(
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    cache: &'a MicroBracketCache,
    probes: &'a ProbeBook,
    token: &'a SimJobToken,
) -> impl FnMut(Stock) -> Option<f64> + 'a {
    // Guide replays already filtered disabled starting stock. Ingredients
    // earned earlier on the same route remain available.
    let mut estimator = Estimator::new(catalog, profile, true, Some(cache), token)
        .with_probes(probes)
        .with_orders(&probes.guild.orders(catalog, profile, true, probes));
    move |order| {
        let inputs = Inputs {
            per_hour: order.into_iter().map(|(id, n)| (id, n as f64)).collect(),
            ..Default::default()
        };
        estimator.quote(&inputs, 1.).map(|bill| bill.hours)
    }
}
enum EvalErr {
    Impossible,
    Retry(String),
    BudgetExceeded,
}

pub(crate) enum QuoteOutcome {
    Found(Box<Bill>),
    BudgetExceeded,
    Impossible,
}

impl<'a> Estimator<'a> {
    pub fn new(
        catalog: &'a GameCatalog,
        profile: &'a PlayerProfile,
        use_bank: bool,
        cache: Option<&'a MicroBracketCache>,
        token: &'a SimJobToken,
    ) -> Self {
        Self {
            req: None,
            pilots: Pilots::default(),
            catalog,
            profile,
            use_bank,
            cache,
            token,
            orders: Arc::default(),
            probes: None,
        }
    }
    pub fn with_probes(mut self, probes: &'a ProbeBook) -> Self {
        self.probes = Some(probes);
        self
    }
    pub fn with_orders(mut self, orders: &Arc<Orders>) -> Self {
        self.orders = Arc::clone(orders);
        self.pilots.pricing =
            crate::chain::OrderPrices::with_shared(Arc::clone(&orders.cache.pricing));
        self
    }
    pub(super) fn seed_input(&self, id: &str) -> SeedInput {
        use mi2_data::acquisition::SourceKind;
        if let Ok(map) = self.orders.seed_inputs.read()
            && let Some(hit) = map.get(id)
        {
            return *hit;
        }
        let index = &self.catalog.acquisition_index;
        let sources = match crate::chain::resolve_catalog_currency_id(self.catalog, id) {
            Some(cid) => index.sources_for_currency(cid, self.profile, false),
            None if is_gp_currency(id) => {
                index.sources_for_currency("MelvorBase:GoldPieces", self.profile, false)
            }
            None => index.sources_for_item(id, self.profile, false),
        };
        let mut choice = SeedInput::default();
        for source in sources {
            match source.kind {
                SourceKind::Passive { .. } => {
                    choice.direct = false;
                    choice.passive_or_cooking = true;
                    break;
                }
                SourceKind::Recipe { skill_id, .. } if skill_id == "MelvorBase:Cooking" => {
                    choice.passive_or_cooking = true
                }
                SourceKind::Gathering { skill_id, .. } if skill_id != "MelvorBase:Hunting" => {
                    choice.direct = true
                }
                _ => {}
            }
        }
        if let Ok(mut map) = self.orders.seed_inputs.write() {
            map.insert(id.to_owned(), choice);
        }
        choice
    }

    pub(super) fn fork_shared(&self) -> Self {
        let mut copy = Self::new(
            self.catalog,
            self.profile,
            self.use_bank,
            self.cache,
            self.token,
        )
        .with_orders(&self.orders);
        if let Some(p) = self.probes {
            copy = copy.with_probes(p);
        }
        copy
    }
    #[cfg(test)]
    fn priced(&mut self, id: &str, qty: u64, reserved: &Stock) -> Option<Bill> {
        self.priced_bounded(id, qty, reserved, None)
            .ok()
            .map(Arc::unwrap_or_clone)
    }

    #[cfg(test)]
    pub(super) fn supply(&mut self, id: &str, qty: u64, reserved: &Stock) -> Option<Bill> {
        self.supply_bounded(id, qty, reserved, None).ok()
    }

    fn priced_bounded(
        &mut self,
        id: &str,
        qty: u64,
        reserved: &Stock,
        max_budget_hours: Option<f64>,
    ) -> Result<Arc<Bill>, EvalErr> {
        if self.token.is_cancelled() {
            return Err(EvalErr::Impossible);
        }
        let id = crate::chain::resolve_catalog_currency_id(self.catalog, id).unwrap_or(id);
        // An unavailable route proves a missing prerequisite for every
        // quantity. Avoid allocating a failed order for each batch size.
        if reserved.is_empty() && self.orders.unavailable(id) {
            return Err(EvalErr::Impossible);
        }
        let cell = self
            .orders
            .get_order((id.to_owned(), qty, reserved.clone()));
        // Only serialize identical requests. Computing a supply chain does
        // not recursively acquire prices in this order book. A cancelled or
        // budget-limited worker must leave the next worker free to finish.
        let mut price = cell.lock().unwrap_or_else(|e| e.into_inner());
        match &*price {
            Price::Complete(hit) => return hit.clone().ok_or(EvalErr::Impossible),
            Price::OverBudget(floor) if max_budget_hours.is_some_and(|h| h <= *floor) => {
                return Err(EvalErr::BudgetExceeded);
            }
            _ => {}
        }
        let result = self
            .supply_bounded(id, qty, reserved, max_budget_hours)
            .map(Arc::new);
        if !self.token.is_cancelled() {
            match &result {
                Ok(bill) => *price = Price::Complete(Some(Arc::clone(bill))),
                Err(EvalErr::Impossible) => *price = Price::Complete(None),
                Err(EvalErr::BudgetExceeded) => {
                    if let Some(budget) = max_budget_hours.filter(|n| n.is_finite() && *n >= 0.) {
                        *price = Price::OverBudget(budget);
                    }
                }
                Err(EvalErr::Retry(_)) => {}
            }
        }
        result
    }

    fn available(&self, id: &str) -> u64 {
        if self.use_bank {
            if self.catalog.currencies.contains_key(id) || is_gp_currency(id) {
                self.profile.owned_pool.currency(id).max(0) as u64
            } else {
                self.profile.owned_pool.consumable_quantity(id)
            }
        } else {
            0
        }
    }
    /// Distinguish an available activity with an unfunded batch from a
    /// locked animal or recipe. Different setups can require different items.
    pub fn shortfall(&mut self, options: &[(&ActivityRate, f64)], remaining: f64) -> String {
        use mi2_data::acquisition::SourceKind;
        // Show one coherent example, so alternative traps never look like
        // simultaneous requirements. Prefer the smallest visible level gaps.
        let mut best = None;
        for (act, rate) in options {
            let hours = act.batch_hours.unwrap_or(remaining / rate);
            let mut checks = Vec::new();
            let mut inputs = Vec::new();
            let mut gap = 0_u64;
            for (id, per_hour) in &act.inputs.per_hour {
                let (qty, _) = act.inputs.quantities(id, *per_hour, hours);
                let available = self.available(id);
                if qty <= available {
                    continue;
                }
                let resolved_currency = crate::chain::resolve_catalog_currency_id(self.catalog, id);
                let currency = resolved_currency.and_then(|cid| self.catalog.currencies.get(cid));
                let name = currency
                    .map_or_else(|| item_name(self.catalog, id), |c| c.display_name.clone());
                let mut text = format!("{name} ×{}", qty - available);
                if available > 0 {
                    text.push_str(&format!(" more ({available} available, {qty} total)"));
                }
                let is_curr = currency.is_some() || is_gp_currency(id);
                let lookup_id = if is_curr {
                    resolved_currency.unwrap_or(id)
                } else {
                    id.as_str()
                };
                let info = if let Ok(guard) = self.orders.shortfall_info.read()
                    && let Some(hit) = guard.get(&(lookup_id.to_owned(), is_curr))
                {
                    hit.clone()
                } else {
                    let index = &self.catalog.acquisition_index;
                    let sources = if is_curr {
                        index.sources_for_currency(lookup_id, self.profile, true)
                    } else {
                        index.sources_for_item(lookup_id, self.profile, true)
                    };
                    let usable = sources.iter().any(|s| {
                        !matches!(s.kind, SourceKind::UseBankStock) && s.status.is_unlocked()
                    });
                    let has_bury = id == "MelvorBase:PrayerPoints"
                        && sources
                            .iter()
                            .any(|s| matches!(s.kind, SourceKind::BuryItem { .. }));
                    let min_gate = (!usable)
                        .then(|| {
                            sources
                                .iter()
                                .filter(|s| !matches!(s.kind, SourceKind::UseBankStock))
                                .flat_map(|s| s.status.unmet())
                                .min_by_key(|r| {
                                    r.required
                                        .zip(r.current)
                                        .map_or(1, |(a, b)| (a - b).max(1.) as u64)
                                })
                                .map(|gate| {
                                    let g = gate
                                        .required
                                        .zip(gate.current)
                                        .map_or(1, |(r, c)| (r - c).max(1.) as u64);
                                    (gate.description.clone(), g)
                                })
                        })
                        .flatten();
                    let computed = ShortfallInfo {
                        usable,
                        has_bury,
                        min_gate,
                    };
                    if let Ok(mut guard) = self.orders.shortfall_info.write() {
                        guard
                            .entry((lookup_id.to_owned(), is_curr))
                            .or_insert_with(|| computed.clone());
                    }
                    computed
                };
                if info.has_bury {
                    text.push_str(" — check which items you can bury or try a lower-cost prayer");
                }
                // A locked recipe is only a possible gate. Don't present it
                // as mandatory when an unlocked provider also exists.
                if !info.usable
                    && let Some((desc, gate_gap)) = &info.min_gate
                {
                    gap += *gate_gap;
                    text.push_str(&format!(" — one source needs {desc}"));
                }
                checks.push(text);
                inputs.push(id.clone());
            }
            let score = (gap, checks.len(), checks.join(" · "), inputs);
            if !checks.is_empty() && best.as_ref().is_none_or(|old| score < *old) {
                best = Some(score);
            }
        }
        let mut reason = "No supply route completed the required batch".to_string();
        if let Some((_, _, needs, ids)) = best {
            self.pilots.blocked_inputs.insert(ids);
            reason.push_str(&format!(". One setup needs {needs}"));
        }
        reason
    }
    #[allow(clippy::too_many_arguments)]
    fn evaluate_plan_bill(
        &mut self,
        req: &mut ChainRequest,
        plan: &mut crate::chain::ResolvedDagPlan,
        id: &str,
        qty: u64,
        reserved: &Stock,
        reusable: bool,
        max_budget_hours: Option<f64>,
        plan_cache: &SupplyCache,
    ) -> Result<Bill, EvalErr> {
        use mi2_data::acquisition::SourceKind;
        // Scale the activity sample, never the number of shop packs or
        // the finite stock underneath it. Even a one-output parent may
        // consume a 100-unit child lot, possibly only after the bank runs out.
        let unit = plan.est_unit_active_hours.max(plan.est_unit_passive_hours);
        let probe = qty.min((0.25 / unit).clamp(1.0, 64.0) as u64).max(1);
        let nested = plan.nodes.len() > 1;
        let passive = plan.nodes.iter().any(|node| {
            crate::chain::source_kind_to_passive_target(&node.source_kind, Some(&node.item_id))
                .is_some()
        });
        // A finite boost may end between two actions, even in a leaf order.
        // Leave its real balance intact so the activity can split there.
        let root = &plan.nodes[plan.root_idx];
        let finite_overgrowth = matches!(&root.source_kind,
            SourceKind::Gathering {skill_id,recipe_id}
            if skill_id == "MelvorBase:Woodcutting" && self.profile.woodcutting_overgrowth.contains_key(recipe_id));
        let hunting = plan
            .nodes
            .iter()
            .any(|n| n.skill_id.as_deref() == Some("MelvorBase:Hunting"));
        let real_units = nested
            || hunting
            || passive
            || finite_overgrowth
            || root.has_finite_event(self.profile)
            || (probe < qty
                && ((!root.loadout.prayers.is_empty()
                    && root.loadout.prayer_depletion_mode == DepletionMode::Deplete)
                    || !crate::chain::collect_finite_deplete_consumables_for_profile(
                        self.catalog,
                        Some(self.profile),
                        &root.loadout,
                        &root.source_kind,
                        false,
                    )
                    .is_empty()));
        let pilot = if real_units { qty } else { probe };
        let drop_order = plan
            .nodes
            .iter()
            .any(|n| matches!(n.source_kind, SourceKind::CombatDrop { .. }));
        plan.order_probe = (real_units && probe < qty || drop_order || hunting).then_some(
            crate::chain::OrderProbe {
                units: probe,
                requested: pilot,
                check_survival: false,
            },
        );
        plan.cancel_token = Some(self.token.clone());
        plan.passive_wall_clock_budget_hours = max_budget_hours.map(|h| h.max(0.0) + 1e-2);
        let pack = match &plan.nodes[plan.root_idx].source_kind {
            SourceKind::ShopPurchase { purchase_id } => Some(
                self.catalog
                    .shop_purchases
                    .get(purchase_id)
                    .ok_or(EvalErr::Impossible)?,
            ),
            _ => None,
        };
        let recipe = match &plan.nodes[plan.root_idx].source_kind {
            SourceKind::Recipe { recipe_id, .. } => self.catalog.artisan_recipes.get(recipe_id),
            _ => None,
        };
        let batch = if let Some(pack) = pack {
            shop_purchase_yield(pack, id).max(1)
        } else {
            recipe
                .and_then(|r| {
                    let mut products = r.products.iter().filter(|p| p.item_id == id);
                    let p = products.next()?;
                    (products.next().is_none() && p.chance == 1. && p.quantity > 1)
                        .then_some(p.quantity as u64)
                })
                .unwrap_or(1)
        };
        let total = qty.div_ceil(batch) as u128;
        let sampled = pilot.div_ceil(batch) as u128;
        if let Some(pack) = pack
            && total > remaining_shop_purchases(pack, self.profile, 0) as u128
        {
            return Err(EvalErr::Impossible);
        }
        req.mode = CalcMode::TargetQuantity(pilot);
        // Reserve and scale against the physical wallet key. Older saves can
        // store the same gold under GP while recipes refer to GoldPieces.
        let wallet = &self.profile.owned_pool.currencies;
        let target_balance = currency_balance_key(wallet, id);
        let scale_stock = |key: &str, n: u64| {
            if !self.use_bank || key == target_balance {
                0
            } else {
                let free = n.saturating_sub(reserved.get(key).copied().unwrap_or_default());
                (free as u128 * sampled / total) as u64
            }
        };
        let key = reusable.then(|| Pilot {
            item: id.to_owned(),
            units: pilot,
            balances: if self.use_bank {
                self.profile
                    .owned_pool
                    .bank_quantities
                    .iter()
                    .chain(&self.profile.owned_pool.consumable_quantities)
                    .map(|(key, n)| scale_stock(key, *n))
                    .chain(
                        self.profile
                            .owned_pool
                            .currencies
                            .iter()
                            .map(|(key, n)| scale_stock(key, (*n).max(0) as u64)),
                    )
                    .collect()
            } else {
                Vec::new()
            },
        });
        let PilotBill { mut bill, lot_size } = if let Some(k) = &key
            && let Some(cached) = self.pilots.samples.get(k)
        {
            cached.clone().ok_or(EvalErr::Impossible)?
        } else {
            let mut run = || -> Result<PilotBill, EvalErr> {
                plan.invalidate_skill_caches();
                plan.shared_skill_caches = Some(Arc::clone(&plan_cache.skill_caches));
                if hunting {
                    plan.hunt_samples = self.probes.map(|p| Arc::clone(&p.guild.hunt_samples));
                }
                let pool = &mut plan.active_working_profile.owned_pool;
                pool.clone_from(&self.profile.owned_pool);
                for stocks in [&mut pool.bank_quantities, &mut pool.consumable_quantities] {
                    for (key, n) in stocks.iter_mut() {
                        *n = scale_stock(key, *n);
                    }
                }
                for (key, n) in &mut pool.currencies {
                    *n = scale_stock(key, (*n).max(0) as u64) as i64;
                }
                crate::chain::unify_owned_pool_stocks(pool);
                let saved_loadouts: Vec<SkillLoadout> =
                    plan.nodes.iter().map(|n| n.loadout.clone()).collect();
                let clamp_override = |item_id: &str, q: u64| -> u64 {
                    if !self.use_bank || item_id == target_balance {
                        0
                    } else {
                        let avail = self.available(item_id);
                        let free = avail
                            .saturating_sub(reserved.get(item_id).copied().unwrap_or_default());
                        (q.min(free) as u128 * sampled / total) as u64
                    }
                };
                for node in &mut plan.nodes {
                    let clamp_slot = |slot: &mut Option<ConsumableSlotConfig>| {
                        if let Some(s) = slot
                            && s.enabled
                            && s.depletion_mode == DepletionMode::Deplete
                            && let Some(q) = s.quantity_override
                        {
                            s.quantity_override = Some(clamp_override(&s.item_id, q));
                        }
                    };
                    clamp_slot(&mut node.loadout.food);
                    clamp_slot(&mut node.loadout.potion);
                    clamp_slot(&mut node.loadout.ammo);
                    clamp_slot(&mut node.loadout.trap);
                    clamp_slot(&mut node.loadout.bait);
                    for s in node.loadout.extra_consumables.values_mut() {
                        if s.enabled
                            && s.depletion_mode == DepletionMode::Deplete
                            && let Some(q) = s.quantity_override
                        {
                            s.quantity_override = Some(clamp_override(&s.item_id, q));
                        }
                    }
                }
                let sample =
                    simulate_chain_trial(self.catalog, req, plan, self.cache, req.seed, false);
                for (node, orig) in plan.nodes.iter_mut().zip(saved_loadouts) {
                    node.loadout = orig;
                }
                if self.token.is_cancelled() {
                    return Err(EvalErr::Impossible);
                }
                if sample.died || sample.lethal_oneshot_warning {
                    return Err(match failing_auto_source(plan, &sample) {
                        Some(bad) => EvalErr::Retry(bad),
                        None => EvalErr::Impossible,
                    });
                }
                if sample.aborted_by_budget {
                    return Err(EvalErr::BudgetExceeded);
                }
                if sample.incomplete || sample.output_quantity + 1e-8 < pilot as f64 {
                    return Err(match failing_auto_source(plan, &sample) {
                        Some(bad) => EvalErr::Retry(bad),
                        None => EvalErr::Impossible,
                    });
                }
                let mut bill = Bill {
                    hours: if passive {
                        crate::planner::ledger::passive_supply_hours(
                            self.catalog,
                            plan,
                            &sample,
                            self.token,
                        )
                        .ok_or(EvalErr::Impossible)?
                    } else {
                        sample.denominator_hours
                    },
                    supplier_xp: sample.xp_by_skill.clone(),
                    growth_slots: if passive
                        && sample
                            .node_samples
                            .iter()
                            .enumerate()
                            .all(|(i, n)| i == plan.root_idx || n.replay_passive_slots.is_empty())
                    {
                        sample.node_samples[plan.root_idx]
                            .replay_passive_slots
                            .clone()
                    } else {
                        BTreeSet::new()
                    },
                    growth_inputs: if passive {
                        plan.nodes.iter().map(|n| n.item_id.clone()).collect()
                    } else {
                        BTreeSet::new()
                    },
                    passive_tail: if matches!(&plan.nodes[plan.root_idx].source_kind,
                        SourceKind::Passive { skill_id, .. } if matches!(skill_id.as_str(), "MelvorBase:Farming" | "MelvorBase:Ranching"))
                    {
                        sample.node_samples[plan.root_idx].passive_wall_hours
                    } else {
                        0.
                    },
                    independent_inputs: (!passive
                        && plan
                            .nodes
                            .iter()
                            .all(|node| !crate::chain::can_take_damage(&node.source_kind)))
                    .then(|| plan.nodes.iter().map(|n| n.item_id.clone()).collect()),
                    ..Default::default()
                };
                for (node, result) in plan.nodes.iter().zip(&sample.node_samples) {
                    if let Some(progress) = &result.replay_skill_progress {
                        let combat = progress.combat.iter().filter_map(|event| match event {
                            crate::combat::CombatCompletion::Bonus(update) => Some(update),
                            _ => None,
                        });
                        for (charge, n) in progress
                            .events
                            .iter()
                            .chain(combat)
                            .filter_map(SupplierCharge::debit)
                        {
                            let spent = bill.supplier_charges.entry(charge).or_default();
                            *spent = spent.saturating_add(n);
                        }
                        for (animal, xp) in &progress.hunting_journal_xp {
                            *bill.supplier_journals.entry(animal.clone()).or_default() += xp;
                        }
                    }
                    if let SourceKind::ShopPurchase { purchase_id } = &node.source_kind
                        && result.actions_completed > 0.
                    {
                        *bill.purchases.entry(purchase_id.clone()).or_default() +=
                            result.actions_completed as u64;
                    }
                    if result.replay_passive_slots.is_empty() {
                        if matches!(node.source_kind, SourceKind::SlayerMaster { .. })
                            || !result.replay_finite_debits.is_empty()
                        {
                            for (id, &qty) in &result.replay_finite_debits {
                                if qty == 0 || node.self_sustain_items.contains(id) {
                                    continue;
                                }
                                let stock = bill.stock.entry(id.clone()).or_default();
                                *stock = stock.saturating_add(qty);
                            }
                        } else {
                            bill.charge_active_consumables(
                                self.catalog,
                                self.profile,
                                &node.loadout,
                                &node.self_sustain_items,
                                &result.consumables_consumed,
                            );
                        }
                    }
                    for (item, amount) in &result.replay_passive_consumables {
                        if !node.child_for_consumable.contains_key(item) {
                            let spent = bill.stock.entry(item.clone()).or_default();
                            *spent = spent.saturating_add(*amount);
                        }
                    }
                    if result.qty_from_bank > 0.0 {
                        let balance = currency_balance_key(wallet, &node.item_id);
                        *bill.stock.entry(balance.to_owned()).or_default() +=
                            (result.qty_from_bank.round() as u64)
                                .saturating_sub(result.qty_returned_to_bank);
                    }
                }
                let root = &sample.node_samples[plan.root_idx];
                let lot_size = if !nested && recipe.is_some() {
                    let actions = root.actions_completed as u64;
                    root.guaranteed_artisan_products
                        .get(id)
                        .copied()
                        .filter(|&n| {
                            actions > 0
                                && n > 0
                                && n % actions == 0
                                && n as f64 == root.qty_produced
                        })
                        .map(|n| n / actions)
                } else {
                    None
                };
                if nested || recipe.is_some() {
                    guaranteed_change(self.catalog, plan, &sample, &mut bill.returned);
                }
                bill.prep_steps = collect_prep_steps(self.catalog, plan, &sample, 1.0);
                Ok(PilotBill { bill, lot_size })
            };
            if let Some(k) = key {
                if let Some(cached) = self.orders.get_sample(&k) {
                    self.pilots.samples.insert(k, cached.clone());
                    cached.ok_or(EvalErr::Impossible)?
                } else {
                    match run() {
                        Ok(b) => {
                            if !self.token.is_cancelled() {
                                self.orders.put_sample(k.clone(), Some(b.clone()));
                            }
                            self.pilots.samples.insert(k, Some(b.clone()));
                            b
                        }
                        Err(EvalErr::Impossible) => {
                            if !self.token.is_cancelled() {
                                self.orders.put_sample(k.clone(), None);
                                self.pilots.samples.insert(k, None);
                            }
                            return Err(EvalErr::Impossible);
                        }
                        Err(EvalErr::BudgetExceeded) => return Err(EvalErr::BudgetExceeded),
                        Err(EvalErr::Retry(bad)) => return Err(EvalErr::Retry(bad)),
                    }
                }
            } else {
                run()?
            }
        };
        // Inventory-limited and nested orders were run in full. A scalable
        // leaf sample may have produced a different lot than the raw recipe.
        let (total, sampled) = if let Some(lot) = lot_size {
            (qty.div_ceil(lot) as u128, pilot.div_ceil(lot) as u128)
        } else {
            (total, sampled)
        };
        let scale_factor = total as f64 / sampled as f64;
        bill.hours *= scale_factor;
        for xp in bill
            .supplier_xp
            .values_mut()
            .chain(bill.supplier_journals.values_mut())
        {
            *xp *= scale_factor;
        }
        for step in &mut bill.prep_steps {
            // The customer requests units. A whole production lot can
            // exceed that request even after a pilot is scaled up.
            step.qty_needed = if step.depth == 0 {
                qty
            } else {
                (step.qty_needed as f64 * scale_factor).round().max(0.0) as u64
            };
            step.qty_from_bank = (step.qty_from_bank as f64 * scale_factor).round().max(0.0) as u64;
            step.qty_to_produce =
                (step.qty_to_produce as f64 * scale_factor).round().max(0.0) as u64;
            step.hours *= scale_factor;
            step.gp_cost *= scale_factor;
        }
        for n in bill.stock.values_mut().chain(bill.purchases.values_mut()) {
            *n = u64::try_from((*n as u128 * total).div_ceil(sampled))
                .map_err(|_| EvalErr::Impossible)?;
        }
        // A leaf order can share a smaller, scaled sample.
        if !nested && let Some(pack) = pack {
            for line in &pack.provides.items {
                let delivered = (line.quantity.max(0) as u64).saturating_mul(total as u64);
                let balance = bill.returned.entry(line.item_id.clone()).or_default();
                *balance = balance.saturating_add(delivered);
            }
        } else if !nested {
            for delivered in bill.returned.values_mut() {
                *delivered = u64::try_from(*delivered as u128 * total / sampled)
                    .map_err(|_| EvalErr::Impossible)?;
            }
        }
        if !nested && !bill.returned.is_empty() {
            if let Some(change) = bill.returned.get_mut(id) {
                *change = change.saturating_sub(qty);
            }
            bill.returned.retain(|_, n| *n > 0);
        }
        Ok(bill)
    }

    fn prepared_supply(&self, profile: &PlayerProfile, id: &str) -> Option<Arc<PreparedSupply>> {
        if let Ok(kits) = self.orders.prepared.read()
            && let Some(hit) = kits.get(id)
        {
            return hit.clone();
        }
        let kit = if crate::planner::guide::matrix::needs_supply_kit(self.catalog, profile, id) {
            let mut prepared = profile.clone();
            crate::planner::guide::matrix::prepare_supply_kit(
                self.catalog,
                &mut prepared,
                self.probes
                    .map(|p| &p.excluded_skills)
                    .unwrap_or(&Default::default()),
                id,
            );
            (prepared != *profile).then(|| self.orders.intern_prepared(prepared))
        } else {
            None
        };
        match self.orders.prepared.write() {
            Ok(mut kits) => kits.entry(id.to_owned()).or_insert(kit).clone(),
            Err(_) => kit,
        }
    }

    fn supply_bounded(
        &mut self,
        id: &str,
        qty: u64,
        reserved: &Stock,
        max_budget_hours: Option<f64>,
    ) -> Result<Bill, EvalErr> {
        if self.token.is_cancelled() {
            return Err(EvalErr::Impossible);
        }
        // Fully banked tasks and input-free skills need no chain profile clone.
        let mut req = self.req.take().unwrap_or_else(|| {
            let tmpl = self.orders.template_req.get_or_init(|| {
                let mut req = ChainRequest::new(self.profile.clone(), ChainTarget::default());
                crate::chain::unify_owned_pool_stocks(&mut req.profile.owned_pool);
                // A frozen procurement run never reads the guild task table.
                // Ranks, rewards and all other requirements remain in the profile.
                req.profile.mastery_guild_task_progress.clear();
                req.objective = ObjectiveMetric::FastestTime;
                req.denominator = RateDenominator::WallClockMax;
                req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
                req.self_supply_quantity = !self.use_bank;
                req.fund_gp = true;
                req.use_bank_for_submaterials = self.use_bank;
                req.time_weather = Some(self.profile.time_weather.clone());
                Arc::new(req)
            });
            (**tmpl).clone()
        });
        let out = if let Some(kit) = self.prepared_supply(&req.profile, id) {
            let mut supply = req.clone();
            supply.profile.clone_from(&kit.profile);
            let mut prices = crate::chain::OrderPrices::with_shared(Arc::clone(&kit.cache.pricing));
            self.supply_with_req(
                &mut supply,
                id,
                qty,
                reserved,
                Some((&kit, &mut prices)),
                max_budget_hours,
            )
        } else {
            self.supply_with_req(&mut req, id, qty, reserved, None, max_budget_hours)
        };
        self.req = Some(req);
        out
    }

    fn supply_with_req(
        &mut self,
        req: &mut ChainRequest,
        id: &str,
        qty: u64,
        reserved: &Stock,
        prepared: Option<(&PreparedSupply, &mut crate::chain::OrderPrices)>,
        max_budget_hours: Option<f64>,
    ) -> Result<Bill, EvalErr> {
        let (prepared_kit, prepared_prices) = match prepared {
            Some((k, p)) => (Some(k), Some(p)),
            None => (None, None),
        };
        let prices = prepared_prices.unwrap_or(&mut self.pilots.pricing);
        let is_gp = is_gp_currency(id);
        let resolved_id = crate::chain::resolve_catalog_currency_id(self.catalog, id);
        let id = resolved_id.unwrap_or(if is_gp { "MelvorBase:GoldPieces" } else { id });
        let currency = is_gp || resolved_id.is_some();
        req.target = if currency {
            ChainTarget::Currency {
                currency_id: id.to_owned(),
            }
        } else {
            ChainTarget::Item {
                item_id: id.to_owned(),
            }
        };
        use mi2_data::acquisition::SourceKind;
        req.mode = CalcMode::TargetQuantity(qty);
        // A currency can have dozens of funding methods whose relative
        // prices never depend on order size. The optimizer records every
        // quantity-dependent comparison, including those of losing sources.
        // Orders already memoizes each complete bill by quantity and reservation.
        // Only the stable route template is useful across quantities. Rebuild
        // incomplete orders from shared prices for the same adjusted profile.
        let orders_arc = Arc::clone(&self.orders);
        let plan_cache: &SupplyCache = prepared_kit.map_or(&orders_arc.cache, |k| &k.cache);
        let mut reusable = false;
        let mut publish = false;
        let mut plan = if reserved.is_empty() {
            let local_or_shared = self
                .pilots
                .routes
                .remove(id)
                .or_else(|| self.orders.get_route(id));
            match local_or_shared {
                Some(Route::Unavailable) => return Err(EvalErr::Impossible),
                Some(Route::Stable(plan)) => {
                    reusable = true;
                    plan
                }
                Some(Route::Competing) => {
                    self.pilots.routes.insert(id.to_owned(), Route::Competing);
                    Box::new(
                        route(self.catalog, req, self.probes, Some(prices))
                            .ok_or(EvalErr::Impossible)?,
                    )
                }
                None => {
                    if !currency
                        && crate::chain::access::no_supplier_for_order(self.catalog, req, id)
                    {
                        if !self.token.is_cancelled() {
                            self.orders.publish_route(id, SharedRoute::Unavailable);
                        }
                        return Err(EvalErr::Impossible);
                    }
                    let first = route(self.catalog, req, self.probes, Some(prices))
                        .ok_or(EvalErr::Impossible)?;
                    // A single root recipe can still have a quantity-sensitive
                    // subtree (e.g. a banked child whose Hunting setup or
                    // competing source is only priced once stock runs out).
                    let stable = !first.quantity_sensitive
                        || (!currency
                            && first.nodes.iter().all(|node| {
                                !node.is_currency
                                    && !matches!(&node.source_kind, SourceKind::UseBankStock)
                                    && !matches!(
                                        &node.source_kind,
                                        SourceKind::Gathering { skill_id, .. }
                                            if skill_id == "MelvorBase:Hunting"
                                    )
                                    && self
                                        .catalog
                                        .acquisition_index
                                        .sources_for_item(&node.item_id, self.profile, false)
                                        .iter()
                                        .filter(|s| !matches!(s.kind, SourceKind::UseBankStock))
                                        .take(2)
                                        .count()
                                        == 1
                            }));
                    if stable {
                        reusable = true;
                        publish = true;
                    } else {
                        self.pilots.routes.insert(id.to_owned(), Route::Competing);
                        if !self.token.is_cancelled() {
                            self.orders.publish_route(id, SharedRoute::Competing);
                        }
                    }
                    Box::new(first)
                }
            }
        } else {
            let mut adjusted = req.clone();
            Bill {
                stock: reserved.clone(),
                ..Default::default()
            }
            .commit(self.catalog, &mut adjusted.profile, &Bill::default());
            let mut res_prices = crate::chain::OrderPrices::with_shared(
                plan_cache.shared_reserved_pricing(reserved),
            );
            Box::new(
                route(self.catalog, &adjusted, self.probes, Some(&mut res_prices))
                    .ok_or(EvalErr::Impossible)?,
            )
        };
        let first = self.evaluate_plan_bill(
            req,
            &mut plan,
            id,
            qty,
            reserved,
            reusable,
            max_budget_hours,
            plan_cache,
        );
        let mut bad_source = match first {
            Err(EvalErr::Retry(bad)) => bad,
            outcome => {
                if reusable {
                    if publish && !self.token.is_cancelled() {
                        self.orders
                            .publish_route(id, SharedRoute::Stable(Arc::new((*plan).clone())));
                    }
                    self.pilots
                        .routes
                        .insert(id.to_owned(), Route::Stable(plan));
                }
                return outcome;
            }
        };
        if reserved.is_empty() {
            self.pilots.routes.insert(id.to_owned(), Route::Competing);
            if !self.token.is_cancelled() {
                self.orders.publish_route(id, SharedRoute::Competing);
            }
        }
        let mut retry_probes = self
            .probes
            .cloned()
            .unwrap_or_else(|| ProbeBook::for_job(self.token));
        for _ in 0..4 {
            if self.token.is_cancelled() || !retry_probes.avoided_sources.insert(bad_source) {
                break;
            }
            let mut retry_req = req.clone();
            retry_req.mode = CalcMode::TargetQuantity(qty);
            if !reserved.is_empty() {
                Bill {
                    stock: reserved.clone(),
                    ..Default::default()
                }
                .commit(self.catalog, &mut retry_req.profile, &Bill::default());
            }
            let retry_shared =
                plan_cache.shared_retry_pricing(reserved, &retry_probes.avoided_sources);
            let mut retry_prices = crate::chain::OrderPrices::with_shared(retry_shared);
            let Some(mut alt_plan) = route(
                self.catalog,
                &retry_req,
                Some(&retry_probes),
                Some(&mut retry_prices),
            ) else {
                break;
            };
            match self.evaluate_plan_bill(
                &mut retry_req,
                &mut alt_plan,
                id,
                qty,
                reserved,
                false,
                max_budget_hours,
                plan_cache,
            ) {
                Ok(bill) => return Ok(bill),
                Err(EvalErr::BudgetExceeded) => return Err(EvalErr::BudgetExceeded),
                Err(EvalErr::Retry(next_bad)) => bad_source = next_bad,
                Err(EvalErr::Impossible) => break,
            }
        }
        Err(EvalErr::Impossible)
    }
    pub fn quote(&mut self, inputs: &Inputs, hours: f64) -> Option<Bill> {
        self.quote_order(inputs, hours, Bill::default())
    }

    pub fn quote_bounded(
        &mut self,
        inputs: &Inputs,
        hours: f64,
        max_supply_hours: f64,
    ) -> Option<Bill> {
        match self.quote_bounded_outcome(inputs, hours, max_supply_hours) {
            QuoteOutcome::Found(b) => Some(*b),
            QuoteOutcome::BudgetExceeded | QuoteOutcome::Impossible => None,
        }
    }

    pub(crate) fn quote_bounded_outcome(
        &mut self,
        inputs: &Inputs,
        hours: f64,
        max_supply_hours: f64,
    ) -> QuoteOutcome {
        self.quote_order_bounded(
            inputs,
            hours,
            Bill::default(),
            max_supply_hours.is_finite().then_some(max_supply_hours),
        )
    }

    // An unlock separates two paid orders. Carry unspent inputs, pack
    // change, purchases and reservations, but never overlap a later order
    // with the growing time of a crop needed for the earlier one.
    pub(super) fn quote_order(&mut self, inputs: &Inputs, hours: f64, bill: Bill) -> Option<Bill> {
        match self.quote_order_bounded(inputs, hours, bill, None) {
            QuoteOutcome::Found(b) => Some(*b),
            QuoteOutcome::BudgetExceeded | QuoteOutcome::Impossible => None,
        }
    }

    // An earlier supplier can pay for a nested ingredient of a later one.
    // Only its unused deliveries enter this private snapshot. Preservation
    // reserves must still be present when the main activity starts.
    fn price_next_input(
        &mut self,
        id: &str,
        qty: u64,
        bill: &Bill,
        deliveries: &Stock,
        budget: Option<f64>,
    ) -> Result<Arc<Bill>, EvalErr> {
        let credited = deliveries.values().any(|n| *n > 0);
        if !credited && bill.supplier_charges.is_empty() {
            let mut extra = self.priced_bounded(id, qty, &Stock::new(), budget)?;
            if extra.stock.iter().any(|(k, n)| {
                *n > self
                    .available(k)
                    .saturating_sub(bill.stock.get(k).copied().unwrap_or_default())
            }) {
                extra = self.priced_bounded(id, qty, &bill.stock, budget)?;
            }
            // A sibling may have used a limited pack even if the wallet
            // can still afford another. Keep looking for another supplier.
            if !extra.purchases.iter().any(|(pack, &n)| {
                bill.purchases.get(pack).is_some_and(|&spent| {
                    self.catalog
                        .shop_purchases
                        .get(pack)
                        .is_some_and(|shop| n > remaining_shop_purchases(shop, self.profile, spent))
                })
            }) {
                return Ok(extra);
            }
        }
        let mut profile = self.profile.clone();
        if !self.use_bank {
            profile.owned_pool.bank_quantities = Default::default();
            profile.owned_pool.consumable_quantities = Default::default();
            profile.owned_pool.currencies = Default::default();
        }
        Bill {
            stock: bill.stock.clone(),
            returned: deliveries
                .iter()
                .filter(|(_, n)| **n > 0)
                .map(|(k, n)| (k.clone(), *n))
                .collect(),
            purchases: bill.purchases.clone(),
            supplier_charges: bill.supplier_charges.clone(),
            ..Default::default()
        }
        .commit(self.catalog, &mut profile, &Bill::default());
        let mut adjusted = Estimator::new(
            self.catalog,
            &profile,
            self.use_bank || credited,
            self.cache,
            self.token,
        );
        if let Some(probes) = self.probes {
            let orders =
                probes
                    .guild
                    .orders(self.catalog, &profile, self.use_bank || credited, probes);
            adjusted = adjusted.with_probes(probes).with_orders(&orders);
        }
        adjusted.priced_bounded(id, qty, &Stock::new(), budget)
    }

    fn quote_order_bounded(
        &mut self,
        inputs: &Inputs,
        hours: f64,
        mut bill: Bill,
        max_supply_hours: Option<f64>,
    ) -> QuoteOutcome {
        let mut deliveries = std::mem::take(&mut bill.returned);
        let mut missing = Vec::new();
        for (id, rate) in &inputs.per_hour {
            let (qty, returned) = inputs.quantities(id, *rate, hours);
            let balance = currency_balance_key(&self.profile.owned_pool.currencies, id);
            if returned > 0 {
                *bill.returned.entry(balance.to_owned()).or_default() += returned;
            }
            if qty == 0 {
                continue;
            }
            let carried = deliveries.entry(balance.to_owned()).or_default();
            let reused = qty.min(*carried);
            *carried -= reused;
            let qty = qty - reused;
            if qty == 0 {
                continue;
            }
            let total = bill.needs.entry(id.clone()).or_default();
            let Some(sum) = total.checked_add(qty) else {
                return QuoteOutcome::Impossible;
            };
            *total = sum;
            let held = bill.stock.get(balance).copied().unwrap_or(0);
            let have = self.available(id).saturating_sub(held).min(qty);
            if have > 0 {
                bill.stock.insert(balance.to_owned(), held + have);
                if let Some(existing) = bill
                    .bank_inputs
                    .iter_mut()
                    .find(|entry| entry.item_id == *id)
                {
                    existing.qty_needed = sum;
                    existing.qty_from_bank = existing.qty_from_bank.saturating_add(have);
                } else {
                    bill.bank_inputs.push(MasteryBankInput {
                        item_id: id.clone(),
                        item_name: entity_name(self.catalog, id),
                        icon: entity_icon(self.catalog, id),
                        qty_needed: sum,
                        qty_from_bank: have,
                    });
                }
            } else if let Some(existing) = bill
                .bank_inputs
                .iter_mut()
                .find(|entry| entry.item_id == *id)
            {
                existing.qty_needed = sum;
            }
            let need = qty - have;
            if need > 0 {
                missing.push((id, need));
            }
        }
        bill.rebuild_detail_lines(self.catalog);
        // Keep unused deliveries separate from preservation reserves. The
        // latter are needed at action start and cannot pay for prep.
        let mut planting: Option<(&String, f64)> = None;
        let mut second_tail = 0.0_f64;
        let mut occupied = BTreeSet::new();
        let mut dependencies = BTreeSet::new();
        let mut planted = BTreeSet::new();
        let mut independent = Vec::new();
        let mut non_indep_hours = bill.hours;
        for (id, mut qty) in missing {
            let key = currency_balance_key(&self.profile.owned_pool.currencies, id);
            if let Some(delivered) = deliveries.get_mut(key) {
                let used = qty.min(*delivered);
                *delivered -= used;
                qty -= used;
                if qty == 0 {
                    continue;
                }
            }
            // Already overlapping growth contributes just its longest tail.
            // Future independent work can hide that tail, never seed acquisition.
            // A new longer tail can also overlap prior independent active work.
            let item_budget = if let Some(lim) = max_supply_hours {
                let guaranteed_min = match planting {
                    Some((_, tail)) => bill.hours - tail,
                    None => bill.hours,
                };
                if guaranteed_min > lim + 1e-2 {
                    return QuoteOutcome::BudgetExceeded;
                }
                let floor = match planting {
                    Some((_, tail)) => (bill.hours
                        - tail
                        - independent
                            .iter()
                            .map(|(_, h): &(BTreeSet<String>, f64)| *h)
                            .sum::<f64>())
                    .max(0.0),
                    None => non_indep_hours.max(0.0),
                };
                Some((lim - floor).max(0.0))
            } else {
                None
            };
            let extra = match self.price_next_input(id, qty, &bill, &deliveries, item_budget) {
                Ok(b) => b,
                Err(EvalErr::BudgetExceeded) => return QuoteOutcome::BudgetExceeded,
                Err(EvalErr::Impossible | EvalErr::Retry(_)) => return QuoteOutcome::Impossible,
            };
            if item_budget.is_some_and(|lim| extra.hours > lim + 1e-2) {
                return QuoteOutcome::BudgetExceeded;
            }
            let extra = Arc::unwrap_or_clone(extra);
            for (k, mut n) in extra.stock {
                if let Some(left) = deliveries.get_mut(&k) {
                    let reused = n.min(*left);
                    *left -= reused;
                    n -= reused;
                    if n == 0 {
                        continue;
                    }
                }
                let available = self.available(&k);
                let total = bill.stock.entry(k).or_default();
                let Some(sum) = total.checked_add(n) else {
                    return QuoteOutcome::Impossible;
                };
                *total = sum;
                if *total > available {
                    return QuoteOutcome::Impossible;
                }
            }
            for (k, n) in extra.purchases {
                let purchased = bill.purchases.entry(k.clone()).or_default();
                let Some(shop) = self.catalog.shop_purchases.get(&k) else {
                    return QuoteOutcome::Impossible;
                };
                if n > remaining_shop_purchases(shop, self.profile, *purchased) {
                    return QuoteOutcome::Impossible;
                }
                *purchased = purchased.saturating_add(n);
            }
            for (k, n) in extra.returned {
                let left = deliveries.entry(k).or_default();
                *left = left.saturating_add(n);
            }
            for (animal, xp) in extra.supplier_journals {
                *bill.supplier_journals.entry(animal).or_default() += xp;
            }
            for (charge, n) in extra.supplier_charges {
                let spent = bill.supplier_charges.entry(charge).or_default();
                *spent = spent.saturating_add(n);
            }
            for (skill, xp) in extra.supplier_xp {
                *bill.supplier_xp.entry(skill).or_default() += xp;
            }
            if self.profile.afk_schedule.is_continuous() {
                if extra.passive_tail > 0.
                    && (planting.is_none()
                        || (!extra.growth_slots.is_empty()
                            && !occupied.is_empty()
                            && extra.growth_slots.is_disjoint(&occupied)
                            && !dependencies.contains(id)
                            && extra.growth_inputs.is_disjoint(&planted)))
                {
                    // Pay every acquisition cost. Only the maximum tail of
                    // mutually independent growing jobs belongs on the clock.
                    let tail = extra.passive_tail.min(extra.hours);
                    if let Some((crop, previous)) = planting {
                        let overlap = previous.min(tail);
                        second_tail = second_tail.max(overlap);
                        bill.hours -= overlap;
                        let shorter = if tail > previous { crop } else { id };
                        *bill.overlapped_hours.entry(shorter.clone()).or_default() += overlap;
                    }
                    if planting.is_none_or(|(_, old)| tail > old) {
                        planting = Some((id, tail));
                    }
                    occupied.extend(extra.growth_slots);
                    dependencies.extend(extra.growth_inputs);
                    planted.insert(id.clone());
                } else if let Some(deps) = extra.independent_inputs {
                    independent.push((deps, extra.hours));
                } else {
                    non_indep_hours += extra.hours;
                }
            } else {
                non_indep_hours += extra.hours;
            }
            bill.hours += extra.hours;
            merge_prep_steps(&mut bill.prep_steps, extra.prep_steps);
        }
        // Reserve all time to acquire seeds before planting. Only the
        // root's growth can overlap independent active siblings.
        if let Some((crop, tail)) = planting {
            let hours = independent
                .iter()
                .filter(|(deps, _)| deps.is_disjoint(&planted))
                .map(|(_, h)| h)
                .sum::<f64>();
            let overlap = tail.min(hours);
            bill.hours -= overlap;
            // Faster plots cannot shorten the bill below either the other
            // plants or the active lane. This is a marginal saving, so the
            // concurrent active time is deducted only once from bill.hours.
            *bill.overlapped_hours.entry(crop.clone()).or_default() += overlap.max(second_tail);
        }
        for (id, n) in deliveries {
            if n > 0 {
                let left = bill.returned.entry(id).or_default();
                *left = left.saturating_add(n);
            }
        }
        // Starting a pen after gathering requires another interaction.
        // The funded planner replays individual deliveries and offline caps.
        if let Some(start) = inputs.ranch_start
            && start.is_finite()
            && bill.hours.is_finite()
            && bill.hours > 0.
            && !self.profile.afk_schedule.is_continuous()
        {
            let blocks = self.profile.afk_schedule.block_hours();
            let cycle = blocks.iter().sum::<f64>();
            if !blocks.is_empty()
                && cycle.is_finite()
                && cycle > 1e-9
                && blocks.iter().all(|b| b.is_finite() && *b > 0.0)
            {
                let ready = start + bill.hours;
                if ready.is_finite() {
                    let mut check = (ready / cycle).floor() * cycle;
                    if check.is_finite() {
                        for block in blocks {
                            if check + 1e-9 >= ready {
                                break;
                            }
                            check += block;
                        }
                        if check.is_finite() && (check - start).is_finite() {
                            bill.hours = bill.hours.max(check - start);
                        }
                    }
                }
            }
        }
        // Per-ingredient limits allow overlap until all independent work,
        // growth and AFK check-ins are known. Enforce the total here.
        if max_supply_hours.is_some_and(|limit| bill.hours > limit + 1e-2) {
            return QuoteOutcome::BudgetExceeded;
        }
        QuoteOutcome::Found(Box::new(bill))
    }
}

#[cfg(test)]
mod checks;

#[cfg(test)]
pub(super) mod batch_tests {
    use super::*;
    use mi2_data::{
        ArtisanRecipe, ChanceItemQty, CurrencyQty, Item, acquisition::AcquisitionIndex,
    };

    #[test]
    fn procurement_carries_active_food_and_prayer_across_bills_once() {
        let mut catalog = GameCatalog::default();
        let mut profile = PlayerProfile::default();
        let prayer = "MelvorBase:PrayerPoints";
        catalog.currencies.insert(
            prayer.into(),
            mi2_data::Currency {
                id: prayer.into(),
                display_name: "Prayer Points".into(),
                display_name_short: "PP".into(),
                icon: String::new(),
                display_priority: 1,
            },
        );
        profile.owned_pool.set_currency(prayer, 11);
        profile.owned_pool.set_bank_quantity("food", 5);
        let setup = SkillLoadout {
            food: Some(ConsumableSlotConfig::new("food", DepletionMode::Deplete)),
            potion: Some(ConsumableSlotConfig::new("potion", DepletionMode::Infinite)),
            ammo: Some(ConsumableSlotConfig::new(
                "ammo",
                DepletionMode::SelfSustain,
            )),
            prayer_depletion_mode: DepletionMode::Deplete,
            ..Default::default()
        };
        let consumed = BTreeMap::from([
            ("food".into(), 3.),
            ("potion".into(), 4.),
            ("ammo".into(), 10.),
            (prayer.into(), 5.),
        ]);
        let mut bill = Bill::default();
        bill.charge_active_consumables(
            &catalog,
            &PlayerProfile::default(),
            &setup,
            &BTreeSet::from(["ammo".into()]),
            &consumed,
        );
        assert_eq!(
            bill.stock,
            Stock::from([("food".into(), 3), (prayer.into(), 5)])
        );
        bill.commit(&catalog, &mut profile, &Bill::default());
        assert_eq!(profile.owned_pool.consumable_quantity("food"), 2);
        assert_eq!(profile.owned_pool.currency(prayer), 6);
    }

    pub(super) fn fixture(competing: bool) -> GameCatalog {
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "part".into(),
            Item {
                id: "part".into(),
                display_name: "Part".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "GP".into(),
                    quantity: 1,
                },
                capabilities: Default::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        for (id, quantity, interval) in [("bulk", 100, 5000.), ("single", 1, 1000.)] {
            if !competing && id == "single" {
                continue;
            }
            catalog.artisan_recipes.insert(
                id.into(),
                ArtisanRecipe {
                    id: id.into(),
                    skill_id: "MelvorBase:Smithing".into(),
                    display_name: id.into(),
                    icon: String::new(),
                    category: None,
                    subcategory: None,
                    base_experience: 1.,
                    base_interval: interval,
                    steps: 1,
                    ingredients: Default::default(),
                    products: vec![ChanceItemQty {
                        item_id: "part".into(),
                        quantity,
                        chance: 1.,
                        is_collectable: false,
                    }],
                    requirements: vec![],
                    display_requirements: vec![],
                    goal_categories: vec![],
                },
            );
        }
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        catalog
    }

    fn finite_boost_catalog(stat: &str, value: f64) -> GameCatalog {
        use mi2_data::{ComponentModifier, ItemQty, ModifierBundle, StatKey, ToolbeltCapability};
        let mut catalog = fixture(false);
        let skill = "MelvorBase:Smithing";
        let mut potion = catalog.items["part"].clone();
        potion.id = "potion".into();
        potion.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "potion".into(),
            requirements: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:ArtisanAction".into(),
                        name: stat.into(),
                    },
                    value,
                    local_context: Some(
                        serde_json::json!({"Component": {"Entity": skill, "Component": "Action"}}),
                    ),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
            can_equip_quantity: true,
            consumes_on: vec![],
        });
        catalog.items.insert(potion.id.clone(), potion);
        let mut bundle = catalog.items["part"].clone();
        bundle.id = "bundle".into();
        catalog.items.insert(bundle.id.clone(), bundle);
        let recipe = catalog.artisan_recipes.get_mut("bulk").unwrap();
        recipe.products[0].quantity = 1;
        let mut recipe = recipe.clone();
        recipe.id = "finish".into();
        recipe.skill_id = "MelvorBase:Crafting".into();
        recipe.products[0].item_id = "bundle".into();
        recipe.ingredients.items.push(ItemQty {
            item_id: "part".into(),
            quantity: 1,
        });
        catalog.artisan_recipes.insert(recipe.id.clone(), recipe);
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        catalog
    }

    #[test]
    fn mastery_potions_pay_for_whole_brews_and_ingredients_before_winning() {
        let skill = "MelvorBase:Smithing";
        let mut catalog = finite_boost_catalog("FlatInterval", -2000.);
        catalog.toolbelt_slots.insert(
            "SmithingPotion".into(),
            mi2_data::ToolbeltSlot {
                id: "SmithingPotion".into(),
                display_name: "Potion".into(),
                skill_id: Some(skill.into()),
                fits_type: "potion".into(),
                unlock_requirements: vec![],
            },
        );
        catalog.items.get_mut("potion").unwrap().display_name = "Speed Potion".into();
        let mut herb = catalog.items["part"].clone();
        herb.id = "herb".into();
        catalog.items.insert("herb".into(), herb);
        catalog.herblore_recipes.insert(
            "brew".into(),
            mi2_data::HerbloreRecipe {
                id: "brew".into(),
                display_name: "Brew".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                potion_group: None,
                potency: None,
                potion_class: None,
                base_experience: 1.,
                base_preparing_interval: 2500.,
                base_heating_interval: 2500.,
                base_stirring_interval: 2500.,
                base_bottling_interval: 2500.,
                ingredients: mi2_data::CostBundle {
                    items: vec![mi2_data::ItemQty {
                        item_id: "herb".into(),
                        quantity: 1,
                    }],
                    ..Default::default()
                },
                products: vec![ChanceItemQty {
                    item_id: "potion".into(),
                    quantity: 10,
                    chance: 1.,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let token = SimJobToken::new();
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("herb", 1);
        let task = MasteryGuildTask {
            id: "test".into(),
            skill_id: Some(skill.into()),
            category: "test".into(),
            custom_description: None,
            goal: Some(serde_json::json!({"Type":"MelvorBase:ArtisanCreateRecipe","Data":{}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        };
        let rates = precompute_skill_activity_rates(
            &catalog,
            &profile,
            skill,
            0.,
            &BTreeSet::new(),
            None,
            None,
            &token,
        )
        .unwrap();
        assert_eq!(rates.len(), 2);
        for (actions, bank, boosted) in [
            (1., true, false),
            (10., true, true),
            (10., false, false),
            (20., true, false),
        ] {
            let mut prices = Estimator::new(&catalog, &profile, bank, None, &token);
            let mut quote = None;
            let (_, winner, _, _, _) = match_task_to_best_activity_with_ceiling(
                &catalog,
                &profile,
                skill,
                &task,
                actions,
                &rates,
                &mut prices,
                f64::INFINITY,
                &mut quote,
            );
            let winner = winner.unwrap();
            assert_eq!(
                winner.display_name.contains("Speed Potion"),
                boosted,
                "actions={actions}, bank={bank}, winner={winner:?}"
            );
            if boosted {
                let bill = quote.unwrap().bill;
                assert_eq!(bill.stock.get("herb"), Some(&1));
                assert!((bill.hours * 3600. - 10.).abs() < 1e-6);
            }
        }
        assert_eq!(profile.owned_pool.bank_quantity("herb"), 1);
    }

    #[test]
    fn a_finite_boost_expires_inside_both_leaf_and_nested_quotes() {
        let catalog = finite_boost_catalog("FlatInterval", -2000.);
        let skill = "MelvorBase:Smithing";
        let token = SimJobToken::new();
        for stock in [0_u64, 1, 63, 64, 65, 100, 128, 133, 248, 249, 250, 999] {
            let mut profile = PlayerProfile::default();
            profile.owned_pool.set_bank_quantity("potion", stock);
            profile
                .skill_loadouts
                .entry(skill.into())
                .or_default()
                .potion = Some(ConsumableSlotConfig::new("potion", DepletionMode::Deplete));
            let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
            for (id, seconds) in [("part", 5), ("bundle", 10)] {
                let mut inputs = Inputs::default();
                inputs.per_hour.insert(id.into(), 1.);
                let bill = prices
                    .quote(&inputs, 249.)
                    .expect("the order remains possible after the last charge");
                let expected = (249 * seconds - 2 * stock.min(249)) as f64;
                assert_eq!(
                    bill.stock.get("potion").copied().unwrap_or_default(),
                    stock.min(249),
                    "{id} {stock}: {bill:?}"
                );
                assert!(
                    (bill.hours * 3600. - expected).abs() < 1e-6,
                    "{id} {stock}, expected {expected}s, got {bill:?}"
                );
            }
        }
    }

    #[test]
    fn finite_product_bonus_quotes_match_crafts_through_the_last_charge() {
        use crate::skills::{
            SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
        };
        use rand_core::SeedableRng;
        let catalog = finite_boost_catalog("FlatProductQuantity", 2.);
        let skill = "MelvorBase:Smithing";
        let token = SimJobToken::new();
        for stock in [0_u64, 1, 63, 64, 65, 83, 84, 85, 250] {
            let mut profile = PlayerProfile::default();
            profile.owned_pool.set_bank_quantity("potion", stock);
            let setup = SkillLoadout {
                potion: Some(ConsumableSlotConfig::new("potion", DepletionMode::Deplete)),
                ..Default::default()
            };
            profile.skill_loadouts.insert(skill.into(), setup.clone());
            let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
            for want in [64, 65, 250] {
                let actual = simulate_skill_trial(
                    &catalog,
                    &profile,
                    &setup,
                    &SkillActionTarget::Artisan {
                        skill_id: skill.into(),
                        recipe_id: "bulk".into(),
                        alternative_reward_mode_id: None,
                    },
                    &SkillSimConfig {
                        stop_condition: StopCondition::TargetItemQty {
                            item_id: "part".into(),
                            quantity: want,
                        },
                        progression_mode: ProgressionMode::FrozenSnapshot,
                        ..Default::default()
                    },
                    &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(0),
                );
                let made = actual.items_produced["part"];
                assert_eq!(actual.guaranteed_artisan_products["part"], made);
                for id in ["part", "bundle"] {
                    let bill = prices.priced(id, want, &Stock::new()).unwrap();
                    let assembly_time = if id == "bundle" {
                        want as f64 * 5. / 3600.
                    } else {
                        0.
                    };
                    assert!(
                        (bill.hours - actual.elapsed_hours - assembly_time).abs() < 1e-9,
                        "{stock} charges, {want} {id}, expected {} crafts, got {} s",
                        actual.actions_completed,
                        bill.hours * 3600.
                    );
                    assert_eq!(
                        bill.returned.get("part").copied().unwrap_or(0),
                        made - want,
                        "{stock} charges, {want} {id}"
                    );
                    assert_eq!(
                        bill.stock.get("potion"),
                        actual.consumables_consumed.get("potion")
                    );
                }
            }
        }
    }

    pub(super) fn event_order(rare: bool) -> (GameCatalog, PlayerProfile) {
        let mut catalog = finite_boost_catalog("FlatInterval", -2000.);
        let bonus = catalog.items["potion"]
            .capabilities
            .toolbelt
            .as_ref()
            .unwrap()
            .bonuses
            .clone();
        let mut profile = PlayerProfile::default();
        let skill = "MelvorBase:Smithing";
        if rare {
            catalog.rare_bonuses_events.insert(
                "bonus".into(),
                mi2_data::RareBonusesEvent {
                    id: "bonus".into(),
                    display_name: String::new(),
                    icon: String::new(),
                    event_type: String::new(),
                    chance: 1.,
                    charges: 4,
                    skill_id: Some(skill.into()),
                    consumes_on: vec![],
                    requirements: vec![],
                    bonuses: bonus,
                },
            );
            profile.active_rare_bonus_events.insert(
                skill.into(),
                mi2_data::profile::ActiveRareBonusEvent {
                    event_id: "bonus".into(),
                    charges_left: 4,
                    is_activated: true,
                },
            );
            // 210 seconds remaining. At three seconds per craft this is 70 lots.
            profile.rare_bonus_timer_ticks.insert(skill.into(), 1800);
        } else {
            catalog.astrology_bonuses_events.insert(
                "bonus".into(),
                mi2_data::AstrologyBonusesEvent {
                    id: "bonus".into(),
                    display_name: String::new(),
                    icon: String::new(),
                    event_type: String::new(),
                    chance: 1.,
                    charges: 70,
                    consumes_on: vec![mi2_data::TypedData {
                        kind: "MelvorBase:ArtisanPerformStep".into(),
                        data: serde_json::json!({"Recipe":"bulk"}),
                    }],
                    requirements: vec![],
                    bonuses: bonus,
                },
            );
            profile.active_astrology_bonus_event =
                Some(mi2_data::profile::ActiveAstrologyBonusEvent {
                    event_id: "bonus".into(),
                    charges_left: 70,
                    is_activated: true,
                });
        }
        (catalog, profile)
    }

    #[test]
    fn finite_events_expire_inside_long_supplier_quotes() {
        for rare in [false, true] {
            let (c, p) = event_order(rare);
            let token = SimJobToken::new();
            let mut prices = Estimator::new(&c, &p, true, None, &token);
            for (id, extra) in [("part", 0), ("bundle", 5)] {
                for n in [24, 70, 71, 124, 300] {
                    let bill = prices.priced(id, n, &Stock::new()).unwrap();
                    let expected = n * (5 + extra) - 2 * n.min(70);
                    assert!(
                        (bill.hours * 3600. - expected as f64).abs() < 1e-6,
                        "rare={rare} {id} {n}, expected {expected}s, got {}s",
                        bill.hours * 3600.
                    );
                }
            }
        }
    }

    #[test]
    fn finite_events_are_spent_once_across_linked_ingredient_orders() {
        let order = |id: &str, n: f64| Inputs {
            per_hour: BTreeMap::from([(id.into(), n)]),
            ..Default::default()
        };
        for rare in [false, true] {
            let (c, mut p) = event_order(rare);
            let token = SimJobToken::new();
            let mut prices = Estimator::new(&c, &p, true, None, &token);
            let first = prices.quote(&order("part", 24.), 1.).unwrap();
            let last = prices
                .quote_order(&order("part", 56.), 1., first.clone())
                .unwrap();
            assert!(
                (last.hours * 3600. - 260.).abs() < 1e-6,
                "rare={rare} got {}s",
                last.hours * 3600.
            );
            let both = prices
                .quote(
                    &Inputs {
                        per_hour: BTreeMap::from([("part".into(), 56.), ("bundle".into(), 24.)]),
                        ..Default::default()
                    },
                    1.,
                )
                .unwrap();
            assert!(
                (both.hours * 3600. - 380.).abs() < 1e-6,
                "rare={rare} got {}s",
                both.hours * 3600.
            );
            first.commit(&c, &mut p, &Bill::default());
            if rare {
                assert_eq!(
                    p.active_rare_bonus_events["MelvorBase:Smithing"].charges_left,
                    3
                );
                assert_eq!(p.rare_bonus_timer_ticks["MelvorBase:Smithing"], 2520);
            } else {
                assert_eq!(
                    p.active_astrology_bonus_event
                        .as_ref()
                        .unwrap()
                        .charges_left,
                    46
                );
            }
            last.commit(&c, &mut p, &first);
            assert!(p.active_rare_bonus_events.is_empty());
            assert!(p.active_astrology_bonus_event.is_none());
        }
    }

    #[test]
    fn mill_quotes_pay_whole_ingredient_batches_and_wait_for_production() {
        use mi2_data::{CostBundle, GrainMill, GrainMillRecipe, ItemQty};
        let mut catalog = fixture(false);
        let mut flour = catalog.items["part"].clone();
        flour.id = "flour".into();
        catalog.items.insert(flour.id.clone(), flour);
        catalog.grain_mills.insert(
            "mill".into(),
            GrainMill {
                id: "mill".into(),
                display_name: "Mill".into(),
                icon: String::new(),
                storage_items: vec!["part".into()],
                requirements: vec![],
            },
        );
        catalog.grain_mill_recipes.insert(
            "mill-recipe".into(),
            GrainMillRecipe {
                id: "mill-recipe".into(),
                display_name: "Flour".into(),
                icon: String::new(),
                category: None,
                base_experience: 2.,
                product: ItemQty {
                    item_id: "flour".into(),
                    quantity: 20,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "part".into(),
                        quantity: 10,
                    }],
                    ..Default::default()
                },
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let token = SimJobToken::new();
        let mut inputs = Inputs::default();
        inputs.per_hour.insert("flour".into(), 1.);
        for bank in [0, 10, 250, 500] {
            let mut profile = PlayerProfile::default();
            profile.owned_pool.set_bank_quantity("part", bank);
            let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
            for qty in [1_u64, 20, 21, 65, 1000] {
                let crafts = qty.div_ceil(20);
                let ingredients = crafts * 10;
                let prep = ingredients.saturating_sub(bank).div_ceil(100);
                let bill = prices.quote(&inputs, qty as f64).unwrap();
                let expected = (crafts * 300 + prep * 5) as f64;
                assert!(
                    (bill.hours * 3600. - expected).abs() < 1e-6,
                    "quantity {qty}, bank {bank}, expected {expected} s, got {bill:?}"
                );
                assert_eq!(
                    bill.stock.get("part").copied().unwrap_or_default(),
                    ingredients.min(bank)
                );
            }
        }
    }

    #[test]
    fn shortfall_names_currency_and_only_the_missing_stock() {
        let mut catalog = fixture(false);
        let points = "MelvorBase:PrayerPoints";
        catalog.currencies.insert(
            points.into(),
            mi2_data::Currency {
                id: points.into(),
                display_name: "Prayer Points".into(),
                display_name_short: "PP".into(),
                icon: String::new(),
                display_priority: 1,
            },
        );
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_currency(points, 37);
        profile.owned_pool.set_bank_quantity("part", 1);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        let mut activity = ActivityRate::default();
        activity.inputs.per_hour.insert(points.into(), 20.);
        activity.inputs.per_hour.insert("part".into(), 2.);
        let reason = prices.shortfall(&[(&activity, 3.)], 6.);
        assert!(
            reason.contains("Prayer Points ×3 more (37 available, 40 total)"),
            "{reason}"
        );
        assert!(
            reason.contains("Part ×3 more (1 available, 4 total)"),
            "{reason}"
        );
    }

    #[test]
    fn quotes_switch_recipes_in_either_order() {
        let catalog = fixture(true);
        let profile = PlayerProfile::default();
        let token = SimJobToken::new();
        let mut inputs = Inputs::default();
        inputs.per_hour.insert("part".into(), 1.);
        for orders in [[1., 1000.], [1000., 1.]] {
            let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
            for qty in orders {
                let seconds = prices.quote(&inputs, qty).unwrap().hours * 3600.;
                let expected = if qty == 1. { 1. } else { 50. };
                assert!((seconds - expected).abs() < 1e-6, "{qty}: {seconds}");
            }
        }
    }

    #[test]
    fn identical_pilot_sizes_do_not_share_competing_sources() {
        let mut catalog = fixture(true);
        catalog
            .artisan_recipes
            .get_mut("bulk")
            .unwrap()
            .base_interval = 80_000.;
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("part", 50);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        let mut inputs = Inputs::default();
        inputs.per_hour.insert("part".into(), 1.);
        // Both pilots request 64. The missing orders are 64 and 100.
        for (qty, expected) in [(114., 64.), (150., 80.)] {
            let bill = prices.quote(&inputs, qty).unwrap();
            assert_eq!(bill.stock["part"], 50);
            assert!((bill.hours * 3600. - expected).abs() < 1e-6);
        }
    }

    #[test]
    fn reserved_ingredients_change_the_competing_route() {
        let mut catalog = fixture(true);
        let mut ore = catalog.items["part"].clone();
        ore.id = "ore".into();
        catalog.items.insert(ore.id.clone(), ore);
        catalog
            .artisan_recipes
            .get_mut("bulk")
            .unwrap()
            .ingredients
            .items
            .push(mi2_data::ItemQty {
                item_id: "ore".into(),
                quantity: 1,
            });
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("ore", 10);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        let mut inputs = Inputs::default();
        inputs.per_hour.insert("part".into(), 1000.);
        let bulk = prices.quote(&inputs, 1.).unwrap();
        assert_eq!(bulk.stock["ore"], 10);
        assert!((bulk.hours * 3600. - 50.).abs() < 1e-6);
        inputs.per_hour.insert("ore".into(), 10.);
        let singles = prices.quote(&inputs, 1.).unwrap();
        assert_eq!(singles.stock["ore"], 10);
        assert!((singles.hours * 3600. - 1000.).abs() < 1e-6);

        // A reserved order must neither reuse nor poison the unreserved
        // rates. Compare warm and fresh order books around pack boundaries.
        for (qty, held) in [(900, 0), (901, 10), (901, 0), (99, 10), (100, 0), (101, 0)] {
            let reserved = if held == 0 {
                Stock::new()
            } else {
                Stock::from([("ore".into(), held)])
            };
            let warm = prices.priced("part", qty, &reserved).unwrap();
            let fresh = Estimator::new(&catalog, &profile, true, None, &token)
                .priced("part", qty, &reserved)
                .unwrap();
            assert_eq!(warm.hours, fresh.hours);
            assert_eq!(warm.stock, fresh.stock);
            assert_eq!(warm.returned, fresh.returned);
            assert_eq!(warm.purchases, fresh.purchases);
        }
    }

    #[test]
    fn competing_linear_sources_share_a_pilot_only_for_identical_balances() {
        let mut catalog = fixture(true);
        catalog.artisan_recipes.get_mut("bulk").unwrap().products[0].quantity = 1;
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("another", 100);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        for qty in [64, 128, 256] {
            let quote = prices.supply("part", qty, &Stock::new()).unwrap();
            let fresh = Estimator::new(&catalog, &profile, true, None, &token)
                .supply("part", qty, &Stock::new())
                .unwrap();
            assert_eq!(quote.hours, fresh.hours);
            assert_eq!(quote.stock, fresh.stock);
            assert!((quote.hours * 3600. - qty as f64).abs() < 1e-6);
        }
        assert!(matches!(&prices.pilots.routes["part"], Route::Stable(_)));
        assert_eq!(prices.pilots.samples.len(), 3);
    }

    #[test]
    fn oversized_batches_round_once_and_share_one_route() {
        let catalog = fixture(false);
        let profile = PlayerProfile::default();
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        for qty in [64_u64, 65, 100, 101, 100_001] {
            let seconds = prices.supply("part", qty, &Stock::new()).unwrap().hours * 3600.;
            let expected = qty.div_ceil(100) as f64 * 5.;
            assert!((seconds - expected).abs() < 1e-6, "{qty}: {seconds}");
        }
        assert!(matches!(prices.pilots.routes["part"], Route::Stable(_)));
        assert_eq!(prices.pilots.samples.len(), 1);
    }

    pub(in crate::mastery) fn pack_fixture(limit: i32) -> GameCatalog {
        use mi2_data::{CostBundle, Currency, ItemQty, ShopProvides, ShopPurchase};
        let mut catalog = fixture(false);
        catalog.artisan_recipes.clear();
        let mut other = catalog.items["part"].clone();
        other.id = "other".into();
        catalog.items.insert(other.id.clone(), other);
        catalog.currencies.insert(
            "coins".into(),
            Currency {
                id: "coins".into(),
                display_name: "Coins".into(),
                display_name_short: "C".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        catalog.shop_purchases.insert(
            "pack".into(),
            ShopPurchase {
                id: "pack".into(),
                display_name: "Pack".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides {
                    items: ["part", "other"]
                        .map(|id| ItemQty {
                            item_id: id.into(),
                            quantity: 20,
                        })
                        .into(),
                    ..Default::default()
                },
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: "coins".into(),
                        quantity: 15,
                    }],
                },
                allow_bulk_purchase: true,
                default_buy_limit: limit.into(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        catalog
    }

    pub(super) fn add_assembly(
        catalog: &mut GameCatalog,
        item: &str,
        ingredient: &str,
        yield_qty: i64,
    ) {
        let mut output = catalog.items["part"].clone();
        output.id = item.into();
        catalog.items.insert(output.id.clone(), output);
        let mut recipe = fixture(false).artisan_recipes.remove("bulk").unwrap();
        recipe.id = format!("make_{item}");
        recipe.ingredients.items.push(mi2_data::ItemQty {
            item_id: ingredient.into(),
            quantity: 1,
        });
        recipe.products[0].item_id = item.into();
        recipe.products[0].quantity = yield_qty;
        recipe.base_interval = 1000.;
        catalog.artisan_recipes.insert(recipe.id.clone(), recipe);
        catalog.acquisition_index = AcquisitionIndex::build(catalog);
    }

    #[test]
    fn impossible_recipe_proof_requires_empty_stock_and_no_other_source() {
        let mut catalog = fixture(false);
        add_assembly(&mut catalog, "product", "missing", 1);
        let token = SimJobToken::new();
        let mut profile = PlayerProfile::default();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        for n in [1, 64, 500] {
            assert!(prices.priced("product", n, &Stock::new()).is_none());
            assert_eq!(prices.orders.orders.read().unwrap().len(), 1);
            assert!(matches!(
                prices.orders.get_route("product"),
                Some(Route::Unavailable)
            ));
        }
        profile.owned_pool.set_bank_quantity("product", 1);
        let mut partial = Estimator::new(&catalog, &profile, true, None, &token);
        let quote = |n| Inputs {
            per_hour: BTreeMap::from([("product".to_string(), n)]),
            ..Default::default()
        };
        assert!(partial.quote(&quote(2.), 1.).is_none());
        assert!(matches!(
            partial.orders.get_route("product"),
            Some(Route::Unavailable)
        ));
        assert_eq!(partial.quote(&quote(1.), 1.).unwrap().hours, 0.);
        profile.owned_pool.set_bank_quantity("product", 0);
        profile
            .owned_pool
            .bank_quantities
            .insert("missing".into(), 2);
        let mut stocked = Estimator::new(&catalog, &profile, true, None, &token);
        assert!(stocked.supply("product", 3, &Stock::new()).is_none());
        assert_eq!(
            stocked.supply("product", 2, &Stock::new()).unwrap().stock["missing"],
            2
        );

        profile.owned_pool.bank_quantities.clear();
        catalog.artisan_recipes.get_mut("bulk").unwrap().products[0].item_id = "product".into();
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let mut alternate = Estimator::new(&catalog, &profile, true, None, &token);
        assert!(alternate.supply("product", 50, &Stock::new()).is_some());
    }

    #[test]
    fn cancelled_unbounded_order_does_not_poison_fresh_quotes() {
        let catalog = fixture(false);
        let profile = PlayerProfile::default();
        let cancelled = SimJobToken::new();
        cancelled.cancel();
        let mut first = Estimator::new(&catalog, &profile, true, None, &cancelled);
        assert!(first.priced("part", 100, &Stock::new()).is_none());
        let live = SimJobToken::new();
        let mut fresh =
            Estimator::new(&catalog, &profile, true, None, &live).with_orders(&first.orders);
        assert!(fresh.priced("part", 100, &Stock::new()).is_some());
    }

    #[test]
    fn bounded_order_checks_the_combined_time_of_independent_inputs() {
        let mut catalog = fixture(false);
        let mut other = catalog.items["part"].clone();
        other.id = "other".into();
        catalog.items.insert(other.id.clone(), other);
        let mut second = catalog.artisan_recipes["bulk"].clone();
        second.id = "second".into();
        second.products[0].item_id = "other".into();
        catalog.artisan_recipes.insert(second.id.clone(), second);
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let profile = PlayerProfile::default();
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        let mut inputs = Inputs::default();
        inputs.per_hour.insert("part".into(), 432000.);
        inputs.per_hour.insert("other".into(), 432000.);
        let full = prices.quote(&inputs, 1.).unwrap();
        assert!((full.hours - 12.).abs() < 1e-6);
        assert!(matches!(
            prices.quote_bounded_outcome(&inputs, 1., 10.),
            QuoteOutcome::BudgetExceeded
        ));
        assert_eq!(
            prices.quote_bounded(&inputs, 1., 12.).unwrap().hours,
            full.hours
        );
    }

    #[test]
    fn exhausted_sibling_pack_falls_back_to_crafting_after_using_change() {
        let mut catalog = pack_fixture(1);
        let fallback = fixture(false).artisan_recipes.remove("bulk").unwrap();
        catalog
            .artisan_recipes
            .insert(fallback.id.clone(), fallback);
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_currency("coins", 30);
        let mut inputs = Inputs::default();
        inputs.per_hour.insert("other".into(), 20.);
        inputs.per_hour.insert("part".into(), 21.);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        let bill = prices
            .quote(&inputs, 1.)
            .expect("one pack plus the fallback recipe");
        assert_eq!(bill.purchases["pack"], 1);
        assert_eq!(bill.stock["coins"], 15);
        assert!((bill.hours * 3600. - 5.).abs() < 1e-6);
        assert_eq!(
            prices.priced("part", 1, &Stock::new()).unwrap().purchases["pack"],
            1
        );
    }

    #[test]
    fn price_nested_batches_after_using_the_actual_bank() {
        let mut catalog = fixture(false);
        add_assembly(&mut catalog, "product", "part", 1);
        let token = SimJobToken::new();
        for stock in [0_u64, 5, 150] {
            let mut profile = PlayerProfile::default();
            profile.owned_pool.set_bank_quantity("part", stock);
            let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
            for qty in [100_u64, 101, 65, 205, 206, 999, 12_345, 1_000_001] {
                let bill = prices.supply("product", qty, &Stock::new()).unwrap();
                let lots = qty.saturating_sub(stock).div_ceil(100);
                let expected = (qty + lots * 5) as f64;
                assert!(
                    (bill.hours * 3600. - expected).abs() < 1e-6,
                    "{qty} items, {stock} parts on hand, expected {expected} s, got {} s",
                    bill.hours * 3600.
                );
                assert_eq!(bill.stock.get("part").copied().unwrap_or(0), stock.min(qty));
                assert_eq!(
                    bill.returned.get("part").copied().unwrap_or(0),
                    lots * 100 - qty.saturating_sub(stock)
                );
            }
        }
    }

    #[test]
    fn nested_limited_shop_lots_keep_their_change_and_sibling_delivery() {
        let mut catalog = pack_fixture(6);
        add_assembly(&mut catalog, "assembled", "part", 1);
        let mut profile = PlayerProfile::default();
        profile.shop_purchases.insert("pack".into(), 1);
        profile.owned_pool.set_currency("coins", 75);
        profile.owned_pool.set_bank_quantity("part", 3);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        let mut inputs = Inputs::default();
        inputs.per_hour.insert("assembled".into(), 1.);
        inputs.per_hour.insert("other".into(), 1.);
        let bill = prices.quote(&inputs, 99.).unwrap();
        assert_eq!(bill.purchases["pack"], 5);
        assert_eq!(bill.stock["coins"], 75);
        assert_eq!(bill.stock["part"], 3);
        assert_eq!(bill.returned["part"], 4);
        assert_eq!(bill.returned["other"], 1);
        assert!(prices.quote(&inputs, 101.).is_none());
        inputs.per_hour.remove("other");
        assert!(prices.quote(&inputs, 103.).is_some());
        assert!(prices.quote(&inputs, 104.).is_none());
    }

    #[test]
    fn mastery_quotes_share_paid_packs_and_keep_change_across_milestones() {
        let catalog = pack_fixture(0);
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_currency("coins", 15);
        let mut inputs = Inputs::default();
        inputs.per_hour.insert("part".into(), 1.);
        inputs.per_hour.insert("other".into(), 1.);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        let first = prices.quote(&inputs, 7.).unwrap();
        let second = prices.quote(&inputs, 20.).unwrap();
        assert!(prices.quote(&inputs, 21.).is_none());
        assert_eq!(first.stock["coins"], 15);
        first.commit(&catalog, &mut profile, &Bill::default());
        assert_eq!(profile.owned_pool.currency("coins"), 0);
        for id in ["part", "other"] {
            assert_eq!(profile.owned_pool.bank_quantity(id), 13);
        }
        second.commit(&catalog, &mut profile, &first);
        for id in ["part", "other"] {
            assert_eq!(profile.owned_pool.bank_quantity(id), 0);
        }
    }

    #[test]
    fn a_mastery_pilot_cannot_multiply_a_limited_pack() {
        let catalog = pack_fixture(5);
        let mut profile = PlayerProfile::default();
        profile.shop_purchases.insert("pack".into(), 1);
        profile.owned_pool.set_currency("coins", 300);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        let mut inputs = Inputs::default();
        inputs.per_hour.insert("part".into(), 1.);
        let valid = prices.quote(&inputs, 65.).unwrap();
        assert_eq!(valid.stock["coins"], 60);
        assert!(prices.quote(&inputs, 81.).is_none());
        valid.commit(&catalog, &mut profile, &Bill::default());
        assert_eq!(profile.shop_purchase_count("pack"), 5);
        assert_eq!(profile.owned_pool.bank_quantity("part"), 15);
        assert_eq!(profile.owned_pool.bank_quantity("other"), 80);
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        assert!(prices.quote(&inputs, 16.).is_none());
    }

    #[test]
    fn preserved_new_currency_stays_in_the_wallet_between_steps() {
        let catalog = pack_fixture(0);
        let mut profile = PlayerProfile::default();
        // A non-GP currency earned for the first time in prep was still
        // required to start the last, preserved action.
        let initial = Bill {
            returned: Stock::from([("coins".into(), 15)]),
            ..Default::default()
        };
        initial.commit(&catalog, &mut profile, &Bill::default());
        assert_eq!(profile.owned_pool.currency("coins"), 15);
        assert_eq!(profile.owned_pool.bank_quantity("coins"), 0);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
        let input = Inputs::from_trial(
            &SkillTrialOutcome {
                actions_completed: 1,
                currency_spent: Stock::from([("coins".into(), 15)]),
                ..Default::default()
            },
            None,
            false,
            false,
            1.,
        );
        let paid = prices.quote(&input, 1.).unwrap();
        assert!(prices.quote(&input, 2.).is_none());
        paid.commit(&catalog, &mut profile, &Bill::default());
        assert_eq!(profile.owned_pool.currency("coins"), 0);
    }

    #[test]
    fn direct_cost_and_shop_pack_cannot_spend_the_same_legacy_gold() {
        let mut catalog = pack_fixture(0);
        let gp = "MelvorBase:GoldPieces";
        let mut coins = catalog.currencies.remove("coins").unwrap();
        coins.id = gp.into();
        catalog.currencies.insert(gp.into(), coins);
        catalog
            .shop_purchases
            .get_mut("pack")
            .unwrap()
            .costs
            .currencies[0]
            .currency_id = gp.into();
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let token = SimJobToken::new();
        let mut input = Inputs::default();
        input.per_hour.insert(gp.into(), 1.);
        input.per_hour.insert("part".into(), 1.);
        for wallet in [gp, "MelvorBase:GP"] {
            let mut profile = PlayerProfile::default();
            profile.owned_pool.set_currency(wallet, 15);
            let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
            assert!(prices.quote(&input, 1.).is_none(), "wallet {wallet}");
            profile.owned_pool.set_currency(wallet, 16);
            let mut prices = Estimator::new(&catalog, &profile, true, None, &token);
            let paid = prices.quote(&input, 1.).unwrap();
            paid.commit(&catalog, &mut profile, &Bill::default());
            assert_eq!(profile.owned_pool.currency(wallet), 0);
        }
    }

    #[test]
    fn prayer_supplier_prices_cannot_change_the_original_quiver_or_other_quotes() {
        use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let mut p = PlayerProfile::default();
        p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
        let combat = "MelvorBase:Combat";
        let bow = "MelvorBase:NormalBow";
        let ammo = "MelvorBase:StoneArrows";
        let sword = "MelvorBase:StoneSword";
        for (item, n) in [(bow, 1), (ammo, 10), (sword, 1)] {
            p.owned_pool.set_bank_quantity(item, n);
        }
        p.set_skill_progress(
            "MelvorBase:Woodcutting".to_owned(),
            2,
            crate::skills::standard_xp_for_level(2),
        );
        p.set_skill_progress(
            "MelvorBase:Ranged".to_owned(),
            30,
            crate::skills::standard_xp_for_level(30),
        );
        let kit = p.skill_loadouts.entry(combat.into()).or_default();
        kit.equipment.insert("MelvorBase:Weapon".into(), bow.into());
        kit.equipment.insert("MelvorBase:Ammo".into(), ammo.into());
        kit.ammo = Some(ConsumableSlotConfig::new(ammo, DepletionMode::Deplete));
        let token = SimJobToken::new();
        let mut est = Estimator::new(c, &p, true, None, &token);
        let points = "MelvorBase:PrayerPoints";
        let prepared = est
            .prepared_supply(&p, points)
            .expect("finite bow replaced");
        assert_eq!(
            prepared.profile.loadout_for_skill(combat).equipment["MelvorBase:Weapon"],
            sword
        );
        assert!(!Arc::ptr_eq(
            &prepared.cache.pricing,
            &est.orders.cache.pricing
        ));
        assert!(Arc::ptr_eq(
            &prepared,
            &est.prepared_supply(&p, points).unwrap()
        ));
        assert_eq!(
            p.loadout_for_skill(combat).equipment["MelvorBase:Weapon"],
            bow
        );
        let isolated = Estimator::new(c, &p, true, None, &token)
            .supply("MelvorBase:Stone", 5, &Stock::new())
            .unwrap();
        let _ = est.supply(points, 5, &Stock::new());
        let after = est.supply("MelvorBase:Stone", 5, &Stock::new()).unwrap();
        assert_eq!(isolated.hours, after.hours);
    }

    #[test]
    fn a_journal_only_change_reprices_later_tasks_even_after_a_banked_row() {
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let animal = "MelvorBase:WildChicken";
        let hunt = "MelvorBase:Hunting";
        let target = "MelvorBase:Beastcrafting";
        let mut p = PlayerProfile::default();
        p.set_skill_progress(
            hunt.to_owned(),
            50,
            crate::skills::standard_xp_for_level(50),
        );
        crate::skills::hunting::credit_journal(
            &mut p,
            animal,
            crate::skills::hunting_journal_xp_for_level(19),
        );
        let mut next = p.clone();
        let mut bill = Bill::default();
        bill.supplier_journals.insert(
            animal.into(),
            crate::skills::hunting_journal_xp_for_level(20)
                - crate::skills::hunting_journal_xp_for_level(19),
        );
        assert!(bill.project_suppliers(&mut next, &Bill::default(), target));
        bill.remember_supplier_levels(&next, target);
        let banked = Bill::default();
        let expected = Bill::expected_supplier_levels(c, &p, target, [&bill, &banked]);
        assert_eq!(next.skill_level(hunt), p.skill_level(hunt));
        assert_eq!(next.hunting_journal[animal].journal_level, 20);
        assert!(!expected.diverged(&next));
        assert!(expected.diverged(&p));
        assert!(Bill::expected_supplier_levels(c, &p, target, [&banked]).diverged(&next));
    }

    fn feather_profile(c: &GameCatalog) -> PlayerProfile {
        let mut p = PlayerProfile::default();
        for skill in ["Hunting", "Crafting", "Woodcutting"] {
            p.set_skill_progress(
                format!("MelvorBase:{skill}"),
                15,
                crate::skills::standard_xp_for_level(15),
            );
        }
        let snare = "MelvorBase:BasicSnare";
        let animal = "MelvorBase:WildChicken";
        let item = "MelvorBase:Feathers";
        p.set_item_statistic("MelvorBase:CraftingItemGained", snare, 5.);
        p.owned_pool.set_bank_quantity(snare, 100_000);
        let src = c
            .acquisition_index
            .planning_sources_for_item(item, &p)
            .into_iter()
            .find(|s| {
                matches!(&s.kind, mi2_data::acquisition::SourceKind::Gathering {
                recipe_id, .. } if recipe_id == animal)
            })
            .unwrap();
        p.preferred_sources.insert(item.into(), src.source_id);
        p
    }

    #[test]
    fn frozen_supplier_prices_keep_progress_within_a_hunting_journal_level() {
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let animal = "MelvorBase:WildChicken";
        let mut early = feather_profile(c);
        early.hunting_journal.entry(animal.into()).or_default();
        let mut late = early.clone();
        late.hunting_journal.get_mut(animal).unwrap().journal_xp =
            crate::skills::hunting_journal_xp_for_level(2) - 0.5;
        let token = SimJobToken::new();
        let probes = ProbeBook::for_job(&token);
        let price = |profile: &PlayerProfile, probes: &ProbeBook| {
            let mut inputs = Inputs::default();
            inputs.per_hour.insert("MelvorBase:Feathers".into(), 2000.);
            Estimator::new(c, profile, true, None, &token)
                .with_probes(probes)
                .with_orders(&probes.guild.orders(c, profile, true, probes))
                .quote(&inputs, 1.)
                .unwrap()
                .hours
        };
        let before = price(&early, &probes);
        let after = price(&late, &probes);
        assert_eq!(after, price(&late, &ProbeBook::for_job(&token)));
        assert_ne!(
            before, after,
            "the second profile reaches its journal bonus earlier"
        );
        assert_eq!(before, price(&early, &probes));
    }

    #[test]
    fn a_long_hunting_quote_depletes_finite_bait_only_once() {
        use crate::chain::{OrderProbe, resolve_dag_plan, simulate_chain_trial};
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let animal = "MelvorBase:WildChicken";
        let bait = c.hunting_animals[animal].preferred_bait.clone().unwrap();
        let mut req = ChainRequest::new(
            feather_profile(c),
            ChainTarget::Item {
                item_id: "MelvorBase:Feathers".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(150_000);
        req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
        req.use_bank_for_submaterials = true;
        req.profile.owned_pool.set_bank_quantity(&bait, 10);
        let mut plan = resolve_dag_plan(c, &req, None).unwrap();
        let root = plan.root_idx;
        let node = &mut plan.nodes[root];
        assert!(
            matches!(&node.source_kind, mi2_data::acquisition::SourceKind::Gathering { recipe_id, .. } if recipe_id == animal)
        );
        node.self_sustain_items.remove(&bait);
        let mut slot = ConsumableSlotConfig::new(&bait, DepletionMode::Deplete);
        slot.quantity_override = Some(10);
        node.loadout.bait = Some(slot);
        plan.order_probe = Some(OrderProbe {
            units: 32,
            requested: 150_000,
            check_survival: false,
        });
        let sample = simulate_chain_trial(c, &req, &plan, None, req.seed, false);
        assert!(!sample.incomplete);
        assert!(sample.output_quantity >= 150_000.);
        assert_eq!(sample.node_samples[root].consumables_consumed[&bait], 10.);
    }

    #[test]
    fn long_feather_orders_pay_journal_training_before_projecting_the_cap() {
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let animal = "MelvorBase:WildChicken";
        let item = "MelvorBase:Feathers";
        let p = feather_profile(c);
        let token = SimJobToken::new();
        let quote = |p: &PlayerProfile, qty: f64| {
            let mut inputs = Inputs::default();
            inputs.per_hour.insert(item.into(), qty);
            Estimator::new(c, p, true, None, &token)
                .quote(&inputs, 1.)
                .unwrap()
        };
        let short = quote(&p, 150.);
        let long = quote(&p, 150_000.);
        let mut future = p.clone();
        let skill = "MelvorBase:Beastcrafting";
        short.project_suppliers(&mut future, &Bill::default(), skill);
        assert!(future.hunting_journal[animal].journal_level < 20);
        long.project_suppliers(&mut future, &short, skill);
        let level = future.hunting_journal[animal].journal_level;
        assert_eq!(level, crate::skills::HUNTING_JOURNAL_LEVEL_CAP);
        assert!(
            (future.hunting_journal[animal].journal_xp - long.supplier_journals[animal]).abs()
                < 1e-6
        );
        assert!(!p.hunting_journal.contains_key(animal));
        assert!(
            long.hours > short.hours && long.hours < 1000. * short.hours,
            "short={} long={}",
            short.hours,
            long.hours
        );
        let prior = future.clone();
        assert!(!long.project_suppliers(&mut future, &long, skill));
        assert_eq!(future, prior);
    }

    #[test]
    fn single_recipe_with_banked_hunting_child_reprices_past_stock() {
        use mi2_data::{
            ComponentModifier, CostBundle, HuntingAnimal, HuntingTrapCapability, ItemQty, StatKey,
        };
        let mut base = GameCatalog::default();
        let make_item = |id: &str| Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "GP".into(),
                quantity: 1,
            },
            capabilities: Default::default(),
            bank_tags: vec![],
            ignore_completion: false,
        };
        for id in ["product", "hide", "leather", "trap", "bait"] {
            base.items.insert(id.into(), make_item(id));
        }
        let hunting_mod = |name: &str, value: f64| ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:HuntingAction".into(),
                name: name.into(),
            },
            value,
            local_context: Some(
                serde_json::json!({"Component":{"Entity":"MelvorBase:Hunting","Component":"Action"}}),
            ),
            from_context: None,
            condition: None,
            scaling: None,
        };
        base.items
            .get_mut("trap")
            .unwrap()
            .capabilities
            .hunting_trap = Some(HuntingTrapCapability {
            trap_type: "snare".into(),
            trap_bonuses: vec![hunting_mod("PercentTrappingInterval", -0.8)],
            fail_bonuses: vec![],
        });
        let make_recipe =
            |id: &str, ing: Option<(&str, i64)>, prod: &str, qty: i64, ms: f64| ArtisanRecipe {
                id: id.into(),
                skill_id: "MelvorBase:Smithing".into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 1.,
                base_interval: ms,
                steps: 1,
                ingredients: CostBundle {
                    items: ing
                        .map(|(item_id, quantity)| ItemQty {
                            item_id: item_id.into(),
                            quantity,
                        })
                        .into_iter()
                        .collect(),
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: prod.into(),
                    quantity: qty,
                    chance: 1.,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            };
        let boar = HuntingAnimal {
            id: "boar".into(),
            display_name: "Boar".into(),
            icon: String::new(),
            location: String::new(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("snare".into()),
            base_experience: 1.,
            log_to_journal: false,
            base_journal_tracking_experience: 0.,
            base_journal_trapping_experience: 0.,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.,
            base_max_track_interval: 1000.,
            base_min_trap_interval: 10_000.,
            base_max_trap_interval: 10_000.,
            base_track_success_chance: 1.,
            base_trap_success_chance: 1.,
            products: vec![ChanceItemQty {
                item_id: "hide".into(),
                quantity: 1,
                chance: 1.,
                is_collectable: false,
            }],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        };
        let assert_matches_fresh =
            |label: &str, catalog: &GameCatalog, profile: &PlayerProfile, qtys: [u64; 2]| {
                let token = SimJobToken::new();
                for order in [qtys, [qtys[1], qtys[0]]] {
                    let mut prices = Estimator::new(catalog, profile, true, None, &token);
                    for qty in order {
                        let got = prices
                            .supply("product", qty, &Stock::new())
                            .unwrap_or_else(|| panic!("{label} qty={qty}: expected Some"));
                        let fresh = Estimator::new(catalog, profile, true, None, &token)
                            .supply("product", qty, &Stock::new())
                            .unwrap_or_else(|| panic!("{label} fresh qty={qty}: expected Some"));
                        assert!(
                            (got.hours - fresh.hours).abs() < 1e-9,
                            "{label} qty={qty} order={order:?}: got {}s fresh {}s",
                            got.hours * 3600.,
                            fresh.hours * 3600.
                        );
                        assert_eq!(got.stock, fresh.stock, "{label} qty={qty}");
                    }
                    assert!(
                        matches!(prices.pilots.routes["product"], Route::Competing),
                        "{label}: expected Route::Competing"
                    );
                }
            };

        // 1. Single Hunting child with unobtainable trap -> Trapless fallback.
        let mut cat_trapless = base.clone();
        cat_trapless.artisan_recipes.insert(
            "make_product".into(),
            make_recipe("make_product", Some(("hide", 1)), "product", 1, 1000.),
        );
        cat_trapless
            .hunting_animals
            .insert("boar".into(), boar.clone());
        cat_trapless.acquisition_index = AcquisitionIndex::build(&cat_trapless);
        let mut hide_bank = PlayerProfile::default();
        hide_bank.owned_pool.set_bank_quantity("hide", 5);
        assert_matches_fresh("unobtainable trap", &cat_trapless, &hide_bank, [5, 10]);

        // 2. Single Hunting child with expensive trap (100s) vs Trapless (11s).
        let mut cat_expensive = cat_trapless.clone();
        cat_expensive.artisan_recipes.insert(
            "make_trap".into(),
            make_recipe("make_trap", None, "trap", 1, 100_000.),
        );
        cat_expensive.acquisition_index = AcquisitionIndex::build(&cat_expensive);
        assert_matches_fresh("expensive trap", &cat_expensive, &hide_bank, [5, 10]);

        // 3. Competing sources on child `hide`: Hunting (trap required) vs craft_hide (10s).
        let mut cat_competing = cat_trapless.clone();
        cat_competing
            .hunting_animals
            .get_mut("boar")
            .unwrap()
            .enable_trapless = false;
        cat_competing.artisan_recipes.insert(
            "craft_hide".into(),
            make_recipe("craft_hide", None, "hide", 1, 10_000.),
        );
        cat_competing.acquisition_index = AcquisitionIndex::build(&cat_competing);
        assert_matches_fresh("competing child", &cat_competing, &hide_bank, [5, 10]);

        // 4. Grandchild Hunting: `product` <- banked `leather` <- `hide` (Hunting vs craft).
        let mut cat_grandchild = cat_competing.clone();
        cat_grandchild.artisan_recipes.insert(
            "make_product".into(),
            make_recipe("make_product", Some(("leather", 1)), "product", 1, 1000.),
        );
        cat_grandchild.artisan_recipes.insert(
            "make_leather".into(),
            make_recipe("make_leather", Some(("hide", 1)), "leather", 1, 1000.),
        );
        cat_grandchild.acquisition_index = AcquisitionIndex::build(&cat_grandchild);
        let mut leather_bank = PlayerProfile::default();
        leather_bank.owned_pool.set_bank_quantity("leather", 5);
        assert_matches_fresh(
            "grandchild hunting",
            &cat_grandchild,
            &leather_bank,
            [5, 10],
        );

        // 5. Multi-yield batch root (`10 hide -> 100 product`) with `10 hide` banked.
        let mut cat_batch = cat_competing.clone();
        cat_batch.artisan_recipes.insert(
            "make_product".into(),
            make_recipe("make_product", Some(("hide", 10)), "product", 100, 5000.),
        );
        cat_batch.acquisition_index = AcquisitionIndex::build(&cat_batch);
        let mut batch_bank = PlayerProfile::default();
        batch_bank.owned_pool.set_bank_quantity("hide", 10);
        assert_matches_fresh("batch root", &cat_batch, &batch_bank, [50, 150]);

        // 6. Single Hunting child with unobtainable preferred_bait and no trap_type.
        let mut cat_bait = base.clone();
        cat_bait.artisan_recipes.insert(
            "make_product".into(),
            make_recipe("make_product", Some(("hide", 1)), "product", 1, 1000.),
        );
        let mut baited_boar = boar;
        baited_boar.trap_type = None;
        baited_boar.preferred_bait = Some("bait".into());
        baited_boar.base_trap_success_chance = 0.5;
        baited_boar
            .bait_modifier_template
            .push(hunting_mod("FlatTrappingSuccessChance", 0.5));
        cat_bait.hunting_animals.insert("boar".into(), baited_boar);
        cat_bait.acquisition_index = AcquisitionIndex::build(&cat_bait);
        assert_matches_fresh("unobtainable bait", &cat_bait, &hide_bank, [5, 10]);
    }

    #[test]
    fn only_reuse_a_nested_route_when_the_ingredient_source_is_stable() {
        use mi2_data::{CostBundle, ItemQty};
        let token = SimJobToken::new();

        // Linear single-source chain with banked child stays Route::Stable.
        let mut linear = fixture(false);
        let mut product = linear.items["part"].clone();
        product.id = "product".into();
        linear.items.insert(product.id.clone(), product);
        linear.artisan_recipes.insert(
            "make_product".into(),
            ArtisanRecipe {
                id: "make_product".into(),
                skill_id: "MelvorBase:Smithing".into(),
                display_name: "make_product".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 1.,
                base_interval: 1000.,
                steps: 1,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "part".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "product".into(),
                    quantity: 1,
                    chance: 1.,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        linear.acquisition_index = AcquisitionIndex::build(&linear);
        let mut banked = PlayerProfile::default();
        banked.owned_pool.set_bank_quantity("part", 5);
        let mut prices = Estimator::new(&linear, &banked, true, None, &token);
        for qty in [5, 10, 100] {
            let got = prices.supply("product", qty, &Stock::new()).unwrap();
            let fresh = Estimator::new(&linear, &banked, true, None, &token)
                .supply("product", qty, &Stock::new())
                .unwrap();
            assert!((got.hours - fresh.hours).abs() < 1e-9);
            assert_eq!(got.stock, fresh.stock);
        }
        assert!(matches!(prices.pilots.routes["product"], Route::Stable(_)));

        // A single parent with no bank stock can still switch its child
        // provider. One part costs a second, but 100 cost five seconds.
        let mut competing = fixture(true);
        let mut product = competing.items["part"].clone();
        product.id = "product".into();
        competing.items.insert(product.id.clone(), product);
        competing.artisan_recipes.insert(
            "make_product".into(),
            linear.artisan_recipes["make_product"].clone(),
        );
        competing.acquisition_index = AcquisitionIndex::build(&competing);
        let empty = PlayerProfile::default();
        let mut prices = Estimator::new(&competing, &empty, true, None, &token);
        for (qty, seconds) in [(1, 2.), (100, 105.), (1, 2.)] {
            let bill = prices.supply("product", qty, &Stock::new()).unwrap();
            assert!((bill.hours * 3600. - seconds).abs() < 1e-6);
        }
        assert!(matches!(prices.pilots.routes["product"], Route::Competing));

        competing.artisan_recipes.get_mut("bulk").unwrap().products[0].quantity = 1;
        competing.acquisition_index = AcquisitionIndex::build(&competing);
        let mut prices = Estimator::new(&competing, &empty, true, None, &token);
        for qty in [1, 100] {
            let bill = prices.supply("product", qty, &Stock::new()).unwrap();
            assert!((bill.hours * 3600. - 2. * qty as f64).abs() < 1e-6);
        }
        assert!(matches!(prices.pilots.routes["product"], Route::Stable(_)));
    }

    #[test]
    fn supply_reuses_req_and_stable_plan_caches_none_and_preserves_smaller_orders() {
        let token = SimJobToken::new();

        // 1. Both req and Route::Stable Box<ResolvedDagPlan> are reused in place (no clone).
        let cat_ok = fixture(false);
        let empty = PlayerProfile::default();
        let mut est = Estimator::new(&cat_ok, &empty, true, None, &token);
        assert!(est.req.is_none());
        let ok = est.supply("part", 5, &Stock::new()).expect("ok bill");
        assert!((ok.hours * 3600. - 5.0).abs() < 1e-6);
        assert!(est.req.is_some());
        let req_ptr = est.req.as_ref().unwrap() as *const ChainRequest;
        let plan_ptr = match &est.pilots.routes["part"] {
            Route::Stable(p) => (&**p) as *const crate::chain::ResolvedDagPlan,
            _ => panic!("expected Route::Stable"),
        };
        let ok2 = est
            .supply("part", 100, &Stock::new())
            .expect("second ok bill");
        assert!((ok2.hours * 3600. - 5.0).abs() < 1e-6);
        let plan_ptr_after = match &est.pilots.routes["part"] {
            Route::Stable(p) => (&**p) as *const crate::chain::ResolvedDagPlan,
            _ => panic!("expected Route::Stable"),
        };
        assert_eq!(
            plan_ptr_after, plan_ptr,
            "Route::Stable plan must be reused without cloning"
        );
        let miss = est.supply("nonexistent_item", 1, &Stock::new());
        assert!(miss.is_none());
        assert!(est.req.is_some());
        assert_eq!(est.req.as_ref().unwrap() as *const ChainRequest, req_ptr);

        // 2. Deterministic Err(None) failure (pinned stable shop route with 0 coins) caches
        //    Some(None) in pilots.samples, keeps Route::Stable, and returns None from cache.
        let cat_broke = pack_fixture(5);
        let mut rich = PlayerProfile::default();
        rich.owned_pool.set_currency("coins", 100);
        let mut seed_req = ChainRequest::new(
            rich,
            ChainTarget::Item {
                item_id: "part".into(),
            },
        );
        seed_req.mode = CalcMode::TargetQuantity(20);
        seed_req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
        seed_req.fund_gp = true;
        let mut stable_plan = route(&cat_broke, &seed_req, None, None).expect("funded pack route");
        for node in &mut stable_plan.nodes {
            node.selection_reason = crate::chain::SourceSelectionReason::ExplicitOverride;
        }
        let mut est_broke = Estimator::new(&cat_broke, &empty, true, None, &token);
        est_broke
            .pilots
            .routes
            .insert("part".into(), Route::Stable(Box::new(stable_plan)));
        assert!(est_broke.supply("part", 20, &Stock::new()).is_none());
        assert!(est_broke.req.is_some());
        assert!(
            matches!(est_broke.pilots.routes["part"], Route::Stable(_)),
            "Err(None) must not downgrade Route::Stable"
        );
        assert!(
            est_broke.pilots.samples.values().any(|v| v.is_none()),
            "deterministic Err(None) must be cached as Some(None)"
        );
        let samples_after_first = est_broke.pilots.samples.len();
        assert!(est_broke.supply("part", 20, &Stock::new()).is_none());
        assert_eq!(est_broke.pilots.samples.len(), samples_after_first);

        // 3. Even after a route is downgraded to Route::Competing (e.g. from a failing larger
        //    order), subsequent orders re-resolve cleanly from scratch with zero sticky ban,
        //    matching a fresh Estimator deterministically across worker orderings.
        let mut est_comp = Estimator::new(&cat_ok, &empty, true, None, &token);
        est_comp
            .pilots
            .routes
            .insert("part".into(), Route::Competing);
        let recovered = est_comp
            .supply("part", 5, &Stock::new())
            .expect("freshly re-resolved bill");
        let fresh = Estimator::new(&cat_ok, &empty, true, None, &token)
            .supply("part", 5, &Stock::new())
            .expect("fresh bill");
        assert!((recovered.hours - fresh.hours).abs() < 1e-9);
        assert!((recovered.hours * 3600. - 5.0).abs() < 1e-6);
        assert_eq!(recovered.stock, fresh.stock);
        assert!(est_comp.req.is_some());
    }

    #[test]
    fn starting_bank_snapshot_honors_consumable_override_and_returned_net_spend() {
        let cat = GameCatalog::default();
        let mut p = PlayerProfile::default();
        p.owned_pool
            .bank_quantities
            .insert("item_zeroed".into(), 100);
        p.owned_pool
            .consumable_quantities
            .insert("item_zeroed".into(), 0);
        p.owned_pool
            .bank_quantities
            .insert("item_lowered".into(), 100);
        p.owned_pool
            .consumable_quantities
            .insert("item_lowered".into(), 5);
        p.owned_pool.bank_quantities.insert("item_plain".into(), 10);

        let start = starting_bank_snapshot(&cat, &p);
        assert_eq!(start.get("item_zeroed").copied().unwrap_or(0), 0);
        assert_eq!(start.get("item_lowered").copied().unwrap_or(0), 5);
        assert_eq!(start.get("item_plain").copied().unwrap_or(0), 10);

        // Simulate a Bill::commit drawing stock=10 with returned=8 (net spend = 2).
        let mut bill = Bill::default();
        bill.stock.insert("item_plain".into(), 10);
        bill.returned.insert("item_plain".into(), 8);
        let mut working = p.clone();
        bill.commit(&cat, &mut working, &Bill::default());
        let final_snap = starting_bank_snapshot(&cat, &working);
        assert_eq!(final_snap.get("item_plain").copied().unwrap_or(0), 8);
        assert_eq!(
            start["item_plain"].saturating_sub(final_snap["item_plain"]),
            2
        );
    }

    #[test]
    fn w6_p2_3_subtract_breakdown_retains_gp_only_prep_steps() {
        let mut cur = Bill::default();
        cur.prep_steps.push(MasteryPrepStep {
            item_id: "test:ShopFee".into(),
            item_name: "Shop Fee".into(),
            icon: String::new(),
            source_label: "Shop".into(),
            skill_id: None,
            skill_name: None,
            kind: "shop".into(),
            qty_needed: 0,
            qty_from_bank: 0,
            qty_to_produce: 0,
            hours: 0.0,
            is_passive: false,
            gp_cost: 250.0,
            depth: 0,
            parent_item_id: None,
            parent_item_name: None,
            target: None,
        });
        let prev = Bill::default();
        cur.subtract_breakdown(&prev);
        assert_eq!(
            cur.prep_steps.len(),
            1,
            "prep step with gp_cost > 1e-9 must be retained by subtract_breakdown"
        );
        assert!((cur.prep_steps[0].gp_cost - 250.0).abs() < 1e-9);
    }
}
