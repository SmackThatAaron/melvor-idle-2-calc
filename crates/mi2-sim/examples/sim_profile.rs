//! Standalone CPU profiling & deterministic bit-exact benchmark harness for `mi2-sim`.
//!
//! Loads the live `MelvorBase.json` catalog from `MI2_BASE_JSON` (defaulting to
//! `$HOME/.cache/melvor-idle-2-calc/MelvorBase.json` + sibling `en_GB.po`).
//!
//! Build with debug info + frame pointers for `/usr/bin/sample`:
//!   CARGO_PROFILE_RELEASE_DEBUG=true RUSTFLAGS="-C force-frame-pointers=yes" \
//!     cargo build --release -p mi2-sim --example sim_profile
//!
//! Usage:
//!   sim_profile [all|rankings|chain|combat|guide|mastery] [--repeat N]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::evaluate_requirements;
use mi2_data::{GameCatalog, load_catalog_from_str};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget};
use mi2_sim::planner::guide::plan_guide_with_callbacks;
use mi2_sim::planner::{Goal, PlannerRequest};
use mi2_sim::runner::{
    CombatLabRequest, RankingSimOptions, SimJobToken, SimRunner, UpgradeRoiRequest,
};
use mi2_sim::skills::{SkillActionTarget, standard_xp_for_level};

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in msg.as_chunks::<64>().0 {
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

fn load_live_catalog() -> Arc<GameCatalog> {
    let base_path = std::env::var_os("MI2_BASE_JSON")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").expect("HOME or MI2_BASE_JSON must be set");
            PathBuf::from(home)
                .join(".cache")
                .join("melvor-idle-2-calc")
                .join("MelvorBase.json")
        });
    let json = std::fs::read_to_string(&base_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", base_path.display()));
    let po = base_path
        .parent()
        .map(|d| d.join("en_GB.po"))
        .filter(|p| p.is_file())
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    Arc::new(
        load_catalog_from_str(&json, &po, Default::default())
            .expect("load_catalog_from_str failed"),
    )
}

fn midgame_profile(catalog: &GameCatalog) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    let xp60 = standard_xp_for_level(60);
    for skill_id in catalog.skills.keys() {
        p.set_skill_progress(skill_id, 60, xp60);
    }
    p.owned_pool.set_currency("MelvorBase:GP", 5_000_000);
    p.owned_pool.set_currency("MelvorBase:SlayerCoins", 100_000);
    p.owned_pool.set_currency("MelvorBase:PrayerPoints", 50_000);

    for sp in catalog.shop_purchases.values() {
        if sp.id.contains("AutoEat") || sp.display_name.contains("Auto Eat") {
            p.shop_purchases.insert(sp.id.clone(), 1);
        }
    }

    for item in catalog.items.values() {
        if item.ignore_completion {
            continue;
        }
        let is_consumable_like = item.capabilities.food.is_some()
            || item.capabilities.hunting_trap.is_some()
            || item.capabilities.fishing_bait.is_some()
            || item.capabilities.compost.is_some()
            || item.capabilities.bury.is_some();
        let is_material_tag = item.bank_tags.iter().any(|t| {
            t.is_ingredient
                || t.bank_tag.contains("Ore")
                || t.bank_tag.contains("Bar")
                || t.bank_tag.contains("Log")
                || t.bank_tag.contains("Herb")
                || t.bank_tag.contains("Seed")
                || t.bank_tag.contains("Rune")
                || t.bank_tag.contains("Ammo")
                || t.bank_tag.contains("Potion")
                || t.bank_tag.contains("Food")
        });
        if is_consumable_like || is_material_tag {
            p.owned_pool.set_bank_quantity(&item.id, 5_000);
            if is_consumable_like
                || item
                    .capabilities
                    .toolbelt
                    .as_ref()
                    .is_some_and(|t| t.can_equip_quantity)
                || item
                    .capabilities
                    .equipment
                    .as_ref()
                    .is_some_and(|e| e.can_equip_quantity)
            {
                p.owned_pool.set_consumable_quantity(&item.id, 5_000);
            }
        }
        if let Some(eq) = &item.capabilities.equipment
            && evaluate_requirements(&eq.requirements, &p, catalog).is_unlocked()
        {
            p.owned_pool.set_bank_quantity(&item.id, 5_000);
        }
        if let Some(tb) = &item.capabilities.toolbelt
            && evaluate_requirements(&tb.requirements, &p, catalog).is_unlocked()
        {
            p.owned_pool.set_bank_quantity(&item.id, 5_000);
        }
    }

    p
}

/// Partial-bank profile with unlocked Mastery Guild ranks and only starter gear
/// so Upgrade ROI (`roi > 0`) and Source 7 `is_mastery_rank_met` are exercised.
fn partial_bank_mastery_profile(catalog: &GameCatalog) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    let xp60 = standard_xp_for_level(60);
    for skill_id in catalog.skills.keys() {
        p.set_skill_progress(skill_id, 60, xp60);
    }
    p.owned_pool.set_currency("MelvorBase:GP", 5_000_000);
    p.owned_pool.set_currency("MelvorBase:SlayerCoins", 100_000);
    p.owned_pool.set_currency("MelvorBase:PrayerPoints", 50_000);

    // Unlock up to the first 2 Mastery Guild ranks per skill so non-empty rank sets execute.
    let mut ranks_by_skill: BTreeMap<String, Vec<(f64, String)>> = BTreeMap::new();
    for rank in catalog.mastery_guild_ranks.values() {
        if let Some(ref skill_id) = rank.skill_id
            && rank.point_percent_required.is_finite()
            && rank.point_percent_required >= 0.0
        {
            ranks_by_skill
                .entry(skill_id.clone())
                .or_default()
                .push((rank.point_percent_required, rank.id.clone()));
        }
    }
    for (skill_id, mut list) in ranks_by_skill {
        list.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let set = p.mastery_guild_ranks.entry(skill_id).or_default();
        for (_, rid) in list.into_iter().take(2) {
            set.insert(rid);
        }
    }

    // Stock only food/runes/ammo/iron-tier starter gear so real shop/gear upgrades appear in ROI.
    for item in catalog.items.values() {
        if item.ignore_completion {
            continue;
        }
        if item.capabilities.food.is_some() {
            p.owned_pool.set_bank_quantity(&item.id, 1_000);
            p.owned_pool.set_consumable_quantity(&item.id, 1_000);
        } else if item.id.contains("Iron")
            || item.id.contains("Bronze")
            || item.id.contains("Normal")
        {
            p.owned_pool.set_bank_quantity(&item.id, 100);
        }
    }

    p
}

fn fresh_profile(catalog: &GameCatalog) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    for skill_id in catalog.skills.keys() {
        p.set_skill_progress(skill_id, 1, 0.0);
    }
    p
}

fn pick_chain_targets(catalog: &GameCatalog, profile: &PlayerProfile) -> Vec<ChainTarget> {
    let mut out = Vec::new();

    let artisan = catalog
        .artisan_recipes
        .values()
        .filter(|r| {
            r.ingredients.items.len() >= 2
                && evaluate_requirements(
                    &catalog.effective_artisan_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
        })
        .max_by_key(|r| {
            (
                r.skill_id == "MelvorBase:Smithing",
                r.ingredients.items.len(),
                r.base_experience as i64,
            )
        });
    if let Some(r) = artisan {
        out.push(ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: r.skill_id.clone(),
            recipe_id: r.id.clone(),
            alternative_reward_mode_id: None,
        }));
    }

    if let Some(a) = catalog.hunting_animals.values().find(|a| {
        evaluate_requirements(
            &catalog.effective_hunting_animal_requirements(a),
            profile,
            catalog,
        )
        .is_unlocked()
    }) {
        out.push(ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: a.id.clone(),
        }));
    }

    if let Some(e) = catalog
        .enemies
        .values()
        .filter(|e| {
            e.levels.get("MelvorBase:Hitpoints").copied().unwrap_or(0) <= 60
                && evaluate_requirements(&e.requirements, profile, catalog).is_unlocked()
        })
        .max_by_key(|e| (e.passives.len(), e.attacks.len(), e.stances.len()))
    {
        out.push(ChainTarget::Combat(CombatTarget::Enemy(e.id.clone())));
    }

    if let Some(r) = catalog.herblore_recipes.values().find(|r| {
        r.ingredients.items.len() >= 2
            && evaluate_requirements(
                &catalog.effective_herblore_recipe_requirements(r),
                profile,
                catalog,
            )
            .is_unlocked()
    }) {
        out.push(ChainTarget::SkillAction(SkillActionTarget::Herblore {
            recipe_id: r.id.clone(),
        }));
    } else if let Some(r) = catalog.cooking_recipes.values().find(|r| {
        evaluate_requirements(
            &catalog.effective_cooking_recipe_requirements(r),
            profile,
            catalog,
        )
        .is_unlocked()
    }) {
        out.push(ChainTarget::SkillAction(SkillActionTarget::Cooking {
            recipe_id: r.id.clone(),
        }));
    }

    out
}

fn pick_combat_targets(catalog: &GameCatalog, profile: &PlayerProfile) -> (String, Option<String>) {
    let enemy_id = catalog
        .enemies
        .values()
        .filter(|e| {
            let hp = e.levels.get("MelvorBase:Hitpoints").copied().unwrap_or(0);
            (20..=70).contains(&hp)
                && evaluate_requirements(&e.requirements, profile, catalog).is_unlocked()
        })
        .max_by_key(|e| (e.passives.len(), e.stances.len(), e.attacks.len()))
        .or_else(|| catalog.enemies.values().next())
        .expect("catalog must contain at least one enemy")
        .id
        .clone();
    let dungeon_id = catalog
        .dungeons
        .values()
        .find(|d| {
            !d.waves.is_empty()
                && evaluate_requirements(&d.unlock_requirements, profile, catalog).is_unlocked()
        })
        .or_else(|| catalog.dungeons.values().find(|d| !d.waves.is_empty()))
        .map(|d| d.id.clone());
    (enemy_id, dungeon_id)
}

#[inline(never)]
fn workload_rankings(catalog: &Arc<GameCatalog>, profile: &PlayerProfile) -> String {
    let runner = SimRunner::new(Arc::clone(catalog), profile.clone());
    let token = SimJobToken::new();
    let rows = runner
        .rank_skill_methods_with_progress(
            profile,
            None,
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                ..RankingSimOptions::default()
            },
            false,
            &token,
            |_| {},
            |_, _, _| {},
        )
        .expect("rankings failed");
    let xp_sum: f64 = rows
        .iter()
        .map(|r| r.effective_target_xp_per_hr)
        .filter(|v| v.is_finite())
        .sum();
    let gp_sum: f64 = rows
        .iter()
        .map(|r| r.true_net_gp_per_hr)
        .filter(|v| v.is_finite())
        .sum();
    let digest = sha256_hex(&serde_json::to_vec(&rows).expect("serialize rankings"));
    format!(
        "rows={} xp_sum={:.2} gp_sum={:.2} sha256={digest}",
        rows.len(),
        xp_sum,
        gp_sum
    )
}

#[inline(never)]
fn workload_chain(catalog: &Arc<GameCatalog>, profile: &PlayerProfile) -> String {
    let runner = SimRunner::new(Arc::clone(catalog), profile.clone());
    let token = SimJobToken::new();
    let targets = pick_chain_targets(catalog, profile);
    let mut reports = Vec::with_capacity(targets.len());
    let mut xp_sum = 0.0;
    let mut denom_sum = 0.0;
    for target in &targets {
        let mut req = ChainRequest::new(profile.clone(), target.clone());
        req.mode = CalcMode::SteadyState;
        req.stage1_trials = 100;
        req.stage2_trials = 500;
        req.seed = 42;
        let rep = runner
            .run_chain_two_stage(&req, &token, |_| {})
            .expect("chain failed");
        if rep.effective_target_xp_per_hr.is_finite() {
            xp_sum += rep.effective_target_xp_per_hr;
        }
        if rep.denominator_hours.is_finite() {
            denom_sum += rep.denominator_hours;
        }
        reports.push(rep);
    }
    let digest = sha256_hex(&serde_json::to_vec(&reports).expect("serialize chain reports"));
    format!(
        "targets={} xp_sum={:.2} denom_sum={:.4} sha256={digest}",
        targets.len(),
        xp_sum,
        denom_sum
    )
}

#[inline(never)]
fn workload_combat(
    catalog: &Arc<GameCatalog>,
    profile: &PlayerProfile,
    partial_mastery: &PlayerProfile,
) -> String {
    let runner = SimRunner::new(Arc::clone(catalog), profile.clone());
    let token = SimJobToken::new();
    let (enemy_id, dungeon_id) = pick_combat_targets(catalog, profile);
    let enemy_target = CombatTarget::Enemy(enemy_id.clone());

    let equipped = runner.auto_equip_best_owned(
        profile,
        &AutoEquipTarget::Combat(enemy_target.clone()),
        AutoEquipGoal::MaxXpPerHr,
        true,
    );
    let mut combat_profile = profile.clone();
    combat_profile.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        equipped.recommended_loadout.clone(),
    );

    let enemy_rep = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: combat_profile.clone(),
                target: enemy_target.clone(),
                loadout_override: Some(equipped.recommended_loadout.clone()),
                duration_hours: 1.0,
                trials: 400,
                seed: 42,
                ..CombatLabRequest::default()
            },
            &token,
        )
        .expect("enemy combat lab failed");

    let mut kills_sum = enemy_rep.kills_per_hr;
    let mut xp_sum = enemy_rep.total_xp_per_hr;
    let mut death_sum = enemy_rep.death_probability;
    let dungeon_rep = if let Some(ref did) = dungeon_id {
        let d_rep = runner
            .run_combat_lab(
                &CombatLabRequest {
                    profile: combat_profile,
                    target: CombatTarget::Dungeon(did.clone()),
                    loadout_override: Some(equipped.recommended_loadout.clone()),
                    duration_hours: 1.0,
                    trials: 400,
                    seed: 42,
                    ..CombatLabRequest::default()
                },
                &token,
            )
            .expect("dungeon combat lab failed");
        kills_sum += d_rep.kills_per_hr;
        xp_sum += d_rep.total_xp_per_hr;
        death_sum += d_rep.death_probability;
        Some(d_rep)
    } else {
        None
    };

    // Exercise Upgrade ROI on partial-bank + populated mastery-rank profile so roi > 0 & Source 7 runs.
    let roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: partial_mastery.clone(),
                target: ChainTarget::Combat(enemy_target),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 12,
                seed: 42,
            },
            &token,
        )
        .expect("combat upgrade roi failed");

    let payload = serde_json::json!({
        "equipped": equipped,
        "enemy": enemy_rep,
        "dungeon": dungeon_rep,
        "roi": roi,
    });
    let digest = sha256_hex(&serde_json::to_vec(&payload).expect("serialize combat payload"));
    format!(
        "enemy={} dungeon={} kills_sum={:.2} xp_sum={:.2} death_sum={:.4} roi={} sha256={digest}",
        enemy_id,
        dungeon_id.as_deref().unwrap_or("none"),
        kills_sum,
        xp_sum,
        death_sum,
        roi.entries.len()
    )
}

#[inline(never)]
fn workload_guide(catalog: &Arc<GameCatalog>, fresh: &PlayerProfile) -> String {
    let runner = SimRunner::new(Arc::clone(catalog), fresh.clone());
    let token = SimJobToken::new();
    let targets: BTreeMap<String, u32> = [
        ("MelvorBase:Mining", 50),
        ("MelvorBase:Smithing", 50),
        ("MelvorBase:Woodcutting", 50),
        ("MelvorBase:Firemaking", 50),
        ("MelvorBase:Cooking", 50),
    ]
    .into_iter()
    .filter(|(sid, _)| catalog.skills.contains_key(*sid))
    .map(|(sid, lvl)| (sid.to_owned(), lvl))
    .collect();
    let req = PlannerRequest {
        profile: fresh.clone(),
        goal: Goal::Guide {
            targets,
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: true,
            use_bank_stock: false,
        },
        max_upgrades: 10,
        setup_hours: 120.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let rep =
        plan_guide_with_callbacks(&runner, &req, &token, |_| {}, |_| {}).expect("guide failed");
    let mut g = rep.guide.expect("missing guide report");
    g.elapsed_ms = 0;
    let fastest = g.fastest.as_ref().expect("missing fastest guide strategy");
    let summary = format!(
        "total_h={:.3} active_h={:.3} unlocks={} phases={}",
        fastest.total_hours,
        fastest.active_hours,
        fastest.unlock_summary.len(),
        fastest.macro_phases.len()
    );
    let digest = sha256_hex(&serde_json::to_vec(&g).expect("serialize guide report"));
    format!("{summary} sha256={digest}")
}

#[inline(never)]
fn workload_mastery(catalog: &Arc<GameCatalog>, profile: &PlayerProfile) -> String {
    let runner = SimRunner::new(Arc::clone(catalog), profile.clone());
    let token = SimJobToken::new();
    let skills = [
        "MelvorBase:Mining",
        "MelvorBase:Smithing",
        "MelvorBase:Hunting",
        "MelvorBase:Attack",
    ];
    let mut reports = Vec::new();
    let mut steps = 0usize;
    let mut hours = 0.0f64;
    let mut ran = 0usize;
    for sid in skills {
        if !catalog.skills.contains_key(sid) {
            continue;
        }
        let req = MasteryRushRequest {
            profile: profile.clone(),
            skill_id: sid.to_owned(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        };
        if let Ok(rep) = plan_mastery_rush(catalog, &req, Some(runner.cache()), &token) {
            steps += rep.recommended_steps.len();
            if rep.total_rush_hours.is_finite() {
                hours += rep.total_rush_hours;
            }
            ran += 1;
            reports.push(rep);
        }
    }
    let digest = sha256_hex(&serde_json::to_vec(&reports).expect("serialize mastery reports"));
    format!("skills={ran} steps={steps} hours={hours:.3} sha256={digest}")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args
        .first()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("all");
    let repeat: usize = args
        .windows(2)
        .find(|w| w[0] == "--repeat")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(1)
        .max(1);

    let t_load = Instant::now();
    let catalog = load_live_catalog();
    let midgame = midgame_profile(&catalog);
    let partial_mastery = partial_bank_mastery_profile(&catalog);
    let fresh = fresh_profile(&catalog);
    eprintln!(
        "Loaded catalog ({} skills, {} items, {} enemies) in {:.2}s",
        catalog.skills.len(),
        catalog.items.len(),
        catalog.enemies.len(),
        t_load.elapsed().as_secs_f64()
    );

    let run_one = |name: &str, f: &dyn Fn() -> String| {
        for iter in 0..repeat {
            let t0 = Instant::now();
            let checksum = f();
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            println!("BENCH {name} iter={iter} ms={ms:.2} checksum={checksum}");
        }
    };

    match mode {
        "rankings" => run_one("rankings", &|| workload_rankings(&catalog, &midgame)),
        "chain" => run_one("chain", &|| workload_chain(&catalog, &midgame)),
        "combat" => run_one("combat", &|| {
            workload_combat(&catalog, &midgame, &partial_mastery)
        }),
        "guide" => run_one("guide", &|| workload_guide(&catalog, &fresh)),
        "mastery" => run_one("mastery", &|| workload_mastery(&catalog, &midgame)),
        "all" => {
            for iter in 0..repeat {
                let t0 = Instant::now();
                let c_r = workload_rankings(&catalog, &midgame);
                println!(
                    "BENCH rankings iter={iter} ms={:.2} checksum={c_r}",
                    t0.elapsed().as_secs_f64() * 1000.0
                );
                let t1 = Instant::now();
                let c_ch = workload_chain(&catalog, &midgame);
                println!(
                    "BENCH chain iter={iter} ms={:.2} checksum={c_ch}",
                    t1.elapsed().as_secs_f64() * 1000.0
                );
                let t2 = Instant::now();
                let c_co = workload_combat(&catalog, &midgame, &partial_mastery);
                println!(
                    "BENCH combat iter={iter} ms={:.2} checksum={c_co}",
                    t2.elapsed().as_secs_f64() * 1000.0
                );
                let t3 = Instant::now();
                let c_g = workload_guide(&catalog, &fresh);
                println!(
                    "BENCH guide iter={iter} ms={:.2} checksum={c_g}",
                    t3.elapsed().as_secs_f64() * 1000.0
                );
                let t4 = Instant::now();
                let c_m = workload_mastery(&catalog, &midgame);
                println!(
                    "BENCH mastery iter={iter} ms={:.2} checksum={c_m}",
                    t4.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
        other => {
            panic!("unknown workload '{other}' (expected all|rankings|chain|combat|guide|mastery)")
        }
    }
}
