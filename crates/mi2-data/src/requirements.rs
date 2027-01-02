use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::profile::PlayerProfile;
use crate::raw::RawTypedData;
use crate::{GameCatalog, SchemaWarning, SchemaWarningKind};

/// ExperienceComponent constructs BaseExperience(table, 99). XP keeps
/// accumulating at the cap, but does not satisfy a higher level requirement.
pub const MAX_LIVE_SKILL_LEVEL: u32 = 99;

/// A single condition inside a Melvor Idle 2 `ConditionGroup`.
///
/// Mirrors `GamesByMalcs.Melvor2.Conditions.ConditionGroup`:
/// - When `reqs[i + 1].is_or == true`, `reqs[i]` starts an OR group spanning all contiguous
///   following entries with `is_or == true` (satisfied when ANY entry in the group is met).
/// - All remaining entries are AND conditions (every one must be met).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Requirement {
    #[serde(default)]
    pub is_or: bool,
    pub kind: RequirementKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RequirementKind {
    Level {
        skill_id: String,
        level: u32,
    },
    ShopPurchase {
        purchase_id: String,
        amount: u32,
    },
    QuestComplete {
        quest_id: String,
    },
    QuestStepActive {
        quest_id: String,
        step: u32,
        task: Option<u32>,
        goal_id_incomplete: Option<String>,
    },
    QuestTaskGoalActive {
        quest_id: String,
        step: u32,
        task: u32,
        goal_id: String,
    },
    MasteryGuildRank {
        skill_id: String,
        rank_id: String,
    },
    AstrologyMajorNodeUnlocked {
        major_node_id: String,
    },
    AstrologyMinorNodeUnlockCount {
        #[serde(default)]
        constellation_id: Option<String>,
        count: u32,
    },
    AstrologyMajorNodeUnlockCount {
        #[serde(default)]
        constellation_id: Option<String>,
        count: u32,
    },
    AgilityTechniqueLevel {
        technique_id: String,
        level: u32,
    },
    AgilityNumTechniquesLevel {
        num_techniques: u32,
        level: u32,
    },
    AgilityShortcutsCreated {
        count: u32,
    },
    EquipmentItemEquipped {
        item_id: String,
        quantity: u32,
    },
    ToolbeltItemEquipped {
        skill_id: String,
        item_id: String,
        quantity: u32,
    },
    CharacterUsingCombatStyle {
        style_id: String,
    },
    PetUnlocked {
        pet_id: String,
    },
    ValueStatistic {
        statistic_id: String,
        value: f64,
    },
    RanchingAnimalStatistic {
        statistic_id: String,
        animal_id: String,
        value: f64,
    },
    HuntingMaxLevelAnimals {
        level: u32,
        count: u32,
    },
    HuntingUniqueRareSpeciesFound {
        count: u32,
    },
    HuntingUniqueCollectablesFound {
        count: u32,
    },
    ItemStatistic {
        statistic_id: String,
        item_id: String,
        value: f64,
    },
    EnemyStatistic {
        statistic_id: String,
        enemy_id: String,
        value: f64,
    },
    DungeonStatistic {
        statistic_id: String,
        dungeon_id: String,
        value: f64,
    },
    SlayerMasterStatistic {
        statistic_id: String,
        master_id: String,
        value: f64,
    },
    AgilityCourseStatistic {
        statistic_id: String,
        course_id: String,
        value: f64,
    },
    AstrologyEventStatistic {
        statistic_id: String,
        event_id: String,
        value: f64,
    },
    HuntingAnimalStatistic {
        statistic_id: String,
        animal_id: String,
        value: f64,
    },
    HuntingAnimalSpecies {
        statistic_id: String,
        species_id: String,
        value: f64,
    },
    FarmingRecipeStatistic {
        statistic_id: String,
        recipe_id: String,
        value: f64,
    },
    CurrencyStatistic {
        statistic_id: String,
        currency_id: String,
        value: f64,
    },
    DemoLocked,
    /// Dynamic runtime/action state requirements (e.g., active combat stance/prayer/slayer task).
    RuntimeState {
        state_type: String,
        data: serde_json::Value,
    },
    /// Patch-resilient fallback for future Early Access requirement types.
    Unknown {
        raw_type: String,
        data: serde_json::Value,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnmetRequirement {
    pub kind: String,
    pub description: String,
    pub target_id: Option<String>,
    pub required: Option<f64>,
    pub current: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RequirementStatus {
    Unlocked,
    Locked(Vec<UnmetRequirement>),
}

impl RequirementStatus {
    pub fn is_unlocked(&self) -> bool {
        matches!(self, Self::Unlocked)
    }

    pub fn unmet(&self) -> &[UnmetRequirement] {
        match self {
            Self::Unlocked => &[],
            Self::Locked(unmet) => unmet,
        }
    }
}

impl GameCatalog {
    /// Visit the normalized condition groups without cloning or flattening
    /// them into effective requirements. This includes access and display
    /// requirements. Mastery task goals are separate from eligibility.
    pub fn visit_requirements(&self, mut visit: impl FnMut(&[Requirement])) {
        macro_rules! groups {
            ($fields:tt => $($registry:ident),+ $(,)?) => {
                $(groups!(@visit $registry, $fields);)+
            };
            (@visit $registry:ident, [$($field:ident),+]) => {
                for row in self.$registry.values() {
                    $(visit(&row.$field);)+
                }
            };
        }

        groups!([requirements] =>
            skills, firemaking_bonfires, firemaking_events, hunting_animal_species,
            thieving_distractions, thieving_heist_bonuses, astrology_observation_events,
            astrology_table_events, astrology_item_events, astrology_bonuses_events, grain_mills,
            ranching_animal_variants, mastery_guild_bonuses, spell_books, rare_bonuses_events,
        );
        groups!([unlock_requirements] =>
            equipment_slots, toolbelt_slots, loadout_slots, sacrificial_anvil_reward_modes,
            astral_offerings_reward_modes, agility_techniques, astrology_nodes, slayer_masters,
            prayers, prayer_slots, magic_spells, imbuements,
        );
        groups!([requirements, display_requirements] =>
            item_upgrades, recipe_categories, woodcutting_recipe_categories,
            mining_recipe_categories, farming_mill_categories, ranching_categories,
            recipe_subcategories, woodcutting_recipes, mining_recipes, fishing_recipes,
            artisan_recipes, cooking_recipes, herblore_recipes, herblore_potion_groups,
            firemaking_recipes, hunting_locations, agility_locations, agility_courses,
            thieving_locations, farming_categories, farming_plots, grain_mill_recipes,
            ranching_lands, ranching_enclosures, ranching_enclosure_upgrades, ranching_animals,
            shop_categories, shop_purchases, quests, mastery_guild_categories, enemies,
        );
        groups!([requirements, display_requirements, priority_requirements] =>
            fishing_locations,
        );
        groups!([trapless_requirements, requirements, display_requirements] => hunting_animals);
        groups!([shortcut_requirements] => agility_obstacles);
        groups!([requirements, access_requirements, display_requirements] => thieving_recipes);
        groups!([requirements, secondary_requirements, display_requirements] =>
            astrology_constellations,
        );
        groups!([automation_requirements, free_auto_watering_requirements, requirements, display_requirements] =>
            farming_recipes,
        );
        groups!([unlock_requirements, display_requirements] => combat_areas, dungeons);
        for item in self.items.values() {
            if let Some(cap) = &item.capabilities.equipment {
                visit(&cap.requirements);
            }
            if let Some(cap) = &item.capabilities.toolbelt {
                visit(&cap.requirements);
            }
            if let Some(cap) = &item.capabilities.openable {
                visit(&cap.requirements);
            }
        }
        for quest in self.quests.values() {
            visit(&quest.visual_required.conditions);
            visit(&quest.visual_recommended.conditions);
        }
        for master in self.slayer_masters.values() {
            for slot in &master.block_slots {
                visit(&slot.unlock_requirements);
            }
        }
    }

    /// Collect every skill ID referenced by any `"MelvorBase:Level"` modifier scaling
    /// across all modifier bundles and direct component-modifier templates in the catalog.
    pub fn collect_level_scaling_skills(&self, out: &mut std::collections::BTreeSet<String>) {
        fn record_typed_scaling(
            scaling: Option<&crate::TypedData>,
            out: &mut std::collections::BTreeSet<String>,
        ) {
            let Some(sc) = scaling else {
                return;
            };
            if sc.kind != "MelvorBase:Level" {
                return;
            }
            if let Some(skill_id) = sc
                .data
                .get("Experience")
                .and_then(|e| e.get("Entity"))
                .and_then(serde_json::Value::as_str)
                .or_else(|| sc.data.get("Skill").and_then(serde_json::Value::as_str))
            {
                out.insert(skill_id.to_string());
            }
        }

        fn record_json_scaling(
            val: &serde_json::Value,
            out: &mut std::collections::BTreeSet<String>,
        ) {
            match val {
                serde_json::Value::Object(map) => {
                    if map.get("Type").and_then(serde_json::Value::as_str)
                        == Some("MelvorBase:Level")
                        && let Some(data) = map.get("Data")
                        && let Some(skill_id) = data
                            .get("Experience")
                            .and_then(|e| e.get("Entity"))
                            .and_then(serde_json::Value::as_str)
                            .or_else(|| data.get("Skill").and_then(serde_json::Value::as_str))
                    {
                        out.insert(skill_id.to_string());
                    }
                    for v in map.values() {
                        record_json_scaling(v, out);
                    }
                }
                serde_json::Value::Array(arr) => {
                    for v in arr {
                        record_json_scaling(v, out);
                    }
                }
                _ => {}
            }
        }

        fn record_component_mods(
            mods: &[crate::ComponentModifier],
            out: &mut std::collections::BTreeSet<String>,
        ) {
            for m in mods {
                record_typed_scaling(m.scaling.as_ref(), out);
            }
        }

        fn record_bundle(
            bundle: &crate::ModifierBundle,
            out: &mut std::collections::BTreeSet<String>,
        ) {
            for m in &bundle.global {
                record_typed_scaling(m.scaling.as_ref(), out);
            }
            record_component_mods(&bundle.component, out);
            for raw in &bundle.combat_effect {
                record_json_scaling(raw, out);
            }
        }

        for item in self.items.values() {
            if let Some(cap) = &item.capabilities.equipment
                && let Some(b) = &cap.bonuses
            {
                record_bundle(b, out);
            }
            if let Some(cap) = &item.capabilities.toolbelt
                && let Some(b) = &cap.bonuses
            {
                record_bundle(b, out);
            }
            if let Some(cap) = &item.capabilities.food
                && let Some(b) = &cap.bonuses
            {
                record_bundle(b, out);
            }
            if let Some(cap) = &item.capabilities.hunting_trap {
                record_component_mods(&cap.trap_bonuses, out);
                record_component_mods(&cap.fail_bonuses, out);
            }
            if let Some(cap) = &item.capabilities.compost {
                record_component_mods(&cap.compost_modifier_template, out);
            }
            if let Some(cap) = &item.capabilities.fishing_bait
                && let Some(b) = &cap.bonuses
            {
                record_bundle(b, out);
            }
        }
        for set in self.equipment_set_bonuses.values() {
            for tier in &set.bonuses {
                record_bundle(&tier.modifiers, out);
            }
        }
        for row in self.firemaking_bonfires.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.hunting_animals.values() {
            record_component_mods(&row.bait_modifier_template, out);
            record_component_mods(&row.trapless_bonuses, out);
        }
        for row in self.hunting_journal_bonuses.values() {
            record_component_mods(&row.journal_modifier_template, out);
        }
        for row in self.agility_techniques.values() {
            record_component_mods(&row.difficulty_met_bonuses, out);
        }
        for row in self.thieving_distractions.values() {
            record_component_mods(&row.bonuses, out);
        }
        for row in self.thieving_heist_bonuses.values() {
            record_component_mods(&row.bonuses, out);
        }
        for row in self.astrology_constellations.values() {
            if let Some(b) = &row.per_minor_node_bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.astrology_nodes.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.astrology_bonuses_events.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.farming_categories.values() {
            record_component_mods(&row.watering_modifier_template, out);
        }
        for row in self.farming_recipes.values() {
            if let Some(b) = &row.bonuses_when_grown {
                record_bundle(b, out);
            }
        }
        for row in self.ranching_enclosure_upgrades.values() {
            record_component_mods(&row.bonuses, out);
        }
        for row in self.ranching_animal_variants.values() {
            record_component_mods(&row.self_bonuses, out);
            if let Some(b) = &row.global_bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.shop_purchases.values() {
            if let Some(b) = &row.provides.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.pets.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.mastery_guild_bonuses.values() {
            if let Some(b) = &row.rewards.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.attack_stances.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.combat_triangle_bonuses.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.elemental_bonuses.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.combat_areas.values() {
            if let Some(eff) = &row.effect {
                record_bundle(&eff.modifiers, out);
            }
        }
        for row in self.dungeons.values() {
            if let Some(eff) = &row.effect {
                record_bundle(&eff.modifiers, out);
            }
        }
        for row in self.combat_area_categories.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.combat_passives.values() {
            record_bundle(&row.modifiers, out);
        }
        for row in self.prayers.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.imbuements.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
        for row in self.overgrowth_effects.values() {
            record_component_mods(&row.bonuses, out);
        }
        for registry in [
            &self.stun_effects,
            &self.damage_over_time_effects,
            &self.bleed_effects,
            &self.end_of_turn_damage_effects,
            &self.end_of_turn_healing_effects,
            &self.turn_counting_effects,
            &self.attack_charging_effects,
            &self.attack_counting_effects,
            &self.stacking_effects,
            &self.random_magnitude_effects,
        ] {
            for row in registry.values() {
                record_component_mods(&row.modifiers, out);
            }
        }
        for row in self.rare_bonuses_events.values() {
            if let Some(b) = &row.bonuses {
                record_bundle(b, out);
            }
        }
    }
}

/// Lightweight read-only lookup metadata extracted from [`GameCatalog`] for requirement
/// evaluation and readable badge descriptions (stored inside [`crate::acquisition::AcquisitionIndex`]).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RequirementLookup {
    /// Localized display names for skills, items, shops, quests, ranks, enemies, dungeons, etc.
    pub display_names: FxHashMap<String, String>,
    /// Mastery guild rank ID -> `(skill_id, point_percent_required)`.
    pub mastery_rank_thresholds: FxHashMap<String, (String, f64)>,
    /// Live Agility technique IDs so `AgilityNumTechniquesLevel` handles `level <= 1` on sparse profiles.
    #[serde(default)]
    pub agility_technique_ids: Vec<String>,
    /// AttackStance ID -> CombatStyle ID (e.g. `"MelvorBase:Accurate"` -> `"MelvorBase:Ranged"`).
    #[serde(default)]
    pub attack_stance_styles: FxHashMap<String, String>,
    /// Weapon Item ID -> CombatStyle ID resolved via WeaponType -> AttackStance.
    #[serde(default)]
    pub weapon_item_styles: FxHashMap<String, String>,
    /// Mastery guild rank IDs whose `point_percent_required` is finite `0.0`.
    #[serde(default)]
    pub zero_pct_mastery_rank_ids: FxHashSet<String>,
    /// Count of `catalog.mastery_guild_bonuses` when this lookup was built (guards mutated synthetic catalogs).
    #[serde(default)]
    pub mastery_bonus_count: usize,
    /// Count of `catalog.mastery_guild_ranks` when this lookup was built (guards mutated synthetic catalogs).
    #[serde(default)]
    pub mastery_rank_count: usize,
    /// Bonus IDs with `rewards.bonuses.is_some()` in exact `BTreeMap` key order.
    #[serde(default)]
    pub mastery_bonuses_ordered: Vec<String>,
    /// Bonus ID -> index in `mastery_bonuses_ordered`.
    #[serde(default)]
    pub mastery_bonus_index: FxHashMap<String, usize>,
    /// First required non-0% `MasteryGuildRank` skill ID -> indices in `mastery_bonuses_ordered`.
    #[serde(default)]
    pub mastery_bonuses_by_skill: FxHashMap<String, Vec<usize>>,
    /// Indices in `mastery_bonuses_ordered` with non-rank, `is_or`, or 0%-rank requirements.
    #[serde(default)]
    pub mastery_bonuses_always_check: Vec<usize>,
    /// Count of `catalog.equipment_set_bonuses` when this lookup was built.
    #[serde(default)]
    pub set_bonus_count: usize,
    /// Equipment set bonus IDs in exact `BTreeMap` key order.
    #[serde(default)]
    pub set_bonus_ordered: Vec<String>,
    /// Item ID -> sorted unique indices in `set_bonus_ordered` whose `.items` contains that item ID.
    #[serde(default)]
    pub item_to_set_bonuses: FxHashMap<String, Vec<usize>>,
    /// Bitmask (`idx < 64`) of equipment sets having any tier with `item_count == 0`.
    #[serde(default)]
    pub zero_count_set_bonus_mask: u64,
}

impl RequirementLookup {
    pub fn from_catalog(catalog: &GameCatalog) -> Self {
        let mut display_names = FxHashMap::default();
        for (id, skill) in &catalog.skills {
            display_names.insert(id.clone(), skill.display_name.clone());
        }
        for (id, item) in &catalog.items {
            display_names.insert(id.clone(), item.display_name.clone());
        }
        for (id, shop) in &catalog.shop_purchases {
            display_names.insert(id.clone(), shop.display_name.clone());
        }
        for (id, quest) in &catalog.quests {
            display_names.insert(id.clone(), quest.display_name.clone());
        }
        for (id, rank) in &catalog.mastery_guild_ranks {
            display_names.insert(id.clone(), rank.display_name.clone());
        }
        for (id, enemy) in &catalog.enemies {
            display_names.insert(id.clone(), enemy.display_name.clone());
        }
        for (id, dungeon) in &catalog.dungeons {
            display_names.insert(id.clone(), dungeon.display_name.clone());
        }
        for (id, master) in &catalog.slayer_masters {
            display_names.insert(id.clone(), master.display_name.clone());
        }
        for (id, tech) in &catalog.agility_techniques {
            display_names.insert(id.clone(), tech.display_name.clone());
        }
        for (id, course) in &catalog.agility_courses {
            display_names.insert(id.clone(), course.display_name.clone());
        }
        for (id, constellation) in &catalog.astrology_constellations {
            display_names.insert(id.clone(), constellation.display_name.clone());
        }
        for (id, node) in &catalog.astrology_nodes {
            display_names.insert(id.clone(), node.display_name.clone());
        }
        for (id, ev) in &catalog.astrology_observation_events {
            display_names.insert(id.clone(), ev.display_name.clone());
        }
        for (id, ev) in &catalog.astrology_item_events {
            display_names.insert(id.clone(), ev.display_name.clone());
        }
        for (id, ev) in &catalog.astrology_table_events {
            display_names.insert(id.clone(), ev.display_name.clone());
        }
        for (id, ev) in &catalog.astrology_bonuses_events {
            display_names.insert(id.clone(), ev.display_name.clone());
        }
        for (id, animal) in &catalog.hunting_animals {
            display_names.insert(id.clone(), animal.display_name.clone());
        }
        for (id, species) in &catalog.hunting_animal_species {
            display_names.insert(id.clone(), species.display_name.clone());
        }
        for (id, animal) in &catalog.ranching_animals {
            display_names.insert(id.clone(), animal.display_name.clone());
        }
        for (id, pet) in &catalog.pets {
            display_names.insert(id.clone(), pet.display_name.clone());
        }
        for (id, style) in &catalog.combat_styles {
            display_names.insert(id.clone(), style.display_name.clone());
        }
        for (id, crop) in &catalog.farming_recipes {
            display_names.insert(id.clone(), crop.display_name.clone());
        }
        for (id, currency) in &catalog.currencies {
            display_names.insert(id.clone(), currency.display_name.clone());
        }

        let mut mastery_rank_thresholds = FxHashMap::default();
        for (rank_id, rank) in &catalog.mastery_guild_ranks {
            if let Some(skill_id) = &rank.skill_id {
                mastery_rank_thresholds.insert(
                    rank_id.clone(),
                    (skill_id.clone(), rank.point_percent_required),
                );
            }
        }
        let zero_pct_mastery_rank_ids: FxHashSet<String> = mastery_rank_thresholds
            .iter()
            .filter(|(_, (_, pct))| pct.is_finite() && *pct == 0.0)
            .map(|(rank_id, _)| rank_id.clone())
            .collect();
        let mastery_bonus_count = catalog.mastery_guild_bonuses.len();
        let mastery_rank_count = catalog.mastery_guild_ranks.len();
        let mut mastery_bonuses_ordered = Vec::new();
        let mut mastery_bonus_index = FxHashMap::default();
        let mut mastery_bonuses_by_skill: FxHashMap<String, Vec<usize>> = FxHashMap::default();
        let mut mastery_bonuses_always_check = Vec::new();
        for (bonus_id, bonus) in &catalog.mastery_guild_bonuses {
            if bonus.rewards.bonuses.is_none() {
                continue;
            }
            let idx = mastery_bonuses_ordered.len();
            mastery_bonuses_ordered.push(bonus_id.clone());
            mastery_bonus_index.insert(bonus_id.clone(), idx);
            if bonus.requirements.is_empty() {
                continue;
            }
            let first_nonzero_rank_skill = if bonus.requirements.iter().all(|r| {
                !r.is_or
                    && matches!(
                        &r.kind,
                        RequirementKind::MasteryGuildRank { rank_id, .. }
                            if !zero_pct_mastery_rank_ids.contains(rank_id)
                    )
            }) {
                match &bonus.requirements[0].kind {
                    RequirementKind::MasteryGuildRank { skill_id, .. } => Some(skill_id.as_str()),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(skill_id) = first_nonzero_rank_skill {
                mastery_bonuses_by_skill
                    .entry(skill_id.to_owned())
                    .or_default()
                    .push(idx);
            } else {
                mastery_bonuses_always_check.push(idx);
            }
        }

        let set_bonus_count = catalog.equipment_set_bonuses.len();
        let mut set_bonus_ordered = Vec::with_capacity(set_bonus_count);
        let mut item_to_set_bonuses: FxHashMap<String, Vec<usize>> = FxHashMap::default();
        let mut zero_count_set_bonus_mask = 0u64;
        for (idx, (set_id, set_bonus)) in catalog.equipment_set_bonuses.iter().enumerate() {
            set_bonus_ordered.push(set_id.clone());
            if idx < 64 && set_bonus.bonuses.iter().any(|tier| tier.item_count == 0) {
                zero_count_set_bonus_mask |= 1u64 << idx;
            }
            for item_id in &set_bonus.items {
                let list = item_to_set_bonuses.entry(item_id.clone()).or_default();
                if list.last().copied() != Some(idx) {
                    list.push(idx);
                }
            }
        }

        let agility_technique_ids: Vec<String> =
            catalog.agility_techniques.keys().cloned().collect();

        let attack_stance_styles: FxHashMap<String, String> = catalog
            .attack_stances
            .iter()
            .map(|(id, stance)| (id.clone(), stance.combat_style.clone()))
            .collect();

        let mut weapon_item_styles = FxHashMap::default();
        for (item_id, item) in &catalog.items {
            if let Some(weapon) = &item.capabilities.weapon
                && let Some(wt) = catalog.weapon_types.get(&weapon.weapon_type)
                && let Some(style) = wt
                    .stances
                    .iter()
                    .find_map(|stance_id| attack_stance_styles.get(stance_id))
            {
                weapon_item_styles.insert(item_id.clone(), style.clone());
            }
        }

        Self {
            display_names,
            mastery_rank_thresholds,
            agility_technique_ids,
            attack_stance_styles,
            weapon_item_styles,
            zero_pct_mastery_rank_ids,
            mastery_bonus_count,
            mastery_rank_count,
            mastery_bonuses_ordered,
            mastery_bonus_index,
            mastery_bonuses_by_skill,
            mastery_bonuses_always_check,
            set_bonus_count,
            set_bonus_ordered,
            item_to_set_bonuses,
            zero_count_set_bonus_mask,
        }
    }

    pub(crate) fn label<'a>(&'a self, id: &'a str) -> &'a str {
        self.display_names
            .get(id)
            .map(String::as_str)
            .unwrap_or_else(|| id.rsplit_once(':').map_or(id, |(_, local)| local))
    }
}

/// Parses a list of raw JSON requirements into strongly typed [`Requirement`] entries,
/// recording [`SchemaWarningKind::UnknownRequirement`] for any future unmodeled types.
pub fn parse_requirements(
    raw_reqs: &[RawTypedData],
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> Vec<Requirement> {
    raw_reqs
        .iter()
        .enumerate()
        .map(|(idx, raw)| parse_single_requirement(raw, &format!("{path}[{idx}]"), warnings))
        .collect()
}

fn parse_u32_value(val: &serde_json::Value) -> Option<u32> {
    if let Some(v) = val.as_u64() {
        return Some(u32::try_from(v).unwrap_or(u32::MAX));
    }
    if let Some(v) = val.as_f64()
        && v.is_finite()
        && v >= 0.0
    {
        return Some(if v >= f64::from(u32::MAX) {
            u32::MAX
        } else {
            v.trunc() as u32
        });
    }
    None
}

fn parse_single_requirement(
    raw: &RawTypedData,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> Requirement {
    let mut extra_keys: Vec<&String> = raw.extra.keys().collect();
    extra_keys.sort();
    for extra_key in extra_keys {
        warnings.push(SchemaWarning {
            kind: SchemaWarningKind::UnknownField,
            path: path.to_string(),
            key: extra_key.clone(),
            detail: format!("Unknown field `{extra_key}` on requirement `{}`", raw.kind),
        });
    }

    let data = &raw.data;
    let is_or = data
        .get("IsOr")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let str_field = |k: &str| -> String {
        data.get(k)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let entity_field = || -> String {
        data.get("Component")
            .and_then(|c| c.get("Entity"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let u32_field =
        |k: &str, default: u32| -> u32 { data.get(k).and_then(parse_u32_value).unwrap_or(default) };
    let f64_field = |k: &str| -> f64 {
        data.get(k)
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
    };

    let kind = match raw.kind.as_str() {
        "MelvorBase:Level" => RequirementKind::Level {
            skill_id: entity_field(),
            level: u32_field("Level", 1),
        },
        "MelvorBase:ShopPurchase" => RequirementKind::ShopPurchase {
            purchase_id: str_field("ShopPurchase"),
            amount: u32_field("Amount", 1),
        },
        "MelvorBase:QuestComplete" => RequirementKind::QuestComplete {
            quest_id: str_field("Quest"),
        },
        "MelvorBase:QuestStepActive" => RequirementKind::QuestStepActive {
            quest_id: str_field("Quest"),
            step: u32_field("Step", 0),
            task: data.get("Task").and_then(parse_u32_value),
            goal_id_incomplete: data
                .get("GoalIdIncomplete")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned),
        },
        "MelvorBase:QuestTaskGoalActive" => RequirementKind::QuestTaskGoalActive {
            quest_id: str_field("Quest"),
            step: u32_field("Step", 0),
            task: u32_field("Task", 0),
            goal_id: str_field("GoalId"),
        },
        "MelvorBase:MasteryGuildRank" => RequirementKind::MasteryGuildRank {
            skill_id: entity_field(),
            rank_id: str_field("Rank"),
        },
        "MelvorBase:AstrologyMajorNodeUnlocked" => RequirementKind::AstrologyMajorNodeUnlocked {
            major_node_id: str_field("MajorNode"),
        },
        "MelvorBase:AstrologyMinorNodeUnlockCount" => {
            let constellation_id = data
                .get("Constellation")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            RequirementKind::AstrologyMinorNodeUnlockCount {
                constellation_id,
                count: u32_field("Count", 1),
            }
        }
        "MelvorBase:AstrologyMajorNodeUnlockCount" => {
            let constellation_id = data
                .get("Constellation")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            RequirementKind::AstrologyMajorNodeUnlockCount {
                constellation_id,
                count: u32_field("Count", 1),
            }
        }
        "MelvorBase:AgilityTechniqueLevel" => RequirementKind::AgilityTechniqueLevel {
            technique_id: str_field("Technique"),
            level: u32_field("Level", 1),
        },
        "MelvorBase:AgilityNumTechniquesLevel" => RequirementKind::AgilityNumTechniquesLevel {
            num_techniques: u32_field("NumTechniques", 1),
            level: u32_field("Level", 1),
        },
        "MelvorBase:AgilityShortcutsCreated" => RequirementKind::AgilityShortcutsCreated {
            count: u32_field("Count", 1),
        },
        "MelvorBase:EquipmentItemEquipped" => RequirementKind::EquipmentItemEquipped {
            item_id: str_field("Item"),
            quantity: u32_field("Quantity", 1),
        },
        "MelvorBase:ToolbeltItemEquipped" => RequirementKind::ToolbeltItemEquipped {
            skill_id: entity_field(),
            item_id: str_field("Item"),
            quantity: u32_field("Quantity", 1),
        },
        "MelvorBase:CharacterUsingCombatStyle" => RequirementKind::CharacterUsingCombatStyle {
            style_id: str_field("Style"),
        },
        "MelvorBase:PetUnlocked" => RequirementKind::PetUnlocked {
            pet_id: str_field("Pet"),
        },
        "MelvorBase:ValueStatistic" => RequirementKind::ValueStatistic {
            statistic_id: str_field("Statistic"),
            value: f64_field("Value"),
        },
        "MelvorBase:RanchingAnimalStatistic" => RequirementKind::RanchingAnimalStatistic {
            statistic_id: str_field("Statistic"),
            animal_id: str_field("Animal"),
            value: f64_field("Value"),
        },
        "MelvorBase:HuntingMaxLevelAnimals" => RequirementKind::HuntingMaxLevelAnimals {
            level: u32_field("Level", 5),
            count: u32_field("Count", 1),
        },
        "MelvorBase:HuntingUniqueRareSpeciesFound" => {
            RequirementKind::HuntingUniqueRareSpeciesFound {
                count: u32_field("Count", 1),
            }
        }
        "MelvorBase:HuntingUniqueCollectablesFound" => {
            RequirementKind::HuntingUniqueCollectablesFound {
                count: u32_field("Count", 1),
            }
        }
        "MelvorBase:ItemStatistic" => RequirementKind::ItemStatistic {
            statistic_id: str_field("Statistic"),
            item_id: str_field("Item"),
            value: f64_field("Value"),
        },
        "MelvorBase:EnemyStatistic" => RequirementKind::EnemyStatistic {
            statistic_id: str_field("Statistic"),
            enemy_id: str_field("Enemy"),
            value: f64_field("Value"),
        },
        "MelvorBase:DungeonStatistic" => RequirementKind::DungeonStatistic {
            statistic_id: str_field("Statistic"),
            dungeon_id: str_field("Dungeon"),
            value: f64_field("Value"),
        },
        "MelvorBase:SlayerMasterStatistic" => RequirementKind::SlayerMasterStatistic {
            statistic_id: str_field("Statistic"),
            master_id: str_field("Master"),
            value: f64_field("Value"),
        },
        "MelvorBase:AgilityCourseStatistic" => RequirementKind::AgilityCourseStatistic {
            statistic_id: str_field("Statistic"),
            course_id: str_field("Course"),
            value: f64_field("Value"),
        },
        "MelvorBase:AstrologyEventStatistic" => RequirementKind::AstrologyEventStatistic {
            statistic_id: str_field("Statistic"),
            event_id: str_field("Event"),
            value: f64_field("Value"),
        },
        "MelvorBase:HuntingAnimalStatistic" => RequirementKind::HuntingAnimalStatistic {
            statistic_id: str_field("Statistic"),
            animal_id: str_field("Animal"),
            value: f64_field("Value"),
        },
        "MelvorBase:HuntingAnimalSpecies" => RequirementKind::HuntingAnimalSpecies {
            statistic_id: str_field("Statistic"),
            species_id: str_field("Species"),
            value: f64_field("Value"),
        },
        "MelvorBase:FarmingRecipe" => RequirementKind::FarmingRecipeStatistic {
            statistic_id: str_field("Statistic"),
            recipe_id: str_field("Recipe"),
            value: f64_field("Value"),
        },
        "MelvorBase:CurrencyStatistic" => RequirementKind::CurrencyStatistic {
            statistic_id: str_field("Statistic"),
            currency_id: str_field("Currency"),
            value: f64_field("Value"),
        },
        "MelvorBase:DemoLocked" => RequirementKind::DemoLocked,
        "MelvorBase:ActionIsActive"
        | "MelvorBase:CharacterUsingStance"
        | "MelvorBase:FightingSlayerTask"
        | "MelvorBase:PrayerActive" => RequirementKind::RuntimeState {
            state_type: raw.kind.clone(),
            data: data.clone(),
        },
        other => {
            warnings.push(SchemaWarning {
                kind: SchemaWarningKind::UnknownRequirement,
                path: path.to_string(),
                key: other.to_string(),
                detail: format!("Unmodeled requirement type `{other}` retained conservatively"),
            });
            RequirementKind::Unknown {
                raw_type: other.to_string(),
                data: data.clone(),
            }
        }
    };

    Requirement { is_or, kind }
}

/// Appends an independent Melvor Idle 2 `ConditionGroup` onto `dst` using AND semantics.
///
/// Forces `is_or = false` on the first element of `group` so a leading `IsOr: true` in raw
/// game data never fuses with the previous condition already in `dst`, while preserving
/// internal `is_or` chains within `group`.
pub fn append_condition_group(dst: &mut Vec<Requirement>, group: &[Requirement]) {
    let mut iter = group.iter();
    if let Some(first) = iter.next() {
        let mut head = first.clone();
        head.is_or = false;
        dst.push(head);
        dst.extend(iter.cloned());
    }
}

/// Partitions a requirement list into AND entries and contiguous OR groups matching
/// `GamesByMalcs.Melvor2.Conditions.ConditionGroup` constructor verbatim.
pub fn partition_condition_group(
    reqs: &[Requirement],
) -> (Vec<&Requirement>, Vec<Vec<&Requirement>>) {
    let mut and_entries: Vec<&Requirement> = Vec::new();
    let mut or_groups: Vec<Vec<&Requirement>> = Vec::new();
    let mut current_or: Option<Vec<&Requirement>> = None;

    for (i, req) in reqs.iter().enumerate() {
        if req.is_or
            && let Some(group) = current_or.as_mut()
        {
            group.push(req);
            continue;
        }
        if let Some(group) = current_or.take() {
            or_groups.push(group);
        }
        if i + 1 < reqs.len() && reqs[i + 1].is_or {
            current_or = Some(vec![req]);
        } else {
            and_entries.push(req);
        }
    }
    if let Some(group) = current_or {
        or_groups.push(group);
    }

    (and_entries, or_groups)
}

fn is_impossible_level_req(req: &Requirement) -> bool {
    matches!(
        req.kind,
        RequirementKind::Level { level, .. } if level > MAX_LIVE_SKILL_LEVEL
    )
}

/// Returns `true` if the `ConditionGroup` is permanently impossible due to a level gate
/// (`Level > MAX_LIVE_SKILL_LEVEL`), respecting `IsOr` grouping (an OR group is impossible ONLY if EVERY entry
/// in the OR group has `Level > MAX_LIVE_SKILL_LEVEL`).
pub fn has_impossible_level(reqs: &[Requirement]) -> bool {
    let (and_entries, or_groups) = partition_condition_group(reqs);
    and_entries.into_iter().any(is_impossible_level_req)
        || or_groups
            .into_iter()
            .any(|group| !group.is_empty() && group.into_iter().all(is_impossible_level_req))
}

/// Test availability without building a list of reasons for locked entries.
pub fn requirements_met(
    reqs: &[Requirement],
    profile: &PlayerProfile,
    catalog: &GameCatalog,
) -> bool {
    requirements_met_with_lookup(reqs, profile, catalog.acquisition_index.lookup())
}

pub(crate) fn requirements_met_with_lookup(
    reqs: &[Requirement],
    profile: &PlayerProfile,
    lookup: &RequirementLookup,
) -> bool {
    // Each IsOr joins its predecessor. A one-entry slice is an AND
    // condition. The first flag cannot reach across the group boundary.
    reqs.chunk_by(|_, next| next.is_or).all(|group| {
        group
            .iter()
            .any(|req| requirement_met(req, profile, lookup))
    })
}

fn requirement_met(req: &Requirement, profile: &PlayerProfile, lookup: &RequirementLookup) -> bool {
    match &req.kind {
        RequirementKind::Level { skill_id, level } => profile.skill_level(skill_id) >= *level,
        RequirementKind::ShopPurchase {
            purchase_id,
            amount,
        } => profile.shop_purchase_count(purchase_id) >= *amount,
        RequirementKind::MasteryGuildRank { skill_id, rank_id } => {
            is_mastery_rank_met(profile, lookup, skill_id, rank_id)
        }
        RequirementKind::QuestComplete { quest_id } => profile.has_completed_quest(quest_id),
        // Most prospective recipes are outside the active step. Leave
        // the task and goal checks for an active step to the full evaluator.
        RequirementKind::QuestStepActive { quest_id, step, .. }
        | RequirementKind::QuestTaskGoalActive { quest_id, step, .. }
            if profile.active_quest_steps.get(quest_id) != Some(step) =>
        {
            false
        }
        RequirementKind::ItemStatistic {
            statistic_id,
            item_id,
            value,
        } => profile.item_statistic(statistic_id, item_id) >= *value,
        RequirementKind::EnemyStatistic {
            statistic_id,
            enemy_id,
            value,
        } => profile.enemy_statistic(statistic_id, enemy_id) >= *value,
        RequirementKind::DungeonStatistic {
            statistic_id,
            dungeon_id,
            value,
        } => profile.dungeon_statistic(statistic_id, dungeon_id) >= *value,
        RequirementKind::SlayerMasterStatistic {
            statistic_id,
            master_id,
            value,
        } => profile.slayer_master_statistic(statistic_id, master_id) >= *value,
        RequirementKind::ToolbeltItemEquipped {
            skill_id,
            item_id,
            quantity,
        } => profile.toolbelt_equipped_quantity(skill_id, item_id) >= *quantity,
        RequirementKind::EquipmentItemEquipped { item_id, quantity } => {
            profile.equipped_item_quantity(item_id) >= *quantity
        }
        _ => eval_single(req, profile, lookup).is_none(),
    }
}

/// Evaluates a Melvor Idle 2 `ConditionGroup` against `profile` and `catalog`.
pub fn evaluate_requirements(
    reqs: &[Requirement],
    profile: &PlayerProfile,
    catalog: &GameCatalog,
) -> RequirementStatus {
    evaluate_requirements_with_lookup(reqs, profile, catalog.acquisition_index.lookup())
}

/// Evaluates a `ConditionGroup` using a pre-built [`RequirementLookup`].
pub fn evaluate_requirements_with_lookup(
    reqs: &[Requirement],
    profile: &PlayerProfile,
    lookup: &RequirementLookup,
) -> RequirementStatus {
    if reqs.is_empty() {
        return RequirementStatus::Unlocked;
    }

    let (and_entries, or_groups) = partition_condition_group(reqs);

    let mut unmet = Vec::new();

    for req in and_entries {
        if let Some(reason) = eval_single(req, profile, lookup) {
            unmet.push(reason);
        }
    }

    for group in or_groups {
        let mut group_unmet = Vec::new();
        let mut any_met = false;
        for req in group {
            match eval_single(req, profile, lookup) {
                None => {
                    any_met = true;
                    break;
                }
                Some(reason) => group_unmet.push(reason),
            }
        }
        if !any_met {
            if group_unmet.len() == 1 {
                unmet.extend(group_unmet);
            } else {
                let joined = group_unmet
                    .iter()
                    .map(|u| u.description.as_str())
                    .collect::<Vec<_>>()
                    .join(" OR ");
                unmet.push(UnmetRequirement {
                    kind: "OrGroup".to_string(),
                    description: format!("Requires any of: {joined}"),
                    target_id: None,
                    required: None,
                    current: None,
                });
            }
        }
    }

    if unmet.is_empty() {
        RequirementStatus::Unlocked
    } else {
        RequirementStatus::Locked(unmet)
    }
}

fn eval_single(
    req: &Requirement,
    profile: &PlayerProfile,
    lookup: &RequirementLookup,
) -> Option<UnmetRequirement> {
    match &req.kind {
        RequirementKind::Level { skill_id, level } => {
            let cur = profile.skill_level(skill_id);
            if cur >= *level {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "Level".to_string(),
                    description: format!(
                        "{} Level {} (current: {})",
                        lookup.label(skill_id),
                        level,
                        cur
                    ),
                    target_id: Some(skill_id.clone()),
                    required: Some(f64::from(*level)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::ShopPurchase {
            purchase_id,
            amount,
        } => {
            let cur = profile.shop_purchase_count(purchase_id);
            if cur >= *amount {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "ShopPurchase".to_string(),
                    description: format!(
                        "Shop purchase {} x{} (owned: {})",
                        lookup.label(purchase_id),
                        amount,
                        cur
                    ),
                    target_id: Some(purchase_id.clone()),
                    required: Some(f64::from(*amount)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::QuestComplete { quest_id } => {
            if profile.has_completed_quest(quest_id) {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "QuestComplete".to_string(),
                    description: if profile.claimable_quests.contains(quest_id) {
                        format!("Claim rewards for {}", lookup.label(quest_id))
                    } else {
                        format!("Complete quest {}", lookup.label(quest_id))
                    },
                    target_id: Some(quest_id.clone()),
                    required: Some(1.0),
                    current: Some(0.0),
                })
            }
        }
        RequirementKind::QuestStepActive {
            quest_id,
            step,
            task,
            goal_id_incomplete,
        } => {
            let step_active = profile
                .active_quest_steps
                .get(quest_id)
                .is_some_and(|s| s == step);
            let active_matches = if !step_active {
                false
            } else if let Some(step_prog) = profile
                .active_quest_step_progress
                .get(quest_id)
                .filter(|p| p.step == *step && !p.tasks.is_empty())
            {
                match task {
                    Some(task_idx) => step_prog.tasks.get(task_idx).is_some_and(|t| {
                        let task_active = t.is_active && !t.is_complete;
                        let goal_ok = goal_id_incomplete
                            .as_deref()
                            .is_none_or(|gid| t.goals.get(gid).is_none_or(|g| !g.is_complete));
                        task_active && goal_ok
                    }),
                    None => goal_id_incomplete.as_deref().is_none_or(|gid| {
                        let mut found = false;
                        let mut incomplete = false;
                        for t in step_prog.tasks.values() {
                            if let Some(g) = t.goals.get(gid) {
                                found = true;
                                if !g.is_complete {
                                    incomplete = true;
                                }
                            }
                        }
                        !found || incomplete
                    }),
                }
            } else {
                true
            };
            if active_matches {
                None
            } else {
                let mut description = format!(
                    "Active quest {} step {}",
                    lookup.label(quest_id),
                    u64::from(*step) + 1
                );
                if let Some(task_idx) = task {
                    description.push_str(&format!(" task {}", u64::from(*task_idx) + 1));
                }
                if let Some(gid) = goal_id_incomplete {
                    description.push_str(&format!(" (goal `{gid}` incomplete)"));
                }
                Some(UnmetRequirement {
                    kind: "QuestStepActive".to_string(),
                    description,
                    target_id: Some(quest_id.clone()),
                    required: Some(f64::from(*step)),
                    current: profile
                        .active_quest_steps
                        .get(quest_id)
                        .map(|&s| f64::from(s)),
                })
            }
        }
        RequirementKind::QuestTaskGoalActive {
            quest_id,
            step,
            task,
            goal_id,
        } => {
            let step_active = profile
                .active_quest_steps
                .get(quest_id)
                .is_some_and(|s| s == step);
            let active_matches = if !step_active {
                false
            } else if let Some(step_prog) = profile
                .active_quest_step_progress
                .get(quest_id)
                .filter(|p| p.step == *step && !p.tasks.is_empty())
            {
                step_prog.tasks.get(task).is_some_and(|t| {
                    if !t.is_active || t.is_complete {
                        return false;
                    }
                    if goal_id.is_empty() {
                        return true;
                    }
                    t.goals
                        .get(goal_id)
                        .is_some_and(|g| g.is_active && !g.is_complete)
                })
            } else {
                true
            };
            if active_matches {
                None
            } else {
                let description = if goal_id.is_empty() {
                    format!(
                        "Active quest {} step {} task {}",
                        lookup.label(quest_id),
                        u64::from(*step) + 1,
                        u64::from(*task) + 1
                    )
                } else {
                    format!(
                        "Active quest {} step {} task {} goal `{goal_id}`",
                        lookup.label(quest_id),
                        u64::from(*step) + 1,
                        u64::from(*task) + 1
                    )
                };
                Some(UnmetRequirement {
                    kind: "QuestTaskGoalActive".to_string(),
                    description,
                    target_id: Some(quest_id.clone()),
                    required: Some(f64::from(*step)),
                    current: profile
                        .active_quest_steps
                        .get(quest_id)
                        .map(|&s| f64::from(s)),
                })
            }
        }
        RequirementKind::MasteryGuildRank { skill_id, rank_id } => {
            let met = is_mastery_rank_met(profile, lookup, skill_id, rank_id);
            if met {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "MasteryGuildRank".to_string(),
                    description: format!(
                        "{} Mastery Guild Rank: {}",
                        lookup.label(skill_id),
                        lookup.label(rank_id)
                    ),
                    target_id: Some(rank_id.clone()),
                    required: None,
                    current: None,
                })
            }
        }
        RequirementKind::AstrologyMajorNodeUnlocked { major_node_id } => {
            if profile.has_astrology_major_node(major_node_id) {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "AstrologyMajorNodeUnlocked".to_string(),
                    description: format!("Unlock Astrology node {}", lookup.label(major_node_id)),
                    target_id: Some(major_node_id.clone()),
                    required: Some(1.0),
                    current: Some(0.0),
                })
            }
        }
        RequirementKind::AstrologyMinorNodeUnlockCount {
            constellation_id,
            count,
        } => {
            let cur: u32 = match constellation_id.as_deref() {
                Some(cid) => profile
                    .astrology_constellations
                    .get(cid)
                    .map_or(0, |c| c.unlocked_minor_nodes.len() as u32),
                None => profile
                    .astrology_constellations
                    .values()
                    .map(|c| c.unlocked_minor_nodes.len() as u32)
                    .sum(),
            };
            if cur >= *count {
                None
            } else {
                let target_desc = constellation_id
                    .as_deref()
                    .map(|cid| format!(" in {}", lookup.label(cid)))
                    .unwrap_or_default();
                Some(UnmetRequirement {
                    kind: "AstrologyMinorNodeUnlockCount".to_string(),
                    description: format!(
                        "Unlock {count} Astrology minor nodes{target_desc} (current: {cur})"
                    ),
                    target_id: constellation_id.clone(),
                    required: Some(f64::from(*count)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::AstrologyMajorNodeUnlockCount {
            constellation_id,
            count,
        } => {
            let cur: u32 = match constellation_id.as_deref() {
                Some(cid) => profile
                    .astrology_constellations
                    .get(cid)
                    .map_or(0, |c| c.unlocked_major_nodes.len() as u32),
                None => profile
                    .astrology_constellations
                    .values()
                    .map(|c| c.unlocked_major_nodes.len() as u32)
                    .sum(),
            };
            if cur >= *count {
                None
            } else {
                let target_desc = constellation_id
                    .as_deref()
                    .map(|cid| format!(" in {}", lookup.label(cid)))
                    .unwrap_or_default();
                Some(UnmetRequirement {
                    kind: "AstrologyMajorNodeUnlockCount".to_string(),
                    description: format!(
                        "Unlock {count} Astrology major nodes{target_desc} (current: {cur})"
                    ),
                    target_id: constellation_id.clone(),
                    required: Some(f64::from(*count)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::AgilityTechniqueLevel {
            technique_id,
            level,
        } => {
            let cur = profile.agility_technique_level(technique_id);
            if cur >= *level {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "AgilityTechniqueLevel".to_string(),
                    description: format!(
                        "{} Technique Level {} (current: {})",
                        lookup.label(technique_id),
                        level,
                        cur
                    ),
                    target_id: Some(technique_id.clone()),
                    required: Some(f64::from(*level)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::AgilityNumTechniquesLevel {
            num_techniques,
            level,
        } => {
            let count = if !lookup.agility_technique_ids.is_empty() {
                lookup
                    .agility_technique_ids
                    .iter()
                    .filter(|tech_id| profile.agility_technique_level(tech_id) >= *level)
                    .count() as u32
            } else {
                profile
                    .agility_techniques
                    .values()
                    .filter(|t| t.level >= *level)
                    .count() as u32
            };
            if count >= *num_techniques {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "AgilityNumTechniquesLevel".to_string(),
                    description: format!(
                        "{num_techniques} Agility Techniques at Level {level} (current: {count})"
                    ),
                    target_id: None,
                    required: Some(f64::from(*num_techniques)),
                    current: Some(f64::from(count)),
                })
            }
        }
        RequirementKind::AgilityShortcutsCreated { count } => {
            let cur = profile.agility_shortcuts.len() as u32;
            if cur >= *count {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "AgilityShortcutsCreated".to_string(),
                    description: format!("Create {count} Agility shortcuts (current: {cur})"),
                    target_id: None,
                    required: Some(f64::from(*count)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::EquipmentItemEquipped { item_id, quantity } => {
            let cur = profile.equipped_item_quantity(item_id);
            if cur >= *quantity {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "EquipmentItemEquipped".to_string(),
                    description: format!("Equip {} x{}", lookup.label(item_id), quantity),
                    target_id: Some(item_id.clone()),
                    required: Some(f64::from(*quantity)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::ToolbeltItemEquipped {
            skill_id,
            item_id,
            quantity,
        } => {
            let cur = profile.toolbelt_equipped_quantity(skill_id, item_id);
            if cur >= *quantity {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "ToolbeltItemEquipped".to_string(),
                    description: format!(
                        "Equip {} x{} on {} toolbelt",
                        lookup.label(item_id),
                        quantity,
                        lookup.label(skill_id)
                    ),
                    target_id: Some(item_id.clone()),
                    required: Some(f64::from(*quantity)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::CharacterUsingCombatStyle { style_id } => {
            let active_style = resolve_active_combat_style(profile, lookup);
            if active_style == style_id {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "CharacterUsingCombatStyle".to_string(),
                    description: format!(
                        "Use {} combat style (current: {})",
                        lookup.label(style_id),
                        lookup.label(active_style)
                    ),
                    target_id: Some(style_id.clone()),
                    required: None,
                    current: None,
                })
            }
        }
        RequirementKind::PetUnlocked { pet_id } => {
            if profile.owned_pets.contains(pet_id) {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "PetUnlocked".to_string(),
                    description: format!("Unlock pet {}", lookup.label(pet_id)),
                    target_id: Some(pet_id.clone()),
                    required: Some(1.0),
                    current: Some(0.0),
                })
            }
        }
        RequirementKind::ValueStatistic {
            statistic_id,
            value,
        } => {
            let recorded = profile
                .simple_statistic(statistic_id)
                .filter(|v| v.is_finite());
            let cur = match statistic_id.as_str() {
                "MelvorBase:AstrologyTotalMinorNodesUnlocked" => {
                    let unlocked: f64 = profile
                        .astrology_constellations
                        .values()
                        .map(|c| c.unlocked_minor_nodes.len() as f64)
                        .sum();
                    recorded.map_or(unlocked, |v| v.max(unlocked))
                }
                "MelvorBase:AstrologyTotalMajorNodesUnlocked" => {
                    let unlocked: f64 = profile
                        .astrology_constellations
                        .values()
                        .map(|c| c.unlocked_major_nodes.len() as f64)
                        .sum();
                    recorded.map_or(unlocked, |v| v.max(unlocked))
                }
                _ => recorded.unwrap_or(0.0),
            };
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "ValueStatistic".to_string(),
                    description: format!(
                        "{} >= {} (current: {})",
                        lookup.label(statistic_id),
                        value,
                        cur
                    ),
                    target_id: Some(statistic_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::RanchingAnimalStatistic {
            statistic_id,
            animal_id,
            value,
        } => {
            let cur = profile.ranching_animal_statistic(statistic_id, animal_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "RanchingAnimalStatistic".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(animal_id),
                        value,
                        cur
                    ),
                    target_id: Some(animal_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::HuntingMaxLevelAnimals { level, count } => {
            let cur = profile
                .hunting_journal
                .values()
                .filter(|entry| entry.journal_level >= *level)
                .count() as u32;
            if cur >= *count {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "HuntingMaxLevelAnimals".to_string(),
                    description: format!(
                        "Reach Hunting Journal Level {level} for {count} animals (current: {cur})"
                    ),
                    target_id: None,
                    required: Some(f64::from(*count)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::HuntingUniqueRareSpeciesFound { count } => {
            let cur = profile.hunting_unique_rare_species_found;
            if cur >= *count {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "HuntingUniqueRareSpeciesFound".to_string(),
                    description: format!(
                        "Discover {count} unique rare Hunting species (current: {cur})"
                    ),
                    target_id: None,
                    required: Some(f64::from(*count)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::HuntingUniqueCollectablesFound { count } => {
            let cur = profile.hunting_unique_collectables_found;
            if cur >= *count {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "HuntingUniqueCollectablesFound".to_string(),
                    description: format!(
                        "Find {count} unique Hunting collectables (current: {cur})"
                    ),
                    target_id: None,
                    required: Some(f64::from(*count)),
                    current: Some(f64::from(cur)),
                })
            }
        }
        RequirementKind::ItemStatistic {
            statistic_id,
            item_id,
            value,
        } => {
            let cur = profile.item_statistic(statistic_id, item_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "ItemStatistic".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(item_id),
                        value,
                        cur
                    ),
                    target_id: Some(item_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::EnemyStatistic {
            statistic_id,
            enemy_id,
            value,
        } => {
            let cur = profile.enemy_statistic(statistic_id, enemy_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "EnemyStatistic".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(enemy_id),
                        value,
                        cur
                    ),
                    target_id: Some(enemy_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::DungeonStatistic {
            statistic_id,
            dungeon_id,
            value,
        } => {
            let cur = profile.dungeon_statistic(statistic_id, dungeon_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "DungeonStatistic".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(dungeon_id),
                        value,
                        cur
                    ),
                    target_id: Some(dungeon_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::SlayerMasterStatistic {
            statistic_id,
            master_id,
            value,
        } => {
            let cur = profile.slayer_master_statistic(statistic_id, master_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "SlayerMasterStatistic".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(master_id),
                        value,
                        cur
                    ),
                    target_id: Some(master_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::AgilityCourseStatistic {
            statistic_id,
            course_id,
            value,
        } => {
            let cur = profile.agility_course_statistic(statistic_id, course_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "AgilityCourseStatistic".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(course_id),
                        value,
                        cur
                    ),
                    target_id: Some(course_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::AstrologyEventStatistic {
            statistic_id,
            event_id,
            value,
        } => {
            let cur = profile.astrology_event_statistic(statistic_id, event_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "AstrologyEventStatistic".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(event_id),
                        value,
                        cur
                    ),
                    target_id: Some(event_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::HuntingAnimalStatistic {
            statistic_id,
            animal_id,
            value,
        } => {
            let cur = profile.hunting_animal_statistic(statistic_id, animal_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "HuntingAnimalStatistic".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(animal_id),
                        value,
                        cur
                    ),
                    target_id: Some(animal_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::HuntingAnimalSpecies {
            statistic_id,
            species_id,
            value,
        } => {
            let cur = profile.hunting_species_statistic(statistic_id, species_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "HuntingAnimalSpecies".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(species_id),
                        value,
                        cur
                    ),
                    target_id: Some(species_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::FarmingRecipeStatistic {
            statistic_id,
            recipe_id,
            value,
        } => {
            let cur = profile.farming_recipe_statistic(statistic_id, recipe_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "FarmingRecipe".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(recipe_id),
                        value,
                        cur
                    ),
                    target_id: Some(recipe_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::CurrencyStatistic {
            statistic_id,
            currency_id,
            value,
        } => {
            let cur = profile.currency_statistic(statistic_id, currency_id);
            if cur >= *value {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "CurrencyStatistic".to_string(),
                    description: format!(
                        "{}: {} >= {} (current: {})",
                        lookup.label(statistic_id),
                        lookup.label(currency_id),
                        value,
                        cur
                    ),
                    target_id: Some(currency_id.clone()),
                    required: Some(*value),
                    current: Some(cur),
                })
            }
        }
        RequirementKind::DemoLocked => {
            if !profile.is_demo {
                None
            } else {
                Some(UnmetRequirement {
                    kind: "DemoLocked".to_string(),
                    description: "Requires full game (locked in demo mode)".to_string(),
                    target_id: None,
                    required: None,
                    current: None,
                })
            }
        }
        RequirementKind::RuntimeState { state_type, .. } => {
            // Runtime-state checks (e.g. sidebar highlight or combat-only active stance)
            // do not represent static progression locks on unlock lists.
            let _ = state_type;
            None
        }
        RequirementKind::Unknown { raw_type, .. } => Some(UnmetRequirement {
            kind: "Unknown".to_string(),
            description: format!("Unmodeled requirement `{raw_type}`"),
            target_id: Some(raw_type.clone()),
            required: None,
            current: None,
        }),
    }
}

fn resolve_active_combat_style<'a>(
    profile: &'a PlayerProfile,
    lookup: &'a RequirementLookup,
) -> &'a str {
    if let Some(loadout) = profile.skill_loadouts.get("MelvorBase:Combat") {
        if let Some(weapon_id) = loadout.equipment.get("MelvorBase:Weapon") {
            return lookup
                .weapon_item_styles
                .get(weapon_id)
                .map_or("MelvorBase:Melee", String::as_str);
        }
        if let Some(style) = loadout
            .equipment
            .values()
            .find_map(|item_id| lookup.weapon_item_styles.get(item_id))
        {
            return style.as_str();
        }
        // When Combat equipment is explicitly populated with no weapon, the player is
        // unarmed (Melee) — ignore any stale `attack_stance` left from a prior weapon.
        if !loadout.equipment.is_empty() {
            return "MelvorBase:Melee";
        }
        if let Some(stance_id) = loadout.attack_stance.as_deref()
            && let Some(style) = lookup.attack_stance_styles.get(stance_id)
        {
            return style.as_str();
        }
        return "MelvorBase:Melee";
    }

    profile
        .equipped_items
        .iter()
        .filter(|&(_, &qty)| qty > 0)
        .filter_map(|(item_id, _)| {
            lookup
                .weapon_item_styles
                .get(item_id)
                .map(|style| (item_id.as_str(), style.as_str()))
        })
        .min_by_key(|&(item_id, _)| item_id)
        .map_or("MelvorBase:Melee", |(_, style)| style)
}

fn is_mastery_rank_met(
    profile: &PlayerProfile,
    lookup: &RequirementLookup,
    skill_id: &str,
    required_rank_id: &str,
) -> bool {
    let threshold = lookup.mastery_rank_thresholds.get(required_rank_id);
    if let Some((req_skill, _)) = threshold
        && req_skill != skill_id
    {
        return false;
    }
    let unlocked_ranks = profile.mastery_guild_ranks.get(skill_id);
    if unlocked_ranks.is_some_and(|ranks| ranks.contains(required_rank_id)) {
        return true;
    }
    let Some((req_skill, req_pct)) = threshold else {
        return false;
    };
    if !req_pct.is_finite() || *req_pct < 0.0 {
        return false;
    }
    if *req_pct == 0.0 {
        return true;
    }
    let Some(unlocked_ranks) = unlocked_ranks else {
        return false;
    };
    unlocked_ranks.iter().any(|owned_rank_id| {
        lookup
            .mastery_rank_thresholds
            .get(owned_rank_id)
            .is_some_and(|(owned_skill, owned_pct)| {
                owned_skill == req_skill && owned_pct.is_finite() && *owned_pct >= *req_pct
            })
    })
}

#[cfg(test)]
mod availability_tests {
    use super::*;

    #[test]
    fn mixed_groups_match_diagnostics_for_all_boundaries_and_outcomes() {
        let profile = PlayerProfile::default();
        let catalog = GameCatalog::default();
        // Include a leading IsOr, adjacent groups, and all-singleton groups.
        for len in 0..=5 {
            for flags in 0..(1 << len) {
                for locked in 0..(1 << len) {
                    let reqs: Vec<_> = (0..len)
                        .map(|i| Requirement {
                            is_or: flags & (1 << i) != 0,
                            kind: RequirementKind::Level {
                                skill_id: "skill".into(),
                                level: if locked & (1 << i) == 0 { 1 } else { 2 },
                            },
                        })
                        .collect();
                    assert_eq!(
                        requirements_met(&reqs, &profile, &catalog),
                        evaluate_requirements(&reqs, &profile, &catalog).is_unlocked(),
                        "{reqs:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn history_and_unlock_checks_match_diagnostics_as_progress_changes() {
        use RequirementKind::*;
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("shrimp", 100);
        let mut lookup = RequirementLookup::default();
        for (rank, threshold) in [("first", 10.), ("next", 20.)] {
            lookup
                .mastery_rank_thresholds
                .insert(rank.into(), ("skill".into(), threshold));
        }
        let check = |profile: &PlayerProfile, kind, expected| {
            let reqs = [Requirement { is_or: false, kind }];
            assert_eq!(
                requirements_met_with_lookup(&reqs, profile, &lookup),
                expected
            );
            assert_eq!(
                evaluate_requirements_with_lookup(&reqs, profile, &lookup).is_unlocked(),
                expected
            );
        };
        let cooked = ItemStatistic {
            statistic_id: "cooked".into(),
            item_id: "shrimp".into(),
            value: 10.,
        };
        check(&profile, cooked.clone(), false);
        profile.set_item_statistic("cooked", "shrimp", 10.);
        check(&profile, cooked, true);

        let rank = MasteryGuildRank {
            skill_id: "skill".into(),
            rank_id: "first".into(),
        };
        check(&profile, rank.clone(), false);
        profile.unlock_mastery_guild_rank("skill", "next");
        check(&profile, rank, true);

        let shop = ShopPurchase {
            purchase_id: "shop".into(),
            amount: 2,
        };
        profile.set_shop_purchase("shop", 1);
        check(&profile, shop.clone(), false);
        profile.set_shop_purchase("shop", 2);
        check(&profile, shop, true);

        let step = QuestStepActive {
            quest_id: "quest".into(),
            step: 1,
            task: Some(0),
            goal_id_incomplete: None,
        };
        check(&profile, step.clone(), false);
        profile.active_quest_steps.insert("quest".into(), 1);
        check(&profile, step.clone(), true);
        let progress = profile
            .active_quest_step_progress
            .entry("quest".into())
            .or_default();
        progress.step = 1;
        progress.tasks.entry(0).or_default().is_complete = true;
        check(&profile, step, false);
        check(
            &profile,
            Unknown {
                raw_type: "future".into(),
                data: serde_json::Value::Null,
            },
            false,
        );
    }

    #[test]
    fn mastery_rank_enforces_skill_and_none_vs_some_empty_symmetry() {
        let mut lookup = RequirementLookup::default();
        lookup
            .mastery_rank_thresholds
            .insert("wc0".into(), ("wc".into(), 0.0));
        lookup
            .mastery_rank_thresholds
            .insert("mine0".into(), ("mine".into(), 0.0));
        lookup
            .mastery_rank_thresholds
            .insert("mine25".into(), ("mine".into(), 25.0));

        let p_none = PlayerProfile::default();
        let mut p_empty = PlayerProfile::default();
        p_empty
            .mastery_guild_ranks
            .insert("wc".into(), std::collections::BTreeSet::new());

        let wc0_req = [Requirement {
            is_or: false,
            kind: RequirementKind::MasteryGuildRank {
                skill_id: "wc".into(),
                rank_id: "wc0".into(),
            },
        }];
        assert!(requirements_met_with_lookup(&wc0_req, &p_none, &lookup));
        assert!(requirements_met_with_lookup(&wc0_req, &p_empty, &lookup));
        assert!(evaluate_requirements_with_lookup(&wc0_req, &p_none, &lookup).is_unlocked());
        assert!(evaluate_requirements_with_lookup(&wc0_req, &p_empty, &lookup).is_unlocked());

        let cross_req = [Requirement {
            is_or: false,
            kind: RequirementKind::MasteryGuildRank {
                skill_id: "wc".into(),
                rank_id: "mine0".into(),
            },
        }];
        assert!(!requirements_met_with_lookup(&cross_req, &p_none, &lookup));
        assert!(!requirements_met_with_lookup(&cross_req, &p_empty, &lookup));
        assert!(!evaluate_requirements_with_lookup(&cross_req, &p_none, &lookup).is_unlocked());
    }

    #[test]
    fn collect_level_scaling_skills_scans_dungeon_effects() {
        let mut catalog = GameCatalog::default();
        catalog.dungeons.insert(
            "MelvorBase:TestDungeon".into(),
            crate::Dungeon {
                id: "MelvorBase:TestDungeon".into(),
                display_name: "Test Dungeon".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                waves: Vec::new(),
                rewards: crate::DropPool::default(),
                passives: Vec::new(),
                effect: Some(crate::CombatAreaEffect {
                    magnitude: 1,
                    modifiers: crate::ModifierBundle {
                        global: vec![crate::GlobalModifier {
                            stat_group: "MelvorBase:Damage".into(),
                            value: 1.0,
                            condition: None,
                            scaling: Some(crate::TypedData {
                                kind: "MelvorBase:Level".into(),
                                data: serde_json::json!({
                                    "Experience": { "Entity": "MelvorBase:Attack" }
                                }),
                            }),
                        }],
                        ..Default::default()
                    },
                }),
                unlock_requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.dungeons.insert(
            "MelvorBase:PlainDungeon".into(),
            crate::Dungeon {
                id: "MelvorBase:PlainDungeon".into(),
                display_name: "Plain Dungeon".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                waves: Vec::new(),
                rewards: crate::DropPool::default(),
                passives: Vec::new(),
                effect: None,
                unlock_requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );

        let mut out = std::collections::BTreeSet::new();
        catalog.collect_level_scaling_skills(&mut out);
        assert_eq!(
            out,
            std::collections::BTreeSet::from(["MelvorBase:Attack".to_string()])
        );
    }
}
