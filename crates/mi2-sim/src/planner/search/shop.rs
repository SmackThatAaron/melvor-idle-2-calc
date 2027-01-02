//! Candidate discovery for specific goals. Mandatory access and optional
//! improvements share the order builder and the funded replay in purchases.
use super::*;
#[path = "herblore.rs"]
mod herblore;
use crate::combat::tick::find_enemy_area;
use mi2_data::requirements::{RequirementKind, evaluate_requirements};

/// A single access purchase can open an entire category. Train to the
/// earliest usable recipe for each combination, then let normal level
/// checkpoints discover later recipes without ordering the same tier again.
pub(super) fn method_gates(
    methods: &[crate::runner::RankingCandidate],
    skill: &str,
    goal: u32,
    profile: &PlayerProfile,
) -> Vec<RequirementStatus> {
    let mut choices = BTreeMap::new();
    for method in methods {
        let status = &method.requirement_status;
        if !status
            .unmet()
            .iter()
            .any(|m| matches!(m.kind.as_str(), "ShopPurchase" | "QuestComplete"))
            || !plannable_gates(status, profile)
        {
            continue;
        }
        let level = gate(status, skill).unwrap_or(0);
        if level >= goal {
            continue;
        }
        let key: BTreeSet<_> = status
            .unmet()
            .iter()
            .filter(|m| m.kind != "Level" || m.target_id.as_deref() != Some(skill))
            .map(|m| (&m.kind, &m.target_id, m.required.map(f64::to_bits)))
            .collect();
        let entry = choices.entry(key).or_insert((level, status));
        if level < entry.0 {
            *entry = (level, status);
        }
    }
    let mut ordered = choices.into_values().collect::<Vec<_>>();
    ordered.sort_by_key(|(level, _)| *level);
    ordered
        .into_iter()
        .map(|(_, status)| status.clone())
        .collect()
}

fn target_area<'a>(catalog: &'a GameCatalog, target: &'a CombatTarget) -> Option<&'a str> {
    match target {
        CombatTarget::Enemy(id) => find_enemy_area(catalog, id),
        CombatTarget::EnemyInArea { area_id, .. } | CombatTarget::Dungeon(area_id) => Some(area_id),
        CombatTarget::SlayerMaster(_) => None,
    }
}

pub(super) fn combat_gate(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &CombatTarget,
) -> Option<RequirementStatus> {
    let mut requirements = Vec::new();
    match target {
        CombatTarget::Enemy(id) | CombatTarget::EnemyInArea { enemy_id: id, .. } => {
            requirements.extend(catalog.effective_enemy_requirements(catalog.enemies.get(id)?));
        }
        CombatTarget::SlayerMaster(id) => requirements
            .extend(catalog.effective_slayer_master_requirements(catalog.slayer_masters.get(id)?)),
        CombatTarget::Dungeon(_) => (),
    }
    if let Some(area) = target_area(catalog, target) {
        if let Some(a) = catalog.combat_areas.get(area) {
            requirements.extend(catalog.effective_combat_area_requirements(a));
        } else if let Some(d) = catalog.dungeons.get(area) {
            requirements.extend(catalog.effective_dungeon_requirements(d));
        }
    }
    let status = evaluate_requirements(&requirements, profile, catalog);
    status
        .unmet()
        .iter()
        .any(|m| matches!(m.kind.as_str(), "ShopPurchase" | "QuestComplete"))
        .then_some(status)
}

pub(super) fn shortlist(
    ctx: &Context<'_>,
    path: &Path,
    search: &Search,
) -> Vec<purchases::Purchase> {
    let catalog = ctx.catalog();
    let profile = &path.ledger.profile;
    let limit = ctx.req.max_upgrades.saturating_sub(path.upgrade_count());
    let mut skills = BTreeSet::new();
    let mut counters = BTreeSet::new();
    let mut area = None;
    match &ctx.req.goal {
        Goal::Level { skill_id, .. } | Goal::Mastery { skill_id, .. } => {
            skills.insert(skill_id.clone());
            if catalog.skills.get(skill_id).is_some_and(|s| s.is_combat) {
                skills.insert("MelvorBase:Combat".into());
            }
        }
        Goal::Combat { target, .. } => {
            area = target_area(catalog, target);
            skills.insert("MelvorBase:Combat".into());
        }
        Goal::Item { .. } => (),
        Goal::Next {} | Goal::Guide { .. } => return vec![],
    }
    for target in &search.targets {
        skills.extend(upgrades::goal_scope(catalog, profile, target).skills);
    }
    // Consider improvements to the supplies of the best pilot, too.
    if let Some(best) = search.candidates.iter().min_by(|a, b| path_order(a, b)) {
        skills.extend(
            best.ledger
                .steps
                .iter()
                .filter_map(|s| catalog.skills.get(&s.step.skill_id).map(|s| s.id.clone())),
        );
    }
    if skills.contains("MelvorBase:Farming") {
        for r in catalog.farming_recipes.values() {
            for requirement in r
                .automation_requirements
                .iter()
                .chain(&r.free_auto_watering_requirements)
            {
                if let RequirementKind::ShopPurchase { purchase_id, .. } = &requirement.kind {
                    counters.insert(purchase_id.clone());
                }
            }
        }
    }
    let mut candidates = purchases::discover_including(catalog, profile, limit, &counters)
        .into_iter()
        .filter_map(|p| {
            p.priority(ctx, path, &skills, &counters, area)
                .map(|score| (score, p))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    candidates.into_iter().map(|(_, p)| p).collect()
}

impl Context<'_> {
    /// Some guild tasks name a recipe directly. If its gate is missing it
    /// never appears in the rate table, so there is no input bill to unlock.
    /// Reopen only activities matched to an outstanding task, then let the
    /// guild solver recompute rates, progress and eligibility from the new state.
    pub(in crate::planner) fn unlock_guild_activity(
        &self,
        path: &Path,
        skill: &str,
        tasks: &[crate::mastery::MasteryRushTaskRow],
    ) -> Result<Option<Path>> {
        let catalog = self.catalog();
        if crate::mastery::locked_skill(catalog, &path.ledger.profile, skill).is_some() {
            return self.open_skill(path, skill).map(Some);
        }
        if matches!(skill, "MelvorBase:Magic" | "MelvorBase:Ranged")
            && let Ok(opened) = self.open_training(path, skill)
            && opened.ops.len() > path.ops.len()
        {
            return Ok(Some(opened));
        }
        if skill == "MelvorBase:Slayer"
            && let Some(level) =
                guide::validate::combat_training::slayer_hp_gate(catalog, &path.ledger.profile)
        {
            return run_ops(
                self,
                path,
                &[Op::CombatLevel {
                    skill: "MelvorBase:Hitpoints",
                    level,
                }],
                SEED,
            )
            .map(Some);
        }
        let filters = tasks
            .iter()
            .filter(|r| {
                matches!(r.status, crate::mastery::MasteryTaskStatus::Locked)
                    && r.remaining_progress > 0.
            })
            .filter_map(|r| {
                let task = catalog.mastery_guild_tasks.get(&r.task_id)?;
                task.goal
                    .as_ref()
                    .or(task.condition_goal.as_ref())
                    .or_else(|| catalog.mastery_guild_triggers.get(&r.task_id))?
                    .get("Data")
            })
            .collect::<Vec<_>>();
        let combat = catalog.skills.get(skill).is_some_and(|s| s.is_combat);
        if !filters.is_empty() {
            if skill == "MelvorBase:Farming" {
                // A plot is its own purchase, not a ShopPurchase. Open only
                // categories needed for remaining tasks with a live recipe.
                let mut categories = BTreeSet::new();
                for recipe in catalog.farming_recipes.values() {
                    if filters.iter().any(|data| {
                        if let Some(id) = data["Recipe"].as_str() {
                            return id == recipe.id;
                        }
                        if let Some(id) = data["Item"].as_str() {
                            return id == recipe.product.item_id;
                        }
                        false
                    }) {
                        categories.insert(&recipe.category);
                    }
                }
                let mut best = None;
                for category in categories {
                    match self.farming_plot(path, Some(category)) {
                        Ok(opened)
                            if opened.ops.len() > path.ops.len()
                                && best
                                    .as_ref()
                                    .is_none_or(|b: &Path| opened.cost() < b.cost()) =>
                        {
                            best = Some(opened)
                        }
                        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                        _ => {}
                    }
                }
                if best.is_some() {
                    return Ok(best);
                }
            }
            let mut best = if skill == "MelvorBase:Herblore" {
                herblore::unlock(self, path, tasks)?
            } else {
                None
            };
            let mut tried = BTreeSet::new();
            let candidate_skill = if combat && skill != "MelvorBase:Slayer" {
                "MelvorBase:Combat"
            } else {
                skill
            };
            let mut candidates =
                self.training_candidates(&path.ledger.profile, Some(candidate_skill), true);
            if skill == "MelvorBase:Slayer" {
                candidates.extend(self.training_candidates(
                    &path.ledger.profile,
                    Some("MelvorBase:Combat"),
                    true,
                ));
            }
            for row in candidates {
                self.check()?;
                let status = &row.requirement_status;
                if !status
                    .unmet()
                    .iter()
                    .any(|m| matches!(m.kind.as_str(), "ShopPurchase" | "QuestComplete"))
                    || !plannable_gates(status, &path.ledger.profile)
                {
                    continue;
                }
                let id = target_key(&row.target);
                let relevant = filters.iter().any(|data| {
                    if let Some(target) =
                        ["Recipe", "Animal", "Enemy"].into_iter().find_map(|key| {
                            data.get(key)
                                .and_then(|s| s.as_str())
                                .filter(|s| !s.is_empty())
                        })
                    {
                        return target == id;
                    }
                    if let Some(animal) = catalog.ranching_animals.get(id)
                        && let Some(item) = data["Item"].as_str()
                    {
                        return animal
                            .products
                            .iter()
                            .any(|product| product.item_id == item);
                    }
                    if let Some(r) = catalog.herblore_recipes.get(id) {
                        let mut restricted = false;
                        for (field, value) in [
                            ("Category", &r.category),
                            ("Subcategory", &r.subcategory),
                            ("PotionGroup", &r.potion_group),
                            ("Potency", &r.potency),
                        ] {
                            if let Some(filter) = data
                                .get(field)
                                .and_then(|s| s.as_str())
                                .filter(|s| !s.is_empty())
                            {
                                if value.as_deref() != Some(filter) {
                                    return false;
                                }
                                restricted = true;
                            }
                        }
                        return restricted;
                    }
                    false
                });
                if !relevant || !tried.insert(reason(status)) {
                    continue;
                }
                match Search::default().train_gates(self, path, status, true, None) {
                    Ok(p) if best.as_ref().is_none_or(|b| path_order(&p, b).is_lt()) => {
                        best = Some(p)
                    }
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    _ => (),
                }
                if tried.len() >= if self.req.deep { 6 } else { 2 } {
                    break;
                }
            }
            if best.is_some() {
                return Ok(best);
            }
        }
        // A safe activity may be invisible without auto-eat. Bootstrap one
        // actual meal after checking concrete HP/shop/quest gates, without
        // overwriting an already-equipped, stocked food that heals at least
        // as much as the renewable probe choice.
        if combat || matches!(skill, "MelvorBase:Agility" | "MelvorBase:Thieving") {
            let destination = if combat { "MelvorBase:Combat" } else { skill };
            let profile = &path.ledger.profile;
            if let Some(food) = guide::matrix::pick_best_probe_food(
                catalog,
                profile,
                &self.plans.probes.excluded_skills,
            ) {
                let probe_heal = catalog
                    .items
                    .get(&food)
                    .and_then(|it| it.capabilities.food.as_ref())
                    .map_or(0, |f| f.base_healing);
                let current_sufficient = profile
                    .loadout_for_skill(destination)
                    .food
                    .as_ref()
                    .filter(|s| s.enabled)
                    .is_some_and(|s| {
                        let stocked = profile.owned_pool.bank_quantity(&s.item_id) > 0
                            || profile.owned_pool.consumable_quantity(&s.item_id) > 0;
                        let current_heal = catalog
                            .items
                            .get(&s.item_id)
                            .and_then(|it| it.capabilities.food.as_ref())
                            .map_or(0, |f| f.base_healing);
                        s.item_id == food || (stocked && current_heal >= probe_heal)
                    });
                if !current_sufficient {
                    let op = Op::Rations {
                        skill: destination.into(),
                        food,
                    };
                    match run_ops(self, path, &[op], SEED) {
                        Ok(opened) => return Ok(Some(opened)),
                        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                        Err(_) => {}
                    }
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, SkillLoadout};
    use mi2_data::requirements::{Requirement, RequirementKind};
    use mi2_data::{
        ChanceItemQty, CookingRecipe, CostBundle, Currency, CurrencyQty, FishingRecipe,
        FoodCapability, GameCatalog, Item, ItemCapabilities, ItemQty, MasteryGuildCategory,
        MasteryGuildTask, ShopProvides, ShopPurchase, Skill, ThievingLocation, ThievingRecipe,
        WeightedItemDrop,
    };
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn w6_02_unlock_guild_activity_prefers_shop_gate_and_preserves_stronger_stocked_food() {
        let mut catalog = GameCatalog::default();
        for (id, name) in [
            ("MelvorBase:Thieving", "Thieving"),
            ("MelvorBase:Cooking", "Cooking"),
            ("MelvorBase:Fishing", "Fishing"),
            ("MelvorBase:Hitpoints", "Hitpoints"),
        ] {
            catalog.skills.insert(
                id.into(),
                Skill {
                    id: id.into(),
                    display_name: name.into(),
                    icon: String::new(),
                    category: None,
                    is_combat: id == "MelvorBase:Hitpoints",
                    requirements: vec![],
                },
            );
        }
        catalog.currencies.insert(
            "MelvorBase:GoldPieces".into(),
            Currency {
                id: "MelvorBase:GoldPieces".into(),
                display_name: "GP".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        let mk_food = |id: &str, name: &str, heal: i64| Item {
            id: id.into(),
            display_name: name.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: heal,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        };
        // Renewable weak food (RawShrimp -> Shrimp, 30 HP) vs stocked strong food (Lobster, 200 HP).
        catalog.items.insert(
            "test:RawShrimp".into(),
            Item {
                id: "test:RawShrimp".into(),
                display_name: "Raw Shrimp".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog
            .items
            .insert("test:Shrimp".into(), mk_food("test:Shrimp", "Shrimp", 30));
        catalog.items.insert(
            "test:Lobster".into(),
            mk_food("test:Lobster", "Lobster", 200),
        );
        catalog.fishing_recipes.insert(
            "fish:Shrimp".into(),
            FishingRecipe {
                id: "fish:Shrimp".into(),
                display_name: "Shrimp Spot".into(),
                icon: String::new(),
                location: "loc:Pond".into(),
                subcategory: None,
                base_experience: 10.0,
                base_min_interval: 1000.0,
                base_max_interval: 1000.0,
                fish_chance: 1.0,
                junk_item: None,
                random_products: vec![WeightedItemDrop {
                    item_id: "test:RawShrimp".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 100.0,
                }],
                special_products: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.cooking_recipes.insert(
            "cook:Shrimp".into(),
            CookingRecipe {
                id: "cook:Shrimp".into(),
                display_name: "Shrimp".into(),
                icon: String::new(),
                category: Some("MelvorBase:BasicRecipes".into()),
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2000.0,
                difficulty: 0.0,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:RawShrimp".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "test:Shrimp".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.shop_purchases.insert(
            "shop:VaultKey".into(),
            ShopPurchase {
                id: "shop:VaultKey".into(),
                display_name: "Vault Key".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides::default(),
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 50,
                    }],
                },
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.thieving_locations.insert(
            "loc:Vault".into(),
            ThievingLocation {
                id: "loc:Vault".into(),
                display_name: "Vault".into(),
                icon: String::new(),
                available_distractions: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.thieving_recipes.insert(
            "thief:Banker".into(),
            ThievingRecipe {
                id: "thief:Banker".into(),
                display_name: "Banker".into(),
                icon: String::new(),
                category: "loc:Vault".into(),
                recipe_type: None,
                base_experience: 10.0,
                base_interval: 3000.0,
                stages: 1,
                damage: 5,
                perception: 10.0,
                base_currency_loot_chance: 0.0,
                currency_reward: None,
                base_common_loot_chance: 0.0,
                common_drop_table: vec![],
                base_rare_loot_chance: 0.0,
                rare_drop_table: vec![],
                completion_drop_table: vec![],
                heist_bonuses: vec![],
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::ShopPurchase {
                        purchase_id: "shop:VaultKey".into(),
                        amount: 1,
                    },
                }],
                access_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.mastery_guild_categories.insert(
            "cat:Novice".into(),
            MasteryGuildCategory {
                id: "cat:Novice".into(),
                display_name: "Novice".into(),
                icon: String::new(),
                base_points: 100,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.mastery_guild_tasks.insert(
            "task:Banker".into(),
            MasteryGuildTask {
                id: "task:Banker".into(),
                skill_id: Some("MelvorBase:Thieving".into()),
                category: "cat:Novice".into(),
                custom_description: Some("Steal from Banker".into()),
                goal: Some(json!({
                    "Type": "MelvorBase:ThievingAction",
                    "Data": { "Recipe": "thief:Banker", "MaxProgress": 5 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Thieving", 1);
        profile.set_skill_level("MelvorBase:Cooking", 1);
        profile.set_skill_level("MelvorBase:Fishing", 1);
        profile.set_skill_level("MelvorBase:Hitpoints", 20);
        profile
            .owned_pool
            .set_currency("MelvorBase:GoldPieces", 200);
        profile.owned_pool.set_bank_quantity("test:Lobster", 50);
        profile.skill_loadouts.insert(
            "MelvorBase:Thieving".into(),
            SkillLoadout {
                food: Some(ConsumableSlotConfig::new(
                    "test:Lobster",
                    DepletionMode::Deplete,
                )),
                ..Default::default()
            },
        );

        let runner = crate::runner::SimRunner::new(Arc::new(catalog), profile.clone());
        let req = crate::planner::PlannerRequest {
            profile: profile.clone(),
            goal: crate::planner::Goal::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let token = crate::runner::SimJobToken::new();
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: Default::default(),
        };

        let locked_row = crate::mastery::MasteryRushTaskRow {
            task_id: "task:Banker".into(),
            category_id: "cat:Novice".into(),
            category_name: "Novice".into(),
            points: 100,
            title: "Steal from Banker".into(),
            detail: String::new(),
            current_progress: 0.0,
            target_progress: 5.0,
            remaining_progress: 5.0,
            status: crate::mastery::MasteryTaskStatus::Locked,
            lock_reason: Some("Requires Vault Key".into()),
            linked_chain_root_id: None,
            best_activity_name: None,
            best_activity_icon: None,
            best_activity_target: None,
            priority_fish_name: None,
            progress_per_hour: 0.0,
            estimated_hours: 0.0,
            incremental_hours: 0.0,
            points_per_hour: 0.0,
            hours_per_point: 0.0,
            supply_bill: Default::default(),
            includes_upstream_crafting: false,
            upstream_time_share: 0.0,
            active_hours: 0.0,
            prep_hours: 0.0,
            bank_inputs: Vec::new(),
            carryover_inputs: Vec::new(),
            prep_steps: Vec::new(),
            base_detail: String::new(),
            in_recommended_plan: false,
            cumulative_hours: 0.0,
            cumulative_points: 0,
            unlocked_at_level: None,
            level_after_step: None,
            xp_gained_during_step: 0.0,
            thieving_advisory: None,
        };

        // 1. With ShopPurchase gate unmet: must unlock shop:VaultKey BEFORE Op::Rations,
        //    and keep equipped Lobster intact.
        let path = Path::new(&req);
        let opened = ctx
            .unlock_guild_activity(
                &path,
                "MelvorBase:Thieving",
                std::slice::from_ref(&locked_row),
            )
            .expect("unlock_guild_activity succeeds")
            .expect("must unlock shop:VaultKey");
        assert!(
            opened.ledger.profile.shop_purchase_count("shop:VaultKey") >= 1,
            "must unlock shop:VaultKey before considering Op::Rations"
        );
        assert_eq!(
            opened
                .ledger
                .profile
                .loadout_for_skill("MelvorBase:Thieving")
                .food
                .as_ref()
                .map(|f| f.item_id.as_str()),
            Some("test:Lobster"),
            "must preserve stocked stronger Lobster instead of overwriting with Shrimp"
        );

        // 2. With non-food blocker (no shop/quest gate) and stocked Lobster already equipped:
        //    must NOT overwrite Lobster with weaker renewable Shrimp.
        let mut unlocked_req = req.clone();
        unlocked_req.profile.set_shop_purchase("shop:VaultKey", 1);
        let path_unlocked = Path::new(&unlocked_req);
        let res = ctx
            .unlock_guild_activity(&path_unlocked, "MelvorBase:Thieving", &[])
            .expect("unlock_guild_activity succeeds");
        assert!(
            res.is_none(),
            "must not overwrite stocked stronger Lobster with weaker renewable Shrimp"
        );

        // 3. When NO food is equipped and no concrete gate applies: must still trigger Op::Rations!
        let mut no_food_req = req.clone();
        no_food_req.profile.set_shop_purchase("shop:VaultKey", 1);
        no_food_req.profile.skill_loadouts.clear();
        let path_no_food = Path::new(&no_food_req);
        let equipped = ctx
            .unlock_guild_activity(&path_no_food, "MelvorBase:Thieving", &[])
            .expect("unlock_guild_activity succeeds")
            .expect("must trigger Op::Rations when no food is equipped");
        assert_eq!(
            equipped
                .ledger
                .profile
                .loadout_for_skill("MelvorBase:Thieving")
                .food
                .as_ref()
                .map(|f| f.item_id.as_str()),
            Some("test:Shrimp")
        );
    }
}
