use std::sync::{Arc, Mutex, OnceLock};

use mi2_data::GameCatalog;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::evaluate_requirements;
use rand_xoshiro::Xoshiro256PlusPlus;
use rustc_hash::FxHashMap;

use crate::skills::{
    HUNTING_JOURNAL_LEVEL_CAP, LevelMilestone, MilestoneKind, ProgressionMode, SimRuntime,
    SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopReason, TriggerEvent,
    hunting_journal_level_from_xp, hunting_journal_xp_for_level, next_double_range,
    next_inclusive_i64, roll_chance, roll_weighted,
};
use crate::stats::{
    AggregatedStats, TICK_INTERVAL_MS, combine_group_a, combine_group_c, ms_to_ticks,
};

/// Successful catches grouped by species and the two independent filters
/// checked by ActiveTrapAnimalGoal. A normal catch has no species ID.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catches {
    ordinary: [u64; 4],
    species: std::collections::BTreeMap<String, [u64; 4]>,
}

impl Catches {
    pub(crate) fn record(&mut self, species: Option<&str>, clean: bool, baited: bool) {
        let counts = match species {
            None | Some("") => &mut self.ordinary,
            Some(id) => match self.species.get_mut(id) {
                Some(c) => c,
                None => self.species.entry(id.to_owned()).or_default(),
            },
        };
        counts[usize::from(clean) + 2 * usize::from(baited)] += 1;
    }

    pub(crate) fn qualifying(&self, species: Option<&str>, clean: bool, baited: bool) -> u64 {
        let mask = usize::from(clean) + 2 * usize::from(baited);
        let matching = |counts: &[u64; 4]| -> u64 {
            counts
                .iter()
                .enumerate()
                .filter(|(flags, _)| (flags & mask) == mask)
                .map(|(_, count)| count)
                .sum()
        };
        match species {
            Some("") => matching(&self.ordinary),
            Some(id) => self.species.get(id).map_or(0, matching),
            None => matching(&self.ordinary) + self.species.values().map(matching).sum::<u64>(),
        }
    }
}

#[test]
fn ordinary_and_rare_catches_respect_both_filters() {
    let mut catches = Catches::default();
    for (species, n) in [(None, 1), (Some("a"), 2), (Some("b"), 4)] {
        for _ in 0..n {
            for flags in 0..4 {
                catches.record(species, flags & 1 != 0, flags & 2 != 0);
            }
        }
    }
    for (species, n) in [
        (None, 7),
        (Some(""), 1),
        (Some("a"), 2),
        (Some("absent"), 0),
    ] {
        assert_eq!(catches.qualifying(species, false, false), 4 * n);
        assert_eq!(catches.qualifying(species, true, false), 2 * n);
        assert_eq!(catches.qualifying(species, false, true), 2 * n);
        assert_eq!(catches.qualifying(species, true, true), n);
    }
}

/// The importer mirrors the selected animal in the skill-wide controls.
/// Honor a later manual edit. Resolve per-animal defaults only before a
/// caller selects a specific loadout, never inside a trial or kit comparison.
pub(crate) fn default_loadout(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    animal: &str,
) -> SkillLoadout {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let mut kit = profile.loadout_for_skill("MelvorBase:Hunting");
    let saved = |id: &str| {
        let cfg = profile.hunting_animal_configs.get(id)?;
        let animal = catalog.hunting_animals.get(id)?;
        let slot = |item: &String| ConsumableSlotConfig::new(item, DepletionMode::Deplete);
        Some((
            cfg.selected_trap.as_ref().map(slot),
            animal
                .preferred_bait
                .as_ref()
                .filter(|_| cfg.use_bait)
                .map(slot),
            cfg.trapless_enabled,
        ))
    };
    if let Some(selected) = saved(animal) {
        let (trap, bait, trapless) = profile
            .hunting_selected_animal
            .as_deref()
            .and_then(saved)
            .unwrap_or_default();
        if kit.trap == trap && kit.bait == bait && kit.trapless_enabled == trapless {
            (kit.trap, kit.bait, kit.trapless_enabled) = selected;
        }
    }
    kit
}

pub(crate) const TRAPPED: &str = "MelvorBase:HuntingAnimalSpeciesTrapped";

/// Journal discoveries are lifetime statistics. Spending a drop or seeing
/// the same animal on another trip must not create another first discovery.
pub(crate) fn credit_species(
    profile: &mut PlayerProfile,
    counts: &std::collections::BTreeMap<String, u64>,
) {
    if counts.is_empty() {
        return;
    }
    let trapped = profile
        .hunting_species_statistics
        .entry(TRAPPED.into())
        .or_default();
    for (id, &n) in counts {
        let value = trapped.entry(id.clone()).or_default();
        if *value < 1. && *value + n as f64 >= 1. {
            profile.hunting_unique_rare_species_found =
                profile.hunting_unique_rare_species_found.saturating_add(1);
        }
        *value += n as f64;
    }
}

pub(crate) fn credit_collectable(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    item: &str,
    quantity: u64,
) {
    if is_collectable(catalog, item) {
        credit_found(profile, item, quantity);
    }
}

pub(super) fn is_collectable(catalog: &GameCatalog, item: &str) -> bool {
    catalog.hunting_animal_species.values().any(|species| {
        species
            .extra_products
            .iter()
            .any(|p| p.is_collectable && p.item_id == item)
    })
}

pub(super) fn credit_found(profile: &mut PlayerProfile, item: &str, quantity: u64) {
    if quantity == 0 {
        return;
    }
    let stat = "MelvorBase:BankItemFound";
    let before = profile.item_statistic(stat, item);
    if before < 1. {
        profile.hunting_unique_collectables_found =
            profile.hunting_unique_collectables_found.saturating_add(1);
    }
    profile.set_item_statistic(stat, item, before + quantity as f64);
}

/// Apply earned journal XP exactly once, including saves that only
/// reported a level. A supply order can unlock bonuses for later hunts.
pub(crate) fn credit_journal(profile: &mut PlayerProfile, animal: &str, gained: f64) -> bool {
    if gained <= 0. || !gained.is_finite() {
        return false;
    }
    let entry = profile
        .hunting_journal
        .entry(animal.to_owned())
        .or_default();
    let old = entry.journal_level.max(1);
    entry.journal_xp = entry.journal_xp.max(hunting_journal_xp_for_level(old)) + gained;
    entry.journal_level =
        hunting_journal_level_from_xp(entry.journal_xp, HUNTING_JOURNAL_LEVEL_CAP).max(old);
    entry.journal_level != old
}

/// Actual cumulative count and threshold for the four Hunting journal conditions.
pub(crate) fn journal_condition(
    profile: &PlayerProfile,
    kind: &str,
    data: &serde_json::Map<String, serde_json::Value>,
) -> Option<(u64, u64)> {
    let amount = |name: &str| {
        data.get(name)?
            .as_f64()
            .filter(|v| *v > 0.)
            .map(|v| v.ceil() as u64)
    };
    let count = match kind.rsplit(':').next()? {
        "HuntingMaxLevelAnimals" => {
            let level = amount("Level")?;
            profile
                .hunting_journal
                .values()
                .filter(|j| u64::from(j.journal_level) >= level)
                .count() as u64
        }
        "HuntingUniqueRareSpeciesFound" => u64::from(profile.hunting_unique_rare_species_found),
        "HuntingUniqueCollectablesFound" => u64::from(profile.hunting_unique_collectables_found),
        "HuntingAnimalSpecies" => {
            let id = data.get("Species")?.as_str()?;
            let statistic = data
                .get("Statistic")
                .and_then(|v| v.as_str())
                .unwrap_or(TRAPPED);
            return Some((
                profile.hunting_species_statistic(statistic, id) as u64,
                amount("Value")?,
            ));
        }
        _ => return None,
    };
    Some((count, amount("Count")?))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HuntState {
    Surveying,
    Tracking,
    Trapping,
}

struct HuntingProductSpec {
    item_id: String,
    chance: f64,
    quantity: u64,
}

struct HuntingCache {
    stats: AggregatedStats,
    trap_id: Option<String>,
    survey_ticks: u64,
    min_track_ms: f64,
    max_track_ms: f64,
    min_trap_ms: f64,
    max_trap_ms: f64,
    min_steps: i64,
    max_steps: i64,
    tracking_success_chance: f64,
    trapping_success_chance: f64,
    rare_species_chance: f64,
    skip_tracking_step_chance: f64,
    trapping_reattempt_chance: f64,
    preservation_chance: f64,
    doubling_chance: f64,
    xp_per_trap: f64,
    xp_per_survey: f64,
    products: Vec<HuntingProductSpec>,
    surveying_products: Vec<HuntingProductSpec>,
    eligible_rare_species: Vec<mi2_data::WeightedSpeciesRef>,
}

/// The owner fixes the profile, animal, weather, setup and simulation rules.
/// Include every input to stat aggregation that a hunt can change mid-trial.
pub(crate) struct SharedStats {
    limit: usize,
    rows: Mutex<StatsRows>,
}

#[derive(Default)]
struct StatsRows {
    count: usize,
    groups: Vec<StatsGroup>,
}

type StatsCell = Arc<OnceLock<Arc<HuntingCache>>>;

struct StatsGroup {
    setup: SkillLoadout,
    astrology: Option<String>,
    rare: Option<String>,
    // A long hunt visits hundreds of exact (skill, journal, failures)
    // combinations with the same gear and events. Store that setup once.
    variants: FxHashMap<(u32, u32, u32), StatsCell>,
}

#[test]
fn shared_hunting_stats_follow_bonus_expiry_and_identity() {
    use mi2_data::profile::{ActiveAstrologyBonusEvent, ActiveRareBonusEvent};
    let Some(c) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let animal = &c.hunting_animals["MelvorBase:WildChicken"];
    let target = SkillActionTarget::Hunting {
        animal_id: animal.id.clone(),
    };
    let mut p = PlayerProfile::default();
    p.hunting_journal.entry(animal.id.clone()).or_default();
    let kit = SkillLoadout::default();
    let cfg = SkillSimConfig::default();
    let mut rt = SimRuntime::new(c, &p, &kit, &target, &cfg);
    let shared = SharedStats::default();
    let get = |rt: &SimRuntime<'_>| {
        shared.get(rt, animal, 0, || {
            build_hunting_cache(rt, animal, 1000., 0., 0, false)
        })
    };
    let inactive = get(&rt);
    for charges in (1..=100).rev() {
        rt.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
            event_id: "a".into(),
            charges_left: charges,
            is_activated: true,
        });
        rt.active_rare_bonus_event = Some(ActiveRareBonusEvent {
            event_id: "b".into(),
            charges_left: 2 * charges,
            is_activated: true,
        });
        assert!(!Arc::ptr_eq(&inactive, &get(&rt)));
    }
    assert_eq!(shared.rows.lock().unwrap().count, 2);
    let active = get(&rt);
    rt.active_rare_bonus_event.as_mut().unwrap().event_id = "c".into();
    assert!(!Arc::ptr_eq(&active, &get(&rt)));
    rt.active_astrology_bonus_event
        .as_mut()
        .unwrap()
        .charges_left = 0;
    rt.active_rare_bonus_event.as_mut().unwrap().is_activated = false;
    assert!(Arc::ptr_eq(&inactive, &get(&rt)));
}

impl Default for SharedStats {
    fn default() -> Self {
        Self {
            limit: 128,
            rows: Mutex::default(),
        }
    }
}

impl SharedStats {
    /// Short-lived parallel trials can span the full skill and journal.
    /// Keep the smaller bound for caches retained across ingredient orders.
    pub(super) fn for_trials() -> Self {
        Self {
            limit: 2048,
            ..Self::default()
        }
    }

    fn get(
        &self,
        rt: &SimRuntime<'_>,
        animal: &mi2_data::HuntingAnimal,
        failures: u32,
        build: impl FnOnce() -> HuntingCache,
    ) -> Arc<HuntingCache> {
        let level = rt.working_profile.skill_level("MelvorBase:Hunting");
        let journal = rt.working_profile.hunting_journal[&animal.id].journal_level;
        let key = (level, journal, failures);
        let mut rows = self.rows.lock().unwrap_or_else(|e| e.into_inner());
        let (astrology, rare) = rt.active_bonus_ids();
        let group = rows.groups.iter().position(|group| {
            group.astrology.as_deref() == astrology
                && group.rare.as_deref() == rare
                && group.setup == rt.working_loadout
        });
        let cell = if let Some(cell) = group.and_then(|i| rows.groups[i].variants.get(&key)) {
            cell.clone()
        } else if rows.count < self.limit {
            let i = group.unwrap_or_else(|| {
                rows.groups.push(StatsGroup {
                    setup: rt.working_loadout.clone(),
                    astrology: astrology.map(str::to_owned),
                    rare: rare.map(str::to_owned),
                    variants: FxHashMap::default(),
                });
                rows.groups.len() - 1
            });
            let cell = StatsCell::default();
            rows.groups[i].variants.insert(key, cell.clone());
            rows.count += 1;
            cell
        } else {
            drop(rows);
            return Arc::new(build());
        };
        drop(rows);
        // Parallel trials can reach the same new level at once. Only one
        // computes its immutable stats. No RNG draws or outcomes are shared.
        cell.get_or_init(|| Arc::new(build())).clone()
    }
}

/// Repeated failures change only the trap's fail modifier. A new level,
/// journal bonus, active event or depleted consumable invalidates every
/// variant in this trial. Shared snapshots are looked up by full state.
struct AttemptStats<'a> {
    animal: &'a mi2_data::HuntingAnimal,
    survey_interval: f64,
    base_survey_xp: f64,
    uses_fail_bonus: bool,
    shared: Option<&'a SharedStats>,
    variants: Vec<(u32, Arc<HuntingCache>)>,
    active: usize,
}

impl<'a> AttemptStats<'a> {
    fn new(
        rt: &SimRuntime<'_>,
        animal: &'a mi2_data::HuntingAnimal,
        survey_interval: f64,
        base_survey_xp: f64,
        shared: Option<&'a SharedStats>,
    ) -> Self {
        let uses_fail_bonus = !rt.working_loadout.trapless_enabled
            && rt
                .working_loadout
                .trap
                .as_ref()
                .and_then(|t| rt.catalog.items.get(&t.item_id))
                .and_then(|item| item.capabilities.hunting_trap.as_ref())
                .is_some_and(|trap| !trap.fail_bonuses.is_empty());
        Self {
            animal,
            survey_interval,
            base_survey_xp,
            uses_fail_bonus,
            shared,
            variants: Vec::new(),
            active: 0,
        }
    }

    fn get(&mut self, rt: &mut SimRuntime<'_>, failures: u32) -> &HuntingCache {
        let key = if self.uses_fail_bonus { failures } else { 0 };
        if rt.is_stats_dirty() {
            self.variants.clear();
            rt.clear_stats_dirty();
        } else if self
            .variants
            .get(self.active)
            .is_some_and(|(count, _)| *count == key)
        {
            return &self.variants[self.active].1;
        }
        self.active = if let Some(i) = self.variants.iter().position(|(count, _)| *count == key) {
            i
        } else {
            let build = || {
                build_hunting_cache(
                    rt,
                    self.animal,
                    self.survey_interval,
                    self.base_survey_xp,
                    key,
                    preferred_bait_is_active(rt, self.animal),
                )
            };
            let stats = match self.shared {
                Some(group) => group.get(rt, self.animal, key, build),
                None => Arc::new(build()),
            };
            // Pathological low-success traps must not grow the cache without
            // bound. Always evaluate the exact fail count, even above the cap.
            if self.variants.len() == 16 {
                self.variants.pop();
            }
            self.variants.push((key, stats));
            self.variants.len() - 1
        };
        &self.variants[self.active].1
    }

    fn finish(mut self, rt: &mut SimRuntime<'_>, failures: u32) -> AggregatedStats {
        self.get(rt, failures);
        match Arc::try_unwrap(self.variants.swap_remove(self.active).1) {
            Ok(snapshot) => snapshot.stats,
            Err(snapshot) => snapshot.stats.clone(),
        }
    }
}

/// Computes `HuntingActionStats.ModifyInterval`.
pub fn compute_hunting_interval_ms(base_ms: f64, flat_ms: f64, pct_ms: f64) -> f64 {
    combine_group_a(base_ms, flat_ms, pct_ms)
        .floor()
        .max(TICK_INTERVAL_MS)
}

/// Computes `HuntingActionStats.ModifyTrackingSteps`.
pub fn compute_hunting_tracking_steps(base_steps: f64, flat_steps: f64) -> i64 {
    (base_steps + flat_steps).floor().max(1.0) as i64
}

fn build_hunting_cache(
    rt: &SimRuntime<'_>,
    animal: &mi2_data::HuntingAnimal,
    location_base_survey_interval: f64,
    location_base_survey_xp: f64,
    trap_fail_count: u32,
    bait_active: bool,
) -> HuntingCache {
    let mut ctx = rt
        .base_modifier_context()
        .with_hunting_animal(&animal.id)
        .with_location(&animal.location);
    ctx.hunting_tool_id = animal.tool.clone();
    ctx.hunting_trap_type = animal.trap_type.clone();
    ctx.hunting_trap_fail_count = trap_fail_count;
    ctx.hunting_bait_active = bait_active;

    let stats = rt.aggregate(&ctx);

    let survey_ms = compute_hunting_interval_ms(
        location_base_survey_interval,
        stats.component_value("MelvorBase:HuntingAction", "FlatSurveyInterval"),
        stats.component_value("MelvorBase:HuntingAction", "PercentSurveyInterval"),
    );

    let flat_track = stats.component_value("MelvorBase:HuntingAction", "FlatTrackingInterval");
    let flat_min_track =
        stats.component_value("MelvorBase:HuntingAction", "FlatMinTrackingInterval");
    let flat_max_track =
        stats.component_value("MelvorBase:HuntingAction", "FlatMaxTrackingInterval");
    let pct_track = stats.component_value("MelvorBase:HuntingAction", "PercentTrackingInterval");
    let pct_min_track =
        stats.component_value("MelvorBase:HuntingAction", "PercentMinTrackingInterval");
    let pct_max_track =
        stats.component_value("MelvorBase:HuntingAction", "PercentMaxTrackingInterval");

    let min_track_ms = compute_hunting_interval_ms(
        animal.base_min_track_interval,
        flat_track + flat_min_track,
        pct_track + pct_min_track,
    );
    let max_track_ms = compute_hunting_interval_ms(
        animal.base_max_track_interval,
        flat_track + flat_max_track,
        pct_track + pct_max_track,
    )
    .max(min_track_ms);

    let flat_trap = stats.component_value("MelvorBase:HuntingAction", "FlatTrappingInterval");
    let flat_min_trap =
        stats.component_value("MelvorBase:HuntingAction", "FlatMinTrappingInterval");
    let flat_max_trap =
        stats.component_value("MelvorBase:HuntingAction", "FlatMaxTrappingInterval");
    let pct_trap = stats.component_value("MelvorBase:HuntingAction", "PercentTrappingInterval");
    let pct_min_trap =
        stats.component_value("MelvorBase:HuntingAction", "PercentMinTrappingInterval");
    let pct_max_trap =
        stats.component_value("MelvorBase:HuntingAction", "PercentMaxTrappingInterval");

    let min_trap_ms = compute_hunting_interval_ms(
        animal.base_min_trap_interval,
        flat_trap + flat_min_trap,
        pct_trap + pct_min_trap,
    );
    let max_trap_ms = compute_hunting_interval_ms(
        animal.base_max_trap_interval,
        flat_trap + flat_max_trap,
        pct_trap + pct_max_trap,
    )
    .max(min_trap_ms);

    let flat_steps = stats.component_value("MelvorBase:HuntingAction", "FlatTrackingSteps");
    let flat_min_steps = stats.component_value("MelvorBase:HuntingAction", "FlatMinTrackingSteps");
    let flat_max_steps = stats.component_value("MelvorBase:HuntingAction", "FlatMaxTrackingSteps");
    let min_steps = compute_hunting_tracking_steps(
        animal.base_min_tracking_steps as f64,
        flat_steps + flat_min_steps,
    );
    let max_steps = compute_hunting_tracking_steps(
        animal.base_max_tracking_steps as f64,
        flat_steps + flat_max_steps,
    )
    .max(min_steps);

    let tracking_success_chance = combine_group_c(
        animal.base_track_success_chance,
        stats.component_value("MelvorBase:HuntingAction", "FlatTrackingSuccessChance"),
        stats.component_value("MelvorBase:HuntingAction", "IncreasedTrackingSuccessChance"),
    );
    let trapping_success_chance = combine_group_c(
        animal.base_trap_success_chance,
        stats.component_value("MelvorBase:HuntingAction", "FlatTrappingSuccessChance"),
        stats.component_value("MelvorBase:HuntingAction", "IncreasedTrappingSuccessChance"),
    );
    let rare_species_chance = combine_group_c(
        animal.base_rare_species_chance,
        stats.component_value("MelvorBase:HuntingAction", "FlatRareSpeciesChance"),
        stats.component_value("MelvorBase:HuntingAction", "IncreasedRareSpeciesChance"),
    );

    let flat_prod = stats.component_value("MelvorBase:HuntingAction", "FlatProductQuantity");
    let pct_prod = stats.component_value("MelvorBase:HuntingAction", "PercentProductQuantity");
    let products = animal
        .products
        .iter()
        .map(|p| HuntingProductSpec {
            item_id: p.item_id.clone(),
            chance: p.chance,
            quantity: combine_group_a(p.quantity as f64, flat_prod, pct_prod)
                .trunc()
                .max(1.0) as u64,
        })
        .collect();
    let surveying_products = animal
        .surveying_products
        .iter()
        .map(|p| HuntingProductSpec {
            item_id: p.item_id.clone(),
            chance: p.chance,
            quantity: combine_group_a(p.quantity as f64, flat_prod, pct_prod)
                .trunc()
                .max(1.0) as u64,
        })
        .collect();

    let skip_tracking_step_chance =
        stats.component_value("MelvorBase:HuntingAction", "SkipTrackingStepChance");
    let trapping_reattempt_chance =
        stats.component_value("MelvorBase:HuntingAction", "TrappingReattemptChance");
    let preservation_chance =
        stats.component_value("MelvorBase:HuntingAction", "PreservationChance");
    let doubling_chance = stats.component_value("MelvorBase:HuntingAction", "DoublingChance");
    let xp_per_trap = stats.compute_xp_to_add(animal.base_experience).final_value;
    let xp_per_survey = if location_base_survey_xp > 0.0 {
        stats
            .compute_xp_to_add(location_base_survey_xp)
            .final_value
            .max(0.0)
    } else {
        0.0
    };

    // ActiveHuntingAnimal.RollForRareSpecies draws directly from this
    // animal's weighted table. Species requirements are not a runtime filter.
    let eligible_rare_species = animal
        .rare_species
        .iter()
        .filter(|r| {
            rt.catalog
                .hunting_animal_species
                .contains_key(&r.species_id)
        })
        .cloned()
        .collect();

    HuntingCache {
        stats,
        // The selected trap stays active until it is replaced.
        trap_id: rt
            .working_loadout
            .trap
            .as_ref()
            .filter(|slot| slot.enabled)
            .map(|slot| slot.item_id.clone()),
        survey_ticks: ms_to_ticks(survey_ms),
        min_track_ms,
        max_track_ms,
        min_trap_ms,
        max_trap_ms,
        min_steps,
        max_steps,
        tracking_success_chance,
        trapping_success_chance,
        rare_species_chance,
        skip_tracking_step_chance,
        trapping_reattempt_chance,
        preservation_chance,
        doubling_chance,
        xp_per_trap,
        xp_per_survey,
        products,
        surveying_products,
        eligible_rare_species,
    }
}

// One trial hunts a single animal. Accumulate gains in the same order as
// the game, including fractional XP. Gates, bonuses and mastery read the
// journal level, so publish it at each crossing before the next action.
struct JournalProgress {
    level: u32,
    xp: f64,
}

impl JournalProgress {
    fn add_xp(&mut self, rt: &mut SimRuntime<'_>, animal: &mi2_data::HuntingAnimal, amount: f64) {
        if !animal.log_to_journal || !amount.is_finite() || amount <= 0.0 {
            return;
        }
        rt.active_journal_xp_gained += amount;
        if rt.cfg.progression_mode != ProgressionMode::Dynamic {
            return;
        }

        self.xp += amount;
        let old_level = self.level;
        if old_level >= HUNTING_JOURNAL_LEVEL_CAP
            || self.xp < hunting_journal_xp_for_level(old_level + 1)
        {
            return;
        }
        let new_level = hunting_journal_level_from_xp(self.xp, HUNTING_JOURNAL_LEVEL_CAP);
        if new_level <= old_level {
            return;
        }
        self.level = new_level;
        let entry = rt
            .working_profile
            .to_mut()
            .hunting_journal
            .get_mut(&animal.id)
            .expect("journal entry initialized before hunting");
        entry.journal_xp = self.xp;
        entry.journal_level = new_level;
        let elapsed_hours = rt.elapsed_hours();
        let at_action = rt.actions_completed;
        rt.milestones.push(LevelMilestone {
            kind: MilestoneKind::HuntingJournalLevel,
            target_id: animal.id.clone(),
            label: format!("{} Journal Lv.{new_level}", animal.display_name),
            old_value: old_level,
            new_value: new_level,
            elapsed_hours,
            at_action,
        });

        let mut crossed_bonuses: Vec<(&str, u32)> = rt
            .catalog
            .hunting_journal_bonuses
            .values()
            .filter(|jb| jb.unlock_level > old_level && jb.unlock_level <= new_level)
            .map(|jb| (jb.id.as_str(), jb.unlock_level))
            .collect();
        crossed_bonuses.sort_by_key(|&(_, lvl)| lvl);

        for (bonus_id, unlock_lvl) in crossed_bonuses {
            rt.milestones.push(LevelMilestone {
                kind: MilestoneKind::HuntingJournalBonusUnlocked,
                target_id: bonus_id.to_string(),
                label: format!("{} Journal Bonus (Lv.{unlock_lvl})", animal.display_name),
                old_value: old_level,
                new_value: unlock_lvl,
                elapsed_hours,
                at_action,
            });
        }
        rt.mark_stats_dirty();
    }
}

pub(super) fn preferred_bait_is_active(
    rt: &SimRuntime<'_>,
    animal: &mi2_data::HuntingAnimal,
) -> bool {
    let Some(pref) = animal.preferred_bait.as_deref() else {
        return false;
    };
    rt.working_loadout
        .bait
        .as_ref()
        .is_some_and(|b| b.enabled && b.item_id == pref)
}

/// The game walks the compatible item registry in reverse after a trap
/// attempt. Do not synthesize a trap from ownership or override a pinned
/// quantity. A manual choice that differs from the saved kit is also pinned.
fn auto_swap_trap(rt: &mut SimRuntime<'_>, animal: &mi2_data::HuntingAnimal) -> bool {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let profile = rt.starting_profile;
    if !profile.hunting_auto_swap {
        return false;
    }
    let Some(kind) = animal.trap_type.as_ref() else {
        return false;
    };
    for id in rt.catalog.hunting_trap_order.iter().rev() {
        if !rt
            .catalog
            .items
            .get(id)
            .and_then(|i| i.capabilities.hunting_trap.as_ref())
            .is_some_and(|t| &t.trap_type == kind)
        {
            continue;
        }
        let remaining = profile
            .owned_pool
            .consumable_quantity(id)
            .saturating_sub(rt.consumables_consumed.get(id).copied().unwrap_or(0));
        if remaining > 0 {
            rt.working_loadout.trap = Some(ConsumableSlotConfig::new(id, DepletionMode::Deplete));
            rt.trap_stock = Some(remaining);
            rt.mark_stats_dirty();
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
pub(super) fn simulate_hunting(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
    shared: Option<&SharedStats>,
    initial_shared: Option<&super::SharedInitialCache>,
) -> SkillTrialOutcome {
    let SkillActionTarget::Hunting { animal_id } = target else {
        unreachable!("Hunting simulation requires a Hunting target");
    };
    let mut rt = SimRuntime::with_initial(catalog, profile, loadout, target, cfg, initial_shared);
    let Some(animal) = catalog.hunting_animals.get(animal_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let effective_reqs = catalog.effective_hunting_animal_requirements(animal);
    if !rt.entry_unlocked_slice(&effective_reqs) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }
    let mut access = rt.track_required_access(&[&effective_reqs]);

    let max_journal_lvl = if animal.log_to_journal {
        HUNTING_JOURNAL_LEVEL_CAP
    } else {
        1
    };
    if matches!(cfg.stop_condition, crate::skills::StopCondition::HuntingJournalLevel(lvl) if !(1..=max_journal_lvl).contains(&lvl))
    {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }

    // Ensure journal entry exists in working_profile (default discovered = true matching DLL).
    if !rt.working_profile.hunting_journal.contains_key(&animal.id) {
        rt.working_profile
            .to_mut()
            .hunting_journal
            .entry(animal.id.clone())
            .or_default();
    }

    let (location_base_survey_interval, location_base_survey_xp) = catalog
        .hunting_locations
        .get(&animal.location)
        .map_or((2000.0, 0.0), |l| {
            (
                l.base_survey_interval.max(TICK_INTERVAL_MS),
                l.base_surveying_experience.max(0.0),
            )
        });

    let trapless_active = rt.working_loadout.trapless_enabled
        && animal.enable_trapless
        && (cfg.ignore_unlock_requirements
            || animal.trapless_requirements.is_empty()
            || evaluate_requirements(&animal.trapless_requirements, &rt.working_profile, catalog)
                .is_unlocked());
    // Lock `working_loadout.trapless_enabled` to startup `trapless_active` matching
    // `ActiveHuntingAnimal.TraplessRequirementsAllMetHandler` (auto-disables when unmet and
    // never auto-enables mid-run), keeping `stats.rs` and `hunting.rs` strictly synchronized.
    rt.working_loadout.trapless_enabled = trapless_active;

    let requires_trap = !trapless_active && animal.trap_type.is_some();
    if let Some(req_trap_type) = animal.trap_type.as_deref()
        && requires_trap
    {
        match rt.working_loadout.trap.as_ref() {
            None => {
                rt.stop_reason = Some(StopReason::MissingRequiredInput);
                let cache = build_hunting_cache(
                    &rt,
                    animal,
                    location_base_survey_interval,
                    location_base_survey_xp,
                    0,
                    preferred_bait_is_active(&rt, animal),
                );
                return rt.finish(cache.stats);
            }
            Some(t) => {
                // Match `ActiveHuntingAnimal.SelectTrap`: trap item must carry a `HuntingTrap`
                // capability whose `trap_type` matches `animal.trap_type`.
                let trap_compatible = catalog
                    .items
                    .get(&t.item_id)
                    .and_then(|item| item.capabilities.hunting_trap.as_ref())
                    .is_some_and(|ht| ht.trap_type == req_trap_type);
                if !trap_compatible {
                    rt.working_loadout.trap = None;
                    rt.stop_reason = Some(StopReason::MissingRequiredInput);
                    let cache = build_hunting_cache(
                        &rt,
                        animal,
                        location_base_survey_interval,
                        location_base_survey_xp,
                        0,
                        preferred_bait_is_active(&rt, animal),
                    );
                    return rt.finish(cache.stats);
                }
                if !t.enabled || rt.trap_stock == Some(0) {
                    rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                    let cache = build_hunting_cache(
                        &rt,
                        animal,
                        location_base_survey_interval,
                        location_base_survey_xp,
                        0,
                        preferred_bait_is_active(&rt, animal),
                    );
                    return rt.finish(cache.stats);
                }
            }
        }
    }

    if rt.capacity.is_some() {
        // A hunt can produce normal items, survey drops and each rare
        // species' extras. Include every roll even when its chance is tiny.
        let extras: usize = animal
            .rare_species
            .iter()
            .filter_map(|r| catalog.hunting_animal_species.get(&r.species_id))
            .map(|species| species.extra_products.len())
            .sum();
        rt.check_output_bound(animal.products.len() + animal.surveying_products.len() + extras);
    }

    // SelectTrap clears the equipped trap's bonus. Only ResetTracking
    // clears the animal's failure count and restores clean-catch eligibility.
    let mut trap_fail_count: u32 = 0;
    let mut bonus_failures = 0;
    let mut attempts = AttemptStats::new(
        &rt,
        animal,
        location_base_survey_interval,
        location_base_survey_xp,
        shared,
    );
    let cache = attempts.get(&mut rt, bonus_failures);

    let auto_swap = profile.hunting_auto_swap
        && loadout.trap.as_ref().is_some_and(|slot| {
            slot.quantity_override.is_none()
                && profile
                    .hunting_animal_configs
                    .get(&animal.id)
                    .and_then(|c| c.selected_trap.as_ref())
                    .is_none_or(|id| id == &slot.item_id)
        });
    let mut state = HuntState::Surveying;
    let mut survey_fails: u32 = 0;
    let mut allow_surveying_products = !profile.hunting_survey_blocked;
    let entry = &rt.working_profile.hunting_journal[&animal.id];
    let is_discovered = entry.discovered;
    let mut journal = JournalProgress {
        level: entry.journal_level.max(1),
        xp: entry.journal_xp,
    };
    let mut required_steps: i64 = if is_discovered {
        next_inclusive_i64(rng, cache.min_steps, cache.max_steps)
    } else {
        (cache.max_steps * 4).max(1)
    };
    let mut current_step: i64 = 0;
    let mut species_set = false;
    let mut current_species: Option<String> = None;

    let mut in_progress = false;
    while !rt.should_stop_now() {
        in_progress = true;
        if !access.is_empty() && rt.is_stats_dirty() && !rt.entry_unlocked_slice(&effective_reqs) {
            rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
            break;
        }
        let cache = attempts.get(&mut rt, bonus_failures);
        match state {
            HuntState::Surveying => {
                if !rt.advance_ticks_for_action(cache.survey_ticks) {
                    break;
                }
                let cache = if rt.is_stats_dirty() {
                    attempts.get(&mut rt, bonus_failures)
                } else {
                    cache
                };
                rt.sub_actions_performed += 1;

                // Hard pity on 3rd survey (`_surveyFails >= 2`)
                if survey_fails >= 2 || roll_chance(rng, cache.tracking_success_chance) {
                    state = HuntState::Tracking;
                } else {
                    survey_fails += 1;
                }

                if cache.xp_per_survey > 0.0 {
                    rt.add_active_skill_xp(cache.xp_per_survey, rng);
                }

                if allow_surveying_products {
                    let mut dropped_any = false;
                    for sp in &cache.surveying_products {
                        if roll_chance(rng, sp.chance) {
                            let mut qty = sp.quantity;
                            if roll_chance(rng, cache.doubling_chance) {
                                qty *= 2;
                                rt.doubling_procs += 1;
                            }
                            rt.record_byproduct(&sp.item_id, qty, rng);
                            dropped_any = true;
                        }
                    }
                    if dropped_any {
                        allow_surveying_products = false;
                    }
                }

                access.snapshot_before(&rt);
                if rt.has_triggers() {
                    rt.emit_trigger(
                        &TriggerEvent {
                            kind: "MelvorBase:GlobalActionPerformed",
                            global_action_sub: Some(true),
                            recipe_id: Some(&animal.id),
                            location_id: Some(&animal.location),
                            ..Default::default()
                        },
                        rng,
                    );
                }
                access.record_after(&mut rt);
            }

            HuntState::Tracking => {
                let interval_ms = next_double_range(rng, cache.min_track_ms, cache.max_track_ms);
                if !rt.advance_ticks_for_action(ms_to_ticks(interval_ms)) {
                    break;
                }
                let cache = if rt.is_stats_dirty() {
                    attempts.get(&mut rt, bonus_failures)
                } else {
                    cache
                };
                rt.sub_actions_performed += 1;

                if is_discovered {
                    journal.add_xp(&mut rt, animal, animal.base_journal_tracking_experience);
                }

                if required_steps - current_step > 1
                    && roll_chance(rng, cache.skip_tracking_step_chance)
                {
                    current_step += 2;
                } else {
                    current_step += 1;
                }

                access.snapshot_before(&rt);
                if rt.has_triggers() {
                    rt.emit_trigger(
                        &TriggerEvent {
                            kind: "MelvorBase:GlobalActionPerformed",
                            global_action_sub: Some(true),
                            recipe_id: Some(&animal.id),
                            location_id: Some(&animal.location),
                            ..Default::default()
                        },
                        rng,
                    );
                }
                access.record_after(&mut rt);

                if current_step >= required_steps {
                    state = HuntState::Trapping;
                    // Roll rare species once upon entering Trapping (`ActiveHuntingAnimal.SetState`)
                    if !species_set && !animal.rare_species.is_empty() {
                        if rt.is_stats_dirty() {
                            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                                break;
                            }
                            let cache = attempts.get(&mut rt, bonus_failures);
                            if !cache.eligible_rare_species.is_empty()
                                && roll_chance(rng, cache.rare_species_chance)
                                && let Some(chosen) =
                                    roll_weighted(rng, &cache.eligible_rare_species, |r| r.weight)
                            {
                                current_species = Some(chosen.species_id.clone());
                            }
                        } else if !cache.eligible_rare_species.is_empty()
                            && roll_chance(rng, cache.rare_species_chance)
                            && let Some(chosen) =
                                roll_weighted(rng, &cache.eligible_rare_species, |r| r.weight)
                        {
                            current_species = Some(chosen.species_id.clone());
                        }
                        species_set = true;
                    }
                }
            }

            HuntState::Trapping => {
                let interval_ms = next_double_range(rng, cache.min_trap_ms, cache.max_trap_ms);
                if !rt.advance_ticks_for_action(ms_to_ticks(interval_ms)) {
                    break;
                }
                let cache = if rt.is_stats_dirty() {
                    attempts.get(&mut rt, bonus_failures)
                } else {
                    cache
                };
                rt.sub_actions_performed += 1;

                in_progress = false;
                // 1. Consume trap (unless trapless or preserved)
                let mut trap_depleted = false;
                if requires_trap && let Some(trap_id) = cache.trap_id.as_deref() {
                    if roll_chance(rng, cache.preservation_chance) {
                        rt.record_preserved_consumable(trap_id);
                    } else {
                        rt.record_consumable(trap_id, 1);
                        if let Some(rem) = rt.trap_stock.as_mut() {
                            *rem = rem.saturating_sub(1);
                            // Removing the last copy does not unselect the trap.
                            // Its modifiers survive the reward and ResetTracking,
                            // which rolls the next steps before AutoSelectNextTrap.
                            trap_depleted = *rem == 0;
                        }
                    }
                }

                // 2. Consume PreferredBait if active (no preservation roll per DLL `ConsumeBait`)
                let mut used_bait_on_trap = false;
                if preferred_bait_is_active(&rt, animal)
                    && let Some(bait_id) = animal.preferred_bait.as_deref()
                {
                    used_bait_on_trap = true;
                    rt.record_consumable(bait_id, 1);
                    if let Some(rem) = rt.bait_stock.as_mut() {
                        *rem = rem.saturating_sub(1);
                        if *rem == 0 {
                            if let Some(b) = rt.working_loadout.bait.as_mut() {
                                b.enabled = false;
                                b.quantity_override = Some(0);
                            }
                            rt.mark_stats_dirty();
                        }
                    }
                }

                // InventoryItemQuantityChangedHandler removes the last bait's
                // modifiers before AttemptToTrap rolls success. BaitConsumed
                // still counts for the catch predicate.
                let cache = if rt.is_stats_dirty() {
                    attempts.get(&mut rt, bonus_failures)
                } else {
                    cache
                };
                // 3. Roll trapping success
                if roll_chance(rng, cache.trapping_success_chance) {
                    rt.actions_completed += 1;
                    rt.successful_actions += 1;
                    rt.hunting_catches.record(
                        current_species.as_deref(),
                        trap_fail_count == 0,
                        used_bait_on_trap,
                    );
                    if trap_fail_count == 0 {
                        rt.hunting_traps_without_fail += 1;
                    }
                    if used_bait_on_trap {
                        rt.hunting_traps_with_bait += 1;
                    }
                    if let Some(sp_id) = &current_species {
                        super::accumulate(&mut rt.hunting_traps_by_species, sp_id, 1);
                    }
                    // Trap grants journal XP. ResetTracking still uses the
                    // saved discovery flag, independent of the progression mode.
                    let prior_level = journal.level;
                    journal.add_xp(&mut rt, animal, animal.base_journal_trapping_experience);
                    // Journal level modifiers are installed synchronously,
                    // before OnAnimalTrapped rolls the reward for this catch.
                    let cache = if journal.level != prior_level {
                        attempts.get(&mut rt, bonus_failures)
                    } else {
                        cache
                    };

                    // `HuntingAnimalJournalEntry.GenerateStatEntry()`
                    let lvl_bonus = f64::from(journal.level) / 100.0;
                    let size_ratio = next_double_range(rng, 0.5 + lvl_bonus, 1.3 + lvl_bonus);
                    let weight_ratio = next_double_range(rng, 0.5 + lvl_bonus, 1.3 + lvl_bonus);
                    let stat_pct = (size_ratio + weight_ratio) * 0.5;

                    for prod in &cache.products {
                        if roll_chance(rng, prod.chance) {
                            let mut qty = ((prod.quantity as f64) * stat_pct).max(1.0);
                            if roll_chance(rng, cache.doubling_chance) {
                                qty *= 2.0;
                                rt.doubling_procs += 1;
                            }
                            if current_species.is_some() {
                                qty *= 2.0;
                            }
                            rt.record_primary_item(&prod.item_id, (qty.floor() as u64).max(1), rng);
                        }
                    }

                    if let Some(sp_id) = &current_species
                        && let Some(species) = catalog.hunting_animal_species.get(sp_id)
                    {
                        for extra in &species.extra_products {
                            if roll_chance(rng, extra.chance) {
                                let mut qty = extra.quantity.max(1) as f64;
                                if roll_chance(rng, cache.doubling_chance) {
                                    qty *= 2.0;
                                    rt.doubling_procs += 1;
                                }
                                rt.record_byproduct(
                                    &extra.item_id,
                                    (qty.floor() as u64).max(1),
                                    rng,
                                );
                            }
                        }
                    }

                    // Positive XP fires `MelvorBase:GainExperience` ONLY on successful trap
                    rt.add_active_skill_xp(cache.xp_per_trap * stat_pct, rng);
                    access.snapshot_before(&rt);
                    if rt.has_triggers() {
                        rt.emit_trigger(
                            &TriggerEvent {
                                kind: "MelvorBase:GlobalActionPerformed",
                                global_action_sub: Some(false),
                                recipe_id: Some(&animal.id),
                                location_id: Some(&animal.location),
                                was_successful: Some(true),
                                ..Default::default()
                            },
                            rng,
                        );
                    }
                    access.record_after(&mut rt);

                    trap_fail_count = 0;
                    bonus_failures = 0;
                    if !access.is_empty()
                        && rt.is_stats_dirty()
                        && !rt.entry_unlocked_slice(&effective_reqs)
                    {
                        if !rt.should_stop_now() {
                            rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                        }
                        break;
                    }
                    let cache = attempts.get(&mut rt, bonus_failures);
                    survey_fails = 0;
                    allow_surveying_products = true;
                    current_species = None;
                    species_set = false;
                    current_step = 0;
                    required_steps = if is_discovered {
                        next_inclusive_i64(rng, cache.min_steps, cache.max_steps)
                    } else {
                        (cache.max_steps * 4).max(1)
                    };
                    state = HuntState::Surveying;
                    if trap_depleted && auto_swap && auto_swap_trap(&mut rt, animal) {
                        attempts = AttemptStats::new(
                            &rt,
                            animal,
                            location_base_survey_interval,
                            location_base_survey_xp,
                            shared,
                        );
                        trap_depleted = false;
                    }
                    if requires_trap && trap_depleted {
                        // Credit progress from this attempt before asking for another trap.
                        if !rt.should_stop_now() {
                            rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                        }
                        break;
                    }
                } else {
                    rt.failures += 1;
                    trap_fail_count += 1;
                    // Note: NO XP awarded on trap failure -> `GainExperience` does NOT fire.
                    access.snapshot_before(&rt);
                    if rt.has_triggers() {
                        rt.emit_trigger(
                            &TriggerEvent {
                                kind: "MelvorBase:GlobalActionPerformed",
                                global_action_sub: Some(false),
                                recipe_id: Some(&animal.id),
                                location_id: Some(&animal.location),
                                was_successful: Some(false),
                                ..Default::default()
                            },
                            rng,
                        );
                    }
                    access.record_after(&mut rt);

                    if trap_depleted && auto_swap && auto_swap_trap(&mut rt, animal) {
                        attempts = AttemptStats::new(
                            &rt,
                            animal,
                            location_base_survey_interval,
                            location_base_survey_xp,
                            shared,
                        );
                        bonus_failures = 0;
                    } else if requires_trap && trap_depleted {
                        if !rt.should_stop_now() {
                            rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                        }
                        break;
                    } else {
                        bonus_failures = trap_fail_count;
                    }
                    // Failure bonuses apply to the immediate reattempt roll
                    // and the extra tracking steps if the roll fails.
                    if !access.is_empty()
                        && rt.is_stats_dirty()
                        && !rt.entry_unlocked_slice(&effective_reqs)
                    {
                        if !rt.should_stop_now() {
                            rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                        }
                        break;
                    }
                    let cache = attempts.get(&mut rt, bonus_failures);
                    if !roll_chance(rng, cache.trapping_reattempt_chance) {
                        required_steps += cache.min_steps;
                        state = HuntState::Tracking;
                    }
                }
            }
        }
        rt.flush_deferred_rare_tick();
    }

    // A survey drop, journal milestone or timer can finish the order before
    // placement. The setup had to be equipped for this attempt, even though
    // it is still available afterwards. Do not count a preservation proc.
    if in_progress {
        for slot in [
            rt.working_loadout.trap.as_ref().filter(|_| requires_trap),
            rt.working_loadout
                .bait
                .as_ref()
                .filter(|_| preferred_bait_is_active(&rt, animal)),
        ]
        .into_iter()
        .flatten()
        {
            let used = rt
                .consumables_consumed
                .get(&slot.item_id)
                .copied()
                .unwrap_or(0);
            let peak = rt
                .preserved_consumable_peaks
                .entry(slot.item_id.clone())
                .or_default();
            *peak = (*peak).max(used.saturating_add(1));
        }
    }
    let stats = attempts.finish(&mut rt, bonus_failures);
    let gained = rt.active_journal_xp_gained;
    let mut out = rt.finish(stats);
    if gained > 0.0 {
        out.hunting_journal_xp_gained
            .insert(animal.id.clone(), gained);
    }
    out.final_hunting_survey_blocked = Some(!allow_surveying_products);
    out
}
