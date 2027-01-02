//! Count qualifying guild events during literal combat. The ordinary fight
//! simulator allocates no tracker. A tracked trial cannot reuse an encounter
//! sample, since totals would lose the order of individual hits and charges.
use super::tick::{FightSnapshotShared, FightStaticSnapshot, summarize_snapshot};
use super::{CombatCharacterSnapshot, CombatEncounterSummary, compute_enemy_combat_level};
use mi2_data::GameCatalog;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};

#[derive(Default)]
struct Matchup {
    player: CombatCharacterSnapshot,
    enemy: CombatCharacterSnapshot,
    level: u32,
    slayer: bool,
}

fn within(value: i64, d: &Value, min: &str, max: &str) -> bool {
    d[min].as_i64().is_none_or(|n| value >= n) && d[max].as_i64().is_none_or(|n| value <= n)
}

fn has_within(value: i64, d: &Value, min: &str, max: &str) -> bool {
    let lo = d[min].as_i64();
    let hi = d[max].as_i64();
    if lo.is_none() && hi.is_none() {
        value > 0
    } else {
        lo.is_none_or(|n| value >= n) && hi.is_none_or(|n| value <= n)
    }
}

impl Matchup {
    fn condition(&self, c: &Value, cost: i64) -> bool {
        let d = &c["Data"];
        let who = if d["Component"]["Component"] == "Enemy" {
            &self.enemy
        } else {
            &self.player
        };
        match c["Type"].as_str().unwrap_or_default() {
            "MelvorBase:EnemyCombatLevelCondition" => {
                within(i64::from(self.level), d, "MinCombatLevel", "MaxCombatLevel")
            }
            "MelvorBase:CharacterUsingCombatStyle" => d["Style"] == who.combat_style,
            "MelvorBase:CharacterUsingStance" => d["Stance"] == who.attack_stance,
            "MelvorBase:CharacterHasArmour" => {
                has_within(who.base_armour, d, "MinArmour", "MaxArmour")
            }
            "MelvorBase:CharacterHasWard" => has_within(who.base_max_ward, d, "MinWard", "MaxWard"),
            "MelvorBase:FightingSlayerTask" => {
                self.slayer
                    && d["PlayerStyle"]
                        .as_str()
                        .is_none_or(|s| s == self.player.combat_style)
            }
            "MelvorBase:TotalPrayerCostActive" => {
                d["PrayerCurrency"]
                    .as_str()
                    .is_none_or(|id| id == "MelvorBase:PrayerPoints")
                    && within(cost, d, "MinBaseTotalCost", "MaxBaseTotalCost")
            }
            _ => false,
        }
    }

    fn qualifies(&self, goal: &Value, cost: i64) -> bool {
        let data = &goal["Data"];
        if data["PlayerCombatStyle"]
            .as_str()
            .is_some_and(|s| s != self.player.combat_style)
            || data["PlayerStance"]
                .as_str()
                .is_some_and(|s| s != self.player.attack_stance)
        {
            return false;
        }
        let Some(conditions) = data["Conditions"].as_array() else {
            return true;
        };
        let mut group_met = true;
        for (i, cond) in conditions.iter().enumerate() {
            if i > 0 && cond["Data"]["IsOr"] == true {
                group_met |= self.condition(cond, cost);
            } else {
                if !group_met {
                    return false;
                }
                group_met = self.condition(cond, cost);
            }
        }
        group_met
    }
}

#[derive(Clone, Copy)]
enum Event {
    Kill,
    TimedKill,
    Damage,
    Hit,
    Evade,
    Prayer,
    Lifesteal,
    AutoEat,
    Ward,
    ApplyEffect,
    EffectDamage,
}

const EVENTS: usize = Event::EffectDamage as usize + 1;

struct Counter {
    id: String,
    event: Event,
    threshold: u64,
    effect: Option<String>,
    required: u64,
    gained: u64,
}

impl Counter {
    fn new(id: &str, goal: &Value, required: u64) -> Option<Self> {
        let d = &goal["Data"];
        let mut threshold = 0;
        let mut effect = None;
        let event = match goal["Type"].as_str()? {
            "MelvorBase:CombatKillEnemy" => Event::Kill,
            "MelvorBase:CombatKillEnemyTime" => {
                threshold = d["TimeMS"].as_u64()?;
                Event::TimedKill
            }
            "MelvorBase:CombatDamageEnemy" => Event::Damage,
            "MelvorBase:CombatSingleHitDamage" => {
                threshold = d["MinDamage"].as_u64()?;
                Event::Hit
            }
            "MelvorBase:CombatEvadeAttacks" => Event::Evade,
            "MelvorBase:SpendPrayerCurrency" if d["Currency"] == "MelvorBase:PrayerPoints" => {
                threshold = u64::from(d["UseBaseCost"] == true);
                Event::Prayer
            }
            "MelvorBase:CombatStealHitpoints" => Event::Lifesteal,
            "MelvorBase:CombatHealFromAutoEat" => Event::AutoEat,
            "MelvorBase:CombatDamageNegatedByWard" => Event::Ward,
            "MelvorBase:CombatApplyEffect" => {
                effect = d["Effect"].as_str().map(String::from);
                Event::ApplyEffect
            }
            "MelvorBase:CombatDamageDealtByEffect" => {
                effect = Some(d["CombatEffect"].as_str()?.into());
                Event::EffectDamage
            }
            _ => return None,
        };
        Some(Self {
            id: id.into(),
            event,
            threshold,
            effect,
            required,
            gained: 0,
        })
    }

    fn credit(&mut self, amount: u64) -> bool {
        let old = self.gained;
        self.gained = old.saturating_add(amount);
        old < self.required && self.gained >= self.required
    }
}

#[derive(Default)]
struct Active {
    snapshot: Weak<FightSnapshotShared>,
    cost: i64,
    slayer: bool,
    groups: [Vec<usize>; EVENTS],
}

#[derive(Default)]
pub(super) struct Tracker {
    counters: Vec<Counter>,
    remaining: usize,
    stop: bool,
    active: Active,
    // A dungeon can cycle between several stances and prayer costs. Retain
    // eligibility, never a live snapshot or any individual hit results.
    previous: Vec<Active>,
    pub(super) risk: Option<CombatEncounterSummary>,
}

impl Tracker {
    pub(super) fn new(
        catalog: &GameCatalog,
        skill: Option<&str>,
        required: Option<&[(String, u64)]>,
        observe_all: bool,
    ) -> Result<Option<Box<Self>>, ()> {
        if !observe_all && skill.is_none() && required.is_none() {
            return Ok(None);
        }
        let mut targets = BTreeMap::<&str, u64>::new();
        for (id, count) in required.unwrap_or_default() {
            if *count > 0 {
                let target = targets.entry(id).or_default();
                *target = (*target).max(*count);
            }
        }
        let remaining = targets.len();
        let counters = catalog
            .mastery_guild_tasks
            .values()
            .filter_map(|task| {
                let target = targets.get(task.id.as_str()).copied().unwrap_or_default();
                // Only explicit targets stop the fight. Observers receive events
                // without changing the duration or the number of remaining goals.
                if !observe_all
                    && target == 0
                    && (skill.is_none() || task.skill_id.as_deref() != skill)
                {
                    return None;
                }
                let counter = Counter::new(&task.id, task.goal.as_ref()?, target)?;
                targets.remove(task.id.as_str());
                Some(counter)
            })
            .collect();
        // Unknown and non-combat counters can never satisfy this stop.
        if !targets.is_empty() {
            return Err(());
        }
        Ok(Some(Box::new(Self {
            counters,
            remaining,
            stop: required.is_some(),
            ..Self::default()
        })))
    }

    pub(super) fn select(&mut self, catalog: &GameCatalog, snap: &FightStaticSnapshot) {
        let cost = snap
            .player_prayers
            .iter()
            .filter(|p| p.active)
            .map(|p| p.base_cost)
            .sum();
        let matches = |entry: &Active| {
            entry.cost == cost
                && entry.slayer == snap.fighting_slayer_task
                && std::ptr::eq(entry.snapshot.as_ptr(), Arc::as_ptr(&snap.shared))
        };
        if matches(&self.active) {
            return;
        }
        if let Some(slot) = self.previous.iter_mut().find(|v| matches(v)) {
            std::mem::swap(slot, &mut self.active);
            return;
        }
        if self.active.snapshot.strong_count() > 0 {
            if self.previous.len() >= 7 {
                self.previous.rotate_left(1);
                std::mem::swap(&mut self.active, self.previous.last_mut().unwrap());
            } else {
                self.previous.push(std::mem::take(&mut self.active));
            }
        }
        self.active.snapshot = Arc::downgrade(&snap.shared);
        self.active.cost = cost;
        self.active.slayer = snap.fighting_slayer_task;
        let summary = summarize_snapshot(catalog, snap);
        if summary.lethal_oneshot_warning && self.risk.is_none() {
            self.risk = Some(summary.clone());
        }
        let m = Matchup {
            level: catalog
                .enemies
                .get(&snap.enemy_id)
                .map_or(summary.enemy_snapshot.combat_level, |enemy| {
                    compute_enemy_combat_level(catalog, enemy)
                }),
            player: summary.player_snapshot,
            enemy: summary.enemy_snapshot,
            slayer: snap.fighting_slayer_task,
        };
        for v in &mut self.active.groups {
            v.clear();
        }
        for (i, c) in self.counters.iter().enumerate() {
            let Some(goal) = catalog.mastery_guild_tasks[&c.id].goal.as_ref() else {
                continue;
            };
            if goal["Data"]["Enemy"]
                .as_str()
                .is_none_or(|e| e == snap.enemy_id)
                && m.qualifies(goal, cost)
            {
                self.active.groups[c.event as usize].push(i);
            }
        }
    }

    pub(super) fn done(&self) -> bool {
        self.stop && self.remaining == 0
    }

    pub(super) fn finish(self) -> BTreeMap<String, u64> {
        self.counters
            .into_iter()
            .filter(|c| c.gained > 0)
            .map(|c| (c.id, c.gained))
            .collect()
    }

    fn record(&mut self, event: Event, amount: impl Fn(&Counter) -> u64) {
        for &idx in &self.active.groups[event as usize] {
            let c = &mut self.counters[idx];
            if c.credit(amount(c)) {
                self.remaining -= 1;
            }
        }
    }

    pub(super) fn kill(&mut self, ticks: u64) {
        self.record(Event::Kill, |_| 1);
        self.record(Event::TimedKill, |c| {
            u64::from(ticks as f64 * 1000.0 <= c.threshold as f64 * crate::stats::TICKS_PER_SECOND)
        });
    }
    pub(super) fn damage(&mut self, actual: u64, ward: u64, effect: Option<&str>) {
        self.record(Event::Damage, |_| actual);
        self.record(Event::Hit, |c| u64::from(actual >= c.threshold));
        if ward > 0 {
            self.record(Event::Ward, |_| ward);
        }
        if let Some(id) = effect {
            self.record(Event::EffectDamage, |c| {
                if c.effect.as_deref() == Some(id) {
                    actual
                } else {
                    0
                }
            });
        }
    }
    pub(super) fn prayer(&mut self, base: u64, modified: u64) {
        self.record(Event::Prayer, |c| {
            if c.threshold == 1 { base } else { modified }
        });
    }
    pub(super) fn lifesteal(&mut self, n: u64) {
        self.record(Event::Lifesteal, |_| n);
    }
    pub(super) fn auto_eat(&mut self, n: u64) {
        self.record(Event::AutoEat, |_| n);
    }
    pub(super) fn evade(&mut self) {
        self.record(Event::Evade, |_| 1);
    }
    pub(super) fn apply_effect(&mut self, id: &str) {
        self.record(Event::ApplyEffect, |c| {
            u64::from(c.effect.as_deref().is_none_or(|f| f == id))
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn mastery_stops_merge_duplicate_targets_and_reject_impossible_events() {
        let mut catalog = GameCatalog::default();
        for (id, kind) in [("wolf", "CombatKillEnemy"), ("ore", "MiningMineRock")] {
            catalog.mastery_guild_tasks.insert(
                id.into(),
                mi2_data::MasteryGuildTask {
                    id: id.into(),
                    skill_id: Some("Attack".into()),
                    category: String::new(),
                    custom_description: None,
                    goal: Some(json!({"Type":format!("MelvorBase:{kind}"),"Data":{}})),
                    condition_goal: None,
                    has_trigger_goal: false,
                    linked_task: None,
                },
            );
        }
        let required = [("wolf".into(), 1), ("wolf".into(), 2), ("other".into(), 0)];
        let mut tracker = Tracker::new(&catalog, None, Some(&required), false)
            .unwrap()
            .unwrap();
        tracker.active.groups[Event::Kill as usize].push(0);
        tracker.kill(5);
        assert!(!tracker.done());
        tracker.kill(5);
        assert!(tracker.done());
        assert_eq!(tracker.finish()["wolf"], 2);
        for id in ["ore", "other"] {
            assert!(Tracker::new(&catalog, None, Some(&[(id.into(), 1)]), false).is_err());
        }
        assert!(
            Tracker::new(&catalog, None, Some(&[]), false)
                .unwrap()
                .unwrap()
                .done()
        );
        assert!(Tracker::new(&catalog, None, None, false).unwrap().is_none());
    }

    #[test]
    fn kill_goal_requires_both_styles_and_full_level_band() {
        let goal = json!({"Data":{"PlayerCombatStyle":"Magic","Conditions":[
            {"Type":"MelvorBase:EnemyCombatLevelCondition","Data":{"MinCombatLevel":1,"MaxCombatLevel":9}},
            {"Type":"MelvorBase:CharacterUsingCombatStyle","Data":{"Component":{"Component":"Enemy"},"Style":"Ranged"}}]}});
        let mut x = Matchup {
            level: 9,
            ..Default::default()
        };
        x.enemy.combat_style = "Ranged".into();
        x.player.combat_style = "Melee".into();
        assert!(!x.qualifies(&goal, 0));
        x.player.combat_style = "Magic".into();
        assert!(x.qualifies(&goal, 0));
        x.level = 10;
        assert!(!x.qualifies(&goal, 0));
        x.level = 1;
        x.enemy.combat_style = "Melee".into();
        assert!(!x.qualifies(&goal, 0));
    }
}
