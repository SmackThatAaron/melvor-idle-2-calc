//! A planner prices many graphs against one immutable catalog. Only the short,
//! fixed-seed skill, passive and combat price checks are shared. Executing
//! the route (and sampling loot) always runs separately on the caller's RNG.
use rustc_hash::{FxHashMap, FxHasher};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock, RwLock};

use super::ChainRequest;
use crate::combat::{CombatTarget, CombatTrialOutcome};
use crate::passive::{PassiveDemand, PassiveTrialOutcome};
use crate::skills::{SkillActionTarget, SkillTrialOutcome};
use mi2_data::GameCatalog;
use mi2_data::profile::AfkSchedule;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::RequirementKind;

mod reuse;
pub(crate) use reuse::PricePool;

const PROFILES_LIMIT: usize = 64;
const PASSIVE_PROFILES_LIMIT: usize = 64;
const PASSIVE_ROWS_LIMIT: usize = 512;

#[inline]
fn canon_f64_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0f64.to_bits()
    } else if v.is_nan() {
        f64::NAN.to_bits()
    } else {
        v.to_bits()
    }
}

pub(crate) fn hash_profile_bucket(p: &PlayerProfile, h: &mut FxHasher) {
    p.skills.len().hash(h);
    let mut sk_acc: u64 = 0;
    for (k, v) in &p.skills {
        let mut kh = FxHasher::default();
        k.hash(&mut kh);
        v.level.hash(&mut kh);
        canon_f64_bits(v.xp).hash(&mut kh);
        sk_acc = sk_acc.wrapping_add(kh.finish());
    }
    sk_acc.hash(h);
    p.owned_pool.owned_items.len().hash(h);
    p.owned_pool.bank_quantities.len().hash(h);
    p.owned_pool.consumable_quantities.len().hash(h);
    p.owned_pool.currencies.len().hash(h);
    let mut bal_acc: u64 = 0;
    for (k, v) in &p.owned_pool.bank_quantities {
        let mut kh = FxHasher::default();
        k.hash(&mut kh);
        v.hash(&mut kh);
        bal_acc = bal_acc.wrapping_add(kh.finish().rotate_left(7));
    }
    for (k, v) in &p.owned_pool.consumable_quantities {
        let mut kh = FxHasher::default();
        k.hash(&mut kh);
        v.hash(&mut kh);
        bal_acc = bal_acc.wrapping_add(kh.finish().rotate_left(13));
    }
    for (k, v) in &p.owned_pool.currencies {
        let mut kh = FxHasher::default();
        k.hash(&mut kh);
        v.hash(&mut kh);
        bal_acc = bal_acc.wrapping_add(kh.finish().rotate_left(19));
    }
    bal_acc.hash(h);
    p.current_hp.map(canon_f64_bits).hash(h);
    p.bank_placeholders.hash(h);
    p.hunting_survey_blocked.hash(h);
    p.hunting_auto_swap.hash(h);
    p.woodcutting_overgrowth.hash(h);
    p.skill_loadouts.len().hash(h);
    p.shop_purchases.len().hash(h);
    p.astrology_constellations.len().hash(h);
    p.item_statistics.len().hash(h);
    p.discovered_items.len().hash(h);
    p.farming.plot_assignments.len().hash(h);
    p.farming.bonus_ticks_left.hash(h);
    p.farming.grain_mill.hash(h);
    p.ranching.enclosures.len().hash(h);
    p.mastery_guild_task_progress.len().hash(h);
    std::mem::discriminant(&p.afk_schedule).hash(h);
    std::mem::discriminant(&p.time_weather).hash(h);
    if let mi2_data::profile::TimeWeatherConfig::Pinned {
        day_segment,
        weather_type,
    } = &p.time_weather
    {
        day_segment.hash(h);
        weather_type.hash(h);
    }
}

pub(crate) fn hash_loadout_bucket(l: &SkillLoadout, h: &mut FxHasher) {
    l.equipment.hash(h);
    l.toolbelt.hash(h);
    l.attack_stance.hash(h);
    l.magic_spell.hash(h);
    l.magic_imbuement.hash(h);
    l.prayers.hash(h);
    std::mem::discriminant(&l.rune_depletion_mode).hash(h);
    std::mem::discriminant(&l.prayer_depletion_mode).hash(h);
    l.trapless_enabled.hash(h);
    for slot in [&l.food, &l.potion, &l.ammo, &l.trap, &l.bait] {
        if let Some(s) = slot {
            true.hash(h);
            s.item_id.hash(h);
            s.enabled.hash(h);
            std::mem::discriminant(&s.depletion_mode).hash(h);
        } else {
            false.hash(h);
        }
    }
    l.extra_consumables.len().hash(h);
    for (k, s) in &l.extra_consumables {
        k.hash(h);
        s.item_id.hash(h);
        s.enabled.hash(h);
        std::mem::discriminant(&s.depletion_mode).hash(h);
    }
}

struct BoundedProfileMap<V> {
    next_seq: u64,
    buckets: FxHashMap<u64, Vec<(u64, PlayerProfile, Arc<V>)>>,
    fifo: VecDeque<(u64, u64)>,
}

impl<V> Default for BoundedProfileMap<V> {
    fn default() -> Self {
        Self {
            next_seq: 0,
            buckets: FxHashMap::default(),
            fifo: VecDeque::new(),
        }
    }
}

impl<V: Default> BoundedProfileMap<V> {
    fn get_or_insert<const LIMIT: usize>(lock: &RwLock<Self>, key: PlayerProfile) -> Arc<V> {
        let mut h = FxHasher::default();
        hash_profile_bucket(&key, &mut h);
        let hash = h.finish();
        if let Ok(guard) = lock.read()
            && let Some(found) = guard.buckets.get(&hash).and_then(|bucket| {
                bucket
                    .iter()
                    .rev()
                    .find(|(_, p, _)| *p == key)
                    .map(|(_, _, v)| Arc::clone(v))
            })
        {
            return found;
        }
        let mut map = match lock.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.buckets.clear();
                g.fifo.clear();
                g.next_seq = 0;
                lock.clear_poison();
                g
            }
        };
        if let Some(found) = map.buckets.get(&hash).and_then(|bucket| {
            bucket
                .iter()
                .rev()
                .find(|(_, p, _)| *p == key)
                .map(|(_, _, v)| Arc::clone(v))
        }) {
            return found;
        }
        while map.fifo.len() >= LIMIT {
            if let Some((old_hash, old_seq)) = map.fifo.pop_front()
                && let Some(bucket) = map.buckets.get_mut(&old_hash)
            {
                bucket.retain(|(seq, _, _)| *seq != old_seq);
                if bucket.is_empty() {
                    map.buckets.remove(&old_hash);
                }
            }
        }
        let seq = map.next_seq;
        map.next_seq = map.next_seq.wrapping_add(1);
        let entry = Arc::new(V::default());
        map.fifo.push_back((hash, seq));
        map.buckets
            .entry(hash)
            .or_default()
            .push((seq, key, Arc::clone(&entry)));
        entry
    }
}

#[derive(Default)]
struct SharedCaches {
    gates: Arc<OnceLock<GateInputs>>,
    profiles: RwLock<BoundedProfileMap<Prices>>,
    passive_profiles: RwLock<BoundedProfileMap<PassivePrices>>,
}

#[derive(Clone, Default)]
pub(crate) struct ProbeBook {
    pub(crate) guild: crate::mastery::projections::Projections,
    // Immutable within a search. No profile, cache or concurrent candidate
    // can inherit rejections from another job.
    pub(crate) avoided_sources: BTreeSet<String>,
    pub(crate) excluded_skills: BTreeSet<String>,
    // A sibling spent these drops in the first plan. Quote a second plan
    // without speculating on their sale, even for an explicit sell setting.
    // This never changes the request or the ledger's actual sale policy.
    pub(crate) reserved_outputs: BTreeSet<String>,
    pub(crate) cancel_token: Option<crate::runner::SimJobToken>,
    shared: Arc<SharedCaches>,
}

impl ProbeBook {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel_token.as_ref().is_some_and(|t| t.is_cancelled())
    }
}

/// A frozen quote does not evaluate mastery goals. Actual gates can still
/// read lifetime discoveries, species and journal levels, even in other
/// skills. Derive their dependencies once for the job's immutable catalog.
#[derive(Default)]
struct GateInputs {
    items: BTreeSet<String>,
    /// Prior quantities of unlimited supply packs are irrelevant to a
    /// frozen probe unless the purchase grants a bonus or opens a gate.
    inert_purchases: BTreeSet<String>,
    species: BTreeSet<String>,
    item_counters: BTreeSet<String>,
    equipped: BTreeSet<String>,
    /// Skills referenced by `RequirementKind::ToolbeltItemEquipped { skill_id, .. }`.
    toolbelt_gate_skills: BTreeSet<String>,
    /// True if any catalog requirement reads Combat's equipped items or active combat style.
    combat_loadout_gate: bool,
    /// Skills whose level can influence any probe globally (e.g. `MelvorBase:Level`
    /// modifier scalings, mastery guild bonus requirements, or global bonus events).
    global_skills: BTreeSet<String>,
    /// Skills whose level can influence any combat probe (combat stats, spells, prayers, imbuements).
    combat_skills: BTreeSet<String>,
    /// Skills whose level can influence passive (Farming / Grain Mill / Ranching) probes.
    passive_skills: BTreeSet<String>,
    /// Items whose bank/consumable balance can influence passive probes.
    passive_items: BTreeSet<String>,
    /// Precomputed per-item Level requirement skills (including occupied/matching slot reqs).
    /// Only items with at least one Level requirement are present.
    item_req_skills: FxHashMap<String, Vec<String>>,
    equip_slot_req_skills: FxHashMap<String, Vec<String>>,
    toolbelt_slot_req_skills: FxHashMap<String, Vec<String>>,
    prayer_slot_req_skills: FxHashMap<String, Vec<String>>,
    prayer_req_skills: FxHashMap<String, Vec<String>>,
    spell_req_skills: FxHashMap<String, Vec<String>>,
    imbuement_req_skills: FxHashMap<String, Vec<String>>,
    unknown_gates: bool,
    journal: bool,
    rares: bool,
    collectables: bool,
}

fn collect_req_skills(reqs: &[mi2_data::requirements::Requirement], out: &mut BTreeSet<String>) {
    for req in reqs {
        if let RequirementKind::Level { skill_id, .. } = &req.kind {
            out.insert(skill_id.clone());
        }
    }
}

fn collect_item_req_skills(catalog: &GameCatalog, item_id: &str, out: &mut BTreeSet<String>) {
    let Some(item) = catalog.items.get(item_id) else {
        return;
    };
    if let Some(eq) = &item.capabilities.equipment {
        collect_req_skills(&eq.requirements, out);
        for occ in &eq.occupies_slots {
            if let Some(slot) = catalog.equipment_slots.get(occ) {
                collect_req_skills(&slot.unlock_requirements, out);
            }
        }
    }
    if let Some(tb) = &item.capabilities.toolbelt {
        collect_req_skills(&tb.requirements, out);
        for (slot_id, slot_def) in &catalog.toolbelt_slots {
            if slot_id == &tb.fits_in_slot || slot_def.fits_type == tb.fits_in_slot {
                collect_req_skills(&slot_def.unlock_requirements, out);
            }
        }
    }
}

fn collect_loadout_req_skills_fast(
    gates: &GateInputs,
    loadout: &SkillLoadout,
    out: &mut BTreeSet<String>,
) {
    let add_item = |item_id: &str, out: &mut BTreeSet<String>| {
        if let Some(skills) = gates.item_req_skills.get(item_id) {
            out.extend(skills.iter().cloned());
        }
    };
    for (slot_id, item_id) in &loadout.equipment {
        if let Some(skills) = gates.equip_slot_req_skills.get(slot_id) {
            out.extend(skills.iter().cloned());
        }
        add_item(item_id, out);
    }
    for (slot_id, item_id) in &loadout.toolbelt {
        if let Some(skills) = gates.toolbelt_slot_req_skills.get(slot_id) {
            out.extend(skills.iter().cloned());
        }
        add_item(item_id, out);
    }
    for (slot_id, prayer_id) in &loadout.prayers {
        if let Some(skills) = gates.prayer_slot_req_skills.get(slot_id) {
            out.extend(skills.iter().cloned());
        }
        if let Some(skills) = gates.prayer_req_skills.get(prayer_id) {
            out.extend(skills.iter().cloned());
        }
    }
    if let Some(slot) = &loadout.food {
        if let Some(skills) = gates.equip_slot_req_skills.get("MelvorBase:Food") {
            out.extend(skills.iter().cloned());
        }
        add_item(&slot.item_id, out);
    }
    if let Some(slot) = &loadout.ammo {
        if let Some(skills) = gates.equip_slot_req_skills.get("MelvorBase:Ammo") {
            out.extend(skills.iter().cloned());
        }
        add_item(&slot.item_id, out);
    }
    for slot in [&loadout.potion, &loadout.trap, &loadout.bait]
        .into_iter()
        .flatten()
    {
        add_item(&slot.item_id, out);
    }
    for (slot_id, slot) in &loadout.extra_consumables {
        if let Some(skills) = gates.equip_slot_req_skills.get(slot_id) {
            out.extend(skills.iter().cloned());
        }
        if let Some(skills) = gates.toolbelt_slot_req_skills.get(slot_id) {
            out.extend(skills.iter().cloned());
        }
        add_item(&slot.item_id, out);
    }
    if let Some(spell_id) = &loadout.magic_spell
        && let Some(skills) = gates.spell_req_skills.get(spell_id)
    {
        out.extend(skills.iter().cloned());
    }
    if let Some(imb_id) = &loadout.magic_imbuement
        && let Some(skills) = gates.imbuement_req_skills.get(imb_id)
    {
        out.extend(skills.iter().cloned());
    }
}

fn collect_combat_target_req_skills(
    catalog: &GameCatalog,
    target: &CombatTarget,
    out: &mut BTreeSet<String>,
) {
    let record_enemy = |enemy_id: &str, out: &mut BTreeSet<String>| {
        if let Some(enemy) = catalog.enemies.get(enemy_id) {
            collect_req_skills(&enemy.requirements, out);
            collect_req_skills(&enemy.display_requirements, out);
        }
    };
    match target {
        CombatTarget::Enemy(id) => {
            record_enemy(id, out);
            for area in catalog.combat_areas.values() {
                if area.enemies.iter().any(|e| e == id) {
                    collect_req_skills(&area.unlock_requirements, out);
                    collect_req_skills(&area.display_requirements, out);
                }
            }
        }
        CombatTarget::EnemyInArea { enemy_id, area_id } => {
            record_enemy(enemy_id, out);
            if let Some(area) = catalog.combat_areas.get(area_id) {
                collect_req_skills(&area.unlock_requirements, out);
                collect_req_skills(&area.display_requirements, out);
            }
        }
        CombatTarget::Dungeon(id) => {
            if let Some(dungeon) = catalog.dungeons.get(id) {
                collect_req_skills(&dungeon.unlock_requirements, out);
                collect_req_skills(&dungeon.display_requirements, out);
                for wave in &dungeon.waves {
                    for entry in &wave.enemies {
                        record_enemy(&entry.enemy_id, out);
                    }
                }
            }
        }
        CombatTarget::SlayerMaster(_) => {}
    }
}

fn collect_skill_target_req_skills(
    catalog: &GameCatalog,
    target: &SkillActionTarget,
    out: &mut BTreeSet<String>,
) {
    let skill_id = target.skill_id();
    out.insert(skill_id.to_string());
    out.insert("MelvorBase:Hitpoints".to_string());
    if let Some(skill) = catalog.skills.get(skill_id) {
        collect_req_skills(&skill.requirements, out);
    }
    let collect_cat_sub = |cat: Option<&str>, sub: Option<&str>, out: &mut BTreeSet<String>| {
        if let Some(cid) = cat {
            if let Some(c) = catalog.recipe_categories.get(cid) {
                collect_req_skills(&c.requirements, out);
                collect_req_skills(&c.display_requirements, out);
            }
            if let Some(c) = catalog.woodcutting_recipe_categories.get(cid) {
                collect_req_skills(&c.requirements, out);
                collect_req_skills(&c.display_requirements, out);
            }
            if let Some(c) = catalog.mining_recipe_categories.get(cid) {
                collect_req_skills(&c.requirements, out);
                collect_req_skills(&c.display_requirements, out);
            }
        }
        if let Some(sid) = sub
            && let Some(s) = catalog.recipe_subcategories.get(sid)
        {
            collect_req_skills(&s.requirements, out);
            collect_req_skills(&s.display_requirements, out);
        }
    };
    match target {
        SkillActionTarget::Woodcutting { recipe_id } => {
            if let Some(r) = catalog.woodcutting_recipes.get(recipe_id) {
                collect_req_skills(&r.requirements, out);
                collect_req_skills(&r.display_requirements, out);
                collect_cat_sub(r.category.as_deref(), r.subcategory.as_deref(), out);
            }
        }
        SkillActionTarget::Mining { recipe_id } => {
            if let Some(r) = catalog.mining_recipes.get(recipe_id) {
                collect_req_skills(&r.requirements, out);
                collect_req_skills(&r.display_requirements, out);
                collect_cat_sub(r.category.as_deref(), r.subcategory.as_deref(), out);
            }
        }
        SkillActionTarget::Fishing { recipe_id, .. } => {
            if let Some(r) = catalog.fishing_recipes.get(recipe_id) {
                collect_req_skills(&r.requirements, out);
                collect_req_skills(&r.display_requirements, out);
                collect_cat_sub(None, r.subcategory.as_deref(), out);
                if let Some(loc) = catalog.fishing_locations.get(&r.location) {
                    collect_req_skills(&loc.requirements, out);
                    collect_req_skills(&loc.display_requirements, out);
                    collect_req_skills(&loc.priority_requirements, out);
                }
            }
        }
        SkillActionTarget::Cooking { recipe_id } => {
            if let Some(r) = catalog.cooking_recipes.get(recipe_id) {
                collect_req_skills(&r.requirements, out);
                collect_req_skills(&r.display_requirements, out);
                collect_cat_sub(r.category.as_deref(), r.subcategory.as_deref(), out);
            }
        }
        SkillActionTarget::Herblore { recipe_id } => {
            if let Some(r) = catalog.herblore_recipes.get(recipe_id) {
                collect_req_skills(&r.requirements, out);
                collect_req_skills(&r.display_requirements, out);
                let group = r
                    .potion_group
                    .as_deref()
                    .and_then(|gid| catalog.herblore_potion_groups.get(gid));
                collect_cat_sub(
                    r.category
                        .as_deref()
                        .or_else(|| group.and_then(|g| g.category.as_deref())),
                    r.subcategory.as_deref(),
                    out,
                );
                if let Some(g) = group {
                    collect_req_skills(&g.requirements, out);
                    collect_req_skills(&g.display_requirements, out);
                }
            }
        }
        SkillActionTarget::Firemaking { recipe_id } => {
            if let Some(r) = catalog.firemaking_recipes.get(recipe_id) {
                collect_req_skills(&r.requirements, out);
                collect_req_skills(&r.display_requirements, out);
                collect_cat_sub(r.category.as_deref(), r.subcategory.as_deref(), out);
            }
            for b in catalog.firemaking_bonfires.values() {
                collect_req_skills(&b.requirements, out);
            }
            for ev in catalog.firemaking_events.values() {
                collect_req_skills(&ev.requirements, out);
            }
        }
        SkillActionTarget::Thieving { recipe_id } => {
            if let Some(r) = catalog.thieving_recipes.get(recipe_id) {
                collect_req_skills(&r.requirements, out);
                collect_req_skills(&r.access_requirements, out);
                collect_req_skills(&r.display_requirements, out);
                if let Some(loc) = catalog.thieving_locations.get(&r.category) {
                    collect_req_skills(&loc.requirements, out);
                    collect_req_skills(&loc.display_requirements, out);
                }
                for other in catalog.thieving_recipes.values() {
                    if other.category == r.category {
                        collect_req_skills(&other.requirements, out);
                        collect_req_skills(&other.access_requirements, out);
                        collect_req_skills(&other.display_requirements, out);
                    }
                }
            }
            for d in catalog.thieving_distractions.values() {
                collect_req_skills(&d.requirements, out);
            }
            for h in catalog.thieving_heist_bonuses.values() {
                collect_req_skills(&h.requirements, out);
            }
        }
        SkillActionTarget::Artisan { recipe_id, .. } => {
            if let Some(r) = catalog.artisan_recipes.get(recipe_id) {
                collect_req_skills(&r.requirements, out);
                collect_req_skills(&r.display_requirements, out);
                collect_cat_sub(r.category.as_deref(), r.subcategory.as_deref(), out);
            }
            for m in catalog.sacrificial_anvil_reward_modes.values() {
                collect_req_skills(&m.unlock_requirements, out);
            }
            for m in catalog.astral_offerings_reward_modes.values() {
                collect_req_skills(&m.unlock_requirements, out);
            }
        }
        SkillActionTarget::Hunting { animal_id } => {
            if let Some(a) = catalog.hunting_animals.get(animal_id) {
                collect_req_skills(&a.requirements, out);
                collect_req_skills(&a.display_requirements, out);
                collect_req_skills(&a.trapless_requirements, out);
                if let Some(loc) = catalog.hunting_locations.get(&a.location) {
                    collect_req_skills(&loc.requirements, out);
                    collect_req_skills(&loc.display_requirements, out);
                }
                for sp in &a.rare_species {
                    if let Some(s) = catalog.hunting_animal_species.get(&sp.species_id) {
                        collect_req_skills(&s.requirements, out);
                    }
                }
            }
        }
        SkillActionTarget::Agility { course_id, .. } => {
            if let Some(c) = catalog.agility_courses.get(course_id) {
                collect_req_skills(&c.requirements, out);
                collect_req_skills(&c.display_requirements, out);
                if let Some(loc) = catalog.agility_locations.get(&c.location) {
                    collect_req_skills(&loc.requirements, out);
                    collect_req_skills(&loc.display_requirements, out);
                }
                for path_id in &c.paths {
                    if let Some(path) = catalog.agility_course_paths.get(path_id) {
                        for obs_id in &path.obstacles {
                            if let Some(obs) = catalog.agility_obstacles.get(obs_id) {
                                collect_req_skills(&obs.shortcut_requirements, out);
                            }
                        }
                    }
                }
            }
            for tech in catalog.agility_techniques.values() {
                collect_req_skills(&tech.unlock_requirements, out);
            }
        }
        SkillActionTarget::Astrology { constellation_id } => {
            if let Some(c) = catalog.astrology_constellations.get(constellation_id) {
                collect_req_skills(&c.requirements, out);
                collect_req_skills(&c.secondary_requirements, out);
                collect_req_skills(&c.display_requirements, out);
                collect_cat_sub(c.category.as_deref(), None, out);
            }
            for ev in catalog.astrology_observation_events.values() {
                collect_req_skills(&ev.requirements, out);
            }
            for ev in catalog.astrology_table_events.values() {
                collect_req_skills(&ev.requirements, out);
            }
            for ev in catalog.astrology_item_events.values() {
                collect_req_skills(&ev.requirements, out);
            }
            for ev in catalog.astrology_bonuses_events.values() {
                collect_req_skills(&ev.requirements, out);
            }
            for node in catalog.astrology_nodes.values() {
                collect_req_skills(&node.unlock_requirements, out);
            }
        }
    }
}

impl GateInputs {
    fn from_catalog(catalog: &GameCatalog) -> Self {
        let mut gates = Self {
            unknown_gates: catalog.unmodeled_schema_warnings.iter().any(|w| {
                matches!(
                    w.kind,
                    mi2_data::SchemaWarningKind::UnknownRequirement
                        | mi2_data::SchemaWarningKind::UnknownCondition
                        | mi2_data::SchemaWarningKind::UnknownScaling
                )
            }),
            ..Self::default()
        };
        catalog.collect_level_scaling_skills(&mut gates.global_skills);
        for bonus in catalog.mastery_guild_bonuses.values() {
            collect_req_skills(&bonus.requirements, &mut gates.global_skills);
        }
        for ev in catalog.rare_bonuses_events.values() {
            collect_req_skills(&ev.requirements, &mut gates.global_skills);
        }
        for ev in catalog.astrology_bonuses_events.values() {
            collect_req_skills(&ev.requirements, &mut gates.global_skills);
        }
        for (id, skill) in &catalog.skills {
            if skill.is_combat {
                gates.combat_skills.insert(id.clone());
            }
        }
        for id in [
            "MelvorBase:Attack",
            "MelvorBase:Strength",
            "MelvorBase:Defence",
            "MelvorBase:Hitpoints",
            "MelvorBase:Ranged",
            "MelvorBase:Magic",
            "MelvorBase:Prayer",
            "MelvorBase:Slayer",
        ] {
            gates.combat_skills.insert(id.to_string());
        }
        for spell in catalog.magic_spells.values() {
            collect_req_skills(&spell.unlock_requirements, &mut gates.combat_skills);
        }
        for book in catalog.spell_books.values() {
            collect_req_skills(&book.requirements, &mut gates.combat_skills);
        }
        for imb in catalog.imbuements.values() {
            collect_req_skills(&imb.unlock_requirements, &mut gates.combat_skills);
        }
        for prayer in catalog.prayers.values() {
            collect_req_skills(&prayer.unlock_requirements, &mut gates.combat_skills);
        }
        for slot in catalog.prayer_slots.values() {
            collect_req_skills(&slot.unlock_requirements, &mut gates.combat_skills);
        }
        let mut tmp = BTreeSet::new();
        for (id, slot) in &catalog.equipment_slots {
            tmp.clear();
            collect_req_skills(&slot.unlock_requirements, &mut tmp);
            if !tmp.is_empty() {
                gates
                    .equip_slot_req_skills
                    .insert(id.clone(), tmp.iter().cloned().collect());
            }
        }
        for (id, slot) in &catalog.toolbelt_slots {
            tmp.clear();
            collect_req_skills(&slot.unlock_requirements, &mut tmp);
            if !tmp.is_empty() {
                gates
                    .toolbelt_slot_req_skills
                    .insert(id.clone(), tmp.iter().cloned().collect());
            }
        }
        for (id, slot) in &catalog.prayer_slots {
            tmp.clear();
            collect_req_skills(&slot.unlock_requirements, &mut tmp);
            if !tmp.is_empty() {
                gates
                    .prayer_slot_req_skills
                    .insert(id.clone(), tmp.iter().cloned().collect());
            }
        }
        for (id, prayer) in &catalog.prayers {
            tmp.clear();
            collect_req_skills(&prayer.unlock_requirements, &mut tmp);
            if !tmp.is_empty() {
                gates
                    .prayer_req_skills
                    .insert(id.clone(), tmp.iter().cloned().collect());
            }
        }
        for (id, spell) in &catalog.magic_spells {
            tmp.clear();
            collect_req_skills(&spell.unlock_requirements, &mut tmp);
            if !tmp.is_empty() {
                gates
                    .spell_req_skills
                    .insert(id.clone(), tmp.iter().cloned().collect());
            }
        }
        for (id, imb) in &catalog.imbuements {
            tmp.clear();
            collect_req_skills(&imb.unlock_requirements, &mut tmp);
            if !tmp.is_empty() {
                gates
                    .imbuement_req_skills
                    .insert(id.clone(), tmp.iter().cloned().collect());
            }
        }
        for id in catalog.items.keys() {
            tmp.clear();
            collect_item_req_skills(catalog, id, &mut tmp);
            if !tmp.is_empty() {
                gates
                    .item_req_skills
                    .insert(id.clone(), tmp.iter().cloned().collect());
            }
        }
        gates
            .passive_skills
            .extend(gates.global_skills.iter().cloned());
        gates
            .passive_skills
            .insert("MelvorBase:Farming".to_string());
        gates
            .passive_skills
            .insert("MelvorBase:Ranching".to_string());
        for sid in ["MelvorBase:Farming", "MelvorBase:Ranching"] {
            if let Some(sk) = catalog.skills.get(sid) {
                collect_req_skills(&sk.requirements, &mut gates.passive_skills);
            }
        }
        for c in catalog.farming_categories.values() {
            collect_req_skills(&c.requirements, &mut gates.passive_skills);
            collect_req_skills(&c.display_requirements, &mut gates.passive_skills);
        }
        for c in catalog.farming_mill_categories.values() {
            collect_req_skills(&c.requirements, &mut gates.passive_skills);
            collect_req_skills(&c.display_requirements, &mut gates.passive_skills);
        }
        for c in catalog.ranching_categories.values() {
            collect_req_skills(&c.requirements, &mut gates.passive_skills);
            collect_req_skills(&c.display_requirements, &mut gates.passive_skills);
        }
        for p in catalog.farming_plots.values() {
            collect_req_skills(&p.requirements, &mut gates.passive_skills);
            collect_req_skills(&p.display_requirements, &mut gates.passive_skills);
            for c in &p.costs.items {
                gates.passive_items.insert(c.item_id.clone());
            }
        }
        for r in catalog.farming_recipes.values() {
            collect_req_skills(&r.requirements, &mut gates.passive_skills);
            collect_req_skills(&r.display_requirements, &mut gates.passive_skills);
            collect_req_skills(&r.automation_requirements, &mut gates.passive_skills);
            collect_req_skills(
                &r.free_auto_watering_requirements,
                &mut gates.passive_skills,
            );
            for c in &r.ingredients.items {
                gates.passive_items.insert(c.item_id.clone());
            }
            for c in &r.automation_costs.items {
                gates.passive_items.insert(c.item_id.clone());
            }
            gates.passive_items.insert(r.product.item_id.clone());
        }
        for m in catalog.grain_mills.values() {
            collect_req_skills(&m.requirements, &mut gates.passive_skills);
            for item_id in &m.storage_items {
                gates.passive_items.insert(item_id.clone());
            }
        }
        for r in catalog.grain_mill_recipes.values() {
            collect_req_skills(&r.requirements, &mut gates.passive_skills);
            collect_req_skills(&r.display_requirements, &mut gates.passive_skills);
            for c in &r.ingredients.items {
                gates.passive_items.insert(c.item_id.clone());
            }
            gates.passive_items.insert(r.product.item_id.clone());
        }
        for l in catalog.ranching_lands.values() {
            collect_req_skills(&l.requirements, &mut gates.passive_skills);
            collect_req_skills(&l.display_requirements, &mut gates.passive_skills);
            for c in &l.costs.items {
                gates.passive_items.insert(c.item_id.clone());
            }
        }
        for e in catalog.ranching_enclosures.values() {
            collect_req_skills(&e.requirements, &mut gates.passive_skills);
            collect_req_skills(&e.display_requirements, &mut gates.passive_skills);
            for c in &e.costs.items {
                gates.passive_items.insert(c.item_id.clone());
            }
        }
        for u in catalog.ranching_enclosure_upgrades.values() {
            collect_req_skills(&u.requirements, &mut gates.passive_skills);
            collect_req_skills(&u.display_requirements, &mut gates.passive_skills);
            for c in &u.costs.items {
                gates.passive_items.insert(c.item_id.clone());
            }
        }
        for a in catalog.ranching_animals.values() {
            collect_req_skills(&a.requirements, &mut gates.passive_skills);
            collect_req_skills(&a.display_requirements, &mut gates.passive_skills);
            for c in &a.purchase_costs.items {
                gates.passive_items.insert(c.item_id.clone());
            }
            for c in &a.eats {
                gates.passive_items.insert(c.item_id.clone());
            }
            for t in &a.treats {
                gates.passive_items.insert(t.item_id.clone());
            }
            for p in &a.products {
                gates.passive_items.insert(p.item_id.clone());
            }
        }
        for v in catalog.ranching_animal_variants.values() {
            collect_req_skills(&v.requirements, &mut gates.passive_skills);
        }
        for (id, item) in &catalog.items {
            if item.capabilities.compost.is_some() {
                gates.passive_items.insert(id.clone());
            }
        }
        for (id, pack) in &catalog.shop_purchases {
            if pack.default_buy_limit <= 0 && pack.provides.bonuses.is_none() {
                gates.inert_purchases.insert(id.clone());
            }
        }
        for distraction in catalog.thieving_distractions.values() {
            if let Some(id) = &distraction.linked_shop_purchase {
                gates.inert_purchases.remove(id);
            }
        }
        catalog.visit_requirements(|group| {
            for req in group {
                match &req.kind {
                    RequirementKind::ShopPurchase { purchase_id, .. } => {
                        gates.inert_purchases.remove(purchase_id);
                    }
                    RequirementKind::HuntingMaxLevelAnimals { .. } => gates.journal = true,
                    RequirementKind::HuntingUniqueRareSpeciesFound { .. } => gates.rares = true,
                    RequirementKind::HuntingUniqueCollectablesFound { .. } => {
                        gates.collectables = true
                    }
                    RequirementKind::HuntingAnimalSpecies { species_id, .. } => {
                        gates.species.insert(species_id.clone());
                    }
                    RequirementKind::ItemStatistic {
                        statistic_id,
                        item_id,
                        ..
                    } => {
                        gates.item_counters.insert(item_id.clone());
                        if statistic_id == "MelvorBase:BankItemFound" {
                            gates.items.insert(item_id.clone());
                        }
                    }
                    RequirementKind::EquipmentItemEquipped { item_id, .. } => {
                        gates.equipped.insert(item_id.clone());
                        gates.combat_loadout_gate = true;
                    }
                    RequirementKind::ToolbeltItemEquipped {
                        skill_id, item_id, ..
                    } => {
                        gates.equipped.insert(item_id.clone());
                        gates.toolbelt_gate_skills.insert(skill_id.clone());
                    }
                    RequirementKind::CharacterUsingCombatStyle { .. } => {
                        gates.combat_loadout_gate = true;
                    }
                    RequirementKind::Unknown { .. } => gates.unknown_gates = true,
                    _ => (),
                }
            }
        });
        for species in catalog.hunting_animal_species.values() {
            for drop in species.extra_products.iter().filter(|p| p.is_collectable) {
                gates.item_counters.insert(drop.item_id.clone());
                gates.items.insert(drop.item_id.clone());
            }
        }
        gates
    }

    fn retain_shop_history(&self, key: &mut PlayerProfile) {
        if !self.unknown_gates {
            key.shop_purchases
                .retain(|id, _| !self.inert_purchases.contains(id));
        }
    }

    // The reduced profile is used only for comparison. The original is
    // always passed to the simulator. Keep unrecognized IDs conservatively.
    fn retain_inputs(&self, catalog: &GameCatalog, profile: &mut PlayerProfile) {
        if self.unknown_gates {
            return;
        }
        self.retain_shop_history(profile);
        if !self.journal {
            profile
                .hunting_journal
                .retain(|id, _| !catalog.hunting_animals.contains_key(id));
        }
        if !self.rares {
            profile.hunting_unique_rare_species_found = 0;
        }
        if !self.collectables {
            profile.hunting_unique_collectables_found = 0;
        }
        profile
            .discovered_items
            .retain(|id| self.items.contains(id) || !catalog.items.contains_key(id));
        // A frozen probe has no guild-task stop. Preserve every item
        // read by a requirement or journal discovery, including counters
        // used by another skill. A new kind of gate keeps the full key.
        profile.item_statistics.retain(|_, counters| {
            counters
                .retain(|id, _| self.item_counters.contains(id) || !catalog.items.contains_key(id));
            !counters.is_empty()
        });
        profile.hunting_species_statistics.retain(|_, by_species| {
            by_species.retain(|id, _| {
                self.species.contains(id) || !catalog.hunting_animal_species.contains_key(id)
            });
            !by_species.is_empty()
        });
    }
}

/// Per-activity balances live on the row, so reserving food for one
/// branch does not invalidate all of the unrelated probes for that job.
/// Gate-visible equipment, already equipped charges and default spell
/// costs are still part of the common key.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ActivityInputs {
    stock: [u64; 5],
    extra: Vec<u64>,
    gear_stock: Vec<u64>,
    runes: Vec<u64>,
    prayer: i64,
    has_any_skill_toolbelts: bool,
    journal: Option<(u32, bool)>,
    skills: Vec<(String, u32)>,
}

impl ActivityInputs {
    fn new(profile: &PlayerProfile, kit: &SkillLoadout) -> Self {
        let stock = [&kit.food, &kit.trap, &kit.bait, &kit.potion, &kit.ammo].map(|slot| {
            slot.as_ref()
                .map_or(0, |s| profile.owned_pool.consumable_quantity(&s.item_id))
        });
        let extra = kit
            .extra_consumables
            .values()
            .map(|slot| profile.owned_pool.consumable_quantity(&slot.item_id))
            .collect();
        let gear_stock = kit
            .equipment
            .values()
            .chain(kit.toolbelt.values())
            .map(|item_id| profile.owned_pool.consumable_quantity(item_id))
            .collect();
        Self {
            stock,
            extra,
            gear_stock,
            runes: Vec::new(),
            prayer: 0,
            has_any_skill_toolbelts: profile.has_any_skill_toolbelts(),
            journal: None,
            skills: Vec::new(),
        }
    }

    fn record_skills(&mut self, profile: &PlayerProfile, skill_ids: &BTreeSet<String>) {
        self.skills = skill_ids
            .iter()
            .map(|id| (id.clone(), profile.skill_level(id)))
            .collect();
    }

    fn record_combat_runes(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        preview_locked: bool,
    ) {
        if loadout.rune_depletion_mode != mi2_data::profile::DepletionMode::Deplete {
            return;
        }
        let spell_id = crate::combat::tick::resolved_loadout_spell_id(
            catalog,
            Some(profile),
            loadout,
            preview_locked,
        );
        if let Some(sid) = spell_id.as_deref()
            && let Some(spell) = catalog.magic_spells.get(sid)
        {
            for rc in &spell.rune_costs {
                self.runes
                    .push(profile.owned_pool.consumable_quantity(&rc.item_id));
            }
        }
        if let Some(iid) = loadout.magic_imbuement.as_deref()
            && let Some(imb) = catalog.imbuements.get(iid)
        {
            for rc in &imb.rune_costs {
                self.runes
                    .push(profile.owned_pool.consumable_quantity(&rc.item_id));
            }
        }
    }
}

#[derive(Default)]
struct Prices {
    // A single profile can price several different food and prayer
    // balances per encounter when an order reserves finite supplies.
    combat: Rows<CombatTarget, Price, 1024>,
    // A Hunting order can price more than 500 recipe and trap combinations.
    skills: Rows<SkillActionTarget, SkillPrice, 1024>,
}

struct RowMap<T, V> {
    next_seq: u64,
    buckets: FxHashMap<u64, Vec<Entry<T, V>>>,
    fifo: VecDeque<(u64, u64)>,
}

impl<T, V> Default for RowMap<T, V> {
    fn default() -> Self {
        Self {
            next_seq: 0,
            buckets: FxHashMap::default(),
            fifo: VecDeque::new(),
        }
    }
}

struct Rows<T, V, const LIMIT: usize>(RwLock<RowMap<T, V>>);

impl<T, V, const LIMIT: usize> Default for Rows<T, V, LIMIT> {
    fn default() -> Self {
        Self(RwLock::default())
    }
}

struct Entry<T, V> {
    seq: u64,
    target: T,
    loadout: SkillLoadout,
    preview_locked: bool,
    inputs: ActivityInputs,
    result: Arc<OnceLock<Arc<V>>>,
}

pub(crate) fn hash_skill_action_target(t: &SkillActionTarget, h: &mut FxHasher) {
    std::mem::discriminant(t).hash(h);
    match t {
        SkillActionTarget::Woodcutting { recipe_id }
        | SkillActionTarget::Mining { recipe_id }
        | SkillActionTarget::Cooking { recipe_id }
        | SkillActionTarget::Herblore { recipe_id }
        | SkillActionTarget::Firemaking { recipe_id }
        | SkillActionTarget::Thieving { recipe_id } => recipe_id.hash(h),
        SkillActionTarget::Fishing {
            recipe_id,
            priority_product_id,
        } => {
            recipe_id.hash(h);
            priority_product_id.hash(h);
        }
        SkillActionTarget::Artisan {
            skill_id,
            recipe_id,
            alternative_reward_mode_id,
        } => {
            skill_id.hash(h);
            recipe_id.hash(h);
            alternative_reward_mode_id.hash(h);
        }
        SkillActionTarget::Hunting { animal_id } => animal_id.hash(h),
        SkillActionTarget::Agility { course_id, path_id } => {
            course_id.hash(h);
            path_id.hash(h);
        }
        SkillActionTarget::Astrology { constellation_id } => constellation_id.hash(h),
    }
}

pub(crate) fn hash_passive_target(t: &crate::passive::PassiveTarget, h: &mut FxHasher) {
    std::mem::discriminant(t).hash(h);
    match t {
        crate::passive::PassiveTarget::Farming { recipe_id }
        | crate::passive::PassiveTarget::GrainMill { recipe_id } => recipe_id.hash(h),
        crate::passive::PassiveTarget::Ranching {
            animal_id,
            target_item_id,
        } => {
            animal_id.hash(h);
            target_item_id.hash(h);
        }
    }
}

pub(crate) fn hash_chain_target(t: &crate::chain::ChainTarget, h: &mut FxHasher) {
    std::mem::discriminant(t).hash(h);
    match t {
        crate::chain::ChainTarget::Item { item_id } => item_id.hash(h),
        crate::chain::ChainTarget::SkillAction(st) => hash_skill_action_target(st, h),
        crate::chain::ChainTarget::Passive(pt) => hash_passive_target(pt, h),
        crate::chain::ChainTarget::Combat(ct) => ct.hash(h),
        crate::chain::ChainTarget::Currency { currency_id } => currency_id.hash(h),
    }
}

pub(crate) fn hash_calc_mode(m: &crate::chain::CalcMode, h: &mut FxHasher) {
    std::mem::discriminant(m).hash(h);
    match m {
        crate::chain::CalcMode::TargetQuantity(q) => q.hash(h),
        crate::chain::CalcMode::TargetLevel {
            skill_id,
            target_level,
        } => {
            skill_id.hash(h);
            target_level.hash(h);
        }
        crate::chain::CalcMode::TargetXp { skill_id, xp_gain } => {
            skill_id.hash(h);
            canon_f64_bits(*xp_gain).hash(h);
        }
        crate::chain::CalcMode::TargetDuration(d) => canon_f64_bits(*d).hash(h),
        crate::chain::CalcMode::SteadyState
        | crate::chain::CalcMode::MaxFromStock
        | crate::chain::CalcMode::AfkSchedule => {}
    }
}

pub(crate) trait FastHashKey {
    fn fast_hash(&self, h: &mut FxHasher);
}

impl FastHashKey for CombatTarget {
    fn fast_hash(&self, h: &mut FxHasher) {
        self.hash(h);
    }
}

impl FastHashKey for SkillActionTarget {
    fn fast_hash(&self, h: &mut FxHasher) {
        hash_skill_action_target(self, h);
    }
}

fn hash_row_key<T: FastHashKey>(
    target: &T,
    loadout: &SkillLoadout,
    preview_locked: bool,
    inputs: &ActivityInputs,
) -> u64 {
    let mut h = FxHasher::default();
    target.fast_hash(&mut h);
    preview_locked.hash(&mut h);
    inputs.hash(&mut h);
    hash_loadout_bucket(loadout, &mut h);
    h.finish()
}

impl<T: PartialEq + Clone + FastHashKey, V, const LIMIT: usize> Rows<T, V, LIMIT> {
    fn get(
        &self,
        target: &T,
        loadout: &SkillLoadout,
        preview_locked: bool,
        inputs: ActivityInputs,
        run: impl FnOnce() -> V,
    ) -> Arc<V> {
        let hash = hash_row_key(target, loadout, preview_locked, &inputs);
        let hit = self.0.read().ok().and_then(|guard| {
            guard.buckets.get(&hash).and_then(|bucket| {
                bucket
                    .iter()
                    .rev()
                    .find(|entry| {
                        &entry.target == target
                            && entry.preview_locked == preview_locked
                            && entry.inputs == inputs
                            && &entry.loadout == loadout
                    })
                    .map(|entry| Arc::clone(&entry.result))
            })
        });
        let cell = match hit {
            Some(c) => c,
            None => {
                let mut rows = match self.0.write() {
                    Ok(g) => g,
                    Err(e) => {
                        let mut g = e.into_inner();
                        g.buckets.clear();
                        g.fifo.clear();
                        g.next_seq = 0;
                        self.0.clear_poison();
                        g
                    }
                };
                if let Some(entry) = rows.buckets.get(&hash).and_then(|bucket| {
                    bucket.iter().rev().find(|entry| {
                        &entry.target == target
                            && entry.preview_locked == preview_locked
                            && entry.inputs == inputs
                            && &entry.loadout == loadout
                    })
                }) {
                    Arc::clone(&entry.result)
                } else {
                    while rows.fifo.len() >= LIMIT {
                        if let Some((old_hash, old_seq)) = rows.fifo.pop_front()
                            && let Some(bucket) = rows.buckets.get_mut(&old_hash)
                        {
                            bucket.retain(|e| e.seq != old_seq);
                            if bucket.is_empty() {
                                rows.buckets.remove(&old_hash);
                            }
                        }
                    }
                    let seq = rows.next_seq;
                    rows.next_seq = rows.next_seq.wrapping_add(1);
                    let result = Arc::new(OnceLock::new());
                    rows.fifo.push_back((hash, seq));
                    rows.buckets.entry(hash).or_default().push(Entry {
                        seq,
                        target: target.clone(),
                        loadout: loadout.clone(),
                        preview_locked,
                        inputs,
                        result: Arc::clone(&result),
                    });
                    result
                }
            }
        };
        // Workers racing on a cold entry share one run without locking the map.
        Arc::clone(cell.get_or_init(|| Arc::new(run())))
    }
}

/// The full outcome includes stat provenance and event history. Retain only
/// the data used to price a source (which can drop several different items).
pub(super) struct Price {
    pub elapsed_hours: f64,
    pub kills: u64,
    pub dungeon_clears: u64,
    pub deaths: u64,
    pub lethal_oneshot_warning: bool,
    pub items_looted: BTreeMap<String, u64>,
    pub gross_food_consumed: BTreeMap<String, u64>,
    pub expected_food_consumed: BTreeMap<String, f64>,
    pub currency_looted: BTreeMap<String, u64>,
    pub xp_gained: BTreeMap<String, f64>,
    pub charges: BTreeMap<String, u64>,
    pub item_factor: f64,
    pub currency_factor: f64,
    pub buriable_factor: f64,
}

impl Price {
    fn for_loadout(catalog: &GameCatalog, out: CombatTrialOutcome, loadout: &SkillLoadout) -> Self {
        let gross_food_consumed = out.food_consumed_by_item.clone();
        let mut expected_food_consumed = BTreeMap::new();
        if let Some(food_cfg) = loadout.food.as_ref().filter(|f| f.enabled) {
            let ae = out.pre_depletion_auto_eat.clone().unwrap_or_else(|| {
                let max_hp = out
                    .encounter_summary
                    .as_ref()
                    .map(|s| s.player_snapshot.max_hitpoints as f64)
                    .unwrap_or(100.0);
                out.final_stats
                    .build_auto_eat_config(catalog, loadout, max_hp)
            });
            let headroom = (ae.max_hp.max(1.0) - ae.threshold_hp()).max(1.0);
            let eff_heal = ae.auto_eat_healing().min(headroom);
            let net_hp_loss = (out.total_damage_taken_by_player as f64
                - out.total_lifesteal_healed as f64
                - out.total_effect_healing as f64)
                .max(0.0);
            if eff_heal > 0.0 {
                let expected =
                    (net_hp_loss / eff_heal) * (1.0 - ae.food_preservation_chance.clamp(0.0, 1.0));
                expected_food_consumed.insert(food_cfg.item_id.clone(), expected);
            }
        }
        let out = out.into_inventory();
        let factor = |stat| {
            1.0 + out
                .final_stats
                .component_value("MelvorBase:CombatLoot", stat)
                .clamp(0., 1.)
        };
        Self {
            elapsed_hours: out.elapsed_hours,
            kills: out.kills,
            dungeon_clears: out.dungeon_clears,
            deaths: out.deaths,
            lethal_oneshot_warning: out.lethal_oneshot_warning,
            charges: super::combat_charges(catalog, loadout, &out),
            items_looted: out.items_looted,
            gross_food_consumed,
            expected_food_consumed,
            currency_looted: out.currency_looted,
            xp_gained: out.xp_gained,
            item_factor: factor("ItemDoublingChance"),
            currency_factor: factor("CurrencyDoublingChance"),
            buriable_factor: factor("BuriableDoublingChance"),
        }
    }
}

pub(super) struct Scope<'a> {
    book: &'a ProbeBook,
    catalog: &'a GameCatalog,
    req: &'a ChainRequest,
    prices: OnceLock<Arc<Prices>>,
    passive: OnceLock<Arc<PassivePrices>>,
}

impl ProbeBook {
    pub(crate) fn for_job(token: &crate::runner::SimJobToken) -> Self {
        Self {
            cancel_token: Some(token.clone()),
            ..Default::default()
        }
    }

    pub(crate) fn with_excluded_skills(&self, excluded_skills: BTreeSet<String>) -> Self {
        Self {
            excluded_skills,
            ..self.clone()
        }
    }

    pub(crate) fn with_fresh_caches(&self, token: &crate::runner::SimJobToken) -> Self {
        Self {
            cancel_token: Some(token.clone()),
            shared: Arc::new(SharedCaches {
                gates: Arc::clone(&self.shared.gates),
                profiles: RwLock::default(),
                passive_profiles: RwLock::default(),
            }),
            ..Default::default()
        }
    }

    pub(crate) fn with_job_state(
        &self,
        token: &crate::runner::SimJobToken,
        avoided_sources: BTreeSet<String>,
        guild: crate::mastery::projections::Projections,
    ) -> Self {
        Self {
            guild,
            avoided_sources,
            excluded_skills: self.excluded_skills.clone(),
            reserved_outputs: self.reserved_outputs.clone(),
            cancel_token: Some(token.clone()),
            shared: Arc::clone(&self.shared),
        }
    }

    /// Only normalize the comparison key. Bills still record each pack and
    /// the simulator always sees the actual profile and available funds.
    pub(crate) fn retain_shop_history(&self, catalog: &GameCatalog, key: &mut PlayerProfile) {
        if !key.shop_purchases.is_empty() {
            self.shared
                .gates
                .get_or_init(|| GateInputs::from_catalog(catalog))
                .retain_shop_history(key);
        }
    }

    pub(super) fn scope<'a>(
        &'a self,
        catalog: &'a GameCatalog,
        req: &'a ChainRequest,
    ) -> Scope<'a> {
        Scope {
            book: self,
            catalog,
            req,
            prices: OnceLock::new(),
            passive: OnceLock::new(),
        }
    }
}

/// Output-only items still occupy slots. Their balances can be collapsed
/// to one, but adding or removing a stack can change bank admission.
fn retain_bank_slots(profile: &mut PlayerProfile, full_balance: impl Fn(&str) -> bool) {
    profile.owned_pool.bank_quantities.retain(|id, amount| {
        if !full_balance(id) {
            *amount = (*amount).min(1);
        }
        *amount > 0
    });
}

/// There is no XP stop or level-up in a frozen price probe. Preserve levels,
/// unlocks, bonus ranks, discovery/statistic gates, buffs and
/// every inventory balance a loadout could use, including default spells.
/// Changes to unrelated crafting materials are frequent between supply orders.
fn frozen_inputs(catalog: &GameCatalog, req: &ChainRequest, gates: &GateInputs) -> PlayerProfile {
    let mut profile = req.profile.clone();
    if let Some(tw) = &req.time_weather {
        profile.time_weather = tw.clone();
    }
    for s in profile.skills.values_mut() {
        s.xp = 0.;
    }
    if !gates.unknown_gates {
        let mut keep_global = gates.global_skills.clone();
        // Active grown/growing farming plots with `bonuses_when_grown` evaluate Farming
        // context modifiers in `stats.rs`. Retain Farming and its active loadout/plot skill
        // dependencies whenever such a plot exists.
        let mut has_farming_bonus_plot = false;
        for (plot_id, assignment) in &profile.farming.plot_assignments {
            if let Some(recipe_id) = assignment.recipe_id.as_deref()
                && let Some(recipe) = catalog.farming_recipes.get(recipe_id)
                && recipe.bonuses_when_grown.is_some()
            {
                has_farming_bonus_plot = true;
                collect_req_skills(&recipe.requirements, &mut keep_global);
                collect_req_skills(&recipe.display_requirements, &mut keep_global);
                if let Some(plot) = catalog.farming_plots.get(plot_id) {
                    collect_req_skills(&plot.requirements, &mut keep_global);
                    if let Some(cat) = catalog.farming_categories.get(&plot.category) {
                        collect_req_skills(&cat.requirements, &mut keep_global);
                    }
                }
                if let Some(cat) = catalog.farming_categories.get(&recipe.category) {
                    collect_req_skills(&cat.requirements, &mut keep_global);
                }
            }
        }
        if has_farming_bonus_plot {
            keep_global.insert("MelvorBase:Farming".to_string());
            if let Some(fl) = profile.skill_loadouts.get("MelvorBase:Farming") {
                collect_loadout_req_skills_fast(gates, fl, &mut keep_global);
            }
        }
        // Per-probe skill levels live on each row's `ActivityInputs::skills` so changing an
        // unrelated skill level (e.g. Runecrafting during MasteryRush unlock sweeps) does not
        // invalidate Combat or other skill probes. Retain global skills and unrecognized IDs.
        profile
            .skills
            .retain(|id, _| keep_global.contains(id) || !catalog.skills.contains_key(id));
    }
    for s in profile.hunting_journal.values_mut() {
        s.journal_xp = 0.;
    }
    for s in profile.agility_techniques.values_mut() {
        s.xp = 0.;
    }
    profile.mastery_guild_task_progress.clear();
    // Hunting supplies are not toolbelt predicates. Prices include the
    // actual kit and its two stocks below. Other skills and explicit node
    // overrides that use the same items still retain their balances here.
    if let Some(kit) = profile.skill_loadouts.get_mut("MelvorBase:Hunting") {
        kit.bait = None;
        kit.trap = None;
        kit.trapless_enabled = false;
    }
    // Frozen skill probes do not fund recipe costs. Combat reads the
    // prayer wallet and both probes use the specific kit's food below.
    profile
        .owned_pool
        .currencies
        .remove("MelvorBase:PrayerPoints");
    // A different gold balance changes funding, but never the outcome of
    // a frozen, ingredient-free skill probe or a fight. Slayer assignments
    // bypass this cache. Keep lifetime currency statistics for actual gates.
    if !gates.unknown_gates {
        profile
            .owned_pool
            .currencies
            .remove("MelvorBase:GoldPieces");
        profile.owned_pool.currencies.remove("MelvorBase:GP");
    }
    // Frozen probes never read `owned_items` directly; only equipped/consumable
    // balances and active kit items matter (the latter live on `ActivityInputs`).
    if !gates.unknown_gates {
        profile.owned_pool.owned_items.clear();
        // Strip unrelated `skill_loadouts` entries that frozen probes never read
        // (each probe passes its own active `loadout` on the row). Always keep
        // Farming (growing-plot modifiers in `stats.rs`), any skill referenced by
        // `ToolbeltItemEquipped`, and Combat when an equipment/style gate exists.
        profile.skill_loadouts.retain(|id, _| {
            id == "MelvorBase:Farming"
                || gates.toolbelt_gate_skills.contains(id)
                || (gates.combat_loadout_gate && id == "MelvorBase:Combat")
        });
        profile.slayer_preferences.enemy_loadouts.clear();
    }
    let mut used: BTreeSet<String> = BTreeSet::new();
    for id in &gates.equipped {
        used.insert(id.clone());
    }
    if gates.unknown_gates {
        used.extend(profile.equipped_items.keys().cloned());
        used.extend(profile.equipped_toolbelt_items.keys().cloned());
        let local = profile.skill_loadouts.values();
        let alternate = profile.slayer_preferences.enemy_loadouts.values().chain(
            req.node_overrides
                .values()
                .filter_map(|n| n.loadout.as_ref()),
        );
        for kit in local.chain(alternate) {
            used.extend(kit.equipment.values().cloned());
            used.extend(kit.toolbelt.values().cloned());
            for slot in [&kit.food, &kit.potion, &kit.ammo, &kit.trap, &kit.bait]
                .into_iter()
                .flatten()
                .chain(kit.extra_consumables.values())
            {
                used.insert(slot.item_id.clone());
            }
        }
        for cost in catalog
            .magic_spells
            .values()
            .flat_map(|s| &s.rune_costs)
            .chain(catalog.imbuements.values().flat_map(|s| &s.rune_costs))
        {
            used.insert(cost.item_id.clone());
        }
    } else {
        // Farming consumables/tools can change growing bonuses in another skill.
        if let Some(kit) = profile.skill_loadouts.get("MelvorBase:Farming") {
            used.extend(kit.equipment.values().cloned());
            used.extend(kit.toolbelt.values().cloned());
            for slot in [&kit.food, &kit.potion, &kit.ammo, &kit.trap, &kit.bait]
                .into_iter()
                .flatten()
                .chain(kit.extra_consumables.values())
            {
                used.insert(slot.item_id.clone());
            }
        }
    }
    // An imported auto-swap can consume compatible traps other than the
    // selected one. Those are inputs, even for fixed-loadout quotes.
    if profile.hunting_auto_swap {
        used.extend(catalog.hunting_trap_order.iter().cloned());
    }
    retain_bank_slots(&mut profile, |id| used.contains(id));
    profile
        .owned_pool
        .consumable_quantities
        .retain(|k, _| used.contains(k));
    profile
}

/// Passive probes read Farming / Grain Mill / Ranching state, timers, slots,
/// currencies, and passive-relevant items/skills, but never unrelated active
/// skill levels, unrelated skill loadouts, or unrelated crafting stock.
fn frozen_passive_inputs(
    catalog: &GameCatalog,
    req: &ChainRequest,
    gates: &GateInputs,
) -> PlayerProfile {
    let mut profile = req.profile.clone();
    if let Some(tw) = &req.time_weather {
        profile.time_weather = tw.clone();
    }
    if gates.unknown_gates {
        return profile;
    }
    for s in profile.skills.values_mut() {
        s.xp = 0.;
    }
    for s in profile.hunting_journal.values_mut() {
        s.journal_xp = 0.;
    }
    for s in profile.agility_techniques.values_mut() {
        s.xp = 0.;
    }
    profile.mastery_guild_task_progress.clear();
    profile.owned_pool.owned_items.clear();
    profile.slayer_preferences.enemy_loadouts.clear();
    profile.woodcutting_overgrowth.clear();
    gates.retain_inputs(catalog, &mut profile);

    let mut keep_skills = gates.passive_skills.clone();
    let mut keep_items = gates.passive_items.clone();
    keep_items.extend(gates.equipped.iter().cloned());
    for skill_id in ["MelvorBase:Farming", "MelvorBase:Ranching"] {
        if let Some(kit) = profile.skill_loadouts.get(skill_id) {
            collect_loadout_req_skills_fast(gates, kit, &mut keep_skills);
            keep_items.extend(kit.equipment.values().cloned());
            keep_items.extend(kit.toolbelt.values().cloned());
            for slot in [&kit.food, &kit.potion, &kit.ammo, &kit.trap, &kit.bait]
                .into_iter()
                .flatten()
                .chain(kit.extra_consumables.values())
            {
                keep_items.insert(slot.item_id.clone());
            }
        }
    }
    for assignment in profile.farming.plot_assignments.values() {
        if let Some(compost) = &assignment.compost_item_id {
            keep_items.insert(compost.clone());
        }
    }
    profile
        .skills
        .retain(|id, _| keep_skills.contains(id) || !catalog.skills.contains_key(id));
    profile.skill_loadouts.retain(|id, _| {
        id == "MelvorBase:Farming"
            || id == "MelvorBase:Ranching"
            || gates.toolbelt_gate_skills.contains(id)
            || (gates.combat_loadout_gate && id == "MelvorBase:Combat")
    });
    retain_bank_slots(&mut profile, |id| {
        keep_items.contains(id) || !catalog.items.contains_key(id)
    });
    profile
        .owned_pool
        .consumable_quantities
        .retain(|k, _| keep_items.contains(k) || !catalog.items.contains_key(k));
    profile
}

const COMBAT_SKILL: &str = "MelvorBase:Combat";

fn skill_excluded(excluded: &BTreeSet<String>, skill_id: &str) -> bool {
    excluded.contains(skill_id)
        || excluded.contains(skill_id.strip_prefix("MelvorBase:").unwrap_or(skill_id))
}

pub(crate) fn excludes_skill(
    catalog: &GameCatalog,
    excluded: &BTreeSet<String>,
    skill_id: &str,
) -> bool {
    if excluded.is_empty() {
        return false;
    }
    skill_excluded(excluded, skill_id)
        || (skill_excluded(excluded, COMBAT_SKILL)
            && catalog.skills.get(skill_id).is_some_and(|s| s.is_combat))
        || (skill_id == COMBAT_SKILL && {
            let mut combat = catalog.skills.values().filter(|s| s.is_combat).peekable();
            combat.peek().is_some() && combat.all(|s| skill_excluded(excluded, &s.id))
        })
}

fn extract_prefixed_skill<'a>(
    catalog: &GameCatalog,
    excluded: &BTreeSet<String>,
    rest: &'a str,
) -> Option<&'a str> {
    let mut best: Option<&str> = None;
    for candidate in catalog.skills.keys().chain(excluded.iter()) {
        if rest.starts_with(candidate.as_str())
            && rest.as_bytes().get(candidate.len()) == Some(&b':')
            && best.is_none_or(|b| candidate.len() > b.len())
        {
            best = Some(&rest[..candidate.len()]);
        }
    }
    if best.is_some() {
        return best;
    }
    let first = rest.find(':')?;
    let after_first = &rest[first + 1..];
    if let Some(second) = after_first.find(':') {
        Some(&rest[..first + 1 + second])
    } else {
        Some(&rest[..first])
    }
}

fn combat_loadout_excluded(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    enemy_id: Option<&str>,
    excluded: &BTreeSet<String>,
) -> bool {
    let loadout = match enemy_id {
        Some(id) => profile.loadout_for_enemy(id),
        None => profile.loadout_for_skill(COMBAT_SKILL),
    };
    combat_setup_excluded(catalog, &loadout, excluded)
}

pub(crate) fn combat_setup_excluded(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    excluded: &BTreeSet<String>,
) -> bool {
    if excludes_skill(catalog, excluded, COMBAT_SKILL)
        || excludes_skill(catalog, excluded, "MelvorBase:Hitpoints")
    {
        return true;
    }
    let weapon_type = loadout
        .equipment
        .get("MelvorBase:Weapon")
        .into_iter()
        .chain(loadout.equipment.values())
        .find_map(|id| catalog.items.get(id)?.capabilities.weapon.as_ref())
        .map_or("MelvorBase:Melee", |weapon| weapon.weapon_type.as_str());
    let stance_id = crate::combat::tick::resolved_player_stance(catalog, weapon_type, loadout);
    if let Some(stance) = catalog.attack_stances.get(stance_id)
        && stance
            .experience_gain
            .iter()
            .any(|g| g.experience_per_damage > 0. && excludes_skill(catalog, excluded, &g.skill_id))
    {
        return true;
    }
    !loadout.prayers.is_empty() && excludes_skill(catalog, excluded, "MelvorBase:Prayer")
}

pub(crate) fn source_uses_excluded_skill(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    excluded: &BTreeSet<String>,
    source_id: &str,
) -> bool {
    if excluded.is_empty() {
        return false;
    }
    let id = source_id.strip_prefix("sell:").unwrap_or(source_id);
    if let Some(rest) = id
        .strip_prefix("gather:")
        .or_else(|| id.strip_prefix("recipe:"))
        .or_else(|| id.strip_prefix("passive:"))
        .or_else(|| id.strip_prefix("reward_mode:"))
    {
        return extract_prefixed_skill(catalog, excluded, rest)
            .is_some_and(|skill| excludes_skill(catalog, excluded, skill));
    }
    if let Some(purchase) = id
        .strip_prefix("shop:")
        .and_then(|id| catalog.shop_purchases.get(id))
    {
        // A funded purchase requires no extra training. Do not count a
        // partial bank stack as a producer of its own shortfall. Nested
        // purchases are checked on their own bill to avoid cyclic lookups.
        let blocked = |key: &str, choices: Vec<mi2_data::acquisition::CandidateSource>| {
            let mut permitted = choices
                .iter()
                .filter(|s| {
                    !matches!(s.kind, mi2_data::acquisition::SourceKind::UseBankStock)
                        && profile
                            .preferred_sources
                            .get(key)
                            .is_none_or(|pin| pin == &s.source_id)
                })
                .peekable();
            permitted.peek().is_some()
                && permitted.all(|s| {
                    !s.source_id.starts_with("shop:")
                        && source_uses_excluded_skill(catalog, profile, excluded, &s.source_id)
                })
        };
        if purchase.costs.items.iter().any(|cost| {
            let key = &cost.item_id;
            profile
                .owned_pool
                .bank_quantity(key)
                .max(profile.owned_pool.consumable_quantity(key))
                < cost.quantity.max(0) as u64
                && blocked(
                    key,
                    catalog
                        .acquisition_index
                        .sources_for_item(key, profile, false),
                )
        }) {
            return true;
        }
        return purchase.costs.currencies.iter().any(|cost| {
            if cost.quantity <= 0
                || super::is_gp_currency(&cost.currency_id)
                || profile.owned_pool.currency(&cost.currency_id) >= cost.quantity
            {
                return false;
            }
            let sources =
                catalog
                    .acquisition_index
                    .sources_for_currency(&cost.currency_id, profile, false);
            blocked(&cost.currency_id, sources)
        });
    }
    if id.starts_with("agility:") {
        return excludes_skill(catalog, excluded, "MelvorBase:Agility");
    }
    if id.starts_with("bury:") {
        return excludes_skill(catalog, excluded, "MelvorBase:Prayer");
    }
    if let Some(master_id) = id.strip_prefix("slayer:") {
        if excludes_skill(catalog, excluded, "MelvorBase:Slayer") {
            return true;
        }
        if !profile.slayer_preferences.enemy_loadouts.is_empty()
            && let Some(master) = catalog.slayer_masters.get(master_id)
        {
            let pool = crate::combat::slayer::slayer_supply_pool(catalog, profile, master, false);
            if !pool.is_empty() {
                return pool.iter().any(|(enemy, _)| {
                    combat_loadout_excluded(catalog, profile, Some(enemy), excluded)
                });
            }
        }
        return combat_loadout_excluded(catalog, profile, None, excluded);
    }
    if let Some(enemy_id) = id.strip_prefix("enemy:") {
        return combat_loadout_excluded(catalog, profile, Some(enemy_id), excluded);
    }
    if id.starts_with("dungeon:") || id.starts_with("combat_area:") {
        return combat_loadout_excluded(catalog, profile, None, excluded);
    }
    false
}

impl Scope<'_> {
    pub(super) fn reserved_output(&self, item_id: &str) -> bool {
        self.book.reserved_outputs.contains(item_id)
    }

    pub(super) fn avoids(&self, source_id: &str) -> bool {
        self.book.avoided_sources.contains(source_id)
            || (!self.book.excluded_skills.is_empty()
                && source_uses_excluded_skill(
                    self.catalog,
                    &self.req.profile,
                    &self.book.excluded_skills,
                    source_id,
                ))
    }

    pub(super) fn token(&self) -> Option<&crate::runner::SimJobToken> {
        self.book.cancel_token.as_ref()
    }

    pub(super) fn excluded_skills(&self) -> &BTreeSet<String> {
        &self.book.excluded_skills
    }

    pub(super) fn avoided_sources(&self) -> &BTreeSet<String> {
        &self.book.avoided_sources
    }

    fn gates(&self) -> &GateInputs {
        self.book
            .shared
            .gates
            .get_or_init(|| GateInputs::from_catalog(self.catalog))
    }

    fn prices(&self) -> &Prices {
        self.prices.get_or_init(|| {
            let gates = self.gates();
            let mut key = frozen_inputs(self.catalog, self.req, gates);
            gates.retain_inputs(self.catalog, &mut key);
            BoundedProfileMap::get_or_insert::<PROFILES_LIMIT>(&self.book.shared.profiles, key)
        })
    }
}

// Passive probes can read slot assignments, growing timers, feed, automation
// stock and the check-in schedule. Keep their complete profile instead of the
// reduced active-skill key, and never cache execution on a caller's RNG.
type PassiveCell = Arc<OnceLock<Arc<Option<PassiveTrialOutcome>>>>;

struct PassiveEntry {
    seq: u64,
    demand: PassiveDemand,
    schedule: AfkSchedule,
    displace: bool,
    has_any_skill_toolbelts: bool,
    override_stocks: Vec<u64>,
    override_skills: Vec<(String, u32)>,
    result: PassiveCell,
}

#[derive(Default)]
struct PassiveMap {
    next_seq: u64,
    buckets: FxHashMap<u64, Vec<PassiveEntry>>,
    fifo: VecDeque<(u64, u64)>,
}

#[derive(Default)]
struct PassivePrices(RwLock<PassiveMap>);

fn hash_passive_key(
    demand: &PassiveDemand,
    schedule: &AfkSchedule,
    displace: bool,
    has_any_skill_toolbelts: bool,
    override_stocks: &[u64],
    override_skills: &[(String, u32)],
) -> u64 {
    let mut h = FxHasher::default();
    hash_passive_target(&demand.target, &mut h);
    demand.demand_id.hash(&mut h);
    demand.target_quantity.hash(&mut h);
    demand.slot_override.hash(&mut h);
    demand.use_treats.hash(&mut h);
    demand.assume_infinite_inputs.hash(&mut h);
    displace.hash(&mut h);
    has_any_skill_toolbelts.hash(&mut h);
    override_stocks.hash(&mut h);
    override_skills.hash(&mut h);
    std::mem::discriminant(schedule).hash(&mut h);
    h.finish()
}

pub(super) fn passive(
    scope: Option<&Scope<'_>>,
    demand: &PassiveDemand,
    schedule: &AfkSchedule,
    displace: bool,
    run: impl FnOnce() -> Option<PassiveTrialOutcome>,
) -> Arc<Option<PassiveTrialOutcome>> {
    let Some(scope) = scope else {
        return Arc::new(run());
    };
    let gates = scope.gates();
    let prices = scope.passive.get_or_init(|| {
        let key = frozen_passive_inputs(scope.catalog, scope.req, gates);
        BoundedProfileMap::get_or_insert::<PASSIVE_PROFILES_LIMIT>(
            &scope.book.shared.passive_profiles,
            key,
        )
    });
    let has_any_skill_toolbelts = scope.req.profile.has_any_skill_toolbelts();
    let mut override_stocks = Vec::new();
    let mut override_skills = Vec::new();
    if !gates.unknown_gates {
        if let Some(Some(compost_id)) = &demand.compost_override {
            override_stocks.push(scope.req.profile.owned_pool.consumable_quantity(compost_id));
        }
        if let Some(kit) = &demand.loadout_override {
            for item_id in kit.equipment.values().chain(kit.toolbelt.values()) {
                override_stocks.push(scope.req.profile.owned_pool.consumable_quantity(item_id));
            }
            for slot in [&kit.food, &kit.potion, &kit.ammo, &kit.trap, &kit.bait]
                .into_iter()
                .flatten()
                .chain(kit.extra_consumables.values())
            {
                override_stocks.push(
                    scope
                        .req
                        .profile
                        .owned_pool
                        .consumable_quantity(&slot.item_id),
                );
            }
            let mut req_skills = BTreeSet::new();
            collect_loadout_req_skills_fast(gates, kit, &mut req_skills);
            override_skills = req_skills
                .into_iter()
                .map(|id| {
                    let lvl = scope.req.profile.skill_level(&id);
                    (id, lvl)
                })
                .collect();
        }
    }
    let hash = hash_passive_key(
        demand,
        schedule,
        displace,
        has_any_skill_toolbelts,
        &override_stocks,
        &override_skills,
    );
    let hit = prices.0.read().ok().and_then(|guard| {
        guard.buckets.get(&hash).and_then(|bucket| {
            bucket
                .iter()
                .rev()
                .find(|row| {
                    &row.demand == demand
                        && &row.schedule == schedule
                        && row.displace == displace
                        && row.has_any_skill_toolbelts == has_any_skill_toolbelts
                        && row.override_stocks == override_stocks
                        && row.override_skills == override_skills
                })
                .map(|row| Arc::clone(&row.result))
        })
    });
    let cell = match hit {
        Some(c) => c,
        None => {
            let mut rows = match prices.0.write() {
                Ok(g) => g,
                Err(e) => {
                    let mut g = e.into_inner();
                    g.buckets.clear();
                    g.fifo.clear();
                    g.next_seq = 0;
                    prices.0.clear_poison();
                    g
                }
            };
            if let Some(row) = rows.buckets.get(&hash).and_then(|bucket| {
                bucket.iter().rev().find(|row| {
                    &row.demand == demand
                        && &row.schedule == schedule
                        && row.displace == displace
                        && row.has_any_skill_toolbelts == has_any_skill_toolbelts
                        && row.override_stocks == override_stocks
                        && row.override_skills == override_skills
                })
            }) {
                Arc::clone(&row.result)
            } else {
                while rows.fifo.len() >= PASSIVE_ROWS_LIMIT {
                    if let Some((old_hash, old_seq)) = rows.fifo.pop_front()
                        && let Some(bucket) = rows.buckets.get_mut(&old_hash)
                    {
                        bucket.retain(|e| e.seq != old_seq);
                        if bucket.is_empty() {
                            rows.buckets.remove(&old_hash);
                        }
                    }
                }
                let seq = rows.next_seq;
                rows.next_seq = rows.next_seq.wrapping_add(1);
                let result = PassiveCell::default();
                rows.fifo.push_back((hash, seq));
                rows.buckets.entry(hash).or_default().push(PassiveEntry {
                    seq,
                    demand: demand.clone(),
                    schedule: schedule.clone(),
                    displace,
                    has_any_skill_toolbelts,
                    override_stocks,
                    override_skills,
                    result: Arc::clone(&result),
                });
                result
            }
        }
    };
    Arc::clone(cell.get_or_init(|| Arc::new(run())))
}

pub(super) fn price(
    catalog: &GameCatalog,
    scope: Option<&Scope<'_>>,
    target: &CombatTarget,
    loadout: &SkillLoadout,
    preview_locked: bool,
    run: impl FnOnce() -> CombatTrialOutcome,
) -> Arc<Price> {
    let Some(scope) = scope.filter(|_| !matches!(target, CombatTarget::SlayerMaster(_))) else {
        return Arc::new(Price::for_loadout(catalog, run(), loadout));
    };
    let mut inputs = ActivityInputs::new(&scope.req.profile, loadout);
    inputs.prayer = scope
        .req
        .profile
        .owned_pool
        .currency("MelvorBase:PrayerPoints");
    let gates = scope.gates();
    if !gates.unknown_gates {
        let mut req_skills = gates.combat_skills.clone();
        collect_combat_target_req_skills(catalog, target, &mut req_skills);
        collect_loadout_req_skills_fast(gates, loadout, &mut req_skills);
        inputs.record_skills(&scope.req.profile, &req_skills);
        inputs.record_combat_runes(catalog, &scope.req.profile, loadout, preview_locked);
    }
    scope
        .prices()
        .combat
        .get(target, loadout, preview_locked, inputs, || {
            Price::for_loadout(catalog, run(), loadout)
        })
}

/// A skill probe can pay several different items. Keep its roll counts and
/// settlement data. The large provenance trees and final-level maps are not
/// inputs to either quantity estimation or the analytical roll calculation.
pub(super) struct SkillPrice {
    pub sample: SkillTrialOutcome,
    pub yields: OnceLock<HashMap<String, f64>>,
}

impl SkillPrice {
    fn from_probe(mut sample: SkillTrialOutcome) -> Self {
        sample.final_stats = Default::default();
        sample.final_skill_levels.clear();
        sample.final_hunting_journal_levels.clear();
        sample.final_agility_technique_levels.clear();
        sample.final_astrology_knowledge.clear();
        sample.final_astrology_available_minor_nodes.clear();
        sample.mastery_guild_hints.clear();
        sample.mastery_increments.clear();
        Self {
            sample,
            yields: OnceLock::new(),
        }
    }
}

pub(super) fn skill(
    scope: Option<&Scope<'_>>,
    target: &SkillActionTarget,
    loadout: &SkillLoadout,
    preview_locked: bool,
    run: impl FnOnce() -> SkillTrialOutcome,
) -> Arc<SkillPrice> {
    let run = || SkillPrice::from_probe(run());
    let Some(scope) = scope else {
        return Arc::new(run());
    };
    let mut inputs = ActivityInputs::new(&scope.req.profile, loadout);
    if let SkillActionTarget::Hunting { animal_id } = target {
        inputs.journal = scope
            .req
            .profile
            .hunting_journal
            .get(animal_id)
            .map(|j| (j.journal_level, j.discovered));
    }
    let gates = scope.gates();
    if !gates.unknown_gates {
        let mut req_skills = BTreeSet::new();
        collect_skill_target_req_skills(scope.catalog, target, &mut req_skills);
        collect_loadout_req_skills_fast(gates, loadout, &mut req_skills);
        inputs.record_skills(&scope.req.profile, &req_skills);
    }
    scope
        .prices()
        .skills
        .get(target, loadout, preview_locked, inputs, run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::ChainTarget;
    use mi2_data::profile::ConsumableSlotConfig;
    use mi2_data::{ItemQty, MagicSpell};

    pub(super) fn request() -> ChainRequest {
        let mut p = PlayerProfile::default();
        p.set_skill_progress("Attack", 40, 50_000.);
        p.hunting_journal.insert("Wolf".into(), Default::default());
        p.skill_loadouts.insert(
            "MelvorBase:Combat".into(),
            SkillLoadout {
                food: Some(ConsumableSlotConfig::new("Apple", Default::default())),
                ..Default::default()
            },
        );
        p.owned_pool.set_bank_quantity("Apple", 5);
        p.owned_pool.set_bank_quantity("Log", 10);
        ChainRequest::new(
            p,
            ChainTarget::Item {
                item_id: "Horn".into(),
            },
        )
    }

    #[test]
    fn frozen_inputs_keep_slots_and_auto_swap_stock() {
        let mut catalog = GameCatalog::default();
        catalog.hunting_trap_order.push("trap".into());
        let mut req = request();
        req.profile.hunting_auto_swap = true;
        req.profile.owned_pool.set_bank_quantity("trap", 8);
        let gates = GateInputs::from_catalog(&catalog);
        let first = frozen_inputs(&catalog, &req, &gates);
        assert_eq!(first.owned_pool.bank_quantity("trap"), 8);
        req.profile.owned_pool.set_bank_quantity("Log", 20);
        assert_eq!(first, frozen_inputs(&catalog, &req, &gates));
        req.profile.owned_pool.set_bank_quantity("Log", 0);
        assert_ne!(first, frozen_inputs(&catalog, &req, &gates));
    }

    #[test]
    fn passive_quotes_keep_schedule_stock_slot_and_automation_dependencies() {
        let catalog = GameCatalog::default();
        let mut req = request();
        let book = ProbeBook::default();
        let mut demand = PassiveDemand::farming("Herb", 10);
        let one = AfkSchedule::Continuous;
        let other = AfkSchedule::SingleWindow {
            hours: 8.,
            offline_cap_hours: None,
        };
        let get =
            |req: &ChainRequest, d: &PassiveDemand, schedule: &AfkSchedule, displace: bool| {
                passive(
                    Some(&book.scope(&catalog, req)),
                    d,
                    schedule,
                    displace,
                    || Some(Default::default()),
                )
            };
        let first = get(&req, &demand, &one, false);
        assert!(Arc::ptr_eq(&first, &get(&req, &demand, &one, false)));
        assert!(!Arc::ptr_eq(&first, &get(&req, &demand, &one, true)));
        assert!(!Arc::ptr_eq(&first, &get(&req, &demand, &other, false)));
        demand.automated_override = Some(false);
        assert!(!Arc::ptr_eq(&first, &get(&req, &demand, &one, false)));
        demand.automated_override = None;
        demand.slot_override = Some(1);
        assert!(!Arc::ptr_eq(&first, &get(&req, &demand, &one, false)));
        demand.slot_override = None;
        req.profile.owned_pool.set_bank_quantity("Log", 11);
        assert!(!Arc::ptr_eq(&first, &get(&req, &demand, &one, false)));
    }

    #[test]
    fn frozen_prices_share_only_identical_combat_inputs() {
        let catalog = GameCatalog::default();
        let mut req = request();
        let book = ProbeBook::default();
        let target = CombatTarget::Enemy("Imp".into());
        let kit = req.profile.loadout_for_skill("MelvorBase:Combat");
        let first = price(
            &catalog,
            Some(&book.scope(&catalog, &req)),
            &target,
            &kit,
            false,
            || CombatTrialOutcome {
                kills: 5,
                lethal_oneshot_warning: true,
                ..Default::default()
            },
        );
        req.profile.skills.get_mut("Attack").unwrap().xp += 1.;
        req.profile
            .hunting_journal
            .get_mut("Wolf")
            .unwrap()
            .journal_xp += 1.;
        req.profile.owned_pool.set_bank_quantity("Log", 8);
        req.profile.owned_pool.set_currency("MelvorBase:GP", 123);
        let again = price(
            &catalog,
            Some(&book.scope(&catalog, &req)),
            &target,
            &kit,
            false,
            || panic!("duplicate fight"),
        );
        assert!(Arc::ptr_eq(&first, &again));
        assert!(again.lethal_oneshot_warning);
        let different = |req: &ChainRequest, target: &CombatTarget, kit: &SkillLoadout, preview| {
            let result = price(
                &catalog,
                Some(&book.scope(&catalog, req)),
                target,
                kit,
                preview,
                CombatTrialOutcome::default,
            );
            assert_eq!(result.kills, 0);
        };
        different(&req, &target, &kit, true);
        different(&req, &CombatTarget::Dungeon("Imp".into()), &kit, false);
        different(&req, &target, &SkillLoadout::default(), false);
        let changed = |alter: fn(&mut PlayerProfile)| {
            let mut next = req.clone();
            alter(&mut next.profile);
            different(&next, &target, &kit, false);
        };
        changed(|p| p.owned_pool.set_bank_quantity("Apple", 4));
        changed(|p| p.owned_pool.set_consumable_quantity("Apple", 1));
        changed(|p| p.owned_pool.set_currency("MelvorBase:PrayerPoints", 5));
        changed(|p| {
            p.currency_statistics
                .entry("Earned".into())
                .or_default()
                .insert("MelvorBase:GoldPieces".into(), 5.);
        });
        changed(|p| p.skills.get_mut("Attack").unwrap().level += 1);
        changed(|p| p.hunting_journal.get_mut("Wolf").unwrap().journal_level += 1);
        changed(|p| {
            p.mastery_guild_bonuses.insert("Faster".into());
        });
        changed(|p| {
            p.discovered_items.insert("Log".into());
        });
        changed(|p| p.id = "other".into());
        assert_eq!(
            price(
                &catalog,
                Some(&ProbeBook::default().scope(&catalog, &req)),
                &target,
                &kit,
                false,
                CombatTrialOutcome::default
            )
            .kills,
            0
        );
    }

    #[test]
    fn changing_a_combat_balance_keeps_only_unaffected_skill_probes() {
        let catalog = GameCatalog::default();
        let mut req = request();
        let book = ProbeBook::default();
        let target = SkillActionTarget::Thieving {
            recipe_id: "Chest".into(),
        };
        let unarmed = SkillLoadout::default();
        let with_food = req.profile.loadout_for_skill("MelvorBase:Combat");
        let get = |req: &ChainRequest, kit: &SkillLoadout| {
            skill(
                Some(&book.scope(&catalog, req)),
                &target,
                kit,
                false,
                SkillTrialOutcome::default,
            )
        };
        let without = get(&req, &unarmed);
        let with = get(&req, &with_food);
        req.profile
            .owned_pool
            .set_currency("MelvorBase:PrayerPoints", 20);
        assert!(Arc::ptr_eq(&with, &get(&req, &with_food)));
        req.profile.owned_pool.set_bank_quantity("Apple", 3);
        assert!(Arc::ptr_eq(&without, &get(&req, &unarmed)));
        assert!(!Arc::ptr_eq(&with, &get(&req, &with_food)));
    }

    #[test]
    fn stocks_follow_the_active_kit_even_when_the_import_mirrors_a_consumable() {
        let mut req = request();
        let kit = req
            .profile
            .skill_loadouts
            .get_mut("MelvorBase:Combat")
            .unwrap();
        kit.potion = Some(ConsumableSlotConfig::new("Boost", Default::default()));
        kit.toolbelt.insert("Potion".into(), "Boost".into());
        kit.extra_consumables.insert(
            "Gloves".into(),
            ConsumableSlotConfig::new("Mitts", Default::default()),
        );
        kit.toolbelt.insert("Gloves".into(), "Mitts".into());
        req.profile
            .equipped_toolbelt_items
            .insert("Mitts".into(), 1);
        req.profile
            .equipped_toolbelt_items
            .insert("Boost".into(), 1);
        let kit = req.profile.loadout_for_skill("MelvorBase:Combat");
        let unrelated = SkillLoadout::default();
        let mut catalog = hunt_catalog();
        let across = |catalog: &GameCatalog, req: &ChainRequest, item: &str, reuse: bool| {
            let book = ProbeBook::default();
            let get = |req: &ChainRequest, selected: &SkillLoadout| {
                price(
                    catalog,
                    Some(&book.scope(catalog, req)),
                    &CombatTarget::Enemy("Imp".into()),
                    selected,
                    false,
                    CombatTrialOutcome::default,
                )
            };
            let mut changed = req.clone();
            changed.profile.owned_pool.set_consumable_quantity(item, 1);
            assert_eq!(
                Arc::ptr_eq(&get(req, &unrelated), &get(&changed, &unrelated)),
                reuse
            );
            assert!(!Arc::ptr_eq(&get(req, &kit), &get(&changed, &kit)));
        };
        across(&catalog, &req, "Boost", true);
        across(&catalog, &req, "Mitts", true);
        let mut plain = req.clone();
        plain
            .profile
            .skill_loadouts
            .entry("Cooking".into())
            .or_default()
            .toolbelt
            .insert("Gloves".into(), "Mitts".into());
        // Unrelated Combat probe without Mitts still reuses; a probe equipping the
        // Cooking toolbelt with Mitts invalidates when Mitts stock changes.
        across(&catalog, &plain, "Mitts", true);
        {
            let book = ProbeBook::default();
            let cooking_kit = plain.profile.loadout_for_skill("Cooking");
            let cooking_target = SkillActionTarget::Cooking {
                recipe_id: "Bread".into(),
            };
            let mut changed = plain.clone();
            changed
                .profile
                .owned_pool
                .set_consumable_quantity("Mitts", 1);
            let a = skill(
                Some(&book.scope(&catalog, &plain)),
                &cooking_target,
                &cooking_kit,
                false,
                SkillTrialOutcome::default,
            );
            let b = skill(
                Some(&book.scope(&catalog, &changed)),
                &cooking_target,
                &cooking_kit,
                false,
                SkillTrialOutcome::default,
            );
            assert!(!Arc::ptr_eq(&a, &b));
        }
        let mut farm = req.clone();
        farm.profile
            .skill_loadouts
            .insert("MelvorBase:Farming".into(), kit.clone());
        across(&catalog, &farm, "Boost", false);
        across(&catalog, &farm, "Apple", false);
        across(&catalog, &farm, "Mitts", false);
        catalog
            .hunting_animals
            .get_mut("MelvorBase:Wolf")
            .unwrap()
            .trapless_requirements = vec![mi2_data::requirements::Requirement {
            is_or: false,
            kind: RequirementKind::ToolbeltItemEquipped {
                skill_id: "MelvorBase:Combat".into(),
                item_id: "Boost".into(),
                quantity: 1,
            },
        }];
        across(&catalog, &req, "Boost", false);
        catalog
            .hunting_animals
            .get_mut("MelvorBase:Wolf")
            .unwrap()
            .trapless_requirements[0]
            .kind = RequirementKind::ToolbeltItemEquipped {
            skill_id: "MelvorBase:Combat".into(),
            item_id: "Mitts".into(),
            quantity: 1,
        };
        across(&catalog, &req, "Mitts", false);
    }

    #[test]
    fn item_statistics_only_share_prices_when_no_gate_can_read_the_counter() {
        use mi2_data::requirements::Requirement;
        let mut catalog = hunt_catalog();
        let id = "MelvorBase:Log";
        let req = request();
        let compare = |catalog: &GameCatalog, item: &str| {
            let book = ProbeBook::default();
            let get = |req: &ChainRequest| {
                skill(
                    Some(&book.scope(catalog, req)),
                    &SkillActionTarget::Thieving {
                        recipe_id: "Vault".into(),
                    },
                    &SkillLoadout::default(),
                    false,
                    SkillTrialOutcome::default,
                )
            };
            let mut changed = req.clone();
            changed
                .profile
                .item_statistics
                .entry("Gathered".into())
                .or_default()
                .insert(item.into(), 5.);
            Arc::ptr_eq(&get(&req), &get(&changed))
        };
        assert!(compare(&catalog, id));
        assert!(!compare(&catalog, "NewItem"));
        for kind in [
            RequirementKind::ItemStatistic {
                statistic_id: "Gathered".into(),
                item_id: id.into(),
                value: 5.,
            },
            RequirementKind::Unknown {
                raw_type: "FutureGate".into(),
                data: serde_json::Value::Null,
            },
        ] {
            catalog
                .hunting_animals
                .get_mut("MelvorBase:Wolf")
                .unwrap()
                .trapless_requirements = vec![Requirement { kind, is_or: false }];
            assert!(!compare(&catalog, id));
        }
    }

    #[test]
    fn default_runes_enemy_overrides_and_pinned_loadouts_keep_their_stock() {
        let mut catalog = GameCatalog::default();
        catalog.magic_spells.insert(
            "Air".into(),
            MagicSpell {
                id: "Air".into(),
                display_name: String::new(),
                icon: String::new(),
                book: String::new(),
                element: "MelvorBase:Air".into(),
                stats: Default::default(),
                rune_costs: vec![ItemQty {
                    item_id: "Rune".into(),
                    quantity: 1,
                }],
                unlock_requirements: vec![],
                attack_override: None,
            },
        );
        catalog.weapon_types.insert(
            "MelvorBase:Magic".into(),
            mi2_data::WeaponType {
                id: "MelvorBase:Magic".into(),
                display_name: "Magic".into(),
                stances: vec!["MelvorBase:Spell".into()],
            },
        );
        catalog.attack_stances.insert(
            "MelvorBase:Spell".into(),
            mi2_data::AttackStance {
                id: "MelvorBase:Spell".into(),
                display_name: "Spell".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Magic".into(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: vec![],
                bonuses: None,
            },
        );
        catalog.items.insert(
            "Staff".into(),
            mi2_data::Item {
                id: "Staff".into(),
                display_name: "Staff".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: String::new(),
                    quantity: 0,
                },
                bank_tags: vec![],
                ignore_completion: false,
                capabilities: mi2_data::ItemCapabilities {
                    weapon: Some(mi2_data::WeaponCapability {
                        weapon_type: "MelvorBase:Magic".into(),
                        damage_type: String::new(),
                        elements: vec!["MelvorBase:Air".into()],
                        required_ammo_type: None,
                    }),
                    ..Default::default()
                },
            },
        );
        let req = request();
        let magic_kit = SkillLoadout {
            equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "Staff".into())]),
            rune_depletion_mode: mi2_data::profile::DepletionMode::Deplete,
            ..Default::default()
        };
        let arrow_kit = SkillLoadout {
            ammo: Some(ConsumableSlotConfig::new("Arrow", Default::default())),
            ..Default::default()
        };
        let boost_kit = SkillLoadout {
            potion: Some(ConsumableSlotConfig::new("Boost", Default::default())),
            ..Default::default()
        };
        for (id, kit) in [
            ("Rune", &magic_kit),
            ("Arrow", &arrow_kit),
            ("Boost", &boost_kit),
        ] {
            let book = ProbeBook::default();
            let mut next = req.clone();
            next.profile.owned_pool.set_consumable_quantity(id, 3);
            let a = price(
                &catalog,
                Some(&book.scope(&catalog, &req)),
                &CombatTarget::Enemy("Imp".into()),
                kit,
                false,
                CombatTrialOutcome::default,
            );
            let b = price(
                &catalog,
                Some(&book.scope(&catalog, &next)),
                &CombatTarget::Enemy("Imp".into()),
                kit,
                false,
                CombatTrialOutcome::default,
            );
            assert!(
                !Arc::ptr_eq(&a, &b),
                "stock change for {id} must invalidate active kit"
            );
            // Unrelated skill probe must still share across rune/arrow/boost changes.
            let sa = skill(
                Some(&book.scope(&catalog, &req)),
                &SkillActionTarget::Mining {
                    recipe_id: "Copper".into(),
                },
                &SkillLoadout::default(),
                false,
                SkillTrialOutcome::default,
            );
            let sb = skill(
                Some(&book.scope(&catalog, &next)),
                &SkillActionTarget::Mining {
                    recipe_id: "Copper".into(),
                },
                &SkillLoadout::default(),
                false,
                SkillTrialOutcome::default,
            );
            assert!(
                Arc::ptr_eq(&sa, &sb),
                "stock change for {id} should not invalidate unrelated Mining probe"
            );
        }
    }

    #[test]
    fn auto_selected_trap_stock_and_changed_charges_invalidate_frozen_skill_trials() {
        let catalog = GameCatalog::default();
        let mut req = request();
        let book = ProbeBook::default();
        let target = SkillActionTarget::Hunting {
            animal_id: "Wolf".into(),
        };
        let mut kit = SkillLoadout {
            trap: Some(ConsumableSlotConfig::new("Snare", Default::default())),
            ..Default::default()
        };
        let run = |r: &ChainRequest, kit: &SkillLoadout, actions| {
            skill(Some(&book.scope(&catalog, r)), &target, kit, false, || {
                SkillTrialOutcome {
                    actions_completed: actions,
                    ..Default::default()
                }
            })
            .sample
            .actions_completed
        };
        assert_eq!(run(&req, &kit, 1), 1);
        req.profile.owned_pool.set_bank_quantity("Log", 1);
        assert_eq!(run(&req, &kit, 2), 1);
        req.profile.owned_pool.set_bank_quantity("Snare", 3);
        assert_eq!(run(&req, &kit, 3), 3);
        kit.trap.as_mut().unwrap().quantity_override = Some(4);
        assert_eq!(run(&req, &kit, 4), 4);
        req.profile.active_astrology_bonus_event =
            Some(mi2_data::profile::ActiveAstrologyBonusEvent {
                charges_left: 5,
                is_activated: true,
                event_id: "Boost".into(),
            });
        assert_eq!(run(&req, &kit, 5), 5);
        req.profile
            .active_astrology_bonus_event
            .as_mut()
            .unwrap()
            .charges_left -= 1;
        assert_eq!(run(&req, &kit, 6), 6);
    }

    #[test]
    fn parallel_cold_prices_run_once_and_do_not_leak_between_jobs() {
        let catalog = GameCatalog::default();
        let req = request();
        let book = ProbeBook::default();
        let total = std::sync::atomic::AtomicU32::new(0);
        let target = SkillActionTarget::Mining {
            recipe_id: "Copper".into(),
        };
        let run = |b: &ProbeBook| {
            skill(
                Some(&b.scope(&catalog, &req)),
                &target,
                &SkillLoadout::default(),
                false,
                || {
                    total.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    SkillTrialOutcome::default()
                },
            )
        };
        std::thread::scope(|s| {
            for _ in 0..10 {
                s.spawn(|| run(&book));
            }
        });
        assert_eq!(total.load(std::sync::atomic::Ordering::Relaxed), 1);
        run(&ProbeBook::default());
        assert_eq!(total.load(std::sync::atomic::Ordering::Relaxed), 2);
    }
    fn hunt_catalog() -> GameCatalog {
        let catalog = mi2_data::load_catalog_from_str(r#"{
            "Namespace":"MelvorBase", "Objects":{
                "HuntingAnimal":[{"Id":"Wolf","DisplayName":"Wolf","Location":"Plains",
                    "BaseExperience":1,"LogToJournal":true,"BaseJournalTrackingExperience":1,
                    "BaseJournalTrappingExperience":1,"BaseMinTrackingSteps":1,
                    "BaseMaxTrackingSteps":1,"BaseMinTrackInterval":1000,"BaseMaxTrackInterval":1000,
                    "BaseMinTrapInterval":1000,"BaseMaxTrapInterval":1000,"BaseTrackSuccessChance":1,
                    "BaseTrapSuccessChance":1,"BaseRareSpeciesChance":0.1,
                    "Products":[{"Item":"MelvorBase:Log","Quantity":1,"Chance":1}],
                    "RareSpecies":[{"Species":"MelvorBase:Rare","Weight":1}]}],
                "Item":[{"Id":"Log","DisplayName":"Log"}],
                "HuntingAnimalSpecies":[{"Id":"Rare","DisplayName":"Rare"}]
            }}"#, "", HashMap::new()).unwrap();
        assert!(catalog.hunting_animals.contains_key("MelvorBase:Wolf"));
        assert!(catalog.items.contains_key("MelvorBase:Log"));
        assert!(
            catalog
                .hunting_animal_species
                .contains_key("MelvorBase:Rare")
        );
        catalog
    }

    #[test]
    fn a_journal_level_invalidates_the_animal_but_not_an_unrelated_fight() {
        let catalog = hunt_catalog();
        let book = ProbeBook::default();
        let mut req = request();
        let wolf = "MelvorBase:Wolf";
        req.profile
            .hunting_journal
            .insert(wolf.into(), Default::default());
        let kit = SkillLoadout {
            trap: Some(ConsumableSlotConfig::new("Snare", Default::default())),
            ..Default::default()
        };
        req.profile
            .skill_loadouts
            .insert("MelvorBase:Hunting".into(), kit.clone());
        let run = |r: &ChainRequest, n: u64| {
            let scope = book.scope(&catalog, r);
            let combat = price(
                &catalog,
                Some(&scope),
                &CombatTarget::Enemy("Duck".into()),
                &SkillLoadout::default(),
                false,
                || CombatTrialOutcome {
                    kills: n,
                    ..Default::default()
                },
            );
            let hunt = skill(
                Some(&scope),
                &SkillActionTarget::Hunting {
                    animal_id: wolf.into(),
                },
                &kit,
                false,
                || SkillTrialOutcome {
                    actions_completed: n,
                    ..Default::default()
                },
            );
            (combat.kills, hunt.sample.actions_completed)
        };
        assert_eq!(run(&req, 1), (1, 1));
        req.profile
            .hunting_journal
            .get_mut(wolf)
            .unwrap()
            .journal_level = 4;
        req.profile.discovered_items.insert("MelvorBase:Log".into());
        req.profile
            .hunting_species_statistics
            .entry("Trapped".into())
            .or_default()
            .insert("MelvorBase:Rare".into(), 3.);
        req.profile.hunting_unique_rare_species_found = 1;
        assert_eq!(run(&req, 2), (1, 2));
        req.profile.owned_pool.set_consumable_quantity("Snare", 25);
        assert_eq!(run(&req, 3), (1, 3));
        req.profile
            .skill_loadouts
            .get_mut("MelvorBase:Hunting")
            .unwrap()
            .trap = None;
        assert_eq!(run(&req, 4), (1, 3));
    }

    #[test]
    fn discovery_and_journal_gates_stay_in_the_key_across_skills() {
        use mi2_data::requirements::Requirement;
        let mut catalog = hunt_catalog();
        let wolf = "MelvorBase:Wolf";
        let item = "MelvorBase:Log";
        let species = "MelvorBase:Rare";
        catalog
            .hunting_animals
            .get_mut(wolf)
            .unwrap()
            .trapless_requirements = vec![
            RequirementKind::HuntingMaxLevelAnimals { level: 5, count: 1 },
            RequirementKind::HuntingUniqueRareSpeciesFound { count: 1 },
            RequirementKind::HuntingUniqueCollectablesFound { count: 1 },
            RequirementKind::ItemStatistic {
                statistic_id: "MelvorBase:BankItemFound".into(),
                item_id: item.into(),
                value: 1.,
            },
            RequirementKind::HuntingAnimalSpecies {
                statistic_id: "Trapped".into(),
                species_id: species.into(),
                value: 1.,
            },
        ]
        .into_iter()
        .map(|kind| Requirement { kind, is_or: false })
        .collect();
        let req = request();
        let book = ProbeBook::default();
        let run = |r: &ChainRequest, n| {
            price(
                &catalog,
                Some(&book.scope(&catalog, r)),
                &CombatTarget::Enemy("Imp".into()),
                &SkillLoadout::default(),
                false,
                || CombatTrialOutcome {
                    kills: n,
                    ..Default::default()
                },
            )
            .kills
        };
        assert_eq!(run(&req, 1), 1);
        let mut next = req.clone();
        next.profile
            .hunting_journal
            .entry(wolf.into())
            .or_default()
            .journal_level = 5;
        assert_eq!(run(&next, 2), 2);
        next = req.clone();
        next.profile.hunting_unique_rare_species_found = 1;
        assert_eq!(run(&next, 3), 3);
        next = req.clone();
        next.profile.hunting_unique_collectables_found = 1;
        assert_eq!(run(&next, 4), 4);
        next = req.clone();
        next.profile.discovered_items.insert(item.into());
        assert_eq!(run(&next, 5), 5);
        next = req;
        next.profile
            .hunting_species_statistics
            .entry("Trapped".into())
            .or_default()
            .insert(species.into(), 2.);
        assert_eq!(run(&next, 6), 6);
    }

    #[test]
    fn source_uses_excluded_skill_matches_all_skill_combat_and_sale_prefixes() {
        let mut catalog = GameCatalog::default();
        for (id, is_combat) in [
            ("MelvorBase:Mining", false),
            ("MelvorBase:Woodcutting", false),
            ("MelvorBase:Farming", false),
            ("MelvorBase:Smithing", false),
            ("MelvorBase:Agility", false),
            ("MelvorBase:Prayer", false),
            ("MelvorBase:Slayer", false),
            ("MelvorBase:Attack", true),
            ("MelvorBase:Strength", true),
            ("MelvorBase:Hitpoints", true),
        ] {
            catalog.skills.insert(
                id.into(),
                mi2_data::Skill {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    category: None,
                    is_combat,
                    requirements: vec![],
                },
            );
        }
        catalog.weapon_types.insert(
            "MelvorBase:Melee".into(),
            mi2_data::WeaponType {
                id: "MelvorBase:Melee".into(),
                display_name: "Melee".into(),
                stances: vec!["MelvorBase:Stab".into()],
            },
        );
        catalog.attack_stances.insert(
            "MelvorBase:Stab".into(),
            mi2_data::AttackStance {
                id: "MelvorBase:Stab".into(),
                display_name: "Stab".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Melee".into(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: vec![mi2_data::DamageExperienceGain {
                    skill_id: "MelvorBase:Attack".into(),
                    experience_per_damage: 4.0,
                }],
                bonuses: None,
            },
        );
        let mut profile = PlayerProfile::default();
        let ex = |skills: &[&str]| -> BTreeSet<String> {
            skills.iter().map(|s| (*s).to_string()).collect()
        };

        // Direct, short-name, multi-colon recipe, passive, reward_mode, and GP sale wrappers.
        assert!(source_uses_excluded_skill(
            &catalog,
            &profile,
            &ex(&["MelvorBase:Mining"]),
            "gather:MelvorBase:Mining:CopperOre"
        ));
        assert!(source_uses_excluded_skill(
            &catalog,
            &profile,
            &ex(&["Mining"]),
            "sell:gather:MelvorBase:Mining:CopperOre:CopperOre"
        ));
        assert!(!source_uses_excluded_skill(
            &catalog,
            &profile,
            &ex(&["Woodcutting"]),
            "sell:gather:MelvorBase:Mining:CopperOre:CopperOre"
        ));
        assert!(source_uses_excluded_skill(
            &catalog,
            &profile,
            &ex(&["Farming"]),
            "recipe:MelvorBase:Farming:GrainMill:Flour"
        ));
        assert!(source_uses_excluded_skill(
            &catalog,
            &profile,
            &ex(&["MelvorBase:Farming"]),
            "passive:MelvorBase:Farming:Potato"
        ));
        assert!(source_uses_excluded_skill(
            &catalog,
            &profile,
            &ex(&["Smithing"]),
            "reward_mode:MelvorBase:Smithing:Anvil"
        ));
        assert!(source_uses_excluded_skill(
            &catalog,
            &profile,
            &ex(&["Agility"]),
            "agility:MelvorBase:CourseA:timed"
        ));
        assert!(source_uses_excluded_skill(
            &catalog,
            &profile,
            &ex(&["Prayer"]),
            "bury:MelvorBase:Bones"
        ));
        assert!(source_uses_excluded_skill(
            &catalog,
            &profile,
            &ex(&["Slayer"]),
            "slayer:MelvorBase:Easy"
        ));

        // Combat sources check Combat, Hitpoints, active/default stance XP, and enabled prayers.
        for src in [
            "enemy:MelvorBase:Goblin",
            "dungeon:MelvorBase:Cave",
            "combat_area:MelvorBase:Plains",
        ] {
            assert!(source_uses_excluded_skill(
                &catalog,
                &profile,
                &ex(&["Combat"]),
                src
            ));
            assert!(source_uses_excluded_skill(
                &catalog,
                &profile,
                &ex(&["Hitpoints"]),
                src
            ));
            assert!(source_uses_excluded_skill(
                &catalog,
                &profile,
                &ex(&["Attack"]),
                src
            ));
            assert!(!source_uses_excluded_skill(
                &catalog,
                &profile,
                &ex(&["Strength"]),
                src
            ));
            assert!(!source_uses_excluded_skill(
                &catalog,
                &profile,
                &ex(&["Prayer"]),
                src
            ));
        }
        profile
            .skill_loadouts
            .entry("MelvorBase:Combat".into())
            .or_default()
            .prayers
            .insert(
                "MelvorBase:Slot1".into(),
                "MelvorBase:BurstOfStrength".into(),
            );
        assert!(source_uses_excluded_skill(
            &catalog,
            &profile,
            &ex(&["Prayer"]),
            "enemy:MelvorBase:Goblin"
        ));

        // Non-skill instant sources are never excluded.
        for src in ["shop:Pack", "upgrade:Item", "openable:Chest", "bank_stock"] {
            assert!(!source_uses_excluded_skill(
                &catalog,
                &profile,
                &ex(&["Mining", "Combat", "Prayer"]),
                src
            ));
        }
    }

    #[test]
    fn with_excluded_skills_isolates_exclusions_while_sharing_frozen_caches() {
        let catalog = GameCatalog::default();
        let req = request();
        let base = ProbeBook::default();
        let derived = base.with_excluded_skills(BTreeSet::from(["MelvorBase:Mining".into()]));

        assert!(
            !base
                .scope(&catalog, &req)
                .avoids("gather:MelvorBase:Mining:Copper")
        );
        assert!(
            derived
                .scope(&catalog, &req)
                .avoids("gather:MelvorBase:Mining:Copper")
        );
        assert!(
            !derived
                .scope(&catalog, &req)
                .avoids("gather:MelvorBase:Woodcutting:Oak")
        );

        let target = SkillActionTarget::Mining {
            recipe_id: "Copper".into(),
        };
        let runs = std::sync::atomic::AtomicU32::new(0);
        let probe = |book: &ProbeBook, actions: u64| {
            skill(
                Some(&book.scope(&catalog, &req)),
                &target,
                &SkillLoadout::default(),
                false,
                || {
                    runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    SkillTrialOutcome {
                        actions_completed: actions,
                        ..Default::default()
                    }
                },
            )
            .sample
            .actions_completed
        };
        assert_eq!(probe(&base, 7), 7);
        assert_eq!(probe(&derived, 99), 7);
        assert_eq!(runs.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[test]
    fn unrelated_non_combat_skill_level_reuses_combat_mining_and_passive_probes_while_relevant_changes_invalidate()
     {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Runecrafting".into(),
            mi2_data::Skill {
                id: "MelvorBase:Runecrafting".into(),
                display_name: "Runecrafting".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: Vec::new(),
            },
        );
        catalog.skills.insert(
            "MelvorBase:Mining".into(),
            mi2_data::Skill {
                id: "MelvorBase:Mining".into(),
                display_name: "Mining".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: Vec::new(),
            },
        );
        catalog.skills.insert(
            "MelvorBase:Attack".into(),
            mi2_data::Skill {
                id: "MelvorBase:Attack".into(),
                display_name: "Attack".into(),
                icon: String::new(),
                category: None,
                is_combat: true,
                requirements: Vec::new(),
            },
        );
        let mut req1 = request();
        req1.profile.set_skill_level("MelvorBase:Runecrafting", 28);
        req1.profile.set_skill_level("MelvorBase:Mining", 50);
        req1.profile.set_skill_level("MelvorBase:Attack", 50);

        let mut req2 = req1.clone();
        req2.profile.set_skill_level("MelvorBase:Runecrafting", 65);

        let mut req_mining = req1.clone();
        req_mining.profile.set_skill_level("MelvorBase:Mining", 60);

        let mut req_attack = req1.clone();
        req_attack.profile.set_skill_level("MelvorBase:Attack", 60);

        let book = ProbeBook::default();
        let mining_target = SkillActionTarget::Mining {
            recipe_id: "Copper".into(),
        };
        let enemy_target = CombatTarget::Enemy("Imp".into());

        let m1 = skill(
            Some(&book.scope(&catalog, &req1)),
            &mining_target,
            &SkillLoadout::default(),
            false,
            || SkillTrialOutcome {
                actions_completed: 11,
                ..Default::default()
            },
        );
        let m2 = skill(
            Some(&book.scope(&catalog, &req2)),
            &mining_target,
            &SkillLoadout::default(),
            false,
            || SkillTrialOutcome {
                actions_completed: 99,
                ..Default::default()
            },
        );
        assert!(
            Arc::ptr_eq(&m1, &m2),
            "Changing unrelated Runecrafting level must reuse cached Mining probe"
        );
        let m3 = skill(
            Some(&book.scope(&catalog, &req_mining)),
            &mining_target,
            &SkillLoadout::default(),
            false,
            || SkillTrialOutcome {
                actions_completed: 22,
                ..Default::default()
            },
        );
        assert!(
            !Arc::ptr_eq(&m1, &m3),
            "Changing Mining level must invalidate Mining probe"
        );

        let c1 = price(
            &catalog,
            Some(&book.scope(&catalog, &req1)),
            &enemy_target,
            &SkillLoadout::default(),
            false,
            CombatTrialOutcome::default,
        );
        let c2 = price(
            &catalog,
            Some(&book.scope(&catalog, &req2)),
            &enemy_target,
            &SkillLoadout::default(),
            false,
            CombatTrialOutcome::default,
        );
        assert!(
            Arc::ptr_eq(&c1, &c2),
            "Changing unrelated Runecrafting level must reuse cached Combat probe"
        );
        let c3 = price(
            &catalog,
            Some(&book.scope(&catalog, &req_attack)),
            &enemy_target,
            &SkillLoadout::default(),
            false,
            CombatTrialOutcome::default,
        );
        assert!(
            !Arc::ptr_eq(&c1, &c3),
            "Changing Attack level must invalidate Combat probe"
        );

        let mut req_farming = req1.clone();
        req_farming
            .profile
            .set_skill_level("MelvorBase:Farming", 60);
        let farm_demand = PassiveDemand::farming("Herb", 10);
        let p1 = passive(
            Some(&book.scope(&catalog, &req1)),
            &farm_demand,
            &AfkSchedule::Continuous,
            false,
            || Some(PassiveTrialOutcome::default()),
        );
        let p2 = passive(
            Some(&book.scope(&catalog, &req2)),
            &farm_demand,
            &AfkSchedule::Continuous,
            false,
            || Some(PassiveTrialOutcome::default()),
        );
        assert!(
            Arc::ptr_eq(&p1, &p2),
            "Changing unrelated Runecrafting level must reuse cached passive probe"
        );
        let p3 = passive(
            Some(&book.scope(&catalog, &req_farming)),
            &farm_demand,
            &AfkSchedule::Continuous,
            false,
            || Some(PassiveTrialOutcome::default()),
        );
        assert!(
            !Arc::ptr_eq(&p1, &p3),
            "Changing Farming level must invalidate passive probe"
        );
    }

    #[test]
    fn hash_profile_bucket_canonicalizes_signed_zero_and_nan_current_hp() {
        let hash_of = |hp: Option<f64>| {
            let p = PlayerProfile {
                current_hp: hp,
                ..Default::default()
            };
            let mut h = FxHasher::default();
            hash_profile_bucket(&p, &mut h);
            h.finish()
        };
        assert_eq!(
            hash_of(Some(0.0)),
            hash_of(Some(-0.0)),
            "hash_profile_bucket must canonicalize -0.0 and +0.0 via canon_f64_bits"
        );
        assert_eq!(
            hash_of(Some(f64::NAN)),
            hash_of(Some(-f64::NAN)),
            "hash_profile_bucket must canonicalize NaN payloads via canon_f64_bits"
        );
    }
}
