use super::*;
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{ItemQty, WoodcuttingRecipe};

const SKILL: &str = "MelvorBase:Woodcutting";

fn tree(name: &str) -> Op {
    Op::Skill(Box::new(supplies::Batch {
        target: SkillActionTarget::Woodcutting {
            recipe_id: name.into(),
        },
        setup: Default::default(),
        label: name.into(),
        stop: StopCondition::Actions(1),
        buffer: None,
        item_statistic: None,
        mastery: None,
        guard_hours: None,
    }))
}

#[test]
fn shorter_first_batch_pays_for_remaining_xp_before_switching() {
    let mut catalog = GameCatalog::default();
    for name in ["Early", "Late"] {
        let mut recipe = WoodcuttingRecipe {
            id: name.into(),
            display_name: name.into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.,
            base_interval: 1_000.,
            base_max_health: 1,
            product: ItemQty {
                item_id: name.into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        };
        if name == "Late" {
            recipe.requirements.push(Requirement {
                kind: RequirementKind::Level {
                    skill_id: SKILL.into(),
                    level: 2,
                },
                is_or: false,
            });
        }
        catalog.woodcutting_recipes.insert(name.into(), recipe);
    }
    let runner = SimRunner::new(catalog.into(), Default::default());
    let req = PlannerRequest {
        goal: Goal::Mastery {
            skill_id: SKILL.into(),
            rank_id: None,
            min_thieving_success_chance: None,
        },
        profile: PlayerProfile::default(),
        max_upgrades: 0,
        setup_hours: 0.,
        excluded_skills: Default::default(),
        deep: false,
    };
    let ctx = Context {
        runner: &runner,
        req: &req,
        plans: Default::default(),
        token: &SimJobToken::new(),
    };
    let ops = [tree("Early"), tree("Late")];
    let prefix = Path::new(&req);
    let plan = run_ops(&ctx, &prefix, &ops, SEED).unwrap();
    let expected = (standard_xp_for_level(2) / 25.).ceil() as u64;
    assert_eq!(
        plan.ledger.profile.owned_pool.bank_quantity("Early"),
        expected
    );
    assert_eq!(plan.ledger.profile.owned_pool.bank_quantity("Late"), 1);
    assert_eq!(plan.conditions.len(), 1);
    assert_eq!(plan.setup_hours, 0.);
    assert!(plan.upgrades.is_empty());
    let mut ready = prefix;
    ready.ledger.profile.set_skill_level(SKILL, 2);
    let direct = run_ops(&ctx, &ready, &ops, SEED).unwrap();
    assert_eq!(direct.ledger.profile.owned_pool.bank_quantity("Early"), 1);
    assert!(plan.cost() > direct.cost());
    assert!(direct.conditions.is_empty());
}
