//! Secondary fight lookups differ from the initial breakdown by one selector.
//! Collect the selectors on the first pass, including modifiers which did not
//! match. No index survives the fight, an equipment change or a level-up.
use super::*;

const CHARACTER: &str = "MelvorBase:Character";

#[derive(Default)]
pub(super) struct CombatSelectors {
    levels: BTreeSet<String>,
    stats: BTreeSet<String>,
}

impl CombatSelectors {
    pub(super) fn record(&mut self, modifier: &ComponentModifier) {
        // Keep in sync with matches_component_modifier. CombatLevel and
        // CombatStat use exact string matches and are never template-bound.
        // Include non-Character modifiers, e.g. a scoped area magnitude can
        // change whether the second pass sees the area's modifiers at all.
        let from = modifier.from_context.as_ref();
        for context in [
            modifier.local_context.as_ref(),
            from,
            from.and_then(|fc| fc.get("Data")),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(id) = context
                .get("CombatLevel")
                .and_then(serde_json::Value::as_str)
            {
                self.levels.insert(id.to_owned());
            }
            if let Some(id) = context
                .get("CombatStat")
                .and_then(serde_json::Value::as_str)
            {
                self.stats.insert(id.to_owned());
            }
        }
    }
}

pub(crate) struct CombatQueries<'a> {
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    loadout: &'a SkillLoadout,
    ctx: &'a ModifierContext,
    selectors: CombatSelectors,
    pub(crate) base: AggregatedStats,
}

impl<'a> CombatQueries<'a> {
    pub(crate) fn new(
        catalog: &'a GameCatalog,
        profile: &'a PlayerProfile,
        loadout: &'a SkillLoadout,
        ctx: &'a ModifierContext,
    ) -> Self {
        let mut selectors = CombatSelectors::default();
        let base = aggregate_selected(catalog, profile, loadout, ctx, None, Some(&mut selectors));
        Self {
            catalog,
            profile,
            loadout,
            ctx,
            selectors,
            base,
        }
    }

    pub(crate) fn stat(&self, id: &str) -> [f64; 2] {
        self.values(
            self.ctx.combat_stat.is_none() && !self.selectors.stats.contains(id),
            |ctx| ctx.combat_stat = Some(id.to_owned()),
            ["FlatCombatStatValue", "PercentCombatStatValue"],
        )
    }

    pub(crate) fn level(&self, id: &str) -> f64 {
        self.values(
            self.ctx.combat_level.is_none() && !self.selectors.levels.contains(id),
            |ctx| ctx.combat_level = Some(id.to_owned()),
            ["FlatCombatLevel"],
        )[0]
    }

    fn values<const N: usize>(
        &self,
        unchanged: bool,
        set: impl FnOnce(&mut ModifierContext),
        names: [&str; N],
    ) -> [f64; N] {
        let scoped = || {
            let mut ctx = self.ctx.clone();
            set(&mut ctx);
            component_values(
                self.catalog,
                self.profile,
                self.loadout,
                &ctx,
                CHARACTER,
                names,
            )
        };
        if !unchanged {
            return scoped();
        }
        let values = names.map(|name| self.base.component_value(CHARACTER, name));
        #[cfg(feature = "verify-stat-selection")]
        assert_eq!(
            values.map(f64::to_bits),
            scoped().map(f64::to_bits),
            "{names:?}"
        );
        values
    }
}
