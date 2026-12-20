use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{GameCatalog, ItemQty, MasteryGuildRank, MasteryGuildTask, WoodcuttingRecipe};
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
use mi2_sim::runner::SimJobToken;
use serde_json::json;

const SKILL: &str = "MelvorBase:Woodcutting";
const STARTER_TREE: &str = "MelvorBase:StarterTree";
const TARGET_TREE: &str = "MelvorBase:TargetTree";
const RANK: &str = "MelvorBase:TestRank";

#[test]
fn mastery_rush_trains_to_unlock_its_first_task() {
    let mut catalog = GameCatalog::default();
    let starter = tree(STARTER_TREE, Vec::new());
    let target = tree(
        TARGET_TREE,
        vec![Requirement {
            kind: RequirementKind::Level {
                skill_id: SKILL.into(),
                level: 2,
            },
            is_or: false,
        }],
    );
    catalog
        .woodcutting_recipes
        .insert(starter.id.clone(), starter);
    catalog
        .woodcutting_recipes
        .insert(target.id.clone(), target);
    add_cut_task(&mut catalog, "MelvorBase:TestTask", Some(TARGET_TREE), 10);
    let report = rank_plan(&mut catalog, PlayerProfile::default());

    assert!(report.can_reach_target, "{report:#?}");
    assert_eq!(report.recommended_steps[0].category_id, "LevelBridge");
    assert_eq!(report.recommended_steps[1].task_id, "MelvorBase:TestTask");
}

#[test]
fn mastery_rush_credits_overlap_on_a_slower_qualifying_method() {
    let mut catalog = GameCatalog::default();
    let mut starter = tree(STARTER_TREE, Vec::new());
    starter.base_experience = 0.0;
    let mut target = tree(TARGET_TREE, Vec::new());
    target.base_experience = 0.0;
    target.base_interval = 2000.0;
    catalog
        .woodcutting_recipes
        .insert(starter.id.clone(), starter);
    catalog
        .woodcutting_recipes
        .insert(target.id.clone(), target);
    add_cut_task(&mut catalog, "MelvorBase:Specific", Some(TARGET_TREE), 10);
    add_cut_task(&mut catalog, "MelvorBase:AnyTree", None, 30);

    let report = rank_plan(&mut catalog, PlayerProfile::default());

    assert!(report.can_reach_target, "{report:#?}");
    assert_eq!(report.recommended_steps[0].task_id, "MelvorBase:Specific");
    let second = &report.recommended_steps[1];
    assert_eq!(second.task_id, "MelvorBase:AnyTree");
    assert!((second.current_progress - 10.0).abs() < 0.01, "{second:#?}");
}

#[test]
fn mastery_rush_does_not_train_woodcutting_for_another_skills_level_goal() {
    let mut catalog = GameCatalog::default();
    let starter = tree(STARTER_TREE, Vec::new());
    catalog
        .woodcutting_recipes
        .insert(starter.id.clone(), starter);
    let task_id = "MelvorBase:OtherSkillLevel";
    catalog.mastery_guild_tasks.insert(
        task_id.into(),
        MasteryGuildTask {
            id: task_id.into(),
            skill_id: Some(SKILL.into()),
            category: "MelvorBase:Novice".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:Level",
                "Data": {"Component": {"Entity": "MelvorBase:Mining"}, "Level": 2},
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let report = rank_plan(&mut catalog, PlayerProfile::default());

    assert!(!report.can_reach_target);
    assert!(report.recommended_steps.is_empty());
    assert_eq!(
        report.all_tasks[0].status,
        mi2_sim::mastery::MasteryTaskStatus::ManualOrRng,
    );
}

#[test]
fn mastery_rush_treats_an_explicitly_unlocked_rank_as_reached_with_partial_task_data() {
    let mut catalog = GameCatalog::default();
    let task_id = "MelvorBase:TestTask";
    add_cut_task(&mut catalog, task_id, Some(TARGET_TREE), 10);
    let mut profile = PlayerProfile::default();
    profile.unlock_mastery_guild_rank(SKILL, RANK);
    profile
        .mastery_guild_task_progress
        .entry(SKILL.into())
        .or_default()
        .entry(task_id.into())
        .or_default()
        .progress = 1.0;

    let report = rank_plan(&mut catalog, profile);

    assert!(report.can_reach_target);
    assert_eq!(report.points_needed, 0);
    assert!(report.recommended_steps.is_empty());
}

fn add_cut_task(catalog: &mut GameCatalog, id: &str, recipe: Option<&str>, quantity: u64) {
    catalog.mastery_guild_tasks.insert(
        id.into(),
        MasteryGuildTask {
            id: id.into(),
            skill_id: Some(SKILL.into()),
            category: "MelvorBase:Novice".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:WoodcuttingCutTree",
                "Data": {"Recipe": recipe, "MaxProgress": quantity},
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
}

fn rank_plan(
    catalog: &mut GameCatalog,
    profile: PlayerProfile,
) -> mi2_sim::mastery::MasteryRushReport {
    catalog.mastery_guild_ranks.insert(
        RANK.into(),
        MasteryGuildRank {
            id: RANK.into(),
            skill_id: Some(SKILL.into()),
            display_name: "Test Rank".into(),
            point_percent_required: 1.0,
        },
    );

    plan_mastery_rush(
        catalog,
        &MasteryRushRequest {
            profile,
            skill_id: SKILL.into(),
            target_rank_id: Some(RANK.into()),
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap()
}

fn tree(id: &str, requirements: Vec<Requirement>) -> WoodcuttingRecipe {
    WoodcuttingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 25.0,
        base_interval: 1000.0,
        product: ItemQty {
            item_id: format!("{id}Log"),
            quantity: 1,
        },
        base_max_health: 1,
        random_products_per_hit: Vec::new(),
        random_products_per_cut: Vec::new(),
        requirements,
        display_requirements: Vec::new(),
    }
}
