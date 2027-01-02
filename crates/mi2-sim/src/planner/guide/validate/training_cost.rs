//! Account for training already done by the LP when a purchase
//! becomes eligible. Only the portion above requested or previously paid
//! levels is optional. Two tiers sharing a prerequisite pay it once.
use super::{BTreeMap, CampaignState, PassiveDirective, PlayerProfile, elapsed_union};
use crate::skills::standard_xp_for_level;

#[derive(Clone, Default)]
pub(super) struct TrainingCost {
    goal: BTreeMap<String, u32>,
    covered: BTreeMap<String, u32>,
    batches: Vec<Batch>,
}

#[derive(Clone)]
struct Batch {
    hours: f64,
    gains: Vec<Gain>,
}

#[derive(Clone)]
struct Gain {
    skill: String,
    start: f64,
    end: f64,
    from: f64,
}

impl Batch {
    // Combat can advance several prerequisites in the same fight. Each
    // gain defines a portion of this batch. Charge their union only once.
    fn share(&self, covered: &BTreeMap<String, u32>, extra: &BTreeMap<String, u32>) -> f64 {
        elapsed_union(self.gains.iter().map(|g| {
            let level = covered
                .get(&g.skill)
                .max(extra.get(&g.skill))
                .copied()
                .unwrap_or(1);
            let to = standard_xp_for_level(level).min(g.end);
            let span = g.end - g.start;
            ((g.from - g.start) / span, (to - g.from) / span)
        }))
    }
}

fn xp(profile: &PlayerProfile, skill: &str) -> f64 {
    let level = profile.skill_level(skill);
    profile
        .skills
        .get(skill)
        .map_or(0., |s| s.xp)
        .max(standard_xp_for_level(level))
}

impl TrainingCost {
    pub fn new(campaign: &CampaignState) -> Self {
        let mut ledger = Self {
            goal: campaign.overlay.extra_skill_targets.clone(),
            covered: campaign.matrix.target_levels.clone(),
            ..Default::default()
        };
        for u in campaign.unlocks.iter().filter(|u| u.exempt()) {
            ledger.cover(&u.unlock.prereq_levels);
        }
        ledger
    }

    pub fn cover(&mut self, levels: &BTreeMap<String, u32>) {
        for (sid, &level) in levels {
            let paid = self.covered.entry(sid.clone()).or_default();
            *paid = (*paid).max(level);
        }
    }

    fn gain(&self, sid: &str, start: f64, end: f64) -> Option<Gain> {
        let goal = *self.goal.get(sid)?;
        let floor = self.covered.get(sid).copied().unwrap_or(1);
        let from = start.max(standard_xp_for_level(floor));
        // Keep the entire XP denominator. A long ore order may pass a
        // prerequisite early and then keep mining for the requested bars.
        (end > from && from < standard_xp_for_level(goal)).then(|| Gain {
            skill: sid.to_owned(),
            start,
            end,
            from,
        })
    }

    pub fn record(&mut self, before: &PlayerProfile, after: &PlayerProfile, hours: f64) {
        if self.goal.is_empty() || hours <= 0. {
            return;
        }
        let gains: Vec<_> = self
            .goal
            .keys()
            .filter_map(|sid| self.gain(sid, xp(before, sid), xp(after, sid)))
            .collect();
        if !gains.is_empty() {
            self.batches.push(Batch { hours, gains });
        }
    }

    pub fn record_passives(&mut self, after: &PlayerProfile, directives: &[PassiveDirective]) {
        // Directives contain the XP actually credited during the window.
        // Parallel plots share a clock, even when the harvest includes
        // time accumulated during a previous foreground step.
        for sid in ["MelvorBase:Farming", "MelvorBase:Ranching"] {
            if !self.goal.contains_key(sid) {
                continue;
            }
            let items = directives.iter().filter(|d| {
                d.expected_xp > 0.
                    && match d.lane.as_str() {
                        "Ranching" => sid == "MelvorBase:Ranching",
                        "Farming" | "GrainMill" => sid == "MelvorBase:Farming",
                        _ => false,
                    }
            });
            let delta = items.clone().map(|d| d.expected_xp).sum::<f64>();
            let end = xp(after, sid);
            if let Some(gain) = self.gain(sid, (end - delta).max(0.), end) {
                let hours = elapsed_union(items.map(|d| (d.start_hours, d.duration_hours)));
                self.batches.push(Batch {
                    hours,
                    gains: vec![gain],
                });
            }
        }
    }

    pub fn unpaid(&self, levels: &BTreeMap<String, u32>) -> f64 {
        self.batches
            .iter()
            .map(|b| {
                let delta = b.share(&self.covered, levels) - b.share(&self.covered, &self.covered);
                delta.max(0.) * b.hours
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paid_side_training_charges_only_uncovered_xp_above_requested_levels() {
        let skill = "mining";
        let levels = |n| BTreeMap::from([(skill.to_string(), n)]);
        let profile = |n| {
            let mut p = PlayerProfile::default();
            p.set_skill_progress(skill, n, standard_xp_for_level(n));
            p
        };
        let mut bill = TrainingCost {
            goal: levels(35),
            covered: levels(15),
            ..Default::default()
        };
        bill.record(&profile(1), &profile(15), 1.);
        bill.record(&profile(15), &profile(30), 2.);
        bill.record(&profile(30), &profile(35), 1.5);
        assert_eq!(bill.unpaid(&levels(15)), 0.);
        assert_eq!(bill.unpaid(&levels(30)), 2.);
        assert_eq!(bill.unpaid(&levels(35)), 3.5);
        bill.cover(&levels(30));
        assert_eq!(bill.unpaid(&levels(30)), 0.);
        assert_eq!(bill.unpaid(&levels(35)), 1.5);
        bill.cover(&levels(35));
        assert_eq!(bill.unpaid(&levels(35)), 0.);
    }

    #[test]
    fn a_mixed_ore_order_only_pays_for_the_extra_mining_level() {
        let skill = "Mining";
        let goal = BTreeMap::from([(skill.to_string(), 30)]);
        let mut bill = TrainingCost {
            goal: goal.clone(),
            ..Default::default()
        };
        let mut p = PlayerProfile::default();
        p.set_skill_progress(skill, 29, standard_xp_for_level(29));
        let mut q = p.clone();
        q.set_skill_progress(skill, 45, standard_xp_for_level(45));
        bill.record(&p, &q, 5.);
        assert!((0.1..0.25).contains(&bill.unpaid(&goal)));
        bill.cover(&goal);
        assert_eq!(bill.unpaid(&goal), 0.);
    }

    #[test]
    fn simultaneous_attack_and_hitpoints_share_the_fight() {
        let hp = BTreeMap::from([("Hitpoints".to_owned(), 15)]);
        let both = BTreeMap::from([("Hitpoints".to_owned(), 15), ("Attack".to_owned(), 15)]);
        let mut bill = TrainingCost {
            goal: both.clone(),
            ..Default::default()
        };
        let mut after = PlayerProfile::default();
        for skill in both.keys() {
            after.set_skill_progress(skill, 15, standard_xp_for_level(15));
        }
        bill.record(&PlayerProfile::default(), &after, 2.);
        assert_eq!(bill.unpaid(&hp), 2.);
        assert_eq!(bill.unpaid(&both), 2.);
        bill.cover(&hp);
        assert_eq!(bill.unpaid(&both), 0.);
    }

    #[test]
    fn parallel_farming_prerequisites_charge_one_window() {
        let sid = "MelvorBase:Farming";
        let goal = BTreeMap::from([(sid.to_owned(), 10)]);
        let mut bill = TrainingCost {
            goal: goal.clone(),
            ..Default::default()
        };
        let mut p = PlayerProfile::default();
        p.set_skill_progress(sid, 10, standard_xp_for_level(10));
        let crop = PassiveDirective {
            lane: "Farming".into(),
            start_hours: 1.,
            duration_hours: 2.,
            expected_xp: standard_xp_for_level(10) / 2.,
            ..Default::default()
        };
        bill.record_passives(&p, &[crop.clone(), crop]);
        assert_eq!(bill.unpaid(&goal), 2.);
        bill.cover(&goal);
        assert_eq!(bill.unpaid(&goal), 0.);
    }
}
