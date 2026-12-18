use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

/// Per-skill level and XP progress.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillProgress {
    pub level: u32,
    pub xp: f64,
}

impl Default for SkillProgress {
    fn default() -> Self {
        Self { level: 1, xp: 0.0 }
    }
}

/// Per-animal Hunting Journal progress (levels 1..=25).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HuntingAnimalProgress {
    pub discovered: bool,
    pub journal_level: u32,
    pub journal_xp: f64,
}

impl Default for HuntingAnimalProgress {
    fn default() -> Self {
        Self {
            discovered: false,
            journal_level: 1,
            journal_xp: 0.0,
        }
    }
}

/// Per-technique Agility Technique progress (levels 1..=LevelCap).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityTechniqueProgress {
    pub level: u32,
    pub xp: f64,
}

impl Default for AgilityTechniqueProgress {
    fn default() -> Self {
        Self { level: 1, xp: 0.0 }
    }
}

/// Per-constellation Astrology knowledge and unlocked minor/major nodes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AstrologyConstellationState {
    pub knowledge: f64,
    #[serde(default)]
    pub unlocked_minor_nodes: BTreeSet<String>,
    #[serde(default)]
    pub unlocked_major_nodes: BTreeSet<String>,
}

/// Core player progression & unlock state used for Tier-2 requirement gating,
/// acquisition source resolution, and simulation.
///
/// Extended in Task 3 with owned-item pools, per-skill loadouts, AFK schedules,
/// and atomic JSON persistence.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerProfile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Skill entity ID (e.g. `"MelvorBase:Woodcutting"`) -> level & XP.
    #[serde(default)]
    pub skills: HashMap<String, SkillProgress>,
    /// Shop purchase ID (e.g. `"MelvorBase:AutoEat2"`) -> purchase count.
    #[serde(default)]
    pub shop_purchases: HashMap<String, u32>,
    /// Completed quest IDs (e.g. `"MelvorBase:MQ10"`).
    #[serde(default)]
    pub completed_quests: BTreeSet<String>,
    /// Active quest ID -> current step index (0-based) for `QuestStepActive` requirements.
    #[serde(default)]
    pub active_quest_steps: HashMap<String, u32>,
    /// Skill entity ID -> set of unlocked Mastery Guild rank IDs.
    #[serde(default)]
    pub mastery_guild_ranks: HashMap<String, BTreeSet<String>>,
    /// Unlocked Mastery Guild bonus IDs.
    #[serde(default)]
    pub mastery_guild_bonuses: BTreeSet<String>,
    /// Unlocked Pet IDs.
    #[serde(default)]
    pub owned_pets: BTreeSet<String>,
    /// Currently equipped combat items (item ID -> quantity).
    #[serde(default)]
    pub equipped_items: HashMap<String, u32>,
    /// Currently equipped toolbelt items (item ID -> quantity).
    #[serde(default)]
    pub equipped_toolbelt_items: HashMap<String, u32>,
    /// Discovered/owned item IDs (satisfies `BankItemFound >= 1` when no finer stat is set).
    #[serde(default)]
    pub discovered_items: BTreeSet<String>,
    /// Generic statistic trackers keyed by `(statistic_id -> target_id -> value)`.
    #[serde(default)]
    pub item_statistics: HashMap<String, HashMap<String, f64>>,
    #[serde(default)]
    pub enemy_statistics: HashMap<String, HashMap<String, f64>>,
    #[serde(default)]
    pub dungeon_statistics: HashMap<String, HashMap<String, f64>>,
    #[serde(default)]
    pub slayer_master_statistics: HashMap<String, HashMap<String, f64>>,
    #[serde(default)]
    pub agility_course_statistics: HashMap<String, HashMap<String, f64>>,
    #[serde(default)]
    pub astrology_event_statistics: HashMap<String, HashMap<String, f64>>,
    #[serde(default)]
    pub hunting_animal_statistics: HashMap<String, HashMap<String, f64>>,
    #[serde(default)]
    pub hunting_species_statistics: HashMap<String, HashMap<String, f64>>,
    #[serde(default)]
    pub farming_recipe_statistics: HashMap<String, HashMap<String, f64>>,
    #[serde(default)]
    pub currency_statistics: HashMap<String, HashMap<String, f64>>,
    /// Per-animal Hunting Journal state.
    #[serde(default)]
    pub hunting_journal: HashMap<String, HuntingAnimalProgress>,
    /// Per-technique Agility Technique state.
    #[serde(default)]
    pub agility_techniques: HashMap<String, AgilityTechniqueProgress>,
    /// Agility obstacle IDs with created shortcuts.
    #[serde(default)]
    pub agility_shortcuts: BTreeSet<String>,
    /// Per-constellation Astrology state.
    #[serde(default)]
    pub astrology_constellations: HashMap<String, AstrologyConstellationState>,
    /// Unlocked Farming plot IDs.
    #[serde(default)]
    pub unlocked_farming_plots: BTreeSet<String>,
    /// Unlocked Ranching land IDs.
    #[serde(default)]
    pub unlocked_ranching_lands: BTreeSet<String>,
    /// Ranching land ID -> constructed enclosure ID.
    #[serde(default)]
    pub unlocked_ranching_enclosures: HashMap<String, String>,
    /// Unlocked Thieving distraction IDs.
    #[serde(default)]
    pub thieving_distractions: BTreeSet<String>,
    /// Unlocked Thieving heist bonus IDs.
    #[serde(default)]
    pub thieving_heist_bonuses: BTreeSet<String>,
    /// Optional user-pinned preferred source key per item ID.
    #[serde(default)]
    pub preferred_sources: HashMap<String, String>,
    /// Whether this profile is restricted to demo mode (`DemoLocked` requirements).
    #[serde(default)]
    pub is_demo: bool,
}

impl PlayerProfile {
    /// Returns the player's level for `skill_id`, defaulting to `1` for uninitialized skills.
    pub fn skill_level(&self, skill_id: &str) -> u32 {
        self.skills.get(skill_id).map_or(1, |s| s.level)
    }

    pub fn set_skill_level(&mut self, skill_id: impl Into<String>, level: u32) {
        let entry = self.skills.entry(skill_id.into()).or_default();
        entry.level = level;
    }

    pub fn set_skill_progress(&mut self, skill_id: impl Into<String>, level: u32, xp: f64) {
        self.skills
            .insert(skill_id.into(), SkillProgress { level, xp });
    }

    pub fn shop_purchase_count(&self, purchase_id: &str) -> u32 {
        self.shop_purchases.get(purchase_id).copied().unwrap_or(0)
    }

    pub fn set_shop_purchase(&mut self, purchase_id: impl Into<String>, count: u32) {
        self.shop_purchases.insert(purchase_id.into(), count);
    }

    pub fn has_completed_quest(&self, quest_id: &str) -> bool {
        self.completed_quests.contains(quest_id)
    }

    pub fn complete_quest(&mut self, quest_id: impl Into<String>) {
        self.completed_quests.insert(quest_id.into());
    }

    pub fn has_mastery_guild_rank(&self, skill_id: &str, rank_id: &str) -> bool {
        self.mastery_guild_ranks
            .get(skill_id)
            .is_some_and(|ranks| ranks.contains(rank_id))
    }

    pub fn unlock_mastery_guild_rank(
        &mut self,
        skill_id: impl Into<String>,
        rank_id: impl Into<String>,
    ) {
        self.mastery_guild_ranks
            .entry(skill_id.into())
            .or_default()
            .insert(rank_id.into());
    }

    pub fn has_astrology_major_node(&self, major_node_id: &str) -> bool {
        self.astrology_constellations
            .values()
            .any(|state| state.unlocked_major_nodes.contains(major_node_id))
    }

    pub fn unlock_astrology_major_node(
        &mut self,
        constellation_id: impl Into<String>,
        major_node_id: impl Into<String>,
    ) {
        self.astrology_constellations
            .entry(constellation_id.into())
            .or_default()
            .unlocked_major_nodes
            .insert(major_node_id.into());
    }

    pub fn agility_technique_level(&self, technique_id: &str) -> u32 {
        self.agility_techniques
            .get(technique_id)
            .map_or(1, |t| t.level)
    }

    pub fn set_agility_technique_level(&mut self, technique_id: impl Into<String>, level: u32) {
        let entry = self
            .agility_techniques
            .entry(technique_id.into())
            .or_default();
        entry.level = level;
    }

    pub fn item_statistic(&self, stat_id: &str, item_id: &str) -> f64 {
        let recorded = self
            .item_statistics
            .get(stat_id)
            .and_then(|m| m.get(item_id))
            .copied()
            .unwrap_or(0.0);
        if recorded > 0.0 {
            recorded
        } else if stat_id == "MelvorBase:BankItemFound" && self.discovered_items.contains(item_id) {
            1.0
        } else {
            0.0
        }
    }

    pub fn set_item_statistic(
        &mut self,
        stat_id: impl Into<String>,
        item_id: impl Into<String>,
        value: f64,
    ) {
        self.item_statistics
            .entry(stat_id.into())
            .or_default()
            .insert(item_id.into(), value);
    }

    pub fn enemy_statistic(&self, stat_id: &str, enemy_id: &str) -> f64 {
        self.enemy_statistics
            .get(stat_id)
            .and_then(|m| m.get(enemy_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn dungeon_statistic(&self, stat_id: &str, dungeon_id: &str) -> f64 {
        self.dungeon_statistics
            .get(stat_id)
            .and_then(|m| m.get(dungeon_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn slayer_master_statistic(&self, stat_id: &str, master_id: &str) -> f64 {
        self.slayer_master_statistics
            .get(stat_id)
            .and_then(|m| m.get(master_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn agility_course_statistic(&self, stat_id: &str, course_id: &str) -> f64 {
        self.agility_course_statistics
            .get(stat_id)
            .and_then(|m| m.get(course_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn astrology_event_statistic(&self, stat_id: &str, event_id: &str) -> f64 {
        self.astrology_event_statistics
            .get(stat_id)
            .and_then(|m| m.get(event_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn hunting_animal_statistic(&self, stat_id: &str, animal_id: &str) -> f64 {
        self.hunting_animal_statistics
            .get(stat_id)
            .and_then(|m| m.get(animal_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn hunting_species_statistic(&self, stat_id: &str, species_id: &str) -> f64 {
        self.hunting_species_statistics
            .get(stat_id)
            .and_then(|m| m.get(species_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn farming_recipe_statistic(&self, stat_id: &str, recipe_id: &str) -> f64 {
        self.farming_recipe_statistics
            .get(stat_id)
            .and_then(|m| m.get(recipe_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn currency_statistic(&self, stat_id: &str, currency_id: &str) -> f64 {
        self.currency_statistics
            .get(stat_id)
            .and_then(|m| m.get(currency_id))
            .copied()
            .unwrap_or(0.0)
    }
}
