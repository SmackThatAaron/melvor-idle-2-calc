//! Shortlist ammunition by a real source for each owned weapon family.
//! A visible Fletching recipe alone does not unlock its tips or gems.
//! Full orders, including GP and combat costs, still go through the ledger.
use super::{
    BTreeMap, BTreeSet, CombatPresetInventory, GameCatalog, Item, PlayerProfile, RequirementKind,
    SourceKind,
};
use crate::chain::{probes::source_uses_excluded_skill, source_direct_costs};
use mi2_data::acquisition::CandidateSource;

const AMMO: &str = "MelvorBase:Ammo";
const WEAPON: &str = "MelvorBase:Weapon";

pub(crate) struct Refill {
    pub source_id: String,
    pub tier: u32,
    pub ready: bool,
}

pub(crate) fn is_ammo(c: &GameCatalog, id: &str) -> bool {
    c.items
        .get(id)
        .and_then(|it| it.capabilities.equipment.as_ref()?.ammo_type.as_ref())
        .is_some()
}

struct Sources<'a> {
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    excluded: &'a BTreeSet<String>,
}

impl Sources<'_> {
    fn allowed(&self, id: &str, s: &CandidateSource) -> bool {
        self.profile
            .preferred_sources
            .get(id)
            .is_none_or(|pin| pin == &s.source_id)
            && (self.excluded.is_empty()
                || !source_uses_excluded_skill(
                    self.catalog,
                    self.profile,
                    self.excluded,
                    &s.source_id,
                ))
    }

    fn ready(&self, kind: &SourceKind, visiting: &mut BTreeSet<String>) -> bool {
        match kind {
            SourceKind::Gathering { .. } => true,
            SourceKind::Openable { container_item_id } => {
                self.available(container_item_id, visiting)
            }
            SourceKind::Recipe { .. } | SourceKind::ShopPurchase { .. } => {
                let costs = source_direct_costs(self.catalog, kind);
                costs
                    .items
                    .iter()
                    .all(|line| line.quantity <= 0 || self.available(&line.item_id, visiting))
                    // An unlocked Slayer master can earn coins, but an
                    // unfunded 80,000-coin pack isn't a ready refill.
                    && costs.currencies.iter().all(|line| {
                        line.quantity <= 0
                            || crate::chain::is_gp_currency(&line.currency_id)
                            || self.profile.owned_pool.currency(&line.currency_id) >= line.quantity
                    })
            }
            _ => false,
        }
    }

    fn available(&self, id: &str, visiting: &mut BTreeSet<String>) -> bool {
        if !visiting.insert(id.into()) {
            return false;
        }
        let sources = self
            .catalog
            .acquisition_index
            .sources_for_item(id, self.profile, false);
        // An open combat drop can supply a raw ingredient (e.g. feathers)
        // even before Hunting. An unrelated locked gathering source does
        // not invalidate that producer. Safety and yield are checked later.
        let found = sources.iter().filter(|s| self.allowed(id, s)).any(|s| {
            matches!(
                &s.kind,
                SourceKind::CombatDrop { .. }
                    | SourceKind::SlayerMaster { .. }
                    | SourceKind::DungeonReward { .. }
                    | SourceKind::CombatAreaReward { .. }
            ) || self.ready(&s.kind, visiting)
        });
        visiting.remove(id);
        found
    }
}

pub(crate) fn strength(item: &Item) -> f64 {
    super::style_offense_score(item, "Ranged", None)
}

pub(crate) fn tier(equipment: &mi2_data::EquipmentCapability) -> u32 {
    equipment
        .requirements
        .iter()
        .filter_map(|r| match r.kind {
            RequirementKind::Level { level, .. } => Some(level),
            _ => None,
        })
        .max()
        .unwrap_or(1)
}

pub(crate) fn refill(
    c: &GameCatalog,
    p: &PlayerProfile,
    id: &str,
    excluded: &BTreeSet<String>,
) -> Option<Refill> {
    let equipment = c.items.get(id)?.capabilities.equipment.as_ref()?;
    equipment.ammo_type.as_ref()?;
    let tier = tier(equipment);
    let tree = Sources {
        catalog: c,
        profile: p,
        excluded,
    };
    c.acquisition_index
        .sources_for_item(id, p, false)
        .into_iter()
        .filter(|s| {
            matches!(
                &s.kind,
                SourceKind::Recipe { .. }
                    | SourceKind::ShopPurchase { .. }
                    | SourceKind::Gathering { .. }
            ) && tree.allowed(id, s)
        })
        .map(|s| {
            let ready = tree.ready(&s.kind, &mut BTreeSet::from([id.to_owned()]));
            let shop = matches!(s.kind, SourceKind::ShopPurchase { .. });
            (
                (!ready, shop),
                Refill {
                    tier,
                    ready,
                    source_id: s.source_id,
                },
            )
        })
        .min_by_key(|(order, _)| *order)
        .map(|(_, r)| r)
}

impl<'a> CombatPresetInventory<'a> {
    /// Keep a low-cost fallback and the strongest immediately producible
    /// ammo *per type*. A looted crossbow must not displace every bow.
    pub(crate) fn refill_presets(
        &self,
        c: &GameCatalog,
        p: &PlayerProfile,
        excluded: &BTreeSet<String>,
        qualifies: impl Fn(&mi2_data::AttackStance) -> bool + Copy,
    ) -> Vec<super::OwnedCombatPreset> {
        let mut out = vec![];
        let Some(weapons) = self.owned_by_slot.get(WEAPON) else {
            return out;
        };
        let Some(ammunition) = self.owned_by_slot.get(AMMO) else {
            return out;
        };
        let mut groups: BTreeMap<&str, Vec<(&Item, Refill)>> = BTreeMap::new();
        for item in ammunition {
            let Some(ty) = item
                .capabilities
                .equipment
                .as_ref()
                .and_then(|e| e.ammo_type.as_deref())
            else {
                continue;
            };
            if !weapons.iter().any(|w| {
                w.capabilities
                    .weapon
                    .as_ref()
                    .and_then(|w| w.required_ammo_type.as_deref())
                    == Some(ty)
            }) {
                continue;
            }
            if let Some(source) = refill(c, p, &item.id, excluded) {
                groups.entry(ty).or_default().push((item, source));
            }
        }
        for (ty, items) in groups {
            let basic = items.iter().min_by_key(|(_, s)| (!s.ready, s.tier));
            let strongest = items
                .iter()
                .filter(|(_, s)| s.ready)
                .max_by(|(a, _), (b, _)| strength(a).total_cmp(&strength(b)));
            for (item, _) in basic
                .into_iter()
                .chain(strongest.filter(|(it, _)| basic.is_none_or(|(b, _)| b.id != it.id)))
            {
                let mut kit = self.clone();
                kit.owned_by_slot.insert(AMMO.into(), vec![*item]);
                kit.owned_by_slot.insert(
                    WEAPON.into(),
                    weapons
                        .iter()
                        .copied()
                        .filter(|w| {
                            w.capabilities
                                .weapon
                                .as_ref()
                                .and_then(|w| w.required_ammo_type.as_deref())
                                == Some(ty)
                        })
                        .collect(),
                );
                out.extend(kit.presets_for(c, qualifies).into_iter().filter(|p| {
                    !p.is_equipped_baseline && p.loadout.equipment.get(AMMO) == Some(&item.id)
                }));
            }
        }
        out
    }
}
