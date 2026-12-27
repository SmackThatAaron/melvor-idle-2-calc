//! Exercise the production branch of each acquisition source independently.
//! This opt-in test uses the installed catalog and a synthetic, supplied profile.
//! It does not access a save. Preview unlocks are deliberate: eligibility under
//! ordinary progression is covered by catalog_sweep.rs.
#[path = "support/real_catalog.rs"]
mod game;
#[path = "support/skill_access.rs"]
mod skill_access;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

use mi2_data::GameCatalog;
use mi2_data::acquisition::SourceKind;
use mi2_data::profile::{
    ConsumableSlotConfig, DepletionMode, PlayerProfile, RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator,
};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::ProgressionMode;
use rayon::prelude::*;

fn stocked(c: &GameCatalog) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    skill_access::earn_skill_access(&mut p);
    for id in c.items.keys() {
        p.owned_pool.set_bank_quantity(id, 1_000_000_000);
    }
    for id in c.currencies.keys() {
        p.owned_pool.set_currency(id, 1_000_000_000);
    }
    for (id, tech) in &c.agility_techniques {
        p.set_agility_technique_level(id, tech.level_cap);
    }
    p.farming.unlocked_plots = c.farming_plots.keys().cloned().collect();
    p.ranching.unlocked_lands = c.ranching_lands.keys().cloned().collect();
    for shop in c
        .shop_purchases
        .values()
        .filter(|s| s.provides.items.is_empty())
    {
        p.set_shop_purchase(&shop.id, 1);
    }
    // Vale's permanent +5 percentage points brings Auto-Eat to 40% with
    // the shop tiers. Palace Vault can hit for 353, above 35% of 990 HP.
    p.unlock_astrology_major_node("MelvorBase:Vale", "MelvorBase:ValeMajor4");
    let mut kit = SkillLoadout::default();
    // The highest darkness in this build is 83. Stack the real 64-Light
    // offhand with a 10-Light ring, upgraded armour and a 3-Light sword.
    equip(
        c,
        &mut kit,
        &[
            "DawnsteelSword",
            "DawnsteelHelmetU",
            "DawnsteelPlatebodyU",
            "DawnsteelPlatelegsU",
            "DragonruneGloves",
            "DawnsteelBootsU",
            "DragonruneLanternLit",
            "GlowstoneRing",
        ],
    );
    if let Some(food) = c
        .items
        .values()
        .filter_map(|item| Some((item.capabilities.food.as_ref()?.base_healing, &item.id)))
        .max()
    {
        kit.food = Some(ConsumableSlotConfig::new(food.1, DepletionMode::Deplete));
    }
    kit.attack_stance = Some("MelvorBase:Slash".into());
    for id in c.skills.keys() {
        p.set_skill_level(id, mi2_data::requirements::MAX_LIVE_SKILL_LEVEL);
        if matches!(id.as_str(), "MelvorBase:Thieving" | "MelvorBase:Agility") {
            p.skill_loadouts.insert(id.clone(), kit.clone());
        }
    }
    p.skill_loadouts.insert("MelvorBase:Combat".into(), kit);
    for piece in ["LightHeadwear", "LightBody", "LightPants", "LightBoots"] {
        add_tool(
            c,
            p.skill_loadouts.get_mut("MelvorBase:Agility").unwrap(),
            piece,
        );
    }
    p
}

fn equip(c: &GameCatalog, kit: &mut SkillLoadout, pieces: &[&str]) {
    for piece in pieces {
        let id = format!("MelvorBase:{piece}");
        let gear = c.items[&id].capabilities.equipment.as_ref().unwrap();
        let slot = c
            .equipment_slots
            .values()
            .find(|s| s.fits_type == gear.equipment_type)
            .unwrap();
        kit.equipment.insert(slot.id.clone(), id);
    }
}

fn add_tool(c: &GameCatalog, kit: &mut SkillLoadout, piece: &str) {
    let id = format!("MelvorBase:{piece}");
    let slot = &c.items[&id]
        .capabilities
        .toolbelt
        .as_ref()
        .unwrap()
        .fits_in_slot;
    kit.toolbelt.insert(slot.clone(), id);
}

fn equip_ranged(c: &GameCatalog, kit: &mut SkillLoadout) {
    kit.equipment.clear();
    equip(
        c,
        kit,
        &[
            "KelsarinBow",
            "DragonBoneArrow",
            "DrownedCowl",
            "DrownedBody",
            "DrownedChaps",
            "DrownedBoots",
        ],
    );
    kit.attack_stance = Some("MelvorBase:Accurate".into());
    kit.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:DragonBoneArrow",
        DepletionMode::Deplete,
    ));
}

fn equip_greatsword(c: &GameCatalog, kit: &mut SkillLoadout) {
    kit.equipment.clear();
    equip(
        c,
        kit,
        &[
            "DragonruneGreatsword",
            "DragonruneHelmet",
            "DragonrunePlatebody",
            "DragonrunePlatelegs",
            "DragonruneBoots",
        ],
    );
}

fn prepare_source(
    p: &mut PlayerProfile,
    c: &GameCatalog,
    id: &str,
    source: &SourceKind,
    conditional: bool,
) {
    match source {
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Ranching" => {
            prepare_enclosure(p, c, recipe_id);
        }
        SourceKind::Gathering {
            skill_id,
            recipe_id,
        } if conditional => {
            assert_eq!(skill_id, "MelvorBase:Mining");
            let recipe = &c.mining_recipes[recipe_id];
            let pick = if recipe.bar_item.as_deref() == Some(id) {
                "InfernalPickaxe"
            } else if recipe.stone_item.as_deref() == Some(id)
                || c.mining_stone_items.iter().any(|stone| stone == id)
            {
                "StonersPickaxe"
            } else {
                "EssenceImbuedPickaxe"
            };
            add_tool(
                c,
                p.skill_loadouts.entry(skill_id.clone()).or_default(),
                pick,
            );
        }
        // Keep the lantern for dark areas. Blood Sanctum needs the
        // greatsword's damage to overcome healing.
        SourceKind::DungeonReward { dungeon_id } if dungeon_id == "MelvorBase:BloodSanctum" => {
            equip_greatsword(c, p.skill_loadouts.get_mut("MelvorBase:Combat").unwrap());
        }
        SourceKind::CombatDrop { enemy_id, .. } => {
            let enemy = &c.enemies[enemy_id];
            let kit = p.skill_loadouts.get_mut("MelvorBase:Combat").unwrap();
            if enemy
                .passives
                .iter()
                .any(|s| s == "MelvorBase:RangedVulnerable")
                || matches!(
                    enemy_id.as_str(),
                    "MelvorBase:KelsarinWarmage"
                        | "MelvorBase:BloodSummoner"
                        | "MelvorBase:DrownedOvermind"
                        | "MelvorBase:Talm"
                )
            {
                equip_ranged(c, kit);
            } else if enemy
                .passives
                .iter()
                .any(|s| s == "MelvorBase:MagicVulnerable")
            {
                kit.equipment.clear();
                equip(
                    c,
                    kit,
                    &[
                        "FireFuryWand",
                        "FireWizardHatU",
                        "FireWizardRobesU",
                        "FireWizardBottomsU",
                        "FireWizardBootsU",
                    ],
                );
                kit.attack_stance = Some("MelvorBase:Offensive".into());
                kit.magic_spell = Some("MelvorBase:FireTorrent".into());
            }
        }
        _ => {}
    }
    if matches!(
        source,
        SourceKind::CombatDrop { .. } | SourceKind::DungeonReward { .. }
    ) {
        let kit = p.skill_loadouts.get_mut("MelvorBase:Combat").unwrap();
        equip(
            c,
            kit,
            &[
                "SilverDiamondRing",
                "SilverDiamondAmulet",
                "GriffinCloak",
                "BloodHeartGloves",
            ],
        );
        let prayer = if kit.ammo.is_some() {
            "Rigour"
        } else if kit.magic_spell.is_some() {
            "Augury"
        } else {
            "Piety"
        };
        for (slot, prayer) in [("CombatSlot1", prayer), ("CombatSlot2", "Defiance")] {
            let slot = &c.prayer_slots[&format!("MelvorBase:{slot}")];
            let prayer = &c.prayers[&format!("MelvorBase:{prayer}")];
            assert_eq!(slot.fits_type, prayer.fits_in_slot);
            kit.prayers.insert(slot.id.clone(), prayer.id.clone());
        }
        kit.prayer_depletion_mode = DepletionMode::Deplete;
    }
    // A goal may be an equipped item itself. Its pin has to stand alone.
    for kit in p.skill_loadouts.values_mut() {
        kit.equipment.retain(|_, v| v != id);
        kit.toolbelt.retain(|_, v| v != id);
        if kit.ammo.as_ref().is_some_and(|a| a.item_id == id) {
            kit.ammo = None;
        }
        if kit.food.as_ref().is_some_and(|f| f.item_id == id) {
            kit.food = None;
        }
    }
}

fn prepare_enclosure(p: &mut PlayerProfile, c: &GameCatalog, animal: &str) {
    if let Some(land) = c.ranching_lands.keys().next()
        && let Some(enc) = c
            .ranching_enclosures
            .values()
            .find(|e| e.animals.iter().any(|s| s == animal))
    {
        p.ranching.enclosures.insert(
            land.clone(),
            RanchingEnclosureAssignment {
                enclosure_id: enc.id.clone(),
                auto_buy_animals: BTreeSet::from([animal.to_owned()]),
                ..Default::default()
            },
        );
    }
}

#[test]
#[ignore = "requires a local game installation, all item-source pairs"]
fn all_funded_acquisitions() {
    let c = Arc::new(mastery::installed());
    let p = stocked(&c);
    let runner = SimRunner::new(c.clone(), p.clone());
    let selected = std::env::var("MI2_FUNDED_FILTER").unwrap_or_default();
    let seed = std::env::var("MI2_FUNDED_SEED")
        .ok()
        .map(|s| s.parse::<u64>().expect("MI2_FUNDED_SEED must be a u64"));
    let started = Instant::now();
    let mut work = Vec::new();
    for id in c.items.keys() {
        let mut unique = BTreeSet::new();
        for src in c
            .acquisition_index
            .sources_for_item(id, &p, true)
            .into_iter()
            .filter(|s| s.kind != SourceKind::UseBankStock)
        {
            assert!(
                unique.insert(src.source_id.clone()),
                "duplicate {id} / {}",
                src.source_id
            );
            if id.contains(&selected) || src.source_id.contains(&selected) {
                work.push((id, src));
            }
        }
        assert!(!unique.is_empty(), "No sources indexed for {id}");
    }
    assert!(!work.is_empty());
    let rows: Vec<_> = work
        .par_iter()
        .map(|(id, src)| {
            let id = *id;
            let key = &src.source_id;
            let mut profile = p.clone();
            profile.owned_pool.set_bank_quantity(id, 0);
            prepare_source(
                &mut profile,
                &c,
                id,
                &src.kind,
                src.expected_quantity_per_action.is_none(),
            );
            let mut req = ChainRequest::new(
                profile,
                ChainTarget::Item {
                    item_id: id.to_owned(),
                },
            );
            req.mode = CalcMode::TargetQuantity(1);
            req.fund_gp = true;
            if let Some(seed) = seed {
                req.seed = seed;
            }
            req.denominator = RateDenominator::WallClockMax;
            req.objective = ObjectiveMetric::FastestTime;
            req.stage1_trials = 1;
            req.stage2_trials = 1;
            req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
            req.preview_locked = true;
            req.use_bank_for_submaterials = true;
            req.node_overrides.insert(
                id.clone(),
                ChainNodeOverride {
                    source_id: Some(key.clone()),
                    use_bank_first: Some(false),
                    ..Default::default()
                },
            );
            let now = Instant::now();
            let result = runner.run_chain_two_stage(&req, &SimJobToken::new(), |_| {});
            if now.elapsed().as_secs_f64() > 2. {
                eprintln!("Long source {id} {key} {:?}", now.elapsed());
            }
            let Ok(r) = result else {
                return (id, key, "error", format!("{:?}", result.unwrap_err()));
            };
            let root = &r.root;
            fn extra_gp(n: &mi2_sim::chain::NodeReport) -> f64 {
                n.surplus_gp + n.earned_gp + n.children.iter().map(extra_gp).sum::<f64>()
            }
            assert!(
                (extra_gp(root) - r.byproduct_gp).abs() <= 1e-7 * r.byproduct_gp.abs().max(1.),
                "{id} via {key} credited {} GP to suppliers but reported {}",
                extra_gp(root),
                r.byproduct_gp,
            );
            assert!(
                r.output_quantity.is_finite()
                    && r.output_quantity >= 0.
                    && r.wall_clock_hours.is_finite()
                    && r.wall_clock_hours >= 0.,
                "{id} {key}"
            );
            let success = r.goal_completed_trials == Some(1);
            if success {
                assert!(
                    r.output_quantity >= 1. && root.qty_from_bank == 0.,
                    "{id} {key}"
                );
                // Thieving stages and other intermediate events can drop the
                // requested item before a full action is counted.
                assert!(
                    r.wall_clock_hours > 0.
                        || root.actions_completed > 0.
                        || matches!(
                            &src.kind,
                            SourceKind::QuestReward { .. } | SourceKind::MasteryGuildReward { .. }
                        ),
                    "{id} {key} no action"
                );
            }
            let outcome = if root.source_id != *key {
                "wrong_source"
            } else if success
                && matches!(
                    src.kind,
                    SourceKind::QuestReward { .. } | SourceKind::MasteryGuildReward { .. }
                )
            {
                "finite_grant"
            } else if success {
                "delivered"
            } else if r.death_probability > 0. {
                "died"
            } else if root.actions_completed == 0. {
                "no_action"
            } else if r.any_cycle_detected {
                "cycle"
            } else {
                "short"
            };
            let detail = if matches!(outcome, "delivered" | "finite_grant") {
                String::new()
            } else {
                format!(
                    "{} {} actions, {:.4}h, {:?}",
                    root.source_id,
                    root.actions_completed,
                    r.wall_clock_hours,
                    r.warnings.iter().take(3).collect::<Vec<_>>()
                )
            };
            (id, key, outcome, detail)
        })
        .collect();
    let mut counts = BTreeMap::new();
    let mut per_item = BTreeMap::<_, BTreeSet<_>>::new();
    for (id, _, result, _) in &rows {
        *counts.entry(result).or_insert(0) += 1;
        per_item.entry(id).or_default().insert(*result);
    }
    let unsatisfied: Vec<_> = per_item
        .iter()
        .filter(|(_, outcomes)| {
            !outcomes.contains("delivered") && !outcomes.contains("finite_grant")
        })
        .map(|(id, _)| *id)
        .collect();
    eprintln!(
        "{} items / {} sources in {:?}: {counts:?}. Items without a successful pin: {}.",
        per_item.len(),
        rows.len(),
        started.elapsed(),
        unsatisfied.len()
    );
    if std::env::var_os("MI2_FUNDED_DIAGNOSTICS").is_some() {
        let dir = tempfile::Builder::new()
            .prefix("mi2-funded-")
            .tempdir()
            .unwrap();
        let mut file = std::io::BufWriter::new(
            std::fs::File::create(dir.path().join("sources.jsonl")).unwrap(),
        );
        for row in &rows {
            serde_json::to_writer(&mut file, row).unwrap();
            writeln!(file).unwrap();
        }
        file.flush().unwrap();
        eprintln!("Diagnostics at {}", dir.keep().display());
    }
    let failed: Vec<_> = rows
        .iter()
        .filter(|(_, _, outcome, _)| !matches!(*outcome, "delivered" | "finite_grant"))
        .take(12)
        .collect();
    assert!(
        failed.is_empty(),
        "Unfulfilled source pins (first 12): {failed:?}"
    );
    assert!(unsatisfied.is_empty(), "{unsatisfied:?}");
}
#[path = "catalog_funded/combat.rs"]
mod combat;
#[path = "catalog_funded/mastery.rs"]
mod mastery;

#[path = "catalog_funded/guild.rs"]
mod guild;

#[path = "catalog_funded/stock.rs"]
mod stock;
