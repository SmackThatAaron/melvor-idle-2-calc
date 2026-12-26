use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{AttackStance, CombatStatsBlock, Enemy, GameCatalog, ItemQty, MagicSpell};
use mi2_sim::combat::{CombatSimConfig, MicroBracketCache};
use std::sync::Arc;

#[test]
fn bracket_keys_follow_cross_skill_spell_gates() {
    use mi2_sim::combat::tick::CombatSessionState;
    const SPELL: &str = "MelvorBase:TestAirSpell";
    const SKILL: &str = "MelvorBase:Mining";
    const TOOL: &str = "Test:Pickaxe";
    let mut catalog = GameCatalog::default();
    let food = mi2_data::Item {
        id: "MelvorBase:TestFood".into(),
        display_name: String::new(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: mi2_data::CurrencyQty {
            currency_id: String::new(),
            quantity: 0,
        },
        capabilities: mi2_data::ItemCapabilities {
            food: Some(mi2_data::FoodCapability {
                base_healing: 80,
                bonuses: None,
                bonuses_component: None,
            }),
            ..Default::default()
        },
        bank_tags: vec![],
        ignore_completion: false,
    };
    catalog.items.insert(food.id.clone(), food);
    let enemy = Enemy {
        id: "MelvorBase:SafeBruiser".into(),
        display_name: String::new(),
        icon: String::new(),
        levels: [("MelvorBase:Hitpoints".into(), 1)].into(),
        stats: CombatStatsBlock {
            stats: [("MelvorBase:AttackInterval".into(), 300_000.)].into(),
            ..Default::default()
        },
        damage_type: None,
        element: None,
        stances: vec![],
        drops: Default::default(),
        attacks: vec![],
        passives: vec![],
        requirements: vec![],
        display_requirements: vec![],
        ignore_completion: false,
    };
    catalog.enemies.insert(enemy.id.clone(), enemy);
    let stance = AttackStance {
        id: "MelvorBase:Offensive".into(),
        display_name: String::new(),
        icon: String::new(),
        combat_style: "MelvorBase:Magic".into(),
        evasion_stat: String::new(),
        accuracy_stat: String::new(),
        experience_gain: vec![],
        bonuses: None,
    };
    catalog.attack_stances.insert(stance.id.clone(), stance);
    let mut spell = MagicSpell {
        id: SPELL.into(),
        display_name: String::new(),
        icon: String::new(),
        book: String::new(),
        element: "MelvorBase:Neutral".into(),
        stats: CombatStatsBlock {
            stats: [("MelvorBase:SpellMaxHit".into(), 40.)].into(),
            ..Default::default()
        },
        rune_costs: vec![ItemQty {
            item_id: "Test:Rune".into(),
            quantity: 2,
        }],
        unlock_requirements: vec![],
        attack_override: None,
    };
    let mut fallback = spell.clone();
    fallback.id = "Test:Fallback".into();
    fallback.rune_costs.clear();
    spell.unlock_requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::ToolbeltItemEquipped {
            skill_id: SKILL.into(),
            item_id: TOOL.into(),
            quantity: 1,
        },
    });
    catalog.magic_spells.insert(fallback.id.clone(), fallback);
    catalog.magic_spells.insert(spell.id.clone(), spell);
    let kit = SkillLoadout {
        attack_stance: Some("MelvorBase:Offensive".into()),
        magic_spell: Some(SPELL.into()),
        rune_depletion_mode: DepletionMode::Infinite,
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    let cfg = CombatSimConfig::default();
    let fetch = |cache: &MicroBracketCache, profile: &PlayerProfile| {
        let mut session = CombatSessionState::new(&catalog, profile, &kit, 800, &cfg);
        cache
            .get_or_populate(
                &catalog,
                &mut session,
                "MelvorBase:SafeBruiser",
                None,
                false,
                &cfg,
            )
            .unwrap()
    };
    let cache = MicroBracketCache::with_sample_count(8);
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 80);
    profile.set_skill_level("MelvorBase:Magic", 80);
    let locked = fetch(&cache, &profile);
    assert_eq!(
        locked.snapshot.as_ref().unwrap().player_spell_id.as_deref(),
        Some("Test:Fallback")
    );
    profile
        .skill_loadouts
        .entry(SKILL.into())
        .or_default()
        .toolbelt
        .insert("Test:Slot".into(), TOOL.into());
    let cold = fetch(&MicroBracketCache::with_sample_count(8), &profile);
    assert_eq!(
        cold.snapshot.as_ref().unwrap().player_spell_id.as_deref(),
        Some(SPELL)
    );
    let warm = fetch(&cache, &profile);
    assert_eq!(
        warm.snapshot.as_ref().unwrap().player_spell_id,
        cold.snapshot.as_ref().unwrap().player_spell_id
    );
    assert_eq!(warm.max_runes_consumed, cold.max_runes_consumed);
    profile
        .skill_loadouts
        .entry("Test:Other".into())
        .or_default()
        .toolbelt
        .insert("Test:Slot".into(), "Test:OtherTool".into());
    assert!(Arc::ptr_eq(&warm, &fetch(&cache, &profile)));

    // A depleted stack on the same skill no longer meets the gate. Stock above
    // the minimum should reuse the original unlocked entry.
    let mining = profile.skill_loadouts.get_mut(SKILL).unwrap();
    mining.toolbelt.clear();
    mining.potion = Some(ConsumableSlotConfig::new(TOOL, DepletionMode::Deplete));
    assert!(Arc::ptr_eq(&locked, &fetch(&cache, &profile)));
    for qty in [1, 10] {
        profile.owned_pool.set_consumable_quantity(TOOL, qty);
        assert!(Arc::ptr_eq(&warm, &fetch(&cache, &profile)));
    }
    assert_eq!(cache.len(), 2);
}
