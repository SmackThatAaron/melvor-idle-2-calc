//! Deltas for a paid action or fight. The chain may quote its nodes in a
//! different order than the ledger executes them, so never restore a stale
//! absolute balance of charges or clear a pending manual activation.
use super::{RARE_EVENT_TIMER_TICKS, SkillTrialOutcome};
use mi2_data::profile::{ActiveAstrologyBonusEvent, PlayerProfile};

pub(crate) fn timer(p: &PlayerProfile, skill: &str) -> u64 {
    u64::from(p.rare_bonus_timer_ticks.get(skill).copied().unwrap_or(0)) % RARE_EVENT_TIMER_TICKS
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BonusUpdate {
    AstrologySpent(String, i64),
    RareTicks(String, u64),
    Observed(String, u64),
    Pending(ActiveAstrologyBonusEvent),
}

pub(crate) fn charges(
    p: &PlayerProfile,
    skill: &str,
    elapsed_ticks: u64,
    remaining: Option<&ActiveAstrologyBonusEvent>,
) -> Vec<BonusUpdate> {
    let mut changes = Vec::new();
    if let Some(event) = &p.active_astrology_bonus_event
        && event.is_activated
        && event.charges_left > 0
    {
        let left = remaining
            .filter(|e| e.event_id == event.event_id)
            .map_or(0, |e| e.charges_left.max(0));
        if left < event.charges_left {
            changes.push(BonusUpdate::AstrologySpent(
                event.event_id.clone(),
                event.charges_left - left,
            ));
        }
    }
    if elapsed_ticks > 0
        && p.active_rare_bonus_events
            .get(skill)
            .is_some_and(|e| e.charges_left > 0)
    {
        changes.push(BonusUpdate::RareTicks(skill.to_owned(), elapsed_ticks));
    }
    changes
}

pub(crate) fn after_skill(p: &PlayerProfile, out: &SkillTrialOutcome) -> Vec<BonusUpdate> {
    let mut updates = charges(
        p,
        &out.skill_id,
        out.elapsed_ticks,
        out.final_active_astrology_bonus_event.as_ref(),
    );
    for (id, &count) in &out.astrology_events_triggered {
        updates.push(BonusUpdate::Observed(id.clone(), count));
    }
    if let Some(rolled) = out
        .astrology_bonus_events_rolled
        .last()
        .filter(|r| r.charges > 0)
    {
        updates.push(BonusUpdate::Pending(ActiveAstrologyBonusEvent {
            event_id: rolled.event_id.clone(),
            charges_left: rolled.charges,
            is_activated: false,
        }));
    }
    updates
}

impl BonusUpdate {
    pub(crate) fn apply(&self, p: &mut PlayerProfile) {
        match self {
            Self::AstrologySpent(id, n) => {
                if let Some(active) = p.active_astrology_bonus_event.as_mut()
                    && active.is_activated
                    && &active.event_id == id
                {
                    active.charges_left = active.charges_left.saturating_sub(*n);
                    if active.charges_left <= 0 {
                        p.active_astrology_bonus_event = None;
                    }
                }
            }
            Self::RareTicks(skill, ticks) => {
                let elapsed = timer(p, skill).saturating_add(*ticks);
                let Some(active) = p.active_rare_bonus_events.get_mut(skill) else {
                    return;
                };
                if active.is_activated {
                    active.charges_left = active
                        .charges_left
                        .saturating_sub((elapsed / RARE_EVENT_TIMER_TICKS) as i64);
                }
                if active.charges_left <= 0 {
                    p.active_rare_bonus_events.remove(skill);
                    p.rare_bonus_timer_ticks.remove(skill);
                } else {
                    p.rare_bonus_timer_ticks
                        .insert(skill.clone(), (elapsed % RARE_EVENT_TIMER_TICKS) as u32);
                }
            }
            Self::Observed(id, count) => {
                *p.astrology_event_statistics
                    .entry("MelvorBase:AstrologyTimesEventObserved".into())
                    .or_default()
                    .entry(id.clone())
                    .or_default() += *count as f64;
            }
            Self::Pending(event) => {
                if p.active_astrology_bonus_event
                    .as_ref()
                    .is_none_or(|e| e.charges_left <= 0)
                {
                    p.active_astrology_bonus_event = Some(event.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::profile::ActiveRareBonusEvent;

    #[test]
    fn partial_minutes_and_inactive_auroras_survive_handoffs() {
        let mut p = PlayerProfile::default();
        let pending = ActiveAstrologyBonusEvent {
            event_id: "sky".into(),
            charges_left: 2,
            is_activated: false,
        };
        p.active_astrology_bonus_event = Some(pending.clone());
        p.active_rare_bonus_events.insert(
            "A".into(),
            ActiveRareBonusEvent {
                event_id: "rare".into(),
                charges_left: 1,
                is_activated: true,
            },
        );
        for (skill, ticks) in [("A", 2000), ("B", 3600), ("A", 1599)] {
            for change in charges(&p, skill, ticks, None) {
                change.apply(&mut p);
            }
        }
        assert_eq!(p.active_astrology_bonus_event, Some(pending));
        assert_eq!(timer(&p, "A"), 3599);
        assert_eq!(p.active_rare_bonus_events["A"].charges_left, 1);
        p.active_astrology_bonus_event
            .as_mut()
            .unwrap()
            .is_activated = true;
        for change in charges(&p, "A", 1, None) {
            change.apply(&mut p);
        }
        assert!(p.active_astrology_bonus_event.is_none());
        assert!(p.active_rare_bonus_events.is_empty());
        assert_eq!(timer(&p, "A"), 0);
    }
}
