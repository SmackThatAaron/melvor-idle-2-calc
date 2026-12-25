use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind, evaluate_requirements};
use mi2_data::{
    AttackStance, CurrencyQty, GameCatalog, Item, ItemCapabilities, WeaponCapability, WeaponType,
};

fn dummy_item(id: &str) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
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
    }
}

fn combat_style_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for (id, style) in [
        ("MelvorBase:Stab", "MelvorBase:Melee"),
        ("MelvorBase:Accurate", "MelvorBase:Ranged"),
    ] {
        catalog.attack_stances.insert(
            id.into(),
            AttackStance {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                combat_style: style.into(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: vec![],
                bonuses: None,
            },
        );
    }
    catalog.weapon_types.insert(
        "wt:Bow".into(),
        WeaponType {
            id: "wt:Bow".into(),
            display_name: "Bow".into(),
            stances: vec!["MelvorBase:Accurate".into()],
        },
    );
    let mut bow = dummy_item("item:StaleBow");
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "wt:Bow".into(),
        damage_type: String::new(),
        elements: vec![],
        required_ammo_type: None,
    });
    catalog.items.insert(bow.id.clone(), bow);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

#[test]
fn test_c3_req_1_combat_loadout_empty_equipment_does_not_fallback_to_stale_equipped_items() {
    let catalog = combat_style_catalog();
    let req_melee = vec![Requirement {
        is_or: false,
        kind: RequirementKind::CharacterUsingCombatStyle {
            style_id: "MelvorBase:Melee".into(),
        },
    }];
    let req_ranged = vec![Requirement {
        is_or: false,
        kind: RequirementKind::CharacterUsingCombatStyle {
            style_id: "MelvorBase:Ranged".into(),
        },
    }];

    // 1. Combat loadout exists with empty equipment + Stab stance -> Melee (ignores stale Ranged weapon in equipped_items)
    let mut empty_with_stab = PlayerProfile::default();
    empty_with_stab
        .equipped_items
        .insert("item:StaleBow".into(), 1);
    empty_with_stab.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Stab".into()),
            ..SkillLoadout::default()
        },
    );
    assert!(
        evaluate_requirements(&req_melee, &empty_with_stab, &catalog).is_unlocked(),
        "empty Combat equipment with Stab stance must resolve to Melee, not stale equipped_items"
    );
    assert!(
        !evaluate_requirements(&req_ranged, &empty_with_stab, &catalog).is_unlocked(),
        "stale Ranged weapon in equipped_items must NOT override Combat loadout"
    );

    // 2. Combat loadout exists with empty equipment + attack_stance: None -> Melee (ignores stale Ranged weapon)
    let mut empty_no_stance = PlayerProfile::default();
    empty_no_stance
        .equipped_items
        .insert("item:StaleBow".into(), 1);
    empty_no_stance
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), SkillLoadout::default());
    assert!(
        evaluate_requirements(&req_melee, &empty_no_stance, &catalog).is_unlocked(),
        "empty Combat equipment with no stance must default to Melee, not stale equipped_items"
    );
    assert!(
        !evaluate_requirements(&req_ranged, &empty_no_stance, &catalog).is_unlocked(),
        "stale Ranged weapon in equipped_items must NOT leak into empty Combat loadout"
    );

    // 3. Empty Combat equipment with explicit Ranged stance still honors stance
    let mut empty_with_ranged_stance = PlayerProfile::default();
    empty_with_ranged_stance.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Accurate".into()),
            ..SkillLoadout::default()
        },
    );
    assert!(
        evaluate_requirements(&req_ranged, &empty_with_ranged_stance, &catalog).is_unlocked(),
        "empty Combat equipment with explicit Accurate stance must still resolve to Ranged"
    );

    // 4. Legacy profile with NO MelvorBase:Combat loadout entry still falls back to profile.equipped_items
    let mut legacy = PlayerProfile::default();
    legacy.equipped_items.insert("item:StaleBow".into(), 1);
    assert!(
        evaluate_requirements(&req_ranged, &legacy, &catalog).is_unlocked(),
        "legacy profile without Combat loadout must fall back to equipped_items"
    );
    assert!(
        !evaluate_requirements(&req_melee, &legacy, &catalog).is_unlocked(),
        "legacy profile with equipped Ranged weapon must not resolve to Melee"
    );
}
