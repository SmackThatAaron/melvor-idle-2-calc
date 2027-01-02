//! Mastery must use the same opponents, timers and XP awards as the combat simulator.
use super::*;
use crate::combat::CombatStopReason;
use crate::schedule::{fight::Draw, make_infinite_consumables_loadout};
use serde_json::Value;

pub(super) fn describe(goal: &Value) -> String {
    let mut parts = Vec::new();
    for key in ["PlayerCombatStyle", "PlayerStance"] {
        if let Some(s) = goal_str(goal, key) {
            parts.push(format!("use {}", short_id(s)));
        }
    }
    for c in goal["Data"]["Conditions"].as_array().into_iter().flatten() {
        let before = parts.len();
        let d = &c["Data"];
        let who = if d["Component"]["Component"] == "Enemy" {
            "enemy"
        } else {
            "player"
        };
        let bounds = |lo: &str, hi: &str| match (d[lo].as_i64(), d[hi].as_i64()) {
            (Some(a), Some(b)) => format!("{a}–{b}"),
            (Some(a), None) => format!("{a}+"),
            (None, Some(b)) => format!("≤{b}"),
            _ => String::new(),
        };
        match goal_type(c) {
            "MelvorBase:EnemyCombatLevelCondition" => parts.push(format!(
                "enemy Lv {}",
                bounds("MinCombatLevel", "MaxCombatLevel")
            )),
            "MelvorBase:CharacterUsingCombatStyle" | "MelvorBase:CharacterUsingStance" => {
                if let Some(s) = goal_str(c, "Style").or_else(|| goal_str(c, "Stance")) {
                    parts.push(format!("{who} {}", short_id(s)));
                }
            }
            "MelvorBase:CharacterHasArmour" => {
                parts.push(format!("{who} armour {}", bounds("MinArmour", "MaxArmour")))
            }
            "MelvorBase:CharacterHasWard" => {
                parts.push(format!("{who} base ward {}", bounds("MinWard", "MaxWard")))
            }
            "MelvorBase:FightingSlayerTask" => parts.push("on a Slayer task".into()),
            "MelvorBase:TotalPrayerCostActive" => parts.push(format!(
                "prayer cost {}",
                bounds("MinBaseTotalCost", "MaxBaseTotalCost")
            )),
            _ => {}
        }
        if d["IsOr"] == true && before > 0 && parts.len() > before {
            let alternative = parts.pop().unwrap();
            parts[before - 1].push_str(&format!(" OR {alternative}"));
        }
    }
    parts.join(" · ")
}

// Retain only the fields needed for diagnostics. Rejected fights have no
// counters, loot or XP and never participate in rate selection.
#[derive(Clone, Debug)]
pub(super) struct Encounter {
    enemy: String,
    level: i64,
    style: String,
    stance: String,
    armour: i64,
    ward: i64,
    player_style: String,
    player_stance: String,
    accuracy: f64,
    player_effective_max_hit: i64,
    enemy_hp: i64,
    hit: i64,
    guard: String,
    lethal: bool,
    death: bool,
}

impl Encounter {
    fn new(catalog: &GameCatalog, summary: crate::combat::CombatEncounterSummary) -> Self {
        let player = summary.player_snapshot;
        let enemy = summary.enemy_snapshot;
        let level = catalog
            .enemies
            .get(&summary.target_id)
            .map_or(enemy.combat_level, |e| {
                crate::combat::compute_enemy_combat_level(catalog, e)
            });
        Self {
            enemy: summary.target_id,
            level: level.into(),
            style: enemy.combat_style,
            stance: enemy.attack_stance,
            armour: enemy.base_armour,
            ward: enemy.base_max_ward,
            player_style: player.combat_style,
            player_stance: player.attack_stance,
            accuracy: summary.player_hit_chance,
            player_effective_max_hit: summary.player_effective_max_hit,
            enemy_hp: enemy.max_hitpoints,
            hit: summary.enemy_worst_case_hit,
            guard: if summary.auto_eat_safe_max_hit > 0. {
                format!(
                    "Auto-Eat safe hit limit {} with food",
                    summary.auto_eat_safe_max_hit
                )
            } else {
                format!(
                    "{} max HP without Auto-Eat protection",
                    player.max_hitpoints
                )
            },
            lethal: summary.lethal_oneshot_warning,
            death: false,
        }
    }

    fn matches(&self, goal: &Value, check_player: bool) -> bool {
        if goal_str(goal, "Enemy").is_some_and(|id| id != self.enemy)
            || check_player
                && (goal_str(goal, "PlayerStance").is_some_and(|id| id != self.player_stance)
                    || goal_str(goal, "PlayerCombatStyle")
                        .is_some_and(|id| id != self.player_style))
        {
            return false;
        }
        let mut group = true;
        for (i, c) in goal["Data"]["Conditions"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let d = &c["Data"];
            let player = d["Component"]["Component"] == "Player";
            let within = |v: i64, low: &str, high: &str| {
                d[low].as_i64().is_none_or(|n| v >= n) && d[high].as_i64().is_none_or(|n| v <= n)
            };
            let has_within = |v: i64, low: &str, high: &str| {
                let lo = d[low].as_i64();
                let hi = d[high].as_i64();
                if lo.is_none() && hi.is_none() {
                    v > 0
                } else {
                    lo.is_none_or(|n| v >= n) && hi.is_none_or(|n| v <= n)
                }
            };
            let ok = (player && !check_player)
                || match goal_type(c) {
                    "MelvorBase:EnemyCombatLevelCondition" => {
                        within(self.level, "MinCombatLevel", "MaxCombatLevel")
                    }
                    "MelvorBase:CharacterUsingCombatStyle" => {
                        d["Style"]
                            == if player {
                                self.player_style.as_str()
                            } else {
                                self.style.as_str()
                            }
                    }
                    "MelvorBase:CharacterUsingStance" => {
                        d["Stance"]
                            == if player {
                                self.player_stance.as_str()
                            } else {
                                self.stance.as_str()
                            }
                    }
                    "MelvorBase:CharacterHasArmour" if !player => {
                        has_within(self.armour, "MinArmour", "MaxArmour")
                    }
                    "MelvorBase:CharacterHasWard" if !player => {
                        has_within(self.ward, "MinWard", "MaxWard")
                    }
                    "MelvorBase:FightingSlayerTask" if check_player => d["PlayerStyle"]
                        .as_str()
                        .is_none_or(|s| s == self.player_style),
                    _ => true,
                };
            if i > 0 && d["IsOr"] == true {
                group |= ok;
            } else if !group {
                return false;
            } else {
                group = ok;
            }
        }
        group
    }
}

fn dungeon_enemies(d: &mi2_data::Dungeon) -> impl Iterator<Item = &str> {
    d.waves
        .iter()
        .filter(|w| w.count > 0)
        .flat_map(|w| {
            // roll_wave_enemy falls back to the first entry for zero total weight.
            let fallback = !w.enemies.iter().any(|e| e.weight > 0.);
            w.enemies
                .iter()
                .enumerate()
                .filter_map(move |(i, e)| (e.weight > 0. || fallback && i == 0).then_some(e))
        })
        .map(|e| e.enemy_id.as_str())
}

fn danger<'a>(
    catalog: &GameCatalog,
    encounters: impl Iterator<Item = &'a Encounter>,
) -> Option<String> {
    let e = encounters
        .filter(|e| e.lethal || e.death)
        .min_by_key(|e| (!e.death, !e.lethal, e.hit))?;
    let risk = if e.death {
        "sampled death"
    } else {
        "lethal hit risk"
    };
    let change = if e.lethal {
        "Try more HP, damage reduction or stronger Auto-Eat and retest. Extra food alone cannot prevent a lethal hit."
    } else {
        "Check healing per food, Auto-Eat, defence and damage reduction. A safe single hit does not guarantee survival across several attacks."
    };
    Some(format!(
        "No safe fight found. {} — {risk}, worst-case hit {} vs {}. {change}",
        recipe_or_entity_name(catalog, &e.enemy),
        e.hit,
        e.guard
    ))
}

pub(super) fn explain(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    goal: &Value,
    rates: &[ActivityRate],
) -> (MasteryTaskStatus, String) {
    use MasteryTaskStatus::{Locked, ManualOrRng};
    let candidates: Vec<_> = rates
        .iter()
        .flat_map(|a| {
            a.encounters
                .iter()
                .filter(|e| e.matches(goal, false))
                .map(move |e| (a, e))
        })
        .collect();
    if candidates.is_empty() {
        // A dangerous assignment can stop a Slayer run before the target enemy rolls.
        if rates
            .iter()
            .any(|a| matches!(a.target, ChainTarget::Combat(CombatTarget::SlayerMaster(_))))
        {
            if rates.iter().any(|a| a.is_safe_combat) {
                return (
                    ManualOrRng,
                    format!(
                        "No qualifying event in the Slayer sample. Check assigned enemies and per-enemy loadouts against {}.",
                        describe(goal)
                    ),
                );
            }
            if let Some(reason) = danger(catalog, rates.iter().flat_map(|a| &a.encounters)) {
                return (Locked, reason);
            }
            return (Locked,"No safe fight found in sampled Slayer tasks. Check each enemy’s loadout, damage reduction and Auto-Eat before retrying.".into());
        }
        if let Some(id) = goal_str(goal, "Enemy") {
            let mut gates = Vec::new();
            for d in catalog
                .dungeons
                .values()
                .filter(|d| dungeon_enemies(d).any(|e| e == id))
            {
                let access = evaluate_requirements_with_lookup(
                    &catalog.effective_dungeon_requirements(d),
                    profile,
                    catalog.acquisition_index.lookup(),
                );
                if access.is_unlocked() {
                    gates.clear();
                    break;
                }
                let needed = access
                    .unmet()
                    .iter()
                    .map(|g| {
                        for (prefix, unit) in [
                            ("CombatEnemyKilled: ", "kills"),
                            ("SlayerMasterTasksCompleted: ", "Slayer tasks"),
                        ] {
                            if let Some((name, _)) = g
                                .description
                                .strip_prefix(prefix)
                                .and_then(|s| s.split_once(" >= "))
                                && let (Some(required), Some(current)) = (g.required, g.current)
                            {
                                return format!("{required} {name} {unit} ({current} done)");
                            }
                        }
                        g.description.clone()
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                gates.push(format!("{} requires {needed}", d.display_name));
            }
            if !gates.is_empty() {
                return (
                    Locked,
                    format!(
                        "Unavailable — {}. {}",
                        describe_active_goal(catalog, goal),
                        gates.join(" OR ")
                    ),
                );
            }
        }
        return (Locked, "No matching opponent found in the available fights. Check area unlocks and enemy conditions.".into());
    }
    let matching: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|(_, e)| e.matches(goal, true))
        .collect();
    if matching.is_empty() {
        let e = candidates[0].1;
        return (
            Locked,
            format!(
                "Missing required player stance or style. Match {}. Sampled {} / {} against {}. Check weapon compatibility and recheck safety after switching.",
                describe(goal),
                short_id(&e.player_style),
                short_id(&e.player_stance),
                recipe_or_entity_name(catalog, &e.enemy)
            ),
        );
    }
    if !matching.iter().any(|(a, _)| a.is_safe_combat) {
        if let Some(reason) = danger(catalog, matching.iter().flat_map(|(a, _)| &a.encounters)) {
            return (Locked, reason);
        }
        return (Locked, "No safe fight found. A sampled death or lethal warning ruled out the fight. Recheck damage reduction, HP and Auto-Eat.".into());
    }
    // Explain genuinely impossible combined costs before suggesting
    // another sample. An OR condition can bypass that gate.
    if let Some(conditions) = goal["Data"]["Conditions"].as_array()
        && !conditions.iter().any(|c| c["Data"]["IsOr"] == true)
        && let Some(required) = conditions
            .iter()
            .filter(|c| goal_type(c) == "MelvorBase:TotalPrayerCostActive")
            .filter_map(|c| c["Data"]["MinBaseTotalCost"].as_i64())
            .max()
    {
        let max = super::gear::prayer_sets(catalog, profile)
            .last()
            .map_or(0, |set| {
                set.values()
                    .map(|id| catalog.prayers[id].cost.quantity)
                    .sum::<i64>()
            });
        if max < required {
            return (
                Locked,
                format!(
                    "Requires active prayers with a combined base cost of {required}. Unlocked slots and prayers allow {max}. Unlock another slot or higher-cost prayers. More Prayer Points alone won’t raise this total."
                ),
            );
        }
        return (
            ManualOrRng,
            format!(
                "No qualifying event in the sample. Activate compatible prayers with a combined base cost of at least {required} and check Prayer Points for the full fight."
            ),
        );
    }
    // Guild counters use actual HP lost, including the remaining-HP cap.
    // Summaries model a normal hit before armour and Ward, not a sampled peak.
    if goal_type(goal) == "MelvorBase:CombatSingleHitDamage"
        && let Some(required) = goal["Data"]["MinDamage"].as_u64()
        && let Some((a, e)) = matching
            .iter()
            .copied()
            .filter(|(a, e)| a.is_safe_combat && e.enemy_hp > 0 && e.player_effective_max_hit > 0)
            .max_by(|(_, x), (_, y)| {
                let capped = |e: &Encounter| e.player_effective_max_hit.min(e.enemy_hp);
                capped(x)
                    .cmp(&capped(y))
                    .then_with(|| x.accuracy.total_cmp(&y.accuracy))
            })
    {
        let weapon = match &a.target {
            ChainTarget::Combat(target) => {
                projections::combat_setup(profile, target, a.action_setup.as_ref())
                    .equipment
                    .get("MelvorBase:Weapon")
                    .map(|id| format!(" with {}", recipe_or_entity_name(catalog, id)))
                    .unwrap_or_default()
            }
            _ => String::new(),
        };
        let advice = if (e.enemy_hp as u64) < required {
            "Try a higher-HP enemy. Overkill does not count."
        } else if (e.player_effective_max_hit as u64) < required {
            "Try a higher-damage weapon or Max Hit gear that supports this stance."
        } else if e.accuracy < 0.25 {
            "Try accuracy gear for this style and sample again."
        } else {
            "Try a target with less armour or Ward, or sample longer."
        };
        return (
            ManualOrRng,
            format!(
                "No qualifying event in the sample. Need {required}+ HP damage per hit. Safe simulation setup vs {} ({} max HP) — {} / {}{weapon}, {:.1}% hit chance. Modeled normal max hit {} before armour and Ward. {advice} Recheck survival after changes.",
                recipe_or_entity_name(catalog, &e.enemy),
                e.enemy_hp,
                short_id(&e.player_style),
                short_id(&e.player_stance),
                e.accuracy * 100.,
                e.player_effective_max_hit
            ),
        );
    }
    if matches!(
        goal_type(goal),
        "MelvorBase:CombatDamageEnemy" | "MelvorBase:CombatKillEnemyTime"
    ) && let Some((_, e)) = matching
        .iter()
        .filter(|(a, _)| a.is_safe_combat)
        .max_by(|a, b| a.1.accuracy.total_cmp(&b.1.accuracy))
        && e.accuracy < 0.25
    {
        return (
            ManualOrRng,
            format!(
                "No qualifying event in the sample. Best safe hit chance was {:.1}% against {} in {} stance. Try a more accurate weapon, stance or armour for that style, then recheck survival.",
                e.accuracy * 100.,
                recipe_or_entity_name(catalog, &e.enemy),
                short_id(&e.player_stance)
            ),
        );
    }
    let hint = match goal_type(goal) {
        "MelvorBase:CombatSingleHitDamage" => {
            return (
                ManualOrRng,
                format!(
                    "No qualifying event in the sample. {}. Check enemy HP and try a higher-damage weapon compatible with the required stance.",
                    describe_active_goal(catalog, goal)
                ),
            );
        }
        "MelvorBase:CombatKillEnemyTime" => {
            "Check boss kill speed and whether the AFK window reaches the boss."
        }
        "MelvorBase:CombatDamageNegatedByWard" => "Target an enemy with the required base Ward.",
        "MelvorBase:CombatHealFromAutoEat" => "Check Auto-Eat and equipped food.",
        "MelvorBase:CombatStealHitpoints" => "Check Lifesteal and missing HP.",
        "MelvorBase:SpendPrayerCurrency" => "Check active prayers and their base cost.",
        _ => "Check the conditions and loadout or try a longer AFK window.",
    };
    (
        ManualOrRng,
        format!("No qualifying event in the sample. {hint}"),
    )
}

// Draw complete check-ins, since a short window can end before a boss or
// assignment finishes. Always try at least two independent stocked draws.
// Longer repeating schedules use four evenly spaced phases, including the
// first and last. Keep the pilot bounded and leave finite safety to validation.
fn screening_windows(profile: &PlayerProfile) -> Vec<f64> {
    let cap = crate::schedule::effective_offline_cap_hours(&profile.afk_schedule, profile);
    let mut windows: Vec<_> = profile
        .afk_schedule
        .block_hours()
        .into_iter()
        .filter(|h| h.is_finite() && *h > 0.)
        .map(|h| {
            cap.map_or(h, |limit| h.min(limit))
                .clamp(1. / (crate::stats::TICKS_PER_SECOND * 3600.), 720.)
        })
        .collect();
    if windows.is_empty() {
        windows.push(1.);
    }
    match windows.len() {
        1 => vec![windows[0]; (4. / windows[0]).ceil().clamp(2., 4.) as usize],
        2 if windows[0] + windows[1] < 4. => windows.repeat(2),
        2..=4 => windows,
        n => (0..4).map(|i| windows[i * (n - 1) / 3]).collect(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn measure(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    target: &CombatTarget,
    override_setup: Option<&SkillLoadout>,
    seed: u64,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<Option<ActivityRate>, SimError> {
    let windows = screening_windows(profile);
    let longest = windows.iter().copied().fold(0., f64::max);
    let cfg = CombatSimConfig {
        fresh_slayer_tasks: true,
        mastery_skill_id: Some(skill_id.into()),
        cancel_token: Some(token.clone()),
        progression_mode: ProgressionMode::FrozenSnapshot,
        stop_on_death: true,
        max_duration_hours: longest + 1.,
        time_weather: Some(profile.time_weather.clone()),
        populate_bracket_cache: false,
        collect_stat_provenance: false,
        ..Default::default()
    };
    let setup = projections::combat_setup(profile, target, override_setup);
    // Measure a stocked activity. Price the consumed supplies alongside
    // the other candidates. The route then checks a finite, joint order.
    let loadout = make_infinite_consumables_loadout(catalog, &setup);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
    let mut rate = ActivityRate::default();
    let mut inspect = |enemy_id: &str, area_id: &str| {
        if let Some(summary) =
            build_encounter_summary(catalog, profile, &loadout, enemy_id, Some(area_id), false)
        {
            rate.encounters.push(Encounter::new(catalog, summary));
        }
    };
    match target {
        CombatTarget::EnemyInArea { enemy_id, area_id } => inspect(enemy_id, area_id),
        CombatTarget::SlayerMaster(id) => {
            // A short rate pilot may never draw the most dangerous enemy.
            // Price only masters whose eligible pool (including a resumed
            // task) clears the single-hit check. A paid skip can run out.
            let Some(master) = catalog.slayer_masters.get(id) else {
                return Ok(None);
            };
            let pool = crate::combat::slayer::slayer_supply_pool(catalog, profile, master, false);
            let task_cfg = CombatSimConfig {
                fighting_slayer_task: true,
                slayer_master_id: Some(id.clone()),
                ..cfg.clone()
            };
            for (enemy, area) in pool {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let specific = profile
                    .slayer_preferences
                    .enemy_loadouts
                    .get(&enemy)
                    .map(|kit| make_infinite_consumables_loadout(catalog, kit));
                let kit = specific.as_ref().unwrap_or(&loadout);
                let synced = crate::combat::profile_with_combat_loadout(profile, kit, None);
                let Some((_, summary)) = crate::combat::build_worst_snapshot_and_summary_with_cfg(
                    catalog,
                    &synced,
                    kit,
                    &enemy,
                    Some(&area),
                    &task_cfg,
                ) else {
                    return Ok(None);
                };
                if summary.lethal_oneshot_warning {
                    rate.encounters.push(Encounter::new(catalog, summary));
                    break;
                }
            }
        }
        CombatTarget::Dungeon(id) => {
            if let Some(d) = catalog.dungeons.get(id) {
                for enemy in dungeon_enemies(d).collect::<BTreeSet<_>>() {
                    inspect(enemy, id);
                }
            }
        }
        _ => {}
    }
    if matches!(target, CombatTarget::EnemyInArea { .. }) && rate.encounters.is_empty() {
        return Ok(None);
    }
    if rate.encounters.iter().any(|e| e.lethal) {
        return Ok(Some(rate));
    }
    let mut elapsed = 0.;
    for hours in windows {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        let draw = Draw::run(
            catalog, profile, &loadout, target, hours, cache, &cfg, &mut rng, true,
        );
        let held = draw.held_stock();
        let out = draw.result;
        if out.stop_reason == CombatStopReason::Cancelled {
            return Err(SimError::Cancelled);
        }
        if out.deaths > 0 || out.lethal_oneshot_warning {
            if let Some(summary) = out.encounter_summary {
                let mut e = Encounter::new(catalog, summary);
                e.death = out.deaths > 0;
                rate.encounters.push(e);
            }
            return Ok(Some(ActivityRate {
                encounters: rate.encounters,
                ..Default::default()
            }));
        }
        if out.stop_reason != CombatStopReason::DurationReached || out.elapsed_hours <= 0. {
            return Ok(None);
        }
        elapsed += out.elapsed_hours;
        rate.actions_per_hr += match target {
            CombatTarget::SlayerMaster(_) | CombatTarget::Dungeon(_) => out.dungeon_clears,
            _ => out.kills,
        } as f64;
        rate.steps_per_hr += out.player_attacks_performed as f64;
        rate.xp_per_hr += out.xp_gained.get(skill_id).copied().unwrap_or_default();
        for (id, &xp) in &out.xp_gained {
            if id != skill_id && xp > 0. {
                *rate.other_xp_per_hr.entry(id.clone()).or_default() += xp;
            }
        }
        for event in out.completions() {
            if let crate::combat::CombatCompletion::Kills(id, n) = event {
                *rate.enemy_kills_per_hr.entry(id).or_default() += n as f64;
            }
        }
        for (id, n) in out.mastery_increments {
            *rate.combat_counters.entry(id).or_default() += n as f64;
        }
        for (id, n) in draw.paid.into_iter().chain(draw.fee_deficits) {
            *rate.inputs.per_hour.entry(id).or_default() += n as f64;
        }
        for (id, n) in held {
            let extra = rate.inputs.reserve.entry(id.clone()).or_default();
            *extra = extra.max(n as f64);
            rate.inputs.per_hour.entry(id).or_default();
        }
        if out.prayer_points_consumed > 0 {
            *rate
                .inputs
                .per_hour
                .entry("MelvorBase:PrayerPoints".into())
                .or_default() += out.prayer_points_consumed as f64;
        }
        if !matches!(target, CombatTarget::EnemyInArea { .. }) {
            for (id, n) in out.items_looted {
                *rate.items_per_hr.entry(id).or_default() += n as f64;
            }
        }
    }
    if !(elapsed.is_finite() && elapsed > 0.0) {
        return Ok(None);
    }
    for value in rate
        .combat_counters
        .values_mut()
        .chain(rate.enemy_kills_per_hr.values_mut())
        .chain(rate.other_xp_per_hr.values_mut())
        .chain(rate.inputs.per_hour.values_mut())
        .chain(rate.items_per_hr.values_mut())
    {
        *value /= elapsed;
    }
    rate.actions_per_hr /= elapsed;
    rate.outputs_per_hr = rate.actions_per_hr;
    rate.steps_per_hr /= elapsed;
    rate.xp_per_hr /= elapsed;
    rate.is_safe_combat = true;
    if let CombatTarget::EnemyInArea { enemy_id, area_id } = target {
        rate.items_per_hr = combat_drop_rates(
            catalog,
            profile,
            &loadout,
            enemy_id,
            area_id,
            rate.actions_per_hr,
            Some(&mut rate.payouts),
        )
        .into_iter()
        .collect();
    }
    rate.value_per_hr = rate
        .items_per_hr
        .iter()
        .map(|(id, r)| crate::chain::item_sell_price_gp(catalog, id) * r)
        .sum();
    Ok(Some(rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pilots_cap_every_window_and_sample_multiple_phases() {
        use mi2_data::profile::AfkSchedule;
        let mut p = PlayerProfile {
            afk_schedule: AfkSchedule::SingleWindow {
                hours: 24.,
                offline_cap_hours: Some(1.),
            },
            ..Default::default()
        };
        assert_eq!(screening_windows(&p), vec![1.; 4]);
        p.afk_schedule = AfkSchedule::SingleWindow {
            hours: 6.,
            offline_cap_hours: None,
        };
        assert_eq!(screening_windows(&p), vec![6.; 2]);
        p.afk_schedule = AfkSchedule::Repeating(vec![0.25, 3., 6.]);
        assert_eq!(screening_windows(&p), vec![0.25, 3., 6.]);
        p.afk_schedule = AfkSchedule::Repeating(vec![0.25, 1., 1.5, 2., 3., 4., 6.]);
        assert_eq!(screening_windows(&p), vec![0.25, 1.5, 3., 6.]);
    }

    #[test]
    fn slayer_quotes_check_the_whole_assignment_pool_before_the_pilot() {
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let mut p = PlayerProfile::default();
        let id = "MelvorBase:Allevia";
        let sid = "MelvorBase:Slayer";
        p.set_skill_progress(sid, 32, standard_xp_for_level(32));
        p.set_skill_progress("MelvorBase:Hitpoints", 10, standard_xp_for_level(10));
        let pool = crate::combat::slayer::slayer_supply_pool(c, &p, &c.slayer_masters[id], false);
        assert!(pool.len() > 1);
        let danger = |seed| {
            let rate = measure(
                c,
                &p,
                sid,
                &CombatTarget::SlayerMaster(id.into()),
                None,
                seed,
                None,
                &SimJobToken::new(),
            )
            .unwrap()
            .unwrap();
            assert!(!rate.is_safe_combat);
            assert!(rate.encounters[0].lethal && !rate.encounters[0].death);
            rate.encounters[0].enemy.clone()
        };
        assert_eq!(danger(1), danger(354));
    }

    fn example(catalog: &GameCatalog) -> ActivityRate {
        let mut summary = crate::combat::CombatEncounterSummary {
            target_id: "MelvorBase:Wolf".into(),
            enemy_worst_case_hit: 120,
            lethal_oneshot_warning: true,
            ..Default::default()
        };
        summary.player_snapshot.max_hitpoints = 100;
        summary.player_snapshot.attack_stance = "MelvorBase:Stab".into();
        summary.enemy_snapshot.combat_level = 5;
        ActivityRate {
            target: ChainTarget::Combat(CombatTarget::Enemy(summary.target_id.clone())),
            encounters: vec![Encounter::new(catalog, summary)],
            ..Default::default()
        }
    }

    #[test]
    fn separate_unsafe_missing_stance_and_zero_sample() {
        let c = GameCatalog::default();
        let p = PlayerProfile::default();
        let mut a = example(&c);
        let goal = json!({"Type":"MelvorBase:CombatSingleHitDamage","Data":{"Conditions":[
            {"Type":"MelvorBase:CharacterUsingStance","Data":{"Component":{"Component":"Player"},"Stance":"MelvorBase:Crush"}},
            {"Type":"MelvorBase:CharacterUsingStance","Data":{"Component":{"Component":"Player"},"Stance":"MelvorBase:Powerful","IsOr":true}}
        ]}});
        let why = |a: &ActivityRate| explain(&c, &p, &goal, std::slice::from_ref(a)).1;
        assert!(why(&a).contains("Crush OR player Powerful"));
        a.encounters[0].player_stance = "MelvorBase:Powerful".into();
        for part in ["No safe fight", "Wolf", "120", "100 max HP"] {
            assert!(why(&a).contains(part), "{}", why(&a));
        }
        let mut summary = crate::combat::CombatEncounterSummary {
            auto_eat_safe_max_hit: 40.,
            enemy_worst_case_hit: 41,
            lethal_oneshot_warning: true,
            ..Default::default()
        };
        summary.player_snapshot.attack_stance = "MelvorBase:Crush".into();
        a.encounters[0] = Encounter::new(&c, summary);
        assert!(why(&a).contains("41 vs Auto-Eat safe hit limit 40"));
        a.encounters[0].lethal = false;
        a.is_safe_combat = true;
        assert!(why(&a).contains("No qualifying event"));
    }

    #[test]
    fn single_hit_uses_safe_compatible_models_and_remaining_hp() {
        let c = GameCatalog::default();
        let p = PlayerProfile::default();
        let goal = json!({"Type":"MelvorBase:CombatSingleHitDamage","Data":{
            "MinDamage":210,"MaxProgress":300,"Conditions":[
            {"Type":"MelvorBase:CharacterUsingStance","Data":{"Component":{"Component":"Player"},"Stance":"MelvorBase:Crush"}}]}});
        let mut a = example(&c);
        a.is_safe_combat = true;
        let e = &mut a.encounters[0];
        e.lethal = false;
        e.player_style = "MelvorBase:Melee".into();
        e.player_stance = "MelvorBase:Crush".into();
        e.player_effective_max_hit = 200;
        e.enemy_hp = 500;
        e.accuracy = 0.125;
        let mut unsafe_rate = a.clone();
        unsafe_rate.is_safe_combat = false;
        unsafe_rate.encounters[0].player_effective_max_hit = 400;
        let mut wrong = unsafe_rate.clone();
        wrong.is_safe_combat = true;
        wrong.encounters[0].player_stance = "MelvorBase:Stab".into();
        let mut small = a.clone();
        small.encounters[0].player_effective_max_hit = 600;
        small.encounters[0].enemy_hp = 100;
        let (status, reason) = explain(
            &c,
            &p,
            &goal,
            &[unsafe_rate, wrong, small.clone(), a.clone()],
        );
        assert_eq!(status, MasteryTaskStatus::ManualOrRng);
        for part in [
            "210+ HP",
            "Melee / Crush",
            "12.5%",
            "Modeled normal max hit 200 before armour and Ward",
            "higher-damage weapon",
        ] {
            assert!(reason.contains(part), "{reason}");
        }
        assert!(explain(&c, &p, &goal, &[small]).1.contains("Overkill"));
        a.encounters[0].player_effective_max_hit = 210;
        assert!(explain(&c, &p, &goal, &[a]).1.contains("accuracy gear"));
    }

    #[test]
    fn distinguishes_insufficient_prayer_cost_from_low_accuracy() {
        let c = GameCatalog::default();
        let p = PlayerProfile::default();
        let mut a = example(&c);
        a.is_safe_combat = true;
        a.encounters[0].lethal = false;
        a.encounters[0].accuracy = 0.081;
        let mut goal = json!({"Type":"MelvorBase:CombatDamageEnemy","Data":{"Conditions":[
            {"Type":"MelvorBase:TotalPrayerCostActive","Data":{"MinBaseTotalCost":10}}
        ]}});
        let (status, reason) = explain(&c, &p, &goal, std::slice::from_ref(&a));
        assert_eq!(status, MasteryTaskStatus::Locked);
        assert!(
            reason.contains("base cost of 10") && reason.contains("allow 0"),
            "{reason}"
        );
        goal["Data"]["Conditions"] = json!([]);
        let (status, reason) = explain(&c, &p, &goal, &[a]);
        assert_eq!(status, MasteryTaskStatus::ManualOrRng);
        for part in ["8.1%", "Wolf", "Stab stance"] {
            assert!(reason.contains(part), "{reason}");
        }
    }

    #[test]
    fn unsafe_slayer_assignment_names_the_enemy_even_before_the_requested_kill() {
        let c = GameCatalog::default();
        let mut a = example(&c);
        a.target = ChainTarget::Combat(CombatTarget::SlayerMaster("master".into()));
        a.encounters[0].death = true;
        a.encounters[0].lethal = false;
        a.encounters[0].hit = 90;
        let goal = json!({"Type":"MelvorBase:CombatKillEnemy","Data":{"Enemy":"other"}});
        let (status, reason) = explain(&c, &PlayerProfile::default(), &goal, &[a]);
        assert_eq!(status, MasteryTaskStatus::Locked);
        for part in ["Wolf", "sampled death", "90 vs 100", "healing per food"] {
            assert!(reason.contains(part), "{reason}");
        }
    }

    #[test]
    #[ignore = "requires MI2_BASE_JSON"]
    fn installed_combat_filters_and_boss_access() {
        let data = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
        let c = mi2_data::load_catalog_from_str(&data, "", Default::default()).unwrap();
        let mut p = PlayerProfile::default();
        p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
        p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
        let mut a = example(&c);
        a.encounters[0].level = 100;
        let rates = precompute_skill_activity_rates(
            &c,
            &p,
            "MelvorBase:Attack",
            0.,
            &Default::default(),
            None,
            None,
            &SimJobToken::new(),
        )
        .unwrap();
        assert!(rates.iter().any(|a| a.encounters.iter().any(|e| e.lethal)));
        for rate in rates.iter().filter(|r| !r.is_safe_combat) {
            assert!(rate.combat_counters.is_empty());
            assert_eq!(rate.actions_per_hr, 0.);
        }
        let mut counts = [0, 0];
        let mut blocked = 0;
        for g in c
            .mastery_guild_tasks
            .values()
            .filter_map(|t| t.goal.as_ref())
        {
            match goal_type(g) {
                "MelvorBase:CombatSingleHitDamage" => {
                    let (_, why) = explain(&c, &p, g, std::slice::from_ref(&a));
                    assert!(why.contains("Missing required player"), "{why}");
                    let (stance, thresholds) = if why.contains("Crush") {
                        counts[0] += 1;
                        ("Crush", [70, 210, 350, 470, 630])
                    } else {
                        assert!(why.contains("Powerful"));
                        counts[1] += 1;
                        ("Powerful", [140, 270, 540, 670, 900])
                    };
                    let level = g["Data"]["Conditions"][0]["Data"]["MinCombatLevel"]
                        .as_i64()
                        .unwrap();
                    let tier = [1, 25, 50, 75, 91]
                        .iter()
                        .position(|&n| n == level)
                        .unwrap();
                    let mut safe = a.clone();
                    safe.is_safe_combat = true;
                    let e = &mut safe.encounters[0];
                    e.lethal = false;
                    e.player_stance = format!("MelvorBase:{stance}");
                    e.player_effective_max_hit = 150;
                    e.enemy_hp = 1000;
                    let (status, reason) = explain(&c, &p, g, &[safe]);
                    assert_eq!(status, MasteryTaskStatus::ManualOrRng);
                    assert!(
                        reason.contains(&format!("Need {}+ HP", thresholds[tier])),
                        "{reason}"
                    );
                }
                "MelvorBase:CombatKillEnemyTime" => {
                    let (_, why) = explain(&c, &p, g, &rates);
                    if why.contains("requires") {
                        assert!(
                            why.contains(&format!("≤{}s", goal_f64(g, "TimeMS").unwrap() / 1000.)),
                            "{why}"
                        );
                        assert!(
                            why.contains(&c.enemies[goal_str(g, "Enemy").unwrap()].display_name)
                        );
                        assert!(c.dungeons.values().any(|d| why.contains(&d.display_name)));
                        assert!(!why.contains("MelvorBase:"), "{why}");
                        blocked += 1;
                    }
                }
                "MelvorBase:CombatDamageNegatedByWard" => {
                    assert!(describe(g).contains("enemy base ward"))
                }
                _ => {}
            }
        }
        assert_eq!(counts, [17, 17]);
        assert_eq!(blocked, 33);
    }

    #[test]
    fn measure_with_nan_schedule_and_subnormal_ranch_quote_stay_finite() {
        let mut profile = PlayerProfile::default();
        profile.afk_schedule = mi2_data::profile::AfkSchedule::Repeating(vec![f64::NAN, 0.0]);
        let mut catalog = GameCatalog::default();
        let target = CombatTarget::Enemy("missing".into());
        let res = measure(
            &catalog,
            &profile,
            "MelvorBase:Attack",
            &target,
            None,
            1,
            None,
            &SimJobToken::new(),
        );
        assert!(res.expect("measure should succeed").is_none());

        // `supplies::Estimator::quote` with subnormal 1e-310 schedule and bill.hours > 0
        // must stay finite when entering the ranch_start check-in alignment block.
        catalog.items.insert(
            "test:Part".into(),
            mi2_data::Item {
                id: "test:Part".into(),
                display_name: "Test Part".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "GP".into(),
                    quantity: 1,
                },
                capabilities: Default::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.artisan_recipes.insert(
            "test:MakePart".into(),
            mi2_data::ArtisanRecipe {
                id: "test:MakePart".into(),
                skill_id: "MelvorBase:Smithing".into(),
                display_name: "Make Part".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 1.0,
                base_interval: 1000.0,
                steps: 1,
                ingredients: Default::default(),
                products: vec![mi2_data::ChanceItemQty {
                    item_id: "test:Part".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
        // `supplies::Estimator::quote` with valid schedule and huge/infinite `ranch_start`
        // enters the check-in alignment block with bill.hours > 0 and stays finite (avoiding
        // `1e307 / 0.01 -> +Inf` overflow).
        let valid_sched_profile = PlayerProfile {
            afk_schedule: mi2_data::profile::AfkSchedule::SingleWindow {
                hours: 0.01,
                offline_cap_hours: None,
            },
            ..Default::default()
        };
        let token = SimJobToken::new();
        let mut valid_est =
            super::supplies::Estimator::new(&catalog, &valid_sched_profile, false, None, &token);
        let bill = valid_est
            .quote(
                &super::supplies::Inputs {
                    per_hour: BTreeMap::from([("test:Part".into(), 10.0)]),
                    ranch_start: Some(1e307),
                    ..Default::default()
                },
                1.0,
            )
            .expect("artisan bill");
        assert!(bill.hours.is_finite() && bill.hours > 0.0);

        let inf_bill = valid_est
            .quote(
                &super::supplies::Inputs {
                    per_hour: BTreeMap::from([("test:Part".into(), 10.0)]),
                    ranch_start: Some(f64::INFINITY),
                    ..Default::default()
                },
                1.0,
            )
            .expect("infinite ranch_start bill");
        assert!(inf_bill.hours.is_finite() && inf_bill.hours > 0.0);

        // Subnormal 1e-310 schedule fails Clock::new cleanly without panicking or hanging.
        let sub_profile = PlayerProfile {
            afk_schedule: mi2_data::profile::AfkSchedule::SingleWindow {
                hours: 1e-310,
                offline_cap_hours: None,
            },
            ..Default::default()
        };
        let mut sub_est =
            super::supplies::Estimator::new(&catalog, &sub_profile, false, None, &token);
        assert!(
            sub_est
                .quote(
                    &super::supplies::Inputs {
                        per_hour: BTreeMap::from([("test:Part".into(), 10.0)]),
                        ranch_start: Some(0.0),
                        ..Default::default()
                    },
                    1.0,
                )
                .is_none()
        );
    }

    #[test]
    fn encounter_matches_uses_has_within_for_armour_ward_and_checks_slayer_player_style() {
        let base = Encounter {
            enemy: "test:Mob".into(),
            level: 10,
            style: "MelvorBase:Melee".into(),
            stance: "MelvorBase:Stab".into(),
            armour: 0,
            ward: 0,
            player_style: "MelvorBase:Melee".into(),
            player_stance: "MelvorBase:Stab".into(),
            accuracy: 1.0,
            player_effective_max_hit: 50,
            enemy_hp: 100,
            hit: 5,
            guard: String::new(),
            lethal: false,
            death: false,
        };
        let armoured = Encounter {
            armour: 25,
            ward: 40,
            ..base.clone()
        };
        let ranged_player = Encounter {
            player_style: "MelvorBase:Ranged".into(),
            ..base.clone()
        };

        let goal_with = |cond: Value| {
            serde_json::json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Conditions": [cond] }
            })
        };

        // Omitted Min/Max requires > 0; explicit Max == 0 matches 0.
        let any_armour = goal_with(serde_json::json!({
            "Type": "MelvorBase:CharacterHasArmour",
            "Data": { "Component": { "Component": "Enemy" } }
        }));
        assert!(!base.matches(&any_armour, false));
        assert!(armoured.matches(&any_armour, false));

        let zero_armour = goal_with(serde_json::json!({
            "Type": "MelvorBase:CharacterHasArmour",
            "Data": { "Component": { "Component": "Enemy" }, "MaxArmour": 0 }
        }));
        assert!(base.matches(&zero_armour, false));
        assert!(!armoured.matches(&zero_armour, false));

        let any_ward = goal_with(serde_json::json!({
            "Type": "MelvorBase:CharacterHasWard",
            "Data": { "Component": { "Component": "Enemy" } }
        }));
        assert!(!base.matches(&any_ward, false));
        assert!(armoured.matches(&any_ward, false));

        let zero_ward = goal_with(serde_json::json!({
            "Type": "MelvorBase:CharacterHasWard",
            "Data": { "Component": { "Component": "Enemy" }, "MaxWard": 0 }
        }));
        assert!(base.matches(&zero_ward, false));
        assert!(!armoured.matches(&zero_ward, false));

        // FightingSlayerTask honors PlayerStyle when check_player == true (still allows
        // enemy-only candidate matching when check_player == false).
        let slayer_ranged = goal_with(serde_json::json!({
            "Type": "MelvorBase:FightingSlayerTask",
            "Data": { "PlayerStyle": "MelvorBase:Ranged" }
        }));
        assert!(base.matches(&slayer_ranged, false));
        assert!(!base.matches(&slayer_ranged, true));
        assert!(ranged_player.matches(&slayer_ranged, true));

        let slayer_any = goal_with(serde_json::json!({
            "Type": "MelvorBase:FightingSlayerTask",
            "Data": {}
        }));
        assert!(base.matches(&slayer_any, true));
        assert!(ranged_player.matches(&slayer_any, true));
    }
}
