use std::collections::BTreeMap;

use mi2_data::{Dungeon, DungeonWave, GameCatalog};
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::combat::slayer::MatchingTask;
use crate::combat::tick::{
    CombatSessionState, EncounterSample, FightStaticSnapshot, run_enemy_encounter,
};
use crate::combat::{CombatSimConfig, CombatTrialOutcome};
use crate::skills::next_double;

/// Rolls one enemy ID from a weighted [`DungeonWave`].
pub fn roll_wave_enemy<'a>(wave: &'a DungeonWave, rng: &mut Xoshiro256PlusPlus) -> Option<&'a str> {
    if wave.enemies.is_empty() {
        return None;
    }
    if wave.enemies.len() == 1 {
        return Some(wave.enemies[0].enemy_id.as_str());
    }
    let mut total = 0.0;
    let mut first_positive: Option<&'a str> = None;
    let mut last_positive: Option<&'a str> = None;
    for we in &wave.enemies {
        let w = we.weight;
        if w.is_finite() && w > 0.0 {
            total += w;
            if first_positive.is_none() {
                first_positive = Some(we.enemy_id.as_str());
            }
            last_positive = Some(we.enemy_id.as_str());
        }
    }
    let (Some(first_pos), Some(fallback)) = (first_positive, last_positive) else {
        return Some(wave.enemies[0].enemy_id.as_str());
    };
    if !total.is_finite() || total <= 0.0 {
        return Some(first_pos);
    }
    let mut r = next_double(rng) * total;
    for we in &wave.enemies {
        let w = we.weight;
        if !(w.is_finite() && w > 0.0) {
            continue;
        }
        if r < w {
            return Some(we.enemy_id.as_str());
        }
        r -= w;
    }
    Some(fallback)
}

/// Runs a complete sequential Dungeon clear (`dungeon.waves` in fight order), enforcing
/// `Dungeon.EnemiesDropLoot == false`, applying `dungeon.darkness` / `dungeon.passives` /
/// `dungeon.effect`, and rolling `dungeon.rewards` completion chests upon defeating the
/// final wave enemy.
///
/// If `max_kills_remaining` is `Some(k)` (e.g. `CombatStopCondition::Kills`), stops once
/// `k` dungeon enemies have been killed (awarding completion chest only if the final wave
/// was completed).
#[allow(clippy::too_many_arguments)]
pub fn run_dungeon_clear(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    dungeon: &Dungeon,
    cfg: &CombatSimConfig,
    max_ticks_budget: Option<u64>,
    max_kills_remaining: Option<u64>,
    rng: &mut Xoshiro256PlusPlus,
) -> (EncounterSample, Option<FightStaticSnapshot>) {
    let mut dummy_out = CombatTrialOutcome::default();
    let empty_consumed = BTreeMap::new();
    run_dungeon_clear_with_tasks(
        catalog,
        session,
        dungeon,
        cfg,
        max_ticks_budget,
        max_kills_remaining,
        None,
        &mut [],
        &mut dummy_out,
        &empty_consumed,
        None,
        rng,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_dungeon_clear_with_tasks(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    dungeon: &Dungeon,
    cfg: &CombatSimConfig,
    max_ticks_budget: Option<u64>,
    max_kills_remaining: Option<u64>,
    target_currency: Option<(&str, u64)>,
    assignments: &mut [MatchingTask<'_>],
    out: &mut CombatTrialOutcome,
    consumed_by_item: &BTreeMap<String, u64>,
    prior_loot: Option<&BTreeMap<String, u64>>,
    rng: &mut Xoshiro256PlusPlus,
) -> (EncounterSample, Option<FightStaticSnapshot>) {
    let mut agg = EncounterSample {
        survived: true,
        ..EncounterSample::default()
    };
    let mut last_snap: Option<FightStaticSnapshot> = None;
    let mut ticks_used: u64 = 0;
    let mut kills_done: u64 = 0;

    let total_wave_enemies: u64 = dungeon.waves.iter().map(|w| u64::from(w.count)).sum();
    if total_wave_enemies == 0 {
        return (agg, None);
    }

    for wave in &dungeon.waves {
        for _ in 0..wave.count {
            if cfg.cancelled() || session.level_goal_reached || session.guild_done() {
                return (agg, last_snap);
            }
            if let Some(k_cap) = max_kills_remaining
                && kills_done >= k_cap
            {
                return (agg, last_snap);
            }
            let remaining_ticks = max_ticks_budget.map(|b| b.saturating_sub(ticks_used));
            if remaining_ticks == Some(0) {
                return (agg, last_snap);
            }

            let Some(enemy_id) = roll_wave_enemy(wave, rng) else {
                continue;
            };
            let Some(enemy) = catalog.enemies.get(enemy_id) else {
                continue;
            };

            let matching_idx = assignments.iter().position(|t| t.matches_enemy(enemy_id));
            let wave_cfg = matching_idx.map_or(cfg, |i| assignments[i].config());

            // Dungeon enemies NEVER drop individual loot (`Dungeon.EnemiesDropLoot == false`),
            // but per DLL `ActiveSlayerMaster.EnemyKilledHandler` they DO progress active Slayer
            // tasks and receive `FightingSlayerTaskCondition` modifiers.
            let (wave_sample, snap) = run_enemy_encounter(
                catalog,
                session,
                enemy,
                Some(&dungeon.id),
                true,
                false,
                wave_cfg,
                remaining_ticks,
                rng,
            );
            ticks_used += wave_sample.elapsed_ticks;
            merge_wave_sample(&mut agg, &wave_sample);
            if wave_sample.kills > 0 {
                *agg.dungeon_enemy_kills.entry(enemy_id.into()).or_default() += wave_sample.kills;
                if let Some(i) = matching_idx {
                    let mut eff_prior_loot = prior_loot.cloned().unwrap_or_default();
                    let mut eff_food_consumed_by_item = out.food_consumed_by_item.clone();
                    let mut eff_consumed = consumed_by_item.clone();
                    for (k, &v) in &agg.items_consumed {
                        *eff_consumed.entry(k.clone()).or_default() += v;
                    }
                    if agg.food_consumed > 0
                        && let Some(food) = session.base_loadout.food.as_ref().filter(|f| f.enabled)
                    {
                        let id = &food.item_id;
                        let available = eff_prior_loot.get(id).copied().unwrap_or(0);
                        let used = agg.food_consumed.min(available);
                        if used > 0 {
                            if let Some(n) = eff_prior_loot.get_mut(id) {
                                *n -= used;
                                if *n == 0 {
                                    eff_prior_loot.remove(id);
                                }
                            }
                            if let Some(c) = eff_consumed.get_mut(id) {
                                *c = c.saturating_sub(used);
                                if *c == 0 {
                                    eff_consumed.remove(id);
                                }
                            }
                        }
                        let net_food = agg.food_consumed - used;
                        if net_food > 0 {
                            *eff_food_consumed_by_item.entry(id.clone()).or_default() += net_food;
                        }
                    }
                    let eff_prayer = out
                        .prayer_points_consumed
                        .saturating_add(agg.prayer_points_consumed);
                    assignments[i].credit(
                        catalog,
                        session,
                        enemy,
                        &dungeon.id,
                        &snap,
                        out,
                        &eff_consumed,
                        eff_prayer,
                        &eff_food_consumed_by_item,
                        &eff_prior_loot,
                        rng,
                    );
                }
            }
            last_snap = Some(snap);

            if !wave_sample.survived {
                agg.survived = false;
                agg.lethal_oneshot_death = wave_sample.lethal_oneshot_death;
                agg.food_exhaustion_death = wave_sample.food_exhaustion_death;
                return (agg, last_snap);
            }
            if wave_sample.stalled_cannot_attack {
                agg.stalled_cannot_attack = true;
                return (agg, last_snap);
            }
            if wave_sample.kills == 0 {
                // Hit tick budget mid-fight
                return (agg, last_snap);
            }
            kills_done += wave_sample.kills;
            // Only return early on `target_currency` before the final wave boss; defeating the
            // final wave must still grant `dungeon_clears = 1` and roll the completion chest.
            if kills_done < total_wave_enemies
                && let Some((cid, target_qty)) = target_currency
            {
                let earned = if crate::chain::is_gp_currency(cid) {
                    out.currency_looted
                        .iter()
                        .filter(|(k, _)| crate::chain::is_gp_currency(k))
                        .map(|(_, &v)| v)
                        .sum::<u64>()
                } else {
                    out.currency_looted.get(cid).copied().unwrap_or(0)
                };
                if earned >= target_qty {
                    return (agg, last_snap);
                }
            }
        }
    }

    // All waves defeated -> DungeonCompleted! Roll completion chest (`dungeon.rewards`).
    if kills_done == total_wave_enemies {
        agg.dungeon_clears = 1;
        if let Some(snap) = &last_snap {
            agg.loot_chances = Some([
                snap.player_loot_item_double,
                snap.player_loot_buriable_double,
                snap.player_loot_currency_double,
            ]);
            agg.roll_loot(catalog, &dungeon.rewards, &mut session.bank, rng);
        }
    }

    (agg, last_snap)
}

fn merge_wave_sample(dst: &mut EncounterSample, src: &EncounterSample) {
    if dst.starting_hp.is_none() {
        dst.starting_hp = src.starting_hp;
    }
    dst.elapsed_ticks += src.elapsed_ticks;
    dst.lethal_oneshot_warning |= src.lethal_oneshot_warning;
    dst.inherent_lethal_oneshot_warning |= src.inherent_lethal_oneshot_warning;
    dst.kills += src.kills;
    dst.auto_eat_triggers += src.auto_eat_triggers;
    dst.food_eaten += src.food_eaten;
    dst.food_required = dst
        .food_required
        .max(dst.food_consumed.saturating_add(src.food_required));
    dst.food_consumed += src.food_consumed;
    dst.required_prayer_points = dst.required_prayer_points.max(
        dst.prayer_points_consumed
            .saturating_add(src.required_prayer_points),
    );
    dst.prayer_points_consumed += src.prayer_points_consumed;
    for (k, &peak) in &src.required_items {
        let prior = dst.item_consumed(k);
        let entry = dst.required_items.entry(k.clone()).or_default();
        *entry = (*entry).max(prior.saturating_add(peak));
    }
    for (k, &qty) in &src.items_consumed {
        dst.record_item_consumed(k, qty);
    }
    for (k, &v) in &src.runes_consumed {
        *dst.runes_consumed.entry(k.clone()).or_insert(0) += v;
    }
    dst.ammo_consumed += src.ammo_consumed;
    for (k, &v) in &src.consumables_consumed {
        *dst.consumables_consumed.entry(k.clone()).or_insert(0) += v;
    }
    for (k, &v) in &src.items_looted {
        *dst.items_looted.entry(k.clone()).or_insert(0) += v;
    }
    for (k, &v) in &src.currency_looted {
        *dst.currency_looted.entry(k.clone()).or_insert(0) += v;
    }
    for (k, &v) in &src.items_lost_on_death {
        *dst.items_lost_on_death.entry(k.clone()).or_insert(0) += v;
    }
    for (k, &v) in &src.xp_gained {
        *dst.xp_gained.entry(k.clone()).or_insert(0.0) += v;
    }
    dst.player_attacks_performed += src.player_attacks_performed;
    dst.player_hits_landed += src.player_hits_landed;
    dst.player_crits += src.player_crits;
    dst.enemy_attacks_performed += src.enemy_attacks_performed;
    dst.enemy_hits_landed += src.enemy_hits_landed;
    dst.total_damage_dealt_to_enemy += src.total_damage_dealt_to_enemy;
    dst.total_damage_taken_by_player += src.total_damage_taken_by_player;
    dst.total_lifesteal_healed += src.total_lifesteal_healed;
    dst.total_effect_healing += src.total_effect_healing;
    dst.total_reflect_damage += src.total_reflect_damage;
    for (k, &v) in &src.effects_applied {
        *dst.effects_applied.entry(k.clone()).or_insert(0) += v;
    }
}

#[test]
fn food_required_across_waves_and_cached_clears() {
    use super::{CombatTrialOutcome, MicroBracketEntry, tick::merge_sample_into_outcome};

    let mut clear = EncounterSample::default();
    for (paid, peak) in [(4, 4), (0, 7), (2, 2)] {
        merge_wave_sample(
            &mut clear,
            &EncounterSample {
                food_consumed: paid,
                food_required: peak,
                ..Default::default()
            },
        );
    }
    assert_eq!((clear.food_required, clear.food_consumed), (11, 6));
    let entry = MicroBracketEntry::from_samples(vec![clear], None, 0, 0.0);
    assert_eq!(entry.max_food_required, 11);
    let mut trial = CombatTrialOutcome::default();
    for _ in 0..2 {
        merge_sample_into_outcome(&mut trial, &entry.samples[0]);
    }
    assert_eq!((trial.food_required, trial.food_consumed), (17, 12));
}
