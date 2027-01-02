use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind, evaluate_requirements};
use mi2_data::{GameCatalog, SlayerMaster};
use rand_core::Rng;
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::combat::cache::{
    MicroBracketCache, apply_bootstrapped_sample_to_session, can_safely_bootstrap_next,
};
use crate::combat::tick::{
    ActiveConsumableMask, CombatSessionState, EncounterSample, apply_initial_imbuement_requirement,
    record_slayer_kill_reward_requirements, record_slayer_master_stat_requirements,
    run_enemy_encounter,
};
use crate::combat::{
    CombatSimConfig, CombatStopReason, SlayerEnemyBreakdown, SlayerStopCondition, SlayerTaskOutcome,
};
use crate::skills::{next_inclusive_i64, roll_chance};
use crate::stats::{
    ModifierContext, TICKS_PER_SECOND, component_values, populate_profile_bonus_events,
};

/// Per-task Slayer kill reward stats evaluated against the active per-monster loadout,
/// `combat_style`, `attack_stance`, `combat_area_id`, and `enemy_id`.
#[derive(Debug, Clone)]
struct SlayerKillRewardStats {
    task_doubling_chance: f64,
    pct_reward_currency: f64,
    flat_reward_currency: f64,
    slayer_xp_flat: f64,
    slayer_xp_pct: f64,
}

impl SlayerKillRewardStats {
    // The game rolls once per kill. Even a double on the final kill
    // grants both rewards, but only one assignment can complete.
    fn roll(&self, hp: i64, rng: &mut Xoshiro256PlusPlus) -> (u64, f64, u64) {
        let step = if roll_chance(rng, self.task_doubling_chance) {
            2
        } else {
            1
        };
        let xp = ((compute_slayer_base_xp_per_kill(hp) + self.slayer_xp_flat)
            * (1. + self.slayer_xp_pct))
            .max(0.);
        let coins =
            compute_slayer_coins_per_kill(hp, self.pct_reward_currency, self.flat_reward_currency);
        (step, xp * step as f64, coins * step)
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_slayer_kill_reward_stats(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    base_loadout: &SkillLoadout,
    mask: &ActiveConsumableMask,
    master: &SlayerMaster,
    enemy_id: &str,
    area_id: &str,
    combat_style: &str,
    attack_stance: &str,
    cfg: &CombatSimConfig,
) -> SlayerKillRewardStats {
    let eff_loadout = super::tick::sanitize_eligible_loadout(
        catalog,
        profile,
        &mask.effective_loadout(base_loadout),
        cfg.ignore_unlock_requirements,
    );
    let mut ctx = ModifierContext::for_skill("MelvorBase:Slayer");
    ctx.slayer_master_id = Some(master.id.clone());
    ctx.currency_id = Some(master.reward_currency.clone());
    ctx.fighting_slayer_task = true;
    ctx.experience_skill_id = Some("MelvorBase:Slayer".to_string());
    ctx.combat_style = Some(combat_style.to_string());
    ctx.attack_stance = Some(attack_stance.to_string());
    ctx.combat_area_id = Some(area_id.to_string());
    ctx.enemy_id = Some(enemy_id.to_string());
    ctx.time_weather = cfg.time_weather.clone();
    ctx.ignore_unlock_requirements = cfg.ignore_unlock_requirements;
    populate_profile_bonus_events(&mut ctx, profile, Some("MelvorBase:Slayer"));

    let [
        task_doubling_chance,
        pct_reward_currency,
        flat_reward_currency,
    ] = component_values(
        catalog,
        profile,
        &eff_loadout,
        &ctx,
        "MelvorBase:SlayerTasks",
        [
            "TaskDoublingChance",
            "PercentRewardCurrency",
            "FlatRewardCurrency",
        ],
    );
    let [slayer_xp_flat, slayer_xp_pct] = component_values(
        catalog,
        profile,
        &eff_loadout,
        &ctx,
        "MelvorBase:Experience",
        ["FlatXPGained", "PercentXPGained"],
    );

    SlayerKillRewardStats {
        task_doubling_chance,
        pct_reward_currency,
        flat_reward_currency,
        slayer_xp_flat,
        slayer_xp_pct,
    }
}

/// Computes Slayer master-level task stats (`MinTaskLength`, `MaxTaskLength`, `RerollCost`,
/// `BlockCost`, `ExtensionCost`) from `aggregate_stats` matching `SlayerTasksStats` (`docs/formula-spec.md` §7.6).
#[derive(Debug, Clone)]
struct SlayerMasterRuntimeStats {
    min_task_length: i64,
    max_task_length: i64,
    reroll_cost: i64,
    block_cost: i64,
    extension_cost: i64,
}

fn compute_slayer_master_stats(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    eff_loadout: &SkillLoadout,
    master: &SlayerMaster,
    cfg: &CombatSimConfig,
) -> SlayerMasterRuntimeStats {
    let eff_loadout = super::tick::sanitize_eligible_loadout(
        catalog,
        profile,
        eff_loadout,
        cfg.ignore_unlock_requirements,
    );
    let eff_loadout = &eff_loadout;
    let mut base_ctx = ModifierContext::for_skill("MelvorBase:Slayer");
    base_ctx.slayer_master_id = Some(master.id.clone());
    base_ctx.fighting_slayer_task = true;
    base_ctx.experience_skill_id = Some("MelvorBase:Slayer".to_string());
    base_ctx.time_weather = cfg.time_weather.clone();
    base_ctx.ignore_unlock_requirements = cfg.ignore_unlock_requirements;
    populate_profile_bonus_events(&mut base_ctx, profile, Some("MelvorBase:Slayer"));

    // Reroll & Extension share `RerollCurrencyContext` (`master.reroll_cost.currency`)
    let mut reroll_ctx = base_ctx.clone();
    reroll_ctx.currency_id = Some(master.reroll_cost.currency_id.clone());
    let [pct_len, pct_reroll, pct_ext, pct_block_same] = component_values(
        catalog,
        profile,
        eff_loadout,
        &reroll_ctx,
        "MelvorBase:SlayerTasks",
        [
            "PercentTaskLength",
            "PercentRerollCost",
            "PercentExtensionCost",
            "PercentBlockCost",
        ],
    );

    // BlockCost uses `BlockCurrencyContext` (`master.block_cost.currency_id`)
    let pct_block = if master.block_cost.currency_id == master.reroll_cost.currency_id {
        pct_block_same
    } else {
        let mut block_ctx = base_ctx;
        block_ctx.currency_id = Some(master.block_cost.currency_id.clone());
        let [v] = component_values(
            catalog,
            profile,
            eff_loadout,
            &block_ctx,
            "MelvorBase:SlayerTasks",
            ["PercentBlockCost"],
        );
        v
    };

    let slayer_level = i64::from(profile.skill_level("MelvorBase:Slayer"));
    let base_len = i64::from(master.base_task_length);
    let min_task_length = compute_slayer_min_task_length(base_len, pct_len);
    let max_task_length =
        compute_slayer_max_task_length(base_len, slayer_level, pct_len).max(min_task_length);

    let reroll_cost = (((master.reroll_cost.quantity as f64) * (1.0 + pct_reroll)) as i64).max(1);
    let block_cost = (((master.block_cost.quantity as f64) * (1.0 + pct_block)) as i64).max(1);
    let extension_cost =
        ((((master.reroll_cost.quantity / 2) as f64) * (1.0 + pct_ext)) as i64).max(1);

    SlayerMasterRuntimeStats {
        min_task_length,
        max_task_length,
        reroll_cost,
        block_cost,
        extension_cost,
    }
}

/// Computes `SlayerTasksStats.MinTaskLength`.
pub fn compute_slayer_min_task_length(base_task_length: i64, pct_task_length: f64) -> i64 {
    (((base_task_length as f64) * (1.0 + pct_task_length)) as i64).max(1)
}

/// Computes `SlayerTasksStats.MaxTaskLength`.
pub fn compute_slayer_max_task_length(
    base_task_length: i64,
    slayer_level: i64,
    pct_task_length: f64,
) -> i64 {
    ((((base_task_length + 3 * slayer_level) as f64) * (1.0 + pct_task_length)) as i64).max(1)
}

/// Computes `SlayerTasksStats.RewardCurrency`:
/// `max(1, (long)(0.1 * BaseMaxHP^1.15 * (1 + PercentRewardCurrency) + FlatRewardCurrency))`.
pub fn compute_slayer_coins_per_kill(
    enemy_base_max_hp: i64,
    pct_reward: f64,
    flat_reward: f64,
) -> u64 {
    let raw = 0.1 * (enemy_base_max_hp.max(1) as f64).powf(1.15) * (1.0 + pct_reward) + flat_reward;
    (raw as i64).max(1) as u64
}

/// Computes `SlayerTasksStats.BaseExperience = Enemy.BaseMaxHitpoints / 8.0 + 4.0`.
pub fn compute_slayer_base_xp_per_kill(enemy_base_max_hp: i64) -> f64 {
    (enemy_base_max_hp.max(1) as f64) / 8.0 + 4.0
}

fn base_hp(enemy: &mi2_data::Enemy) -> i64 {
    i64::from(
        enemy
            .levels
            .get("MelvorBase:Hitpoints")
            .copied()
            .unwrap_or(1),
    ) * 10
}

fn is_enemy_demo_locked(reqs: &[Requirement], is_demo: bool) -> bool {
    if !is_demo {
        return false;
    }
    reqs.iter()
        .any(|r| matches!(r.kind, RequirementKind::DemoLocked))
}

/// Resolves effective blocked enemy IDs (respecting unlocked block slots and master areas)
/// and the uniform available `(enemy_id, area_id)` pool for `master`.
pub(crate) fn slayer_master_available_enemies(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    master: &SlayerMaster,
    ignore_unlock_requirements: bool,
) -> (BTreeSet<String>, Vec<(String, String)>) {
    let master_cfg = profile
        .slayer_preferences
        .masters
        .get(&master.id)
        .cloned()
        .unwrap_or_default();

    // Respect unlocked block slots (checking `slot.unlock_requirements` unless ignored),
    // and filter `blocked_enemies` to enemies actually in `master.areas` before enforcing `max_blocks`.
    let max_blocks = if master.block_slots.is_empty() {
        master_cfg.blocked_enemies.len()
    } else if ignore_unlock_requirements {
        master.block_slots.len()
    } else {
        master
            .block_slots
            .iter()
            .filter(|slot| {
                slot.unlock_requirements.is_empty()
                    || evaluate_requirements(&slot.unlock_requirements, profile, catalog)
                        .is_unlocked()
            })
            .count()
    };
    let master_area_enemies: BTreeSet<&str> = master
        .areas
        .iter()
        .filter_map(|aid| catalog.combat_areas.get(aid))
        .flat_map(|area| area.enemies.iter().map(String::as_str))
        .collect();
    let mut blocked_effective: BTreeSet<String> = BTreeSet::new();
    for eid in &master_cfg.blocked_enemies {
        if !master_area_enemies.contains(eid.as_str()) {
            continue;
        }
        if blocked_effective.len() < max_blocks {
            blocked_effective.insert(eid.clone());
        }
    }

    // Build uniform available enemy pool across `master.areas` preserving area lookup
    let mut available_pool: Vec<(String, String)> = Vec::new(); // (enemy_id, area_id)
    for area_id in &master.areas {
        let Some(area) = catalog.combat_areas.get(area_id) else {
            continue;
        };
        for enemy_id in &area.enemies {
            let Some(enemy) = catalog.enemies.get(enemy_id) else {
                continue;
            };
            if blocked_effective.contains(enemy_id)
                || is_enemy_demo_locked(&enemy.requirements, profile.is_demo)
            {
                continue;
            }
            available_pool.push((enemy_id.clone(), area_id.clone()));
        }
    }

    (blocked_effective, available_pool)
}

// A block or skip applies to future assignments. A current task can still
// require a blocked enemy's kit, but cannot bypass area and demo restrictions.
pub(crate) fn saved_assignment(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    master: &SlayerMaster,
) -> Option<(String, String)> {
    let cfg = profile.slayer_preferences.masters.get(&master.id)?;
    if !cfg.resume_current_task || cfg.current_task_progress >= cfg.current_task_length {
        return None;
    }
    let id = cfg.current_task_enemy.as_ref()?;
    let enemy = catalog.enemies.get(id)?;
    if is_enemy_demo_locked(&enemy.requirements, profile.is_demo) {
        return None;
    }
    let area = master.areas.iter().find(|a| {
        catalog
            .combat_areas
            .get(*a)
            .is_some_and(|a| a.enemies.contains(id))
    })?;
    Some((id.clone(), area.clone()))
}

/// ActiveSlayerMaster listens to Enemy.Killed, including kills made while
/// pursuing a different goal. An explicit enemy order keeps its target and
/// skips automatic switching, extensions and rerolls.
pub(super) struct MatchingTask<'a> {
    master: &'a SlayerMaster,
    task: super::SlayerTaskUpdate,
    config: CombatSimConfig,
}

impl<'a> MatchingTask<'a> {
    pub(super) fn find(
        catalog: &'a GameCatalog,
        profile: &PlayerProfile,
        enemy: &str,
        cfg: &CombatSimConfig,
    ) -> Option<Self> {
        if cfg.fresh_slayer_tasks {
            return None;
        }
        // The exposed masters have disjoint areas. A saved task can be
        // blocked for future rolls and still be the current assignment.
        profile
            .slayer_preferences
            .masters
            .iter()
            .find_map(|(id, m)| {
                if !m.resume_current_task || m.current_task_enemy.as_deref() != Some(enemy) {
                    return None;
                }
                let master = catalog.slayer_masters.get(id)?;
                if !cfg.ignore_unlock_requirements
                    && !evaluate_requirements(
                        &catalog.effective_slayer_master_requirements(master),
                        profile,
                        catalog,
                    )
                    .is_unlocked()
                {
                    return None;
                }
                let (enemy, _) = saved_assignment(catalog, profile, master)?;
                let mut config = cfg.clone();
                config.fighting_slayer_task = true;
                config.slayer_master_id = Some(id.clone());
                Some(Self {
                    master,
                    task: super::SlayerTaskUpdate {
                        master_id: id.clone(),
                        pending_assignment: false,
                        enemy_id: Some(enemy),
                        length: m.current_task_length,
                        progress: m.current_task_progress,
                        extended: profile.is_slayer_current_task_extended(id),
                    },
                    config,
                })
            })
    }

    pub(super) fn find_all(
        catalog: &'a GameCatalog,
        profile: &PlayerProfile,
        cfg: &CombatSimConfig,
    ) -> Vec<Self> {
        if cfg.fresh_slayer_tasks {
            return Vec::new();
        }
        profile
            .slayer_preferences
            .masters
            .iter()
            .filter_map(|(id, m)| {
                if !m.resume_current_task {
                    return None;
                }
                let master = catalog.slayer_masters.get(id)?;
                if !cfg.ignore_unlock_requirements
                    && !evaluate_requirements(
                        &catalog.effective_slayer_master_requirements(master),
                        profile,
                        catalog,
                    )
                    .is_unlocked()
                {
                    return None;
                }
                let (enemy, _) = saved_assignment(catalog, profile, master)?;
                let mut config = cfg.clone();
                config.fighting_slayer_task = true;
                config.slayer_master_id = Some(id.clone());
                Some(Self {
                    master,
                    task: super::SlayerTaskUpdate {
                        master_id: id.clone(),
                        pending_assignment: false,
                        enemy_id: Some(enemy),
                        length: m.current_task_length,
                        progress: m.current_task_progress,
                        extended: profile.is_slayer_current_task_extended(id),
                    },
                    config,
                })
            })
            .collect()
    }

    pub(super) fn matches_enemy(&self, enemy_id: &str) -> bool {
        self.task.enemy_id.as_deref() == Some(enemy_id)
    }

    pub(super) fn config(&self) -> &CombatSimConfig {
        &self.config
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn credit(
        &mut self,
        catalog: &GameCatalog,
        session: &mut CombatSessionState,
        enemy: &mi2_data::Enemy,
        area: &str,
        snap: &super::tick::FightStaticSnapshot,
        out: &mut super::CombatTrialOutcome,
        consumed: &BTreeMap<String, u64>,
        prayer_consumed: u64,
        food_consumed_by_item: &BTreeMap<String, u64>,
        prior_loot: &BTreeMap<String, u64>,
        rng: &mut Xoshiro256PlusPlus,
    ) -> bool {
        record_slayer_kill_reward_requirements(
            snap,
            &mut out.required_items,
            &mut out.required_prayer_points,
            consumed,
            prayer_consumed,
            &mut out.food_required_by_item,
            food_consumed_by_item,
            prior_loot,
        );
        session.flush_profile_stocks();
        let stats = compute_slayer_kill_reward_stats(
            catalog,
            &session.profile,
            &session.base_loadout,
            &session.mask,
            self.master,
            &enemy.id,
            area,
            &snap.player_style,
            &snap.player_stance,
            &self.config,
        );
        let (step, xp, coins) = stats.roll(base_hp(enemy), rng);
        *out.xp_gained.entry("MelvorBase:Slayer".into()).or_default() += xp;
        *out.currency_looted
            .entry(self.master.reward_currency.clone())
            .or_default() += coins;
        session.award_skill_xp("MelvorBase:Slayer", xp, &self.config);
        let record = out
            .slayer_per_enemy
            .entry(enemy.id.clone())
            .or_insert_with(|| SlayerEnemyBreakdown {
                enemy_id: enemy.id.clone(),
                area_id: area.into(),
                ..Default::default()
            });
        record.kills += 1;
        record.slayer_coins_gross += coins;
        record.slayer_xp += xp;
        self.task.pending_assignment = false;
        self.task.progress = self.task.progress.saturating_add(step as u32);
        if self.task.progress >= self.task.length {
            record.tasks_completed += 1;
            *out.slayer_master_tasks_completed
                .entry(self.master.id.clone())
                .or_default() += 1;
            self.task = next_assignment(catalog, session, self.master, &self.config, rng);
        }
        out.slayer_task_update = Some(self.task.clone());
        out.slayer_task_updates
            .insert(self.master.id.clone(), self.task.clone());
        self.task.enemy_id.as_deref() == Some(&enemy.id)
    }
}

fn next_assignment(
    catalog: &GameCatalog,
    session: &CombatSessionState,
    master: &SlayerMaster,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> super::SlayerTaskUpdate {
    let (_, pool) = slayer_master_available_enemies(
        catalog,
        &session.profile,
        master,
        cfg.ignore_unlock_requirements,
    );
    let mut next = super::SlayerTaskUpdate {
        master_id: master.id.clone(),
        pending_assignment: !pool.is_empty(),
        enemy_id: None,
        length: 0,
        progress: 0,
        extended: false,
    };
    if !pool.is_empty() {
        let kit = session.mask.effective_loadout(&session.base_loadout);
        let stats = compute_slayer_master_stats(catalog, &session.profile, &kit, master, cfg);
        next.enemy_id = Some(pool[rng.next_u64() as usize % pool.len()].0.clone());
        next.length = next_inclusive_i64(rng, stats.min_task_length, stats.max_task_length)
            .clamp(1, i64::from(u32::MAX)) as u32;
    }
    next
}

/// Include all kits a finite block could use, even when a reroll becomes
/// unaffordable. The game clamps every reroll to at least one coin.
pub(crate) fn slayer_supply_pool(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    master: &SlayerMaster,
    ignore_unlock_requirements: bool,
) -> Vec<(String, String)> {
    let (_, mut pool) =
        slayer_master_available_enemies(catalog, profile, master, ignore_unlock_requirements);
    if let Some(saved) = saved_assignment(catalog, profile, master)
        && !pool.iter().any(|(id, _)| *id == saved.0)
    {
        pool.push(saved);
    }
    pool
}

/// Executes a full Slayer Master meta-simulation (`docs/formula-spec.md` §7.6).
pub fn run_slayer_master_trial(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    master_id: &str,
    stop: SlayerStopCondition,
    cache: Option<&MicroBracketCache>,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> SlayerTaskOutcome {
    run_slayer_with_debits(
        catalog, profile, master_id, stop, cache, cfg, rng, None, None,
    )
}

/// The schedule seeds overrides into one shared wallet before the first task.
/// Capture actual withdrawals before discarding the session. Two enemy kits
/// can use the same item with different depletion settings.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_slayer_with_debits(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    master_id: &str,
    stop: SlayerStopCondition,
    cache: Option<&MicroBracketCache>,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
    debits: Option<&mut std::collections::BTreeMap<String, u64>>,
    fallback_loadout: Option<&SkillLoadout>,
) -> SlayerTaskOutcome {
    let mut out = SlayerTaskOutcome {
        master_id: master_id.to_string(),
        ..SlayerTaskOutcome::default()
    };

    let Some(master) = catalog.slayer_masters.get(master_id) else {
        out.stop_reason = CombatStopReason::InvalidTarget;
        return out;
    };
    out.reward_currency = master.reward_currency.clone();

    // Enforce SlayerMaster unlock requirements unless explicitly ignored
    if !cfg.ignore_unlock_requirements
        && !evaluate_requirements(
            &catalog.effective_slayer_master_requirements(master),
            profile,
            catalog,
        )
        .is_unlocked()
    {
        out.stop_reason = CombatStopReason::InvalidTarget;
        return out;
    }

    let master_cfg = profile
        .slayer_preferences
        .masters
        .get(master_id)
        .cloned()
        .unwrap_or_default();

    let (blocked_effective, available_pool) =
        slayer_master_available_enemies(catalog, profile, master, cfg.ignore_unlock_requirements);

    out.blocked_enemies_effective = blocked_effective;
    out.available_pool = available_pool.iter().map(|(e, _)| e.clone()).collect();

    let mut saved = if cfg.fresh_slayer_tasks {
        None
    } else {
        saved_assignment(catalog, profile, master)
    };
    if available_pool.is_empty() && saved.is_none() {
        out.stop_reason = CombatStopReason::NoAvailableEnemies;
        return out;
    }

    let skip_set: BTreeSet<String> = master_cfg
        .skipped_enemies
        .union(&profile.slayer_preferences.global_skip_enemies)
        .cloned()
        .collect();
    let has_non_skipped = available_pool.iter().any(|(e, _)| !skip_set.contains(e));

    // Shared mutable session state across tasks (carries HP, skill levels/XP, inventory stocks)
    let mut default_combat_loadout = fallback_loadout
        .cloned()
        .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Combat"));
    let init_hp = i64::from(profile.skill_level("MelvorBase:Hitpoints")) * 10;
    let mut task_cfg = cfg.clone();
    task_cfg.fighting_slayer_task = true;
    task_cfg.slayer_master_id = Some(master.id.clone());

    let mut session = CombatSessionState::new(
        catalog,
        profile,
        &default_combat_loadout,
        init_hp.max(10),
        &task_cfg,
    );
    if fallback_loadout.is_some() {
        session.profile.skill_loadouts.insert(
            "MelvorBase:Combat".to_string(),
            default_combat_loadout.clone(),
        );
    }
    // Include the resumed kit first, then non-skipped prospective kits.
    // Unvisited skipped overrides cannot replace live stock with a stale zero.
    let starting_kits = || {
        saved.iter().chain(available_pool.iter().filter(|(id, _)| {
            !skip_set.contains(id) && !saved.as_ref().is_some_and(|s| s.0 == *id)
        }))
    };
    let mut preseeded_any = false;
    for (enemy_id, _) in starting_kits() {
        if let Some(ov_loadout) = profile.slayer_preferences.enemy_loadouts.get(enemy_id) {
            if let Some(f) = &ov_loadout.food {
                session.seed_override_stock_once(f);
                preseeded_any = true;
            }
            if let Some(a) = &ov_loadout.ammo {
                session.seed_override_stock_once(a);
                preseeded_any = true;
            }
            if let Some(p) = &ov_loadout.potion {
                session.seed_override_stock_once(p);
                preseeded_any = true;
            }
            for c in ov_loadout.extra_consumables.values() {
                session.seed_override_stock_once(c);
                preseeded_any = true;
            }
        }
    }
    session.mark_loadout_items_initialized(&default_combat_loadout);
    for (enemy_id, _) in starting_kits() {
        if let Some(ov_loadout) = profile.slayer_preferences.enemy_loadouts.get(enemy_id) {
            session.mark_loadout_items_initialized(ov_loadout);
        }
    }
    if preseeded_any {
        session.auto_eat.food_remaining = session
            .base_loadout
            .food
            .as_ref()
            .map_or(0, |f| session.stock_of(&f.item_id));
        session.flush_profile_stocks();
        session.mask = ActiveConsumableMask::initial_from_stocks(
            catalog,
            &session.profile,
            &session.base_loadout,
            &session.item_stocks,
            session.prayer_points_remaining,
            &task_cfg,
        );
        session.invalidate_snapshots();
    }

    let goals = match &stop {
        SlayerStopCondition::MasteryTasks(goals) => Some(goals.as_slice()),
        _ => None,
    };
    let Ok(tracker) = super::guild::Tracker::new(
        catalog,
        cfg.mastery_skill_id.as_deref(),
        goals,
        cfg.observe_all_combat_guilds,
    ) else {
        out.stop_reason = CombatStopReason::InvalidTarget;
        return out;
    };
    session.guild = tracker;
    let level_goal = match &stop {
        SlayerStopCondition::TargetSlayerLevel(level) => Some(("MelvorBase:Slayer", *level)),
        SlayerStopCondition::TargetSkillLevel {
            skill_id,
            target_level,
        } => Some((skill_id.as_str(), *target_level)),
        _ => None,
    };
    // Probe overrides without seeding their inventory in the live trial.
    let resumed = saved.clone();
    let can_train = |profile: &PlayerProfile, default_loadout: &SkillLoadout, skill: &str| {
        skill == "MelvorBase:Slayer"
            || resumed.iter().chain(&available_pool).any(|(id, area)| {
                let loadout = profile
                    .slayer_preferences
                    .enemy_loadouts
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| default_loadout.clone());
                let mut probe =
                    CombatSessionState::new(catalog, profile, &loadout, init_hp.max(10), &task_cfg);
                probe.can_train(
                    catalog,
                    &catalog.enemies[id],
                    Some(area),
                    false,
                    &task_cfg,
                    skill,
                )
            })
    };
    if let Some((skill, level)) = level_goal
        && (!session.set_level_goal(skill, level, cfg)
            || (!session.level_goal_reached
                && !can_train(&session.profile, &default_combat_loadout, skill)))
    {
        out.stop_reason = CombatStopReason::InvalidTarget;
        return out;
    }
    let mut checked_prayer_points = session.prayer_points_remaining;
    let mut consumed_by_item: BTreeMap<String, u64> = BTreeMap::new();

    let mut slayer_coins_balance = profile.owned_pool.currency(&master.reward_currency);
    let max_ticks_cap =
        (super::sanitize_max_duration_hours(cfg.max_duration_hours) * TICKS_PER_SECOND * 3600.0)
            .round() as u64;
    let duration_target_ticks = match &stop {
        SlayerStopCondition::DurationHours(h) => Some(super::duration_hours_to_ticks(*h)),
        _ => None,
    };

    let mut scratch_loot_items: BTreeMap<String, u64> = BTreeMap::new();
    let mut scratch_loot_currency: BTreeMap<String, u64> = BTreeMap::new();
    let reusable_runes = super::food::ReusableRunes::new(catalog);
    type CachedMasterStats = (
        SkillLoadout,
        Option<mi2_data::profile::ActiveAstrologyBonusEvent>,
        Option<mi2_data::profile::ActiveRareBonusEvent>,
        super::cache::CombatLevelBracket,
        SlayerMasterRuntimeStats,
    );
    type KillKey = (String, String, String, String);
    type KillEntry = (SkillLoadout, ActiveConsumableMask, SlayerKillRewardStats);
    let mut cached_master_stats: Option<CachedMasterStats> = None;
    let mut cached_kill_env: Option<(
        Option<mi2_data::profile::ActiveAstrologyBonusEvent>,
        Option<mi2_data::profile::ActiveRareBonusEvent>,
        super::cache::CombatLevelBracket,
    )> = None;
    let mut kill_stats_cache: rustc_hash::FxHashMap<KillKey, KillEntry> =
        rustc_hash::FxHashMap::default();

    let mut carried_task: Option<(String, String, u64)> = None;

    // Main Slayer Task Loop
    'tasks: loop {
        if cfg.cancelled() {
            out.stop_reason = CombatStopReason::Cancelled;
            break;
        }
        if let Some(reason) = check_slayer_stop(
            &stop,
            &out,
            &session,
            &master.reward_currency,
            max_ticks_cap,
        ) {
            out.stop_reason = reason;
            break;
        }

        session.flush_profile_stocks();
        let default_profile = super::tick::profile_with_combat_loadout(
            &session.profile,
            &default_combat_loadout,
            None,
        );
        let default_eff_loadout = if session.base_loadout == default_combat_loadout {
            session.mask.effective_loadout(&default_combat_loadout)
        } else {
            let def_mask = ActiveConsumableMask::initial_from_stocks(
                catalog,
                default_profile.as_ref(),
                &default_combat_loadout,
                &session.item_stocks,
                session.prayer_points_remaining,
                &task_cfg,
            );
            def_mask.effective_loadout(&default_combat_loadout)
        };
        record_slayer_master_stat_requirements(
            catalog,
            default_profile.as_ref(),
            &default_combat_loadout,
            &task_cfg,
            &mut out.required_items,
            &mut out.required_prayer_points,
            &consumed_by_item,
            out.prayer_points_consumed,
            &mut out.food_required_by_item,
            &out.food_consumed_by_item,
            &out.items_looted,
        );
        let cur_levels = super::cache::CombatLevelBracket::from_profile(&session.profile);
        let sl_stats = if let Some((lo, astro, rare, lvls, stats)) = cached_master_stats.as_ref()
            && *lo == default_eff_loadout
            && *astro == session.active_astrology_bonus_event
            && *rare == session.active_rare_bonus_event
            && *lvls == cur_levels
        {
            stats.clone()
        } else {
            let stats = compute_slayer_master_stats(
                catalog,
                default_profile.as_ref(),
                &default_eff_loadout,
                master,
                &task_cfg,
            );
            cached_master_stats = Some((
                default_eff_loadout,
                session.active_astrology_bonus_event.clone(),
                session.active_rare_bonus_event.clone(),
                cur_levels,
                stats.clone(),
            ));
            stats
        };
        out.effective_block_cost = sl_stats.block_cost as u64;
        out.effective_reroll_cost = sl_stats.reroll_cost as u64;
        out.effective_extension_cost = sl_stats.extension_cost as u64;
        out.min_task_length = sl_stats.min_task_length as u32;
        out.max_task_length = sl_stats.max_task_length as u32;

        // A newly rolled task at a block boundary is already visible.
        // Resume existing work as-is. A new offer is eligible for the same
        // paid reroll as if the preceding block had not stopped.
        let mut reroll_guard = 0u32;
        let (assigned_enemy_id, assigned_area_id, continuing, carried_len) =
            if let Some((eid, aid, len)) = carried_task.take() {
                let stats =
                    out.per_enemy
                        .entry(eid.clone())
                        .or_insert_with(|| SlayerEnemyBreakdown {
                            enemy_id: eid.clone(),
                            area_id: aid.clone(),
                            ..SlayerEnemyBreakdown::default()
                        });
                out.tasks_assigned += 1;
                stats.tasks_assigned += 1;
                (eid, aid, false, Some(len))
            } else {
                let (eid, aid, offered) = loop {
                    let offered = saved.is_some();
                    let (eid, aid) = if let Some(current) = saved.take() {
                        current
                    } else {
                        if available_pool.is_empty() {
                            out.stop_reason = CombatStopReason::NoAvailableEnemies;
                            break 'tasks;
                        }
                        available_pool[rng.next_u64() as usize % available_pool.len()].clone()
                    };
                    let stats =
                        out.per_enemy
                            .entry(eid.clone())
                            .or_insert_with(|| SlayerEnemyBreakdown {
                                enemy_id: eid.clone(),
                                area_id: aid.clone(),
                                ..SlayerEnemyBreakdown::default()
                            });
                    if !offered || master_cfg.pending_assignment {
                        out.tasks_assigned += 1;
                        stats.tasks_assigned += 1;
                        if skip_set.contains(&eid)
                            && has_non_skipped
                            && slayer_coins_balance >= sl_stats.reroll_cost
                            && reroll_guard < 1000
                        {
                            slayer_coins_balance -= sl_stats.reroll_cost;
                            out.tasks_skipped += 1;
                            out.slayer_coins_spent_rerolls += sl_stats.reroll_cost as u64;
                            stats.tasks_skipped += 1;
                            reroll_guard += 1;
                            continue;
                        }
                    }
                    break (eid, aid, offered);
                };
                (eid, aid, offered, None)
            };

        // 2. Roll TaskLength in [MinTaskLength, MaxTaskLength] + optional extension
        let mut task_length = if let Some(len) = carried_len {
            len
        } else if continuing {
            u64::from(master_cfg.current_task_length)
        } else {
            next_inclusive_i64(rng, sl_stats.min_task_length, sl_stats.max_task_length).max(1)
                as u64
        };
        let mut extended = continuing && profile.is_slayer_current_task_extended(master_id);

        if carried_len.is_none()
            && !extended
            && master_cfg.extended_enemies.contains(&assigned_enemy_id)
            && slayer_coins_balance >= sl_stats.extension_cost
        {
            slayer_coins_balance -= sl_stats.extension_cost;
            task_length += u64::from(master.base_task_length);
            extended = true;
            out.tasks_extended += 1;
            out.slayer_coins_spent_extensions += sl_stats.extension_cost as u64;
            if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                b.tasks_extended += 1;
            }
        }

        // 3. Switch CombatSession loadout to per-monster override (falling back to default_combat_loadout)
        if cfg.request_slayer_assignment {
            out.slayer_task_update = Some(super::SlayerTaskUpdate {
                master_id: master_id.to_owned(),
                pending_assignment: false,
                enemy_id: Some(assigned_enemy_id),
                length: task_length.min(u64::from(u32::MAX)) as u32,
                progress: if continuing {
                    master_cfg.current_task_progress
                } else {
                    0
                },
                extended,
            });
            out.stop_reason = CombatStopReason::TasksReached;
            break;
        }

        let using_enemy_override = session
            .profile
            .slayer_preferences
            .enemy_loadouts
            .contains_key(&assigned_enemy_id);
        let enemy_loadout = session
            .profile
            .slayer_preferences
            .enemy_loadouts
            .get(&assigned_enemy_id)
            .cloned()
            .unwrap_or_else(|| default_combat_loadout.clone());
        switch_session_loadout(catalog, &mut session, &enemy_loadout, &task_cfg);

        let Some(enemy) = catalog.enemies.get(&assigned_enemy_id) else {
            out.stop_reason = CombatStopReason::InvalidTarget;
            break;
        };

        // Resolve the active player style, stance and ammo for this assignment.
        let first_stance = enemy
            .stances
            .first()
            .map(|s| s.stance_id.as_str())
            .unwrap_or("MelvorBase:Stab");
        let mut active_snap = session.get_or_build_snapshot(
            catalog,
            enemy,
            first_stance,
            Some(&assigned_area_id),
            false,
            &task_cfg,
        );
        // Compute per-task Slayer XP/Coins/TaskDoubling using the ACTIVE per-monster loadout +
        // style, stance, combat_area_id, and enemy_id, refreshing mid-task if mask, active bonus
        // events, combat levels, or player style/stance change!
        let env_now = (
            session.active_astrology_bonus_event.clone(),
            session.active_rare_bonus_event.clone(),
            super::cache::CombatLevelBracket::from_profile(&session.profile),
        );
        if cached_kill_env.as_ref() != Some(&env_now) {
            kill_stats_cache.clear();
            cached_kill_env = Some(env_now);
        }
        let kill_key = (
            assigned_enemy_id.clone(),
            assigned_area_id.clone(),
            active_snap.player_style.clone(),
            active_snap.player_stance.clone(),
        );
        let mut kill_sl_stats = if let Some((lo, mk, stats)) = kill_stats_cache.get(&kill_key)
            && *lo == session.base_loadout
            && *mk == session.mask
        {
            stats.clone()
        } else {
            session.flush_profile_stocks();
            let stats = compute_slayer_kill_reward_stats(
                catalog,
                &session.profile,
                &session.base_loadout,
                &session.mask,
                master,
                &assigned_enemy_id,
                &assigned_area_id,
                &active_snap.player_style,
                &active_snap.player_stance,
                &task_cfg,
            );
            kill_stats_cache.insert(
                kill_key.clone(),
                (
                    session.base_loadout.clone(),
                    session.mask.clone(),
                    stats.clone(),
                ),
            );
            stats
        };
        let mut last_sl_loadout = session.base_loadout.clone();
        let mut sl_stats_dirty_from_loss = false;
        let mut last_sl_mask = session.mask.clone();
        let mut last_sl_astro = session.active_astrology_bonus_event.clone();
        let mut last_sl_rare = session.active_rare_bonus_event.clone();
        let mut last_sl_levels = super::cache::CombatLevelBracket::from_profile(&session.profile);
        let mut last_sl_style_stance = (
            active_snap.player_style.clone(),
            active_snap.player_stance.clone(),
        );
        let enemy_base_hp = base_hp(enemy);

        // 4. Execute kills until task_progress >= task_length or stop condition met
        let mut task_progress = if continuing {
            u64::from(master_cfg.current_task_progress)
        } else {
            0
        };
        let mut task_completed = false;
        let mut aborted_trial = false;

        while task_progress < task_length {
            if cfg.cancelled() {
                out.stop_reason = CombatStopReason::Cancelled;
                aborted_trial = true;
                break;
            }
            if let Some(reason) = check_slayer_stop(
                &stop,
                &out,
                &session,
                &master.reward_currency,
                max_ticks_cap,
            ) {
                out.stop_reason = reason;
                aborted_trial = true;
                break;
            }

            if let Some(("MelvorBase:Prayer", _)) = level_goal
                && session.prayer_points_remaining != checked_prayer_points
                && session.mask.active_prayer_slots.is_empty()
            {
                checked_prayer_points = session.prayer_points_remaining;
                if !can_train(
                    &session.profile,
                    &default_combat_loadout,
                    "MelvorBase:Prayer",
                ) {
                    out.stop_reason = CombatStopReason::CannotAttackDepleted;
                    aborted_trial = true;
                    break;
                }
            }

            let remaining_ticks = Some(
                duration_target_ticks
                    .map_or(max_ticks_cap, |t| t.min(max_ticks_cap))
                    .saturating_sub(out.elapsed_ticks),
            );

            // Try MicroBracketCache when safe and remaining duration comfortably exceeds 1 encounter
            let cache_eligible = session.guild.is_none()
                && session.active_astrology_bonus_event.is_none()
                && session.active_rare_bonus_event.is_none()
                && session.player_effects.player.is_empty()
                && session.mask.food_active;
            let cached_drawn: Option<EncounterSample> = if cache_eligible
                && let Some(c) = cache
                && let Some(entry) = c.get_for_trial(
                    catalog,
                    &mut session,
                    &assigned_enemy_id,
                    Some(&assigned_area_id),
                    false,
                    &task_cfg,
                )
                && can_safely_bootstrap_next(catalog, &session, &entry)
                && remaining_ticks.is_none_or(|rem| rem > entry.max_sample_ticks.saturating_mul(2))
                && let Some(drawn) = entry.draw_sample(rng)
                && !super::cache::sample_crosses_level_boundary(&session, drawn, &task_cfg)
            {
                let use_scratch_loot = drawn.roll_loot_into(
                    catalog,
                    &enemy.drops,
                    &mut session.bank,
                    &mut scratch_loot_items,
                    &mut scratch_loot_currency,
                    rng,
                );
                apply_initial_imbuement_requirement(
                    &mut session,
                    entry.snapshot.as_ref(),
                    &mut out.required_items,
                    &consumed_by_item,
                );
                apply_bootstrapped_sample_to_session(
                    catalog,
                    &mut session,
                    drawn,
                    &entry,
                    &task_cfg,
                );
                if let Some(entry_snap) = entry.snapshot.as_ref() {
                    active_snap = entry_snap.clone();
                }
                out.used_cache = true;
                let (emptied, eff_req, eff_cons, avail, used) = super::food::settle_costs_borrowed(
                    &session,
                    drawn,
                    &mut out.items_looted,
                    &mut out.food_from_loot,
                );
                let rune_deducts = super::food::settle_rune_costs_borrowed(
                    catalog,
                    &reusable_runes,
                    drawn,
                    &mut out.items_looted,
                    &mut out.runes_from_loot,
                );
                let food_deduct = (avail > 0)
                    .then(|| {
                        session
                            .base_loadout
                            .food
                            .as_ref()
                            .map(|f| (f.item_id.as_str(), avail, used))
                    })
                    .flatten();
                let loot_items = if use_scratch_loot {
                    &scratch_loot_items
                } else {
                    &drawn.items_looted
                };
                let loot_currency = if use_scratch_loot {
                    &scratch_loot_currency
                } else {
                    &drawn.currency_looted
                };
                out.food_exhausted |= emptied || drawn.food_exhaustion_death;
                if eff_cons > 0
                    && let Some(food) = session
                        .base_loadout
                        .food
                        .as_ref()
                        .filter(|f| f.enabled && f.depletion_mode == DepletionMode::Deplete)
                {
                    *out.finite_item_debits
                        .entry(food.item_id.clone())
                        .or_default() += eff_cons;
                }
                if drawn.ammo_consumed > 0
                    && let Some(ammo_id) = active_snap
                        .player_ammo_item_id
                        .as_deref()
                        .map(str::to_owned)
                        .or_else(|| super::resolved_loadout_ammo_id(catalog, &session.base_loadout))
                    && super::resolved_loadout_ammo_depletes(
                        catalog,
                        &session.base_loadout,
                        &ammo_id,
                    )
                {
                    *out.finite_item_debits.entry(ammo_id).or_default() += drawn.ammo_consumed;
                }
                if session.base_loadout.rune_depletion_mode == DepletionMode::Deplete {
                    for (k, &v) in &drawn.runes_consumed {
                        let reused = rune_deducts
                            .iter()
                            .find(|(rid, _, _)| rid == k)
                            .map_or(0, |(_, _, u)| *u);
                        let eff = v.saturating_sub(reused);
                        if eff > 0 {
                            *out.finite_item_debits.entry(k.clone()).or_default() += eff;
                        }
                    }
                }
                for (k, &v) in &drawn.consumables_consumed {
                    if v == 0 {
                        continue;
                    }
                    let mode = session
                        .base_loadout
                        .potion
                        .as_ref()
                        .filter(|p| p.enabled && p.item_id == *k)
                        .map(|p| p.depletion_mode)
                        .or_else(|| {
                            session
                                .base_loadout
                                .extra_consumables
                                .values()
                                .find(|c| c.enabled && c.item_id == *k)
                                .map(|c| c.depletion_mode)
                        })
                        .unwrap_or(DepletionMode::Deplete);
                    if mode == DepletionMode::Deplete {
                        *out.finite_item_debits.entry(k.clone()).or_default() += v;
                    }
                }
                if session.base_loadout.prayer_depletion_mode == DepletionMode::Deplete {
                    out.finite_prayer_points_consumed = out
                        .finite_prayer_points_consumed
                        .saturating_add(drawn.prayer_points_consumed);
                }

                crate::stock::add(&mut out.effects_applied, &drawn.effects_applied);
                out.encounters_attempted += 1;
                out.player_attacks_performed += drawn.player_attacks_performed;
                out.elapsed_ticks += drawn.elapsed_ticks;
                out.lethal_oneshot_warning |= drawn.lethal_oneshot_warning;
                out.inherent_lethal_oneshot_warning |= drawn.inherent_lethal_oneshot_warning;
                out.auto_eat_triggers += drawn.auto_eat_triggers;
                out.food_eaten += drawn.food_eaten;
                out.food_consumed += eff_cons;
                if (eff_req > 0 || eff_cons > 0)
                    && let Some(food_id) = session
                        .base_loadout
                        .food
                        .as_ref()
                        .filter(|f| f.enabled)
                        .map(|f| f.item_id.as_str())
                {
                    let prior = out.food_consumed_by_item.get(food_id).copied().unwrap_or(0);
                    let peak = out
                        .food_required_by_item
                        .entry(food_id.to_string())
                        .or_default();
                    *peak = (*peak).max(prior.saturating_add(eff_req));
                    if eff_cons > 0 {
                        out.food_consumed_by_item
                            .insert(food_id.to_string(), prior + eff_cons);
                    }
                }
                for (k, &peak) in &drawn.required_items {
                    let mut deduct_avail = 0u64;
                    let mut had_deduct = false;
                    if let Some((fid, avail, _)) = food_deduct
                        && k == fid
                    {
                        deduct_avail = deduct_avail.saturating_add(avail);
                        had_deduct = true;
                    }
                    if let Some((_, avail, _)) = rune_deducts.iter().find(|(rid, _, _)| rid == k) {
                        deduct_avail = deduct_avail.saturating_add(*avail);
                        had_deduct = true;
                    }
                    let peak_eff = peak.saturating_sub(deduct_avail);
                    if peak_eff == 0 && had_deduct {
                        continue;
                    }
                    let prior = consumed_by_item.get(k).copied().unwrap_or(0);
                    let entry = out.required_items.entry(k.clone()).or_default();
                    *entry = (*entry).max(prior.saturating_add(peak_eff));
                }
                for (k, &qty) in &drawn.items_consumed {
                    let mut deduct_used = 0u64;
                    if let Some((fid, _, used)) = food_deduct
                        && k == fid
                    {
                        deduct_used = deduct_used.saturating_add(used);
                    }
                    if let Some((_, _, used)) = rune_deducts.iter().find(|(rid, _, _)| rid == k) {
                        deduct_used = deduct_used.saturating_add(*used);
                    }
                    let qty_eff = qty.saturating_sub(deduct_used);
                    if qty_eff == 0 {
                        continue;
                    }
                    *consumed_by_item.entry(k.clone()).or_insert(0) += qty_eff;
                }
                out.required_prayer_points = out.required_prayer_points.max(
                    out.prayer_points_consumed
                        .saturating_add(drawn.required_prayer_points),
                );
                out.prayer_points_consumed += drawn.prayer_points_consumed;
                out.ammo_consumed += drawn.ammo_consumed;
                if drawn.ammo_consumed > 0
                    && let Some(ammo_id) = active_snap
                        .player_ammo_item_id
                        .clone()
                        .or_else(|| super::resolved_loadout_ammo_id(catalog, &session.base_loadout))
                {
                    *out.ammo_consumed_by_item.entry(ammo_id).or_insert(0) += drawn.ammo_consumed;
                }
                for (k, &v) in &drawn.runes_consumed {
                    let reused = rune_deducts
                        .iter()
                        .find(|(rid, _, _)| rid == k)
                        .map_or(0, |(_, _, u)| *u);
                    let eff = v.saturating_sub(reused);
                    if eff > 0 {
                        *out.runes_consumed.entry(k.clone()).or_insert(0) += eff;
                    }
                }
                for (k, &v) in &drawn.items_lost_on_death {
                    if v > 0 {
                        *out.items_lost_on_death.entry(k.clone()).or_default() += v;
                    }
                }
                for (k, &v) in &drawn.consumables_consumed {
                    *out.consumables_consumed.entry(k.clone()).or_insert(0) += v;
                }
                let prior_food_loot = active_snap
                    .configured_supplies
                    .food
                    .as_ref()
                    .filter(|f| f.has_passive_bonuses && f.affects_slayer_kill_rewards)
                    .and_then(|f| {
                        out.items_looted
                            .get(&f.item_id)
                            .copied()
                            .filter(|&n| n > 0)
                            .map(|n| BTreeMap::from([(f.item_id.clone(), n)]))
                    })
                    .unwrap_or_default();
                for (k, &v) in loot_items {
                    *out.items_looted.entry(k.clone()).or_insert(0) += v;
                }
                for (k, &v) in loot_currency {
                    *out.currency_looted.entry(k.clone()).or_insert(0) += v;
                }
                for (k, &v) in &drawn.xp_gained {
                    *out.xp_gained.entry(k.clone()).or_insert(0.0) += v;
                }
                if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                    b.elapsed_hours += (drawn.elapsed_ticks as f64) / (TICKS_PER_SECOND * 3600.0);
                }

                if !drawn.survived {
                    super::food::deposit_loot_items(
                        catalog,
                        &reusable_runes,
                        &mut session,
                        loot_items,
                    );
                    if !drawn.items_lost_on_death.is_empty() {
                        propagate_slayer_death_equipment_loss(
                            catalog,
                            &mut session,
                            &mut default_combat_loadout,
                            &assigned_enemy_id,
                            using_enemy_override,
                            &drawn.items_lost_on_death,
                        );
                        sl_stats_dirty_from_loss = true;
                        cached_master_stats = None;
                        kill_stats_cache.clear();
                    }
                    out.deaths += 1;
                    if drawn.food_exhaustion_death {
                        out.food_exhaustion_deaths += 1;
                    }
                    if drawn.lethal_oneshot_death {
                        out.lethal_oneshot_warning = true;
                        out.inherent_lethal_oneshot_warning = true;
                        out.lethal_oneshot_deaths += 1;
                    }
                    if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                        b.deaths += 1;
                    }
                    if cfg.stop_on_death {
                        out.stop_reason = CombatStopReason::PlayerDied;
                        aborted_trial = true;
                        break;
                    }
                    continue;
                }
                if drawn.stalled_cannot_attack {
                    super::food::deposit_loot_items(
                        catalog,
                        &reusable_runes,
                        &mut session,
                        loot_items,
                    );
                    out.stop_reason = CombatStopReason::CannotAttackDepleted;
                    aborted_trial = true;
                    break;
                }
                if drawn.kills == 0 {
                    super::food::deposit_loot_items(
                        catalog,
                        &reusable_runes,
                        &mut session,
                        loot_items,
                    );
                    continue;
                }

                record_slayer_kill_reward_requirements(
                    &active_snap,
                    &mut out.required_items,
                    &mut out.required_prayer_points,
                    &consumed_by_item,
                    out.prayer_points_consumed,
                    &mut out.food_required_by_item,
                    &out.food_consumed_by_item,
                    &prior_food_loot,
                );
                let cur_sl_levels =
                    super::cache::CombatLevelBracket::from_profile(&session.profile);
                let cur_style_stance = (
                    active_snap.player_style.clone(),
                    active_snap.player_stance.clone(),
                );
                if session.base_loadout != last_sl_loadout
                    || sl_stats_dirty_from_loss
                    || session.mask != last_sl_mask
                    || session.active_astrology_bonus_event != last_sl_astro
                    || session.active_rare_bonus_event != last_sl_rare
                    || cur_sl_levels != last_sl_levels
                    || cur_style_stance != last_sl_style_stance
                {
                    session.flush_profile_stocks();
                    kill_sl_stats = compute_slayer_kill_reward_stats(
                        catalog,
                        &session.profile,
                        &session.base_loadout,
                        &session.mask,
                        master,
                        &assigned_enemy_id,
                        &assigned_area_id,
                        &active_snap.player_style,
                        &active_snap.player_stance,
                        &task_cfg,
                    );
                    last_sl_loadout = session.base_loadout.clone();
                    sl_stats_dirty_from_loss = false;
                    last_sl_mask = session.mask.clone();
                    last_sl_astro = session.active_astrology_bonus_event.clone();
                    last_sl_rare = session.active_rare_bonus_event.clone();
                    last_sl_levels = cur_sl_levels;
                    last_sl_style_stance = cur_style_stance;
                }

                out.total_kills += 1;
                let (step, total_sl_xp, total_coins) = kill_sl_stats.roll(enemy_base_hp, rng);
                task_progress += step;

                slayer_coins_balance += total_coins as i64;
                out.slayer_coins_gross += total_coins;
                out.slayer_xp_gained += total_sl_xp;
                *out.xp_gained
                    .entry("MelvorBase:Slayer".to_string())
                    .or_insert(0.0) += total_sl_xp;
                session.award_skill_xp("MelvorBase:Slayer", total_sl_xp, &task_cfg);

                if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                    b.kills += 1;
                    b.slayer_xp += total_sl_xp;
                    b.slayer_coins_gross += total_coins;
                }

                super::food::deposit_loot_items(catalog, &reusable_runes, &mut session, loot_items);

                if task_progress >= task_length {
                    task_completed = true;
                }
                continue;
            } else {
                let (s, fresh_snap) = run_enemy_encounter(
                    catalog,
                    &mut session,
                    enemy,
                    Some(&assigned_area_id),
                    false,
                    true,
                    &task_cfg,
                    remaining_ticks,
                    rng,
                );
                active_snap = fresh_snap;
                Some(s)
            };
            let mut sample = cached_drawn.unwrap();
            let emptied = super::food::settle_costs(
                &mut session,
                &mut sample,
                &mut out.items_looted,
                &mut out.food_from_loot,
            );
            super::food::settle_rune_costs(
                catalog,
                &reusable_runes,
                &mut sample,
                &mut out.items_looted,
                &mut out.runes_from_loot,
            );
            out.food_exhausted |= emptied || sample.food_exhaustion_death;

            let prior_food_loot = active_snap
                .configured_supplies
                .food
                .as_ref()
                .filter(|f| f.has_passive_bonuses && f.affects_slayer_kill_rewards)
                .and_then(|f| {
                    out.items_looted
                        .get(&f.item_id)
                        .copied()
                        .filter(|&n| n > 0)
                        .map(|n| BTreeMap::from([(f.item_id.clone(), n)]))
                })
                .unwrap_or_default();
            record_slayer_encounter_accounting(
                catalog,
                &session,
                active_snap.player_ammo_item_id.as_deref(),
                &sample,
                &assigned_enemy_id,
                &mut out,
                &mut consumed_by_item,
            );

            if !sample.survived {
                super::food::deposit_loot(catalog, &reusable_runes, &mut session, &sample);
                if !sample.items_lost_on_death.is_empty() {
                    propagate_slayer_death_equipment_loss(
                        catalog,
                        &mut session,
                        &mut default_combat_loadout,
                        &assigned_enemy_id,
                        using_enemy_override,
                        &sample.items_lost_on_death,
                    );
                    sl_stats_dirty_from_loss = true;
                    cached_master_stats = None;
                    kill_stats_cache.clear();
                }
                out.deaths += 1;
                if sample.food_exhaustion_death {
                    out.food_exhaustion_deaths += 1;
                }
                if sample.lethal_oneshot_death {
                    out.lethal_oneshot_warning = true;
                    out.inherent_lethal_oneshot_warning = true;
                    out.lethal_oneshot_deaths += 1;
                }
                if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                    b.deaths += 1;
                }
                if cfg.stop_on_death {
                    out.stop_reason = CombatStopReason::PlayerDied;
                    aborted_trial = true;
                    break;
                }
                continue;
            }
            if sample.stalled_cannot_attack {
                super::food::deposit_loot(catalog, &reusable_runes, &mut session, &sample);
                out.stop_reason = CombatStopReason::CannotAttackDepleted;
                aborted_trial = true;
                break;
            }
            if sample.kills == 0 {
                super::food::deposit_loot(catalog, &reusable_runes, &mut session, &sample);
                // Duration cap hit mid-fight
                continue;
            }

            // Recompute per-kill Slayer reward stats if mask, active bonus events, combat levels,
            // or active player style/stance changed mid-task!
            record_slayer_kill_reward_requirements(
                &active_snap,
                &mut out.required_items,
                &mut out.required_prayer_points,
                &consumed_by_item,
                out.prayer_points_consumed,
                &mut out.food_required_by_item,
                &out.food_consumed_by_item,
                &prior_food_loot,
            );
            let cur_sl_levels = super::cache::CombatLevelBracket::from_profile(&session.profile);
            let cur_style_stance = (
                active_snap.player_style.clone(),
                active_snap.player_stance.clone(),
            );
            if session.base_loadout != last_sl_loadout
                || sl_stats_dirty_from_loss
                || session.mask != last_sl_mask
                || session.active_astrology_bonus_event != last_sl_astro
                || session.active_rare_bonus_event != last_sl_rare
                || cur_sl_levels != last_sl_levels
                || cur_style_stance != last_sl_style_stance
            {
                session.flush_profile_stocks();
                kill_sl_stats = compute_slayer_kill_reward_stats(
                    catalog,
                    &session.profile,
                    &session.base_loadout,
                    &session.mask,
                    master,
                    &assigned_enemy_id,
                    &assigned_area_id,
                    &active_snap.player_style,
                    &active_snap.player_stance,
                    &task_cfg,
                );
                last_sl_loadout = session.base_loadout.clone();
                sl_stats_dirty_from_loss = false;
                last_sl_mask = session.mask.clone();
                last_sl_astro = session.active_astrology_bonus_event.clone();
                last_sl_rare = session.active_rare_bonus_event.clone();
                last_sl_levels = cur_sl_levels;
                last_sl_style_stance = cur_style_stance;
            }

            // Kill succeeded -> ProgressTask()
            out.total_kills += 1;
            let (step, total_sl_xp, total_coins) = kill_sl_stats.roll(enemy_base_hp, rng);
            task_progress += step;

            slayer_coins_balance += total_coins as i64;
            out.slayer_coins_gross += total_coins;
            out.slayer_xp_gained += total_sl_xp;
            *out.xp_gained
                .entry("MelvorBase:Slayer".to_string())
                .or_insert(0.0) += total_sl_xp;
            session.award_skill_xp("MelvorBase:Slayer", total_sl_xp, &task_cfg);

            if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                b.kills += 1;
                b.slayer_xp += total_sl_xp;
                b.slayer_coins_gross += total_coins;
            }

            // Deposit this kill's food loot after kill-reward stats so Kill 1's own
            // reward calculation stays consistent with `prior_food_loot`.
            super::food::deposit_loot(catalog, &reusable_runes, &mut session, &sample);

            if task_progress >= task_length {
                task_completed = true;
            }
        }

        if !cfg.fresh_slayer_tasks {
            out.slayer_task_update = Some(super::SlayerTaskUpdate {
                master_id: master_id.to_owned(),
                pending_assignment: false,
                enemy_id: (!task_completed).then(|| assigned_enemy_id.clone()),
                length: if task_completed {
                    0
                } else {
                    task_length.min(u64::from(u32::MAX)) as u32
                },
                progress: if task_completed {
                    0
                } else {
                    task_progress.min(u64::from(u32::MAX)) as u32
                },
                extended: !task_completed && extended,
            });
        }
        if task_completed {
            out.tasks_completed += 1;
            if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                b.tasks_completed += 1;
            }
            // Per DLL `ActiveSlayerMaster.ProgressTask`: `SetNewTask` runs on completion, then
            // `AutoSlayerEnabled` gates automatic navigation. When unattended (`enforce_auto_slayer`)
            // and `auto_slayer` is off, stay fighting the current enemy until check-in unless the
            // newly assigned task happens to roll the same enemy again.
            if cfg.enforce_auto_slayer && !master_cfg.auto_slayer && !aborted_trial {
                session.flush_profile_stocks();
                let next_task = next_assignment(catalog, &session, master, &task_cfg, rng);
                let same_enemy = next_task.enemy_id.as_deref() == Some(assigned_enemy_id.as_str());
                let next_len = u64::from(next_task.length.max(1));
                if !cfg.fresh_slayer_tasks {
                    // Persist the sampled next assignment immediately (including pending status)
                    // so stopping at the exact completion boundary never discards and rerolls it.
                    out.slayer_task_update = Some(next_task);
                }
                if same_enemy {
                    // Carry the exact rolled assignment (enemy + length) forward so the outer
                    // loop never discards and rerolls it.
                    carried_task = Some((
                        assigned_enemy_id.clone(),
                        assigned_area_id.clone(),
                        next_len,
                    ));
                } else {
                    let mut off_task_cfg = task_cfg.clone();
                    off_task_cfg.fighting_slayer_task = false;
                    off_task_cfg.slayer_master_id = None;
                    loop {
                        if cfg.cancelled() {
                            out.stop_reason = CombatStopReason::Cancelled;
                            aborted_trial = true;
                            break;
                        }
                        if let Some(reason) = check_slayer_stop(
                            &stop,
                            &out,
                            &session,
                            &master.reward_currency,
                            max_ticks_cap,
                        ) {
                            out.stop_reason = reason;
                            aborted_trial = true;
                            break;
                        }
                        let remaining_ticks = Some(
                            duration_target_ticks
                                .map_or(max_ticks_cap, |t| t.min(max_ticks_cap))
                                .saturating_sub(out.elapsed_ticks),
                        );
                        let (mut sample, snap) = run_enemy_encounter(
                            catalog,
                            &mut session,
                            enemy,
                            Some(&assigned_area_id),
                            false,
                            true,
                            &off_task_cfg,
                            remaining_ticks,
                            rng,
                        );
                        let emptied = super::food::settle_costs(
                            &mut session,
                            &mut sample,
                            &mut out.items_looted,
                            &mut out.food_from_loot,
                        );
                        super::food::settle_rune_costs(
                            catalog,
                            &reusable_runes,
                            &mut sample,
                            &mut out.items_looted,
                            &mut out.runes_from_loot,
                        );
                        out.food_exhausted |= emptied || sample.food_exhaustion_death;
                        record_slayer_encounter_accounting(
                            catalog,
                            &session,
                            snap.player_ammo_item_id.as_deref(),
                            &sample,
                            &assigned_enemy_id,
                            &mut out,
                            &mut consumed_by_item,
                        );
                        super::food::deposit_loot(catalog, &reusable_runes, &mut session, &sample);
                        if sample.kills > 0 {
                            out.total_kills += sample.kills;
                            if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                                b.kills += sample.kills;
                            }
                        }
                        if !sample.survived {
                            out.deaths += 1;
                            if sample.food_exhaustion_death {
                                out.food_exhaustion_deaths += 1;
                            }
                            if sample.lethal_oneshot_death {
                                out.lethal_oneshot_warning = true;
                                out.inherent_lethal_oneshot_warning = true;
                                out.lethal_oneshot_deaths += 1;
                            }
                            if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                                b.deaths += 1;
                            }
                            if cfg.stop_on_death {
                                out.stop_reason = CombatStopReason::PlayerDied;
                                aborted_trial = true;
                                break;
                            }
                        }
                        if sample.stalled_cannot_attack {
                            out.stop_reason = CombatStopReason::CannotAttackDepleted;
                            aborted_trial = true;
                            break;
                        }
                    }
                }
            }
        }

        if aborted_trial {
            break;
        }
    }

    // SetNewTask fires at completion, even if this order ends on that
    // kill. Reserve the result without charging any future player action.
    if out
        .slayer_task_update
        .as_ref()
        .is_some_and(|task| task.enemy_id.is_none())
    {
        session.flush_profile_stocks();
        out.slayer_task_update = Some(next_assignment(catalog, &session, master, &task_cfg, rng));
    }

    // Finalize rates & totals
    out.elapsed_hours = (out.elapsed_ticks as f64) / (TICKS_PER_SECOND * 3600.0);
    out.slayer_coins_net = out.slayer_coins_gross as i64
        - out.slayer_coins_spent_rerolls as i64
        - out.slayer_coins_spent_extensions as i64;
    out.final_slayer_coins = slayer_coins_balance;

    out.restore_food_totals();
    out.food_required = out.food_required_by_item.values().sum();
    if out.elapsed_hours > 0.0 {
        out.kills_per_hr = (out.total_kills as f64) / out.elapsed_hours;
        out.slayer_xp_per_hr = out.slayer_xp_gained / out.elapsed_hours;
        out.slayer_coins_per_hr = (out.slayer_coins_net as f64) / out.elapsed_hours;
        out.auto_eat_triggers_per_hr = (out.auto_eat_triggers as f64) / out.elapsed_hours;
        out.food_per_hr = (out.food_consumed as f64) / out.elapsed_hours;
        out.prayer_points_per_hr = (out.prayer_points_consumed as f64) / out.elapsed_hours;
    }
    if out.encounters_attempted > 0 {
        out.death_probability = (out.deaths as f64) / (out.encounters_attempted as f64);
    }
    for (sid, prog) in &session.profile.skills {
        out.final_skill_levels.insert(sid.clone(), prog.level);
    }
    if let Some(debits) = debits {
        for (id, &qty) in &out.finite_item_debits {
            if qty > 0 {
                debits.insert(id.clone(), qty);
            }
        }
        if out.finite_prayer_points_consumed > 0 {
            debits.insert(
                "MelvorBase:PrayerPoints".to_owned(),
                out.finite_prayer_points_consumed,
            );
        }
    }
    out.bonus_updates = crate::skills::events::charges(
        profile,
        "MelvorBase:Combat",
        out.elapsed_ticks,
        session.active_astrology_bonus_event.as_ref(),
    );
    out.final_hp = session
        .hp_initialized
        .then_some(session.auto_eat.current_hp);
    out.milestones = session.milestones;
    if let Some(mut tracker) = session.guild {
        out.mastery_risk = tracker.risk.take();
        out.mastery_increments = tracker.finish();
    }

    // Also record gross slayer reward currency in currency_looted
    if out.slayer_coins_gross > 0 {
        *out.currency_looted
            .entry(master.reward_currency.clone())
            .or_insert(0) += out.slayer_coins_gross;
    }

    out
}

fn propagate_slayer_death_equipment_loss(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    default_combat_loadout: &mut SkillLoadout,
    assigned_enemy_id: &str,
    using_enemy_override: bool,
    items_lost_on_death: &BTreeMap<String, u64>,
) {
    if items_lost_on_death.is_empty() {
        return;
    }
    if using_enemy_override {
        if let Some(ov) = session
            .profile
            .slayer_preferences
            .enemy_loadouts
            .get_mut(assigned_enemy_id)
        {
            ov.equipment = session.base_loadout.equipment.clone();
        }
    } else {
        default_combat_loadout.equipment = session.base_loadout.equipment.clone();
    }
    let lost_non_qty: Vec<&str> = items_lost_on_death
        .keys()
        .filter(|item_id| {
            catalog
                .items
                .get(item_id.as_str())
                .and_then(|it| it.capabilities.equipment.as_ref())
                .is_none_or(|eq| !eq.can_equip_quantity)
                && !session
                    .base_loadout
                    .equipment
                    .values()
                    .any(|eq_id| eq_id == *item_id)
        })
        .map(String::as_str)
        .collect();
    if !lost_non_qty.is_empty() {
        if using_enemy_override {
            default_combat_loadout
                .equipment
                .retain(|_, id| !lost_non_qty.contains(&id.as_str()));
        }
        for (eid, ov) in &mut session.profile.slayer_preferences.enemy_loadouts {
            if using_enemy_override && eid == assigned_enemy_id {
                continue;
            }
            ov.equipment
                .retain(|_, id| !lost_non_qty.contains(&id.as_str()));
        }
    }
    if !using_enemy_override {
        session.profile.skill_loadouts.insert(
            "MelvorBase:Combat".to_string(),
            default_combat_loadout.clone(),
        );
    }
}

fn switch_session_loadout(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    new_loadout: &SkillLoadout,
    cfg: &CombatSimConfig,
) {
    if &session.base_loadout == new_loadout {
        return;
    }
    // Persist current food remaining into authoritative `item_stocks` before switching away
    if let Some(old_food_id) = session
        .base_loadout
        .food
        .as_ref()
        .filter(|f| f.enabled && f.depletion_mode == DepletionMode::Deplete)
        .map(|f| f.item_id.clone())
    {
        session.sync_pool_stock(&old_food_id, session.auto_eat.food_remaining);
    }

    // Seed any explicit quantity_overrides on the new loadout AT MOST ONCE per session
    if let Some(f) = &new_loadout.food {
        session.seed_override_stock_once(f);
    }
    if let Some(a) = &new_loadout.ammo {
        session.seed_override_stock_once(a);
    }
    if let Some(p) = &new_loadout.potion {
        session.seed_override_stock_once(p);
    }
    for c in new_loadout.extra_consumables.values() {
        session.seed_override_stock_once(c);
    }

    session.base_loadout = new_loadout.clone();
    session
        .profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), new_loadout.clone());
    session.auto_eat.food_remaining = new_loadout
        .food
        .as_ref()
        .map_or(0, |f| session.stock_of(&f.item_id));
    session.flush_profile_stocks();
    session.mask = ActiveConsumableMask::initial_from_stocks(
        catalog,
        &session.profile,
        new_loadout,
        &session.item_stocks,
        session.prayer_points_remaining,
        cfg,
    );
    session.imbuement_activation_checked = false;
    session.invalidate_snapshots();
}

fn record_slayer_encounter_accounting(
    catalog: &GameCatalog,
    session: &CombatSessionState,
    snap_ammo_id: Option<&str>,
    sample: &EncounterSample,
    enemy_id: &str,
    out: &mut SlayerTaskOutcome,
    consumed_by_item: &mut BTreeMap<String, u64>,
) {
    // Track exact external `Deplete`-mode debits under the active encounter kit
    // so mixed `Deplete`/`Infinite` Slayer loadouts never corrupt stock ledgers.
    if sample.food_consumed > 0
        && let Some(food) = session
            .base_loadout
            .food
            .as_ref()
            .filter(|f| f.enabled && f.depletion_mode == DepletionMode::Deplete)
    {
        *out.finite_item_debits
            .entry(food.item_id.clone())
            .or_default() += sample.food_consumed;
    }
    if sample.ammo_consumed > 0
        && let Some(ammo_id) = snap_ammo_id
            .map(str::to_owned)
            .or_else(|| super::resolved_loadout_ammo_id(catalog, &session.base_loadout))
        && super::resolved_loadout_ammo_depletes(catalog, &session.base_loadout, &ammo_id)
    {
        *out.finite_item_debits.entry(ammo_id).or_default() += sample.ammo_consumed;
    }
    if session.base_loadout.rune_depletion_mode == DepletionMode::Deplete {
        for (k, &v) in &sample.runes_consumed {
            if v > 0 {
                *out.finite_item_debits.entry(k.clone()).or_default() += v;
            }
        }
    }
    for (k, &v) in &sample.consumables_consumed {
        if v == 0 {
            continue;
        }
        let mode = session
            .base_loadout
            .potion
            .as_ref()
            .filter(|p| p.enabled && p.item_id == *k)
            .map(|p| p.depletion_mode)
            .or_else(|| {
                session
                    .base_loadout
                    .extra_consumables
                    .values()
                    .find(|c| c.enabled && c.item_id == *k)
                    .map(|c| c.depletion_mode)
            })
            .unwrap_or(DepletionMode::Deplete);
        if mode == DepletionMode::Deplete {
            *out.finite_item_debits.entry(k.clone()).or_default() += v;
        }
    }
    if session.base_loadout.prayer_depletion_mode == DepletionMode::Deplete {
        out.finite_prayer_points_consumed = out
            .finite_prayer_points_consumed
            .saturating_add(sample.prayer_points_consumed);
    }

    crate::stock::add(&mut out.effects_applied, &sample.effects_applied);
    out.encounters_attempted += 1;
    out.player_attacks_performed += sample.player_attacks_performed;
    out.elapsed_ticks += sample.elapsed_ticks;
    out.lethal_oneshot_warning |= sample.lethal_oneshot_warning;
    out.inherent_lethal_oneshot_warning |= sample.inherent_lethal_oneshot_warning;
    out.auto_eat_triggers += sample.auto_eat_triggers;
    out.food_eaten += sample.food_eaten;
    out.food_consumed += sample.food_consumed;
    if (sample.food_required > 0 || sample.food_consumed > 0)
        && let Some(food_id) = session
            .base_loadout
            .food
            .as_ref()
            .filter(|f| f.enabled)
            .map(|f| f.item_id.as_str())
    {
        let prior = out.food_consumed_by_item.get(food_id).copied().unwrap_or(0);
        let peak = out
            .food_required_by_item
            .entry(food_id.to_string())
            .or_default();
        *peak = (*peak).max(prior.saturating_add(sample.food_required));
        if sample.food_consumed > 0 {
            out.food_consumed_by_item
                .insert(food_id.to_string(), prior + sample.food_consumed);
        }
    }
    for (k, &peak) in &sample.required_items {
        let prior = consumed_by_item.get(k).copied().unwrap_or(0);
        let entry = out.required_items.entry(k.clone()).or_default();
        *entry = (*entry).max(prior.saturating_add(peak));
    }
    for (k, &qty) in &sample.items_consumed {
        *consumed_by_item.entry(k.clone()).or_insert(0) += qty;
    }
    out.required_prayer_points = out.required_prayer_points.max(
        out.prayer_points_consumed
            .saturating_add(sample.required_prayer_points),
    );
    out.prayer_points_consumed += sample.prayer_points_consumed;
    out.ammo_consumed += sample.ammo_consumed;
    if sample.ammo_consumed > 0
        && let Some(ammo_id) = snap_ammo_id
            .map(str::to_owned)
            .or_else(|| super::resolved_loadout_ammo_id(catalog, &session.base_loadout))
    {
        *out.ammo_consumed_by_item.entry(ammo_id).or_insert(0) += sample.ammo_consumed;
    }
    for (k, &v) in &sample.runes_consumed {
        *out.runes_consumed.entry(k.clone()).or_insert(0) += v;
    }
    for (k, &v) in &sample.consumables_consumed {
        *out.consumables_consumed.entry(k.clone()).or_insert(0) += v;
    }
    for (k, &v) in &sample.items_looted {
        *out.items_looted.entry(k.clone()).or_insert(0) += v;
    }
    for (k, &v) in &sample.currency_looted {
        *out.currency_looted.entry(k.clone()).or_insert(0) += v;
    }
    for (k, &v) in &sample.items_lost_on_death {
        if v > 0 {
            *out.items_lost_on_death.entry(k.clone()).or_default() += v;
        }
    }
    for (k, &v) in &sample.xp_gained {
        *out.xp_gained.entry(k.clone()).or_insert(0.0) += v;
    }
    if let Some(b) = out.per_enemy.get_mut(enemy_id) {
        b.elapsed_hours += (sample.elapsed_ticks as f64) / (TICKS_PER_SECOND * 3600.0);
    }
}

fn check_slayer_stop(
    stop: &SlayerStopCondition,
    out: &SlayerTaskOutcome,
    session: &CombatSessionState,
    reward_currency: &str,
    max_ticks_cap: u64,
) -> Option<CombatStopReason> {
    if session.guild_done() {
        return Some(CombatStopReason::MasteryReached);
    }
    if session.level_goal_reached {
        return Some(CombatStopReason::TargetLevelReached);
    }
    if out.elapsed_ticks >= max_ticks_cap {
        return Some(CombatStopReason::MaxDurationSafetyCap);
    }
    match stop {
        SlayerStopCondition::DurationHours(h) => {
            let target_ticks = super::duration_hours_to_ticks(*h);
            if out.elapsed_ticks >= target_ticks {
                Some(CombatStopReason::DurationReached)
            } else {
                None
            }
        }
        SlayerStopCondition::Tasks(t) => {
            if out.tasks_completed >= *t {
                Some(CombatStopReason::TasksReached)
            } else {
                None
            }
        }
        SlayerStopCondition::Kills(k) => {
            if out.total_kills >= *k {
                Some(CombatStopReason::KillsReached)
            } else {
                None
            }
        }
        SlayerStopCondition::TargetItemQty { item_id, quantity } => {
            if out.items_looted.get(item_id).copied().unwrap_or(0) >= *quantity {
                Some(CombatStopReason::TargetItemReached)
            } else {
                None
            }
        }
        SlayerStopCondition::TargetCurrencyQty {
            currency_id,
            quantity,
        } => {
            let earned = if crate::chain::is_gp_currency(currency_id) {
                out.currency_looted
                    .iter()
                    .filter(|(k, _)| crate::chain::is_gp_currency(k))
                    .map(|(_, &v)| v)
                    .sum::<u64>()
            } else {
                out.currency_looted.get(currency_id).copied().unwrap_or(0)
            };
            let matches_reward = currency_id == reward_currency
                || (crate::chain::is_gp_currency(currency_id)
                    && crate::chain::is_gp_currency(reward_currency));
            if matches_reward {
                let net_slayer = i128::from(out.slayer_coins_gross)
                    - i128::from(out.slayer_coins_spent_rerolls)
                    - i128::from(out.slayer_coins_spent_extensions);
                if i128::from(earned) + net_slayer >= i128::from(*quantity) {
                    return Some(CombatStopReason::TargetCoinsReached);
                }
                return None;
            }
            if earned >= *quantity {
                Some(CombatStopReason::TargetCoinsReached)
            } else {
                None
            }
        }
        SlayerStopCondition::TargetSlayerCoins(c) => {
            let net = i128::from(out.slayer_coins_gross)
                - i128::from(out.slayer_coins_spent_rerolls)
                - i128::from(out.slayer_coins_spent_extensions);
            if net >= i128::from(*c) {
                Some(CombatStopReason::TargetCoinsReached)
            } else {
                None
            }
        }
        SlayerStopCondition::MasteryTasks(_)
        | SlayerStopCondition::TargetSlayerLevel(_)
        | SlayerStopCondition::TargetSkillLevel { .. } => None,
    }
}
