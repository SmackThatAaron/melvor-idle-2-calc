use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment, PlayerProfile,
    RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::requirements::MAX_LIVE_SKILL_LEVEL;
use mi2_data::{GameCatalog, Item};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::cache::MicroBracketCache;
use mi2_sim::combat::tick::{ActiveConsumableMask, build_fight_snapshot};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, simulate_combat_trial_with_config,
};
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush_with_progress};
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget, auto_equip_best_owned_with_token};
use mi2_sim::passive::{PassiveDemand, partition_passive_slots, simulate_passive_trial};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::quests::{QuestProgressionRequest, plan_quest_progression};
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner, UpgradeRoiRequest};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
    standard_xp_for_level,
};
use mi2_sim::stats::{ModifierContext, aggregate_stats};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

const GP: &str = "MelvorBase:GoldPieces";
const COMBAT: &str = "MelvorBase:Combat";
const MINING: &str = "MelvorBase:Mining";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const AGILITY: &str = "MelvorBase:Agility";
const THIEVING: &str = "MelvorBase:Thieving";
const HUNTING: &str = "MelvorBase:Hunting";
const SMITHING: &str = "MelvorBase:Smithing";

fn load_live_catalog() -> Option<Arc<GameCatalog>> {
    let cache_path = std::env::var_os("MI2_BASE_JSON")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| Path::new(&h).join(".cache/melvor-idle-2-calc/MelvorBase.json"))
        })?;
    if !cache_path.exists() {
        return None;
    }
    let raw = std::fs::read_to_string(&cache_path).expect("read cached MelvorBase.json");
    Some(Arc::new(
        mi2_data::load_catalog_from_str(&raw, "MelvorBase", HashMap::new())
            .expect("load live catalog"),
    ))
}

fn fmix64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[derive(Default)]
struct Checksum(u64);

impl Checksum {
    fn feed_u64(&mut self, v: u64) {
        self.0 = fmix64(self.0 ^ fmix64(v.wrapping_add(0x9e37_79b9_7f4a_7c15)));
    }
    fn feed_usize(&mut self, v: usize) {
        self.feed_u64(v as u64);
    }
    fn feed_bool(&mut self, v: bool) {
        self.feed_u64(v as u64);
    }
    fn feed_f64(&mut self, v: f64) {
        let bits = if v == 0.0 {
            0.0f64.to_bits()
        } else {
            v.to_bits()
        };
        self.feed_u64(bits);
    }
    fn feed_str(&mut self, s: &str) {
        self.feed_usize(s.len());
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in s.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.feed_u64(h);
    }
    fn finish(self) -> u64 {
        self.0
    }
}

fn first_sorted_id<T>(map: &BTreeMap<String, T>) -> Option<&str> {
    map.keys().next().map(String::as_str)
}

fn build_synthetic_lategame_profile(catalog: &GameCatalog) -> (PlayerProfile, FixtureIds) {
    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Repeating(vec![8.0, 16.0]),
        ..Default::default()
    };

    // Level 85 across skills so late-game content, upgrades, quests, and mastery tasks are active
    // while Level/Next goals still have real gaps to level 99.
    let mut skill_ids: Vec<&String> = catalog.skills.keys().collect();
    skill_ids.sort();
    for sid in skill_ids {
        profile.set_skill_progress(sid, 85, standard_xp_for_level(85));
    }
    profile.owned_pool.currencies.insert(GP.into(), 50_000_000);
    for cid in catalog.currencies.keys() {
        profile
            .owned_pool
            .currencies
            .entry(cid.clone())
            .or_insert(5_000);
    }

    // Mark a broad deterministic subset of equipment, toolbelt gear, consumables, and bank items.
    let mut item_ids: Vec<&String> = catalog.items.keys().collect();
    item_ids.sort();
    let mut best_weapon_by_slot: BTreeMap<String, (&str, f64)> = BTreeMap::new();
    let mut food_id: Option<String> = None;
    let mut ammo_by_type: BTreeMap<String, String> = BTreeMap::new();
    for (idx, iid) in item_ids.iter().enumerate() {
        let item: &Item = &catalog.items[*iid];
        let is_consumable = item
            .capabilities
            .equipment
            .as_ref()
            .is_some_and(|e| e.can_equip_quantity || !e.consumes_on.is_empty())
            || item
                .capabilities
                .toolbelt
                .as_ref()
                .is_some_and(|t| t.can_equip_quantity || !t.consumes_on.is_empty())
            || item.capabilities.food.is_some();

        if is_consumable {
            // Keep bank stock realistic and non-zero for consumables/materials.
            if idx % 3 == 0 {
                profile.owned_pool.set_consumable_quantity(*iid, 5_000);
                profile
                    .owned_pool
                    .bank_quantities
                    .insert((*iid).clone(), 5_000);
            }
            if food_id.is_none()
                && item
                    .capabilities
                    .food
                    .as_ref()
                    .is_some_and(|f| f.base_healing >= 100)
            {
                food_id = Some((*iid).clone());
                profile.owned_pool.set_consumable_quantity(*iid, 20_000);
                profile
                    .owned_pool
                    .bank_quantities
                    .insert((*iid).clone(), 20_000);
            }
            if let Some(eq) = &item.capabilities.equipment
                && let Some(at) = &eq.ammo_type
            {
                ammo_by_type.entry(at.clone()).or_insert_with(|| {
                    profile.owned_pool.set_consumable_quantity(*iid, 20_000);
                    profile
                        .owned_pool
                        .bank_quantities
                        .insert((*iid).clone(), 20_000);
                    (*iid).clone()
                });
            }
        } else if idx % 4 == 0 {
            profile.owned_pool.mark_owned(*iid);
            profile
                .owned_pool
                .bank_quantities
                .insert((*iid).clone(), 200);
        }

        if let Some(eq) = &item.capabilities.equipment
            && let Some(w) = &item.capabilities.weapon
            && w.required_ammo_type.is_none()
            && eq.requirements.is_empty()
        {
            let pwr = eq.stats.power_ratings.values().copied().sum::<f64>();
            let cur = best_weapon_by_slot
                .get(&w.weapon_type)
                .map(|(_, v)| *v)
                .unwrap_or(-1.0);
            if pwr > cur {
                best_weapon_by_slot.insert(w.weapon_type.clone(), (iid.as_str(), pwr));
            }
        }
    }

    // Equip a solid deterministic melee weapon + food into Combat loadout.
    let melee_weapon = best_weapon_by_slot
        .values()
        .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(b.0)))
        .map(|(id, _)| (*id).to_string());
    let mut combat_lo = SkillLoadout::default();
    if let Some(wid) = melee_weapon {
        profile.owned_pool.mark_owned(&wid);
        combat_lo
            .equipment
            .insert("MelvorBase:Weapon".into(), wid.clone());
        if let Some(wt) = catalog.items[&wid]
            .capabilities
            .weapon
            .as_ref()
            .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
            && let Some(st) = wt.stances.first()
        {
            combat_lo.attack_stance = Some(st.clone());
        }
    }
    if let Some(fid) = &food_id {
        combat_lo.food = Some(ConsumableSlotConfig::new(
            fid.clone(),
            DepletionMode::Deplete,
        ));
    }
    profile.skill_loadouts.insert(COMBAT.into(), combat_lo);

    // Populate synthetic statistics maps to approximate a late-game save's clone/hash footprint.
    for (idx, iid) in item_ids.iter().take(600).enumerate() {
        let mut inner = HashMap::new();
        inner.insert("MelvorBase:ItemTimesFound".into(), (idx as f64) + 1.0);
        inner.insert("MelvorBase:ItemTimesSold".into(), (idx % 17) as f64);
        profile.item_statistics.insert((*iid).clone(), inner);
        if idx < 300 {
            profile.discovered_items.insert((*iid).clone());
        }
    }
    for (idx, eid) in catalog.enemies.keys().take(100).enumerate() {
        let mut inner = HashMap::new();
        inner.insert("MelvorBase:EnemyKills".into(), (idx as f64) + 5.0);
        profile.enemy_statistics.insert(eid.clone(), inner);
    }

    // Unlock first 6 Farming plots & assign a growing buff crop to trigger Pass-2a paths.
    let mut plot_ids: Vec<String> = catalog.farming_plots.keys().cloned().collect();
    plot_ids.sort();
    for pid in plot_ids.iter().take(6) {
        profile.farming.unlocked_plots.insert(pid.clone());
    }
    let buff_farming_recipe = catalog
        .farming_recipes
        .iter()
        .find(|(_, r)| r.bonuses_when_grown.is_some())
        .map(|(id, _)| id.clone());
    let plain_farming_recipe = catalog
        .farming_recipes
        .keys()
        .next()
        .cloned()
        .expect("farming recipe");
    if let (Some(pid), Some(rid)) = (plot_ids.first(), buff_farming_recipe.as_ref()) {
        profile.farming.plot_assignments.insert(
            pid.clone(),
            FarmingPlotAssignment {
                recipe_id: Some(rid.clone()),
                is_growing: Some(true),
                providing_bonuses: false,
                ..Default::default()
            },
        );
    }
    // Seed plenty of farming seeds & grain mill inputs.
    for r in catalog.farming_recipes.values() {
        for c in &r.ingredients.items {
            profile
                .owned_pool
                .set_consumable_quantity(&c.item_id, 50_000);
            profile
                .owned_pool
                .bank_quantities
                .insert(c.item_id.clone(), 50_000);
        }
    }
    for r in catalog.grain_mill_recipes.values() {
        for c in &r.ingredients.items {
            profile
                .owned_pool
                .set_consumable_quantity(&c.item_id, 50_000);
            profile
                .owned_pool
                .bank_quantities
                .insert(c.item_id.clone(), 50_000);
        }
    }

    // Unlock 3 Ranching lands & assign a treat-eating animal.
    let mut land_ids: Vec<String> = catalog.ranching_lands.keys().cloned().collect();
    land_ids.sort();
    for lid in land_ids.iter().take(3) {
        profile.ranching.unlocked_lands.insert(lid.clone());
    }
    let (ranch_animal_id, _) = catalog
        .ranching_animals
        .iter()
        .find(|(_, a)| !a.treats.is_empty() && a.lifespan_interval >= 48.0 * 3_600_000.0)
        .unwrap_or_else(|| {
            catalog
                .ranching_animals
                .iter()
                .next()
                .expect("ranch animal")
        });
    let ranch_animal_id = ranch_animal_id.clone();
    let ranch_enclosure_id = catalog
        .ranching_enclosures
        .iter()
        .find(|(_, e)| e.animals.contains(&ranch_animal_id))
        .map(|(id, _)| id.clone())
        .expect("enclosure for animal");
    if let Some(lid) = land_ids.first() {
        let mut a = RanchingEnclosureAssignment {
            enclosure_id: ranch_enclosure_id,
            ..Default::default()
        };
        a.auto_buy_animals.insert(ranch_animal_id.clone());
        profile.ranching.enclosures.insert(lid.clone(), a);
    }

    // Pick deterministic low-HP and mid-HP enemies, a dungeon, and a slayer master.
    let mut enemies_by_hp: Vec<(&str, u32)> = catalog
        .enemies
        .iter()
        .map(|(id, e)| {
            let hp = e.levels.get("MelvorBase:Hitpoints").copied().unwrap_or(10);
            (id.as_str(), hp)
        })
        .collect();
    enemies_by_hp.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(b.0)));
    let easy_enemy = enemies_by_hp[0].0.to_string();
    let tough_enemy = enemies_by_hp[enemies_by_hp.len() / 2].0.to_string();
    let dungeon_id = first_sorted_id(&catalog.dungeons)
        .expect("dungeon")
        .to_string();
    let slayer_master_id = first_sorted_id(&catalog.slayer_masters)
        .expect("slayer master")
        .to_string();

    let mining_recipe = first_sorted_id(&catalog.mining_recipes)
        .expect("mining recipe")
        .to_string();
    let wc_recipe = first_sorted_id(&catalog.woodcutting_recipes)
        .expect("wc recipe")
        .to_string();
    let agility_course = first_sorted_id(&catalog.agility_courses)
        .expect("agility course")
        .to_string();
    let agility_path = catalog.agility_courses[&agility_course]
        .paths
        .first()
        .expect("agility path")
        .clone();
    let thieving_recipe = first_sorted_id(&catalog.thieving_recipes)
        .expect("thieving recipe")
        .to_string();
    let grain_mill_recipe = first_sorted_id(&catalog.grain_mill_recipes)
        .expect("grain mill recipe")
        .to_string();
    let smithing_recipe = catalog
        .artisan_recipes
        .iter()
        .find(|(_, r)| {
            r.skill_id == SMITHING && !r.products.is_empty() && !r.ingredients.items.is_empty()
        })
        .map(|(id, _)| id.clone())
        .expect("smithing recipe");
    let smithing_item = catalog.artisan_recipes[&smithing_recipe].products[0]
        .item_id
        .clone();

    let ids = FixtureIds {
        easy_enemy,
        tough_enemy,
        dungeon_id,
        slayer_master_id,
        mining_recipe,
        wc_recipe,
        agility_course,
        agility_path,
        thieving_recipe,
        grain_mill_recipe,
        farming_recipe: plain_farming_recipe,
        ranch_animal_id,
        smithing_item,
    };

    // Seed inputs for a few shop purchases so upgrade ROI evaluates rich diffs.
    for sp in catalog.shop_purchases.values().take(10) {
        for c in &sp.costs.items {
            profile
                .owned_pool
                .set_consumable_quantity(&c.item_id, 50_000);
            profile
                .owned_pool
                .bank_quantities
                .insert(c.item_id.clone(), 50_000);
        }
    }

    (profile, ids)
}

struct FixtureIds {
    easy_enemy: String,
    tough_enemy: String,
    dungeon_id: String,
    slayer_master_id: String,
    mining_recipe: String,
    wc_recipe: String,
    agility_course: String,
    agility_path: String,
    thieving_recipe: String,
    grain_mill_recipe: String,
    farming_recipe: String,
    ranch_animal_id: String,
    smithing_item: String,
}

fn bench_stats_and_snapshots(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    ids: &FixtureIds,
) -> (f64, u64) {
    let mut cs = Checksum::default();
    let lo = profile.loadout_for_skill(COMBAT);
    let ctx = ModifierContext {
        skill_id: Some(COMBAT.into()),
        recipe_id: None,
        ..Default::default()
    };
    let easy = &catalog.enemies[&ids.easy_enemy];
    let tough = &catalog.enemies[&ids.tough_enemy];
    let cfg = CombatSimConfig::default();
    let mask = ActiveConsumableMask::initial(catalog, profile, &lo, &cfg);

    let t0 = Instant::now();
    for i in 0..500usize {
        let agg = aggregate_stats(catalog, profile, &lo, &ctx);
        if i == 0 || i == 499 {
            cs.feed_usize(agg.global_stats.len());
            cs.feed_usize(agg.component_stats.len());
            for (k, v) in agg.component_stats.iter().take(16) {
                cs.feed_str(k);
                cs.feed_f64(v.final_value);
            }
        }
    }
    for i in 0..100usize {
        let enemy = if i % 2 == 0 { easy } else { tough };
        let stance = enemy
            .stances
            .first()
            .map(|s| s.stance_id.as_str())
            .unwrap_or("");
        let snap = build_fight_snapshot(
            catalog, profile, &lo, &mask, enemy, stance, None, false, &cfg,
        );
        if i < 2 {
            cs.feed_usize(snap.player_base_levels.len());
            cs.feed_str(&snap.enemy_id);
        }
    }
    (t0.elapsed().as_secs_f64() * 1000.0, cs.finish())
}

fn bench_combat_and_slayer_mc(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    ids: &FixtureIds,
) -> (f64, u64) {
    let mut cs = Checksum::default();
    let cache = MicroBracketCache::new();
    let lo = profile.loadout_for_skill(COMBAT);
    let cfg = CombatSimConfig {
        max_duration_hours: 1.0,
        progression_mode: ProgressionMode::Dynamic,
        ..Default::default()
    };
    let t0 = Instant::now();
    for t in 0..4u64 {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(0xC0B0_0001 + t);
        let r = simulate_combat_trial_with_config(
            catalog,
            profile,
            &lo,
            &CombatTarget::Enemy(ids.easy_enemy.clone()),
            CombatStopCondition::DurationHours(1.0),
            Some(&cache),
            &cfg,
            &mut rng,
        );
        cs.feed_u64(r.kills);
        cs.feed_u64(r.currency_looted.values().sum());
        cs.feed_u64(r.deaths);
    }
    for t in 0..3u64 {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(0xC0B0_0101 + t);
        let r = simulate_combat_trial_with_config(
            catalog,
            profile,
            &lo,
            &CombatTarget::Enemy(ids.tough_enemy.clone()),
            CombatStopCondition::DurationHours(1.0),
            Some(&cache),
            &cfg,
            &mut rng,
        );
        cs.feed_u64(r.kills);
        cs.feed_u64(r.currency_looted.values().sum());
        cs.feed_u64(r.deaths);
    }
    {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(0xC0B0_0201);
        let r = simulate_combat_trial_with_config(
            catalog,
            profile,
            &lo,
            &CombatTarget::Dungeon(ids.dungeon_id.clone()),
            CombatStopCondition::DurationHours(1.0),
            Some(&cache),
            &cfg,
            &mut rng,
        );
        cs.feed_u64(r.kills);
        cs.feed_u64(r.currency_looted.values().sum());
        cs.feed_u64(r.deaths);
    }
    {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(0xC0B0_0301);
        let r = simulate_combat_trial_with_config(
            catalog,
            profile,
            &lo,
            &CombatTarget::SlayerMaster(ids.slayer_master_id.clone()),
            CombatStopCondition::DurationHours(1.0),
            Some(&cache),
            &cfg,
            &mut rng,
        );
        cs.feed_u64(r.kills);
        cs.feed_u64(r.currency_looted.values().sum());
        cs.feed_u64(r.deaths);
    }
    (t0.elapsed().as_secs_f64() * 1000.0, cs.finish())
}

fn bench_skills_and_passive(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    ids: &FixtureIds,
) -> (f64, u64) {
    let mut cs = Checksum::default();
    let cfg = SkillSimConfig {
        progression_mode: ProgressionMode::Dynamic,
        stop_condition: StopCondition::DurationHours(4.0),
        skill_level_cap: MAX_LIVE_SKILL_LEVEL,
        ..Default::default()
    };
    let t0 = Instant::now();
    let targets = [
        (
            0x101u64,
            MINING,
            SkillActionTarget::Mining {
                recipe_id: ids.mining_recipe.clone(),
            },
        ),
        (
            0x102u64,
            WOODCUTTING,
            SkillActionTarget::Woodcutting {
                recipe_id: ids.wc_recipe.clone(),
            },
        ),
        (
            0x103u64,
            AGILITY,
            SkillActionTarget::Agility {
                course_id: ids.agility_course.clone(),
                path_id: ids.agility_path.clone(),
            },
        ),
        (
            0x104u64,
            THIEVING,
            SkillActionTarget::Thieving {
                recipe_id: ids.thieving_recipe.clone(),
            },
        ),
    ];
    for (seed, sid, target) in targets {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
        let lo = profile.loadout_for_skill(sid);
        let out = simulate_skill_trial(catalog, profile, &lo, &target, &cfg, &mut rng);
        cs.feed_u64(out.actions_completed);
        cs.feed_f64(out.elapsed_hours);
        for (k, xp) in &out.xp_gained {
            cs.feed_str(k);
            cs.feed_f64(*xp);
        }
    }

    // Grain Mill large batch (deterministic, no RNG) + Farming/Ranching partition & trial.
    let demands = vec![
        PassiveDemand::grain_mill(&ids.grain_mill_recipe, 10_000),
        PassiveDemand::farming(&ids.farming_recipe, 0).with_duration_hours(48.0),
        PassiveDemand::ranching(&ids.ranch_animal_id, None, 0)
            .with_duration_hours(48.0)
            .with_use_treats(true),
    ];
    let plan = partition_passive_slots(catalog, profile, &demands, &profile.afk_schedule, false);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x201);
    let out = simulate_passive_trial(catalog, profile, &plan, &mut rng);
    cs.feed_f64(out.passive_wall_hours);
    for (iid, q) in &out.products {
        cs.feed_str(iid);
        cs.feed_u64(*q);
    }
    for (sid, xp) in &out.xp_by_skill {
        cs.feed_str(sid);
        cs.feed_f64(*xp);
    }
    (t0.elapsed().as_secs_f64() * 1000.0, cs.finish())
}

fn bench_auto_equip(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    ids: &FixtureIds,
) -> (f64, u64) {
    let mut cs = Checksum::default();
    let cache = MicroBracketCache::new();
    let token = SimJobToken::new();
    let t0 = Instant::now();
    let res_combat = auto_equip_best_owned_with_token(
        catalog,
        profile,
        &AutoEquipTarget::Combat(CombatTarget::Enemy(ids.easy_enemy.clone())),
        AutoEquipGoal::MaxXpPerHr,
        true,
        Some(&cache),
        Some(&token),
    )
    .expect("auto equip combat");
    cs.feed_f64(res_combat.recommended_xp_per_hr);
    cs.feed_usize(res_combat.candidates_evaluated);

    let res_skill = auto_equip_best_owned_with_token(
        catalog,
        profile,
        &AutoEquipTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: ids.mining_recipe.clone(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        true,
        Some(&cache),
        Some(&token),
    )
    .expect("auto equip mining");
    cs.feed_f64(res_skill.recommended_xp_per_hr);
    cs.feed_usize(res_skill.candidates_evaluated);

    let mut creq = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: ids.smithing_item.clone(),
        },
    );
    creq.mode = CalcMode::TargetQuantity(50);
    let res_chain = auto_equip_best_owned_with_token(
        catalog,
        profile,
        &AutoEquipTarget::Chain(Box::new(creq)),
        AutoEquipGoal::MaxNetGpPerHr,
        true,
        Some(&cache),
        Some(&token),
    )
    .expect("auto equip chain");
    cs.feed_f64(res_chain.recommended_net_gp_per_hr);
    cs.feed_usize(res_chain.candidates_evaluated);
    (t0.elapsed().as_secs_f64() * 1000.0, cs.finish())
}

fn bench_rankings_prewarm_4x(catalog: Arc<GameCatalog>, profile: &PlayerProfile) -> (f64, u64) {
    let mut cs = Checksum::default();
    let cache = Arc::new(MicroBracketCache::new());
    let runner = SimRunner::with_shared_cache(catalog, cache, profile.clone());
    let token = SimJobToken::new();
    let specs = [
        (Some(COMBAT), ObjectiveMetric::EffectiveTargetXpPerHr, true),
        (Some(COMBAT), ObjectiveMetric::TrueNetGpPerHr, true),
        (None, ObjectiveMetric::TrueNetGpPerHr, true),
        (None, ObjectiveMetric::TrueNetGpPerHr, false),
    ];
    let t0 = Instant::now();
    let (t0_dbg, r0) = (Instant::now(), ());
    let _ = (t0_dbg, r0);
    for (i, (skill, objective, use_bank_stock)) in specs.into_iter().enumerate() {
        let ts = Instant::now();
        let rows = runner
            .rank_skill_methods_with_progress(
                profile,
                skill,
                objective,
                RankingSimOptions {
                    use_bank_stock,
                    optimize_owned_gear: true,
                    include_craft_ups: false,
                    dynamic_leveling: false,
                    steady_state_hours: 2.0,
                    trials: 4,
                    ..Default::default()
                },
                false,
                &token,
                |_| {},
                |d, tot, name| {
                    if d == 0 || d == tot || d % 50 == 0 {
                        eprintln!(
                            "  [rankings spec {i}] {d}/{tot} {name} ({:.1}s)",
                            ts.elapsed().as_secs_f64()
                        );
                    }
                },
            )
            .expect("ranking spec");
        eprintln!(
            "  [rankings spec {i} DONE] {} rows in {:.1}s",
            rows.len(),
            ts.elapsed().as_secs_f64()
        );
        cs.feed_usize(rows.len());
        for r in rows.iter().take(12) {
            cs.feed_str(&r.target_id);
            cs.feed_f64(r.true_net_gp_per_hr);
            cs.feed_f64(r.effective_target_xp_per_hr);
            cs.feed_bool(r.uses_bank_stock);
        }
    }
    (t0.elapsed().as_secs_f64() * 1000.0, cs.finish())
}

fn bench_mastery_rush(catalog: &GameCatalog, profile: &PlayerProfile) -> (f64, u64) {
    let mut cs = Checksum::default();
    let cache = MicroBracketCache::new();
    let token = SimJobToken::new();
    let t0 = Instant::now();
    for sid in [MINING, COMBAT, HUNTING, SMITHING] {
        let req = MasteryRushRequest {
            profile: profile.clone(),
            skill_id: sid.into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        };
        let ts = Instant::now();
        let rep = plan_mastery_rush_with_progress(
            catalog,
            &req,
            Some(&cache),
            &token,
            &|d, tot, phase| {
                if d == 0 || d == tot || d % 25 == 0 {
                    eprintln!(
                        "  [mastery {sid}] {d}/{tot} {phase} ({:.1}s)",
                        ts.elapsed().as_secs_f64()
                    );
                }
            },
        )
        .expect("mastery rush");
        eprintln!(
            "  [mastery {sid} DONE] {} steps in {:.1}s",
            rep.recommended_steps.len(),
            ts.elapsed().as_secs_f64()
        );
        cs.feed_str(sid);
        cs.feed_usize(rep.recommended_steps.len());
        cs.feed_f64(rep.total_rush_hours);
        for st in rep.recommended_steps.iter().take(10) {
            cs.feed_str(&st.task_id);
            cs.feed_f64(st.cumulative_hours);
        }
    }
    (t0.elapsed().as_secs_f64() * 1000.0, cs.finish())
}

fn bench_route_planner_and_next(
    catalog: Arc<GameCatalog>,
    profile: &PlayerProfile,
    ids: &FixtureIds,
) -> (f64, u64) {
    let mut cs = Checksum::default();
    let cache = Arc::new(MicroBracketCache::new());
    let runner = SimRunner::with_shared_cache(catalog, cache, profile.clone());
    let token = SimJobToken::new();
    let goals = [
        (
            Goal::Level {
                skill_id: MINING.into(),
                level: 88,
                pin: None,
            },
            false,
        ),
        (
            Goal::Item {
                item_id: ids.smithing_item.clone(),
                quantity: 100,
                final_bank: false,
            },
            false,
        ),
        (Goal::Next {}, true),
    ];
    let t0 = Instant::now();
    for (goal, deep) in goals {
        let ts = Instant::now();
        let label = format!("{goal:?}");
        eprintln!("  [planner start] {label} deep={deep}");
        let req = PlannerRequest {
            profile: profile.clone(),
            goal,
            max_upgrades: 2,
            setup_hours: 1.0,
            excluded_skills: Default::default(),
            deep,
        };
        let rep = plan_route(&runner, &req, &token).expect("plan route");
        eprintln!(
            "  [planner DONE] {label} eval={} val={} in {:.1}s",
            rep.evaluated,
            rep.validated,
            ts.elapsed().as_secs_f64()
        );
        cs.feed_usize(rep.evaluated);
        cs.feed_usize(rep.validated);
        if let Some(f) = &rep.fastest {
            cs.feed_f64(f.hours);
            cs.feed_usize(f.steps.len());
        }
    }
    (t0.elapsed().as_secs_f64() * 1000.0, cs.finish())
}

fn bench_roi_afk_quests(
    catalog: Arc<GameCatalog>,
    profile: &PlayerProfile,
    ids: &FixtureIds,
) -> (f64, u64) {
    let mut cs = Checksum::default();
    let cache = Arc::new(MicroBracketCache::new());
    let runner = SimRunner::with_shared_cache(Arc::clone(&catalog), cache, profile.clone());
    let token = SimJobToken::new();
    let t0 = Instant::now();

    let roi_req = UpgradeRoiRequest {
        profile: profile.clone(),
        target: ChainTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: ids.mining_recipe.clone(),
        }),
        objective: ObjectiveMetric::TrueNetGpPerHr,
        use_bank_stock: true,
        include_unaffordable: true,
        max_results: 12,
        seed: 0x1234_5678,
    };
    let roi = runner.evaluate_upgrade_roi(&roi_req, &token).expect("roi");
    cs.feed_f64(roi.baseline_gp_per_hr);
    cs.feed_usize(roi.entries.len());
    for e in &roi.entries {
        cs.feed_str(&e.upgrade_id);
        cs.feed_f64(e.delta_gp_per_hr);
    }

    let mut chain_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: ids.smithing_item.clone(),
        },
    );
    chain_req.mode = CalcMode::TargetQuantity(100);
    chain_req.steady_state_hours = 8.0;
    let afk = runner
        .optimize_afk_schedule(&chain_req, &profile.afk_schedule, &token)
        .expect("afk schedule");
    cs.feed_f64(afk.true_net_gp_per_day);
    cs.feed_usize(afk.blocks.len());

    let quest_req = QuestProgressionRequest {
        profile: profile.clone(),
        use_bank_stock: true,
        min_thieving_success_chance: None,
    };
    let quests = plan_quest_progression(&catalog, &quest_req, &token).expect("quests");
    cs.feed_usize(quests.quests.len());
    for q in quests.quests.iter().take(15) {
        cs.feed_str(&q.quest_id);
        cs.feed_f64(q.total_estimated_hours);
    }
    (t0.elapsed().as_secs_f64() * 1000.0, cs.finish())
}

#[test]
#[ignore = "manual perf benchmark"]
fn perf_suite_live_catalog() {
    use std::io::Write;
    let catalog = load_live_catalog().expect("MelvorBase.json required for perf benchmark");
    let (profile, ids) = build_synthetic_lategame_profile(&catalog);

    println!("PERF_SUITE_RESULT");
    let _ = std::io::stdout().flush();
    let emit = |name: &str, t: f64, c: u64| {
        println!("{name:<29}: {t:9.2} ms | checksum={c:#018x}");
        let _ = std::io::stdout().flush();
        eprintln!("{name:<29}: {t:9.2} ms | checksum={c:#018x}");
    };

    let (t1, c1) = bench_stats_and_snapshots(&catalog, &profile, &ids);
    emit("1_stats_and_combat_snapshots", t1, c1);
    let (t2, c2) = bench_combat_and_slayer_mc(&catalog, &profile, &ids);
    emit("2_combat_and_slayer_mc", t2, c2);
    let (t3, c3) = bench_skills_and_passive(&catalog, &profile, &ids);
    emit("3_skills_and_passive", t3, c3);
    let (t4, c4) = bench_auto_equip(&catalog, &profile, &ids);
    emit("4_auto_equip_owned", t4, c4);
    let (t8, c8) = bench_roi_afk_quests(Arc::clone(&catalog), &profile, &ids);
    emit("8_upgrade_roi_afk_quests", t8, c8);
    let (t6, c6) = bench_mastery_rush(&catalog, &profile);
    emit("6_mastery_rush_multi_skill", t6, c6);
    let (t5, c5) = bench_rankings_prewarm_4x(Arc::clone(&catalog), &profile);
    emit("5_rankings_prewarm_4x", t5, c5);
    let (t7, c7) = bench_route_planner_and_next(Arc::clone(&catalog), &profile, &ids);
    emit("7_route_planner_and_next", t7, c7);
    let total = t1 + t2 + t3 + t4 + t5 + t6 + t7 + t8;
    println!("TOTAL                        : {total:9.2} ms");
    let _ = std::io::stdout().flush();
}

#[test]
#[ignore = "manual perf benchmark"]
fn perf_route_planner_parity() {
    let catalog = load_live_catalog().expect("MelvorBase.json required for perf benchmark");
    let (profile, ids) = build_synthetic_lategame_profile(&catalog);
    let (t7, c7) = bench_route_planner_and_next(Arc::clone(&catalog), &profile, &ids);
    println!("7_route_planner_and_next     : {t7:9.2} ms | checksum={c7:#018x}");
    assert_eq!(
        c7, 0xfa9be73edc7eb94e,
        "7_route_planner_and_next checksum drift"
    );
}

#[test]
fn perf_harness_checksum_is_deterministic() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let (profile, ids) = build_synthetic_lategame_profile(&catalog);
    let (_, a) = bench_stats_and_snapshots(&catalog, &profile, &ids);
    let (_, b) = bench_stats_and_snapshots(&catalog, &profile, &ids);
    assert_eq!(a, b);
    let (_, c) = bench_skills_and_passive(&catalog, &profile, &ids);
    let (_, d) = bench_skills_and_passive(&catalog, &profile, &ids);
    assert_eq!(c, d);
}
