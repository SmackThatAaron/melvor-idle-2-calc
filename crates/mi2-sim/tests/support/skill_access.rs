//! Navigation history for synthetic profiles which already trained every skill.
use mi2_data::profile::PlayerProfile;

pub fn earn_skill_access(p: &mut PlayerProfile) {
    // Stock alone cannot unlock a skill. Give this endgame fixture the
    // actual navigation history while leaving task-specific deficits intact.
    for (stat, item, count) in [
        ("WoodcuttingItemGained", "NormalLog", 200.),
        ("WoodcuttingItemGained", "BirdNest", 1.),
        ("BankItemFound", "PotatoSeed", 3.),
        ("FishingItemGained", "RawShrimp", 20.),
        ("SmithingItemGained", "StoneSword", 1.),
        ("CookingItemGained", "Shrimp", 10.),
        ("CraftingItemGained", "BasicSnare", 5.),
    ] {
        p.set_item_statistic(
            format!("MelvorBase:{stat}"),
            format!("MelvorBase:{item}"),
            count,
        );
    }
    for (map, stat, target, n) in [
        (
            &mut p.farming_recipe_statistics,
            "FarmingRecipeHarvested",
            "PenrilHerb",
            1.,
        ),
        (
            &mut p.currency_statistics,
            "BankCurrencyFromSale",
            "GoldPieces",
            20000.,
        ),
        (
            &mut p.hunting_animal_statistics,
            "HuntingAnimalTrapped",
            "BushlandRabbit",
            1.,
        ),
        (&mut p.enemy_statistics, "CombatEnemyKilled", "Golbin", 1.),
    ] {
        map.entry(format!("MelvorBase:{stat}"))
            .or_default()
            .insert(format!("MelvorBase:{target}"), n);
    }
    p.enemy_statistics
        .entry("MelvorBase:CombatEnemyKilled".into())
        .or_default()
        .insert("MelvorBase:MindGolbin".into(), 5.);
}
