//! Secondary fight lookups differ from the initial breakdown by one selector.
//! Collect the selectors on the first pass, including modifiers which did not
//! match. No index survives the fight, an equipment change or a level-up.
use super::*;

const CHARACTER: &str = "MelvorBase:Character";

#[derive(Default)]
pub(super) struct CombatSelectors {
    levels: BTreeSet<String>,
    stats: BTreeSet<String>,
    damage_types: BTreeSet<String>,
    has_local_style_or_stance: bool,
    has_local_element: bool,
}

impl CombatSelectors {
    pub(super) fn record(&mut self, modifier: &ComponentModifier) {
        // Keep in sync with matches_component_modifier. Include non-Character
        // modifiers (e.g. a scoped area magnitude can change whether pass two
        // sees the area's modifiers at all).
        if let Some(lc) = modifier.local_context.as_ref() {
            if lc.get("CombatStyle").is_some() || lc.get("AttackStance").is_some() {
                self.has_local_style_or_stance = true;
            }
            if lc.get("Element").is_some() {
                self.has_local_element = true;
            }
        }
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
            if let Some(id) = context
                .get("DamageType")
                .and_then(serde_json::Value::as_str)
            {
                self.damage_types.insert(id.to_owned());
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
        Self::new_with_provenance(catalog, profile, loadout, ctx, false)
    }

    pub(crate) fn new_with_provenance(
        catalog: &'a GameCatalog,
        profile: &'a PlayerProfile,
        loadout: &'a SkillLoadout,
        ctx: &'a ModifierContext,
        collect_provenance: bool,
    ) -> Self {
        let mut selectors = CombatSelectors::default();
        let base = aggregate_selected(
            catalog,
            profile,
            loadout,
            ctx,
            None,
            Some(&mut selectors),
            !collect_provenance,
        );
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

    pub(crate) fn evasion(&self, incoming_style: &str, incoming_stance: &str) -> [f64; 2] {
        let same = self.ctx.combat_style.as_deref() == Some(incoming_style)
            && self.ctx.attack_stance.as_deref() == Some(incoming_stance);
        self.values(
            same || !self.selectors.has_local_style_or_stance,
            |ctx| {
                ctx.local_combat_style = Some(incoming_style.to_owned());
                ctx.local_attack_stance = Some(incoming_stance.to_owned());
            },
            ["FlatEvasionRating", "PercentEvasionRating"],
        )
    }

    pub(crate) fn defense(
        &self,
        incoming_style: &str,
        incoming_stance: &str,
        incoming_element: &str,
    ) -> [f64; 3] {
        let names = [
            "PercentDamageTakenFrom",
            "PercentDamageTakenFromAttacks",
            "ImmunityFrom",
        ];
        let style_same = self.ctx.combat_style.as_deref() == Some(incoming_style)
            && self.ctx.attack_stance.as_deref() == Some(incoming_stance);
        let elem_same = self.ctx.element.as_deref() == Some(incoming_element);
        let unchanged = (style_same || !self.selectors.has_local_style_or_stance)
            && (elem_same || !self.selectors.has_local_element);
        let scoped = || {
            let mut ctx = self.ctx.clone();
            if !style_same {
                ctx.local_combat_style = Some(incoming_style.to_owned());
                ctx.local_attack_stance = Some(incoming_stance.to_owned());
            }
            if !elem_same {
                ctx.local_element = Some(incoming_element.to_owned());
            }
            component_values(
                self.catalog,
                self.profile,
                self.loadout,
                &ctx,
                "MelvorBase:Target",
                names,
            )
        };
        if !unchanged {
            return scoped();
        }
        let values = names.map(|name| self.base.component_value("MelvorBase:Target", name));
        #[cfg(feature = "verify-stat-selection")]
        assert_eq!(
            values.map(f64::to_bits),
            scoped().map(f64::to_bits),
            "defense {names:?}"
        );
        values
    }

    pub(crate) fn damage_type(&self, dt: &str) -> [f64; 7] {
        let unchanged = self.ctx.damage_type.as_deref() == Some(dt)
            || self.selectors.damage_types.is_empty()
            || (!self.selectors.damage_types.contains(dt)
                && self
                    .ctx
                    .damage_type
                    .as_deref()
                    .is_some_and(|cur| !self.selectors.damage_types.contains(cur)));
        let read_base = || {
            [
                self.base.component_value(CHARACTER, "FlatPowerRating"),
                self.base.component_value(CHARACTER, "PercentPowerRating"),
                self.base.component_value(CHARACTER, "FlatProtectionRating"),
                self.base
                    .component_value(CHARACTER, "PercentProtectionRating"),
                self.base
                    .component_value("MelvorBase:Target", "FlatResistance"),
                self.base
                    .component_value("MelvorBase:Target", "PercentResistance"),
                self.base
                    .component_value("MelvorBase:Target", "ResistanceCombatTriangle"),
            ]
        };
        let scoped = || {
            let mut ctx = self.ctx.clone();
            ctx.damage_type = Some(dt.to_owned());
            let c = component_values(
                self.catalog,
                self.profile,
                self.loadout,
                &ctx,
                CHARACTER,
                [
                    "FlatPowerRating",
                    "PercentPowerRating",
                    "FlatProtectionRating",
                    "PercentProtectionRating",
                ],
            );
            let t = component_values(
                self.catalog,
                self.profile,
                self.loadout,
                &ctx,
                "MelvorBase:Target",
                [
                    "FlatResistance",
                    "PercentResistance",
                    "ResistanceCombatTriangle",
                ],
            );
            [c[0], c[1], c[2], c[3], t[0], t[1], t[2]]
        };
        if !unchanged {
            return scoped();
        }
        let values = read_base();
        #[cfg(feature = "verify-stat-selection")]
        assert_eq!(
            values.map(f64::to_bits),
            scoped().map(f64::to_bits),
            "damage_type {dt}"
        );
        values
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

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{
        CombatStatsBlock, CurrencyQty, EquipmentCapability, Item, ItemCapabilities, StatKey,
        WeaponCapability,
    };

    #[test]
    fn damage_type_does_not_leak_weapon_damage_type_when_ctx_is_none() {
        let mut catalog = GameCatalog::default();
        let mut bonuses = ModifierBundle::default();
        bonuses.component.push(ComponentModifier {
            stat: StatKey {
                stats_type: CHARACTER.to_string(),
                name: "FlatPowerRating".to_string(),
            },
            value: 50.0,
            local_context: None,
            from_context: Some(serde_json::json!({ "DamageType": "A" })),
            condition: None,
            scaling: None,
        });
        catalog.items.insert(
            "sword_a".to_string(),
            Item {
                id: "sword_a".to_string(),
                display_name: "Sword A".to_string(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".to_string(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities {
                    equipment: Some(EquipmentCapability {
                        equipment_type: "MelvorBase:CombatEquipment".to_string(),
                        occupies_slots: vec![],
                        requirements: vec![],
                        stats: CombatStatsBlock::default(),
                        bonuses: Some(bonuses),
                        can_equip_quantity: false,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![],
                    }),
                    weapon: Some(WeaponCapability {
                        weapon_type: "MelvorBase:Melee".to_string(),
                        damage_type: "A".to_string(),
                        elements: vec![],
                        required_ammo_type: None,
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        let profile = PlayerProfile::default();
        let mut loadout = SkillLoadout::default();
        loadout
            .equipment
            .insert("MelvorBase:Weapon".to_string(), "sword_a".to_string());
        let ctx = ModifierContext::default();
        assert!(ctx.damage_type.is_none());

        let queries = CombatQueries::new(&catalog, &profile, &loadout, &ctx);
        assert_eq!(queries.damage_type("A")[0], 50.0);

        let mut b_ctx = ctx.clone();
        b_ctx.damage_type = Some("B".to_string());
        let expected_b = aggregate_stats(&catalog, &profile, &loadout, &b_ctx)
            .component_value(CHARACTER, "FlatPowerRating");
        assert_eq!(expected_b, 0.0);
        assert_eq!(queries.damage_type("B")[0], expected_b);
    }
}
