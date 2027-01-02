use std::collections::BTreeMap;
use std::io::Write;

use mi2_data::profile::FarmingCrop;
use mi2_data::{
    AttackStance, CurrencyQty, FarmingPlot, FarmingRecipe, GameCatalog, Item, ItemCapabilities,
    ItemQty, WeaponType,
};
use mi2_save::decoder::decode_uncompressed_save;
use mi2_save::import_save_bytes;

fn write_7bit_len(out: &mut Vec<u8>, mut len: usize) {
    loop {
        let mut byte = (len & 0x7F) as u8;
        len >>= 7;
        if len != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
}

fn write_dotnet_string(out: &mut Vec<u8>, s: &str) {
    write_7bit_len(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

fn write_region(out: &mut Vec<u8>, payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as i32).to_le_bytes());
    out.extend_from_slice(payload);
}

fn brotli_compress(raw: &[u8]) -> Vec<u8> {
    let mut compressed = Vec::new();
    {
        let mut writer = brotli::CompressorWriter::new(&mut compressed, 4096, 5, 22);
        writer.write_all(raw).expect("compress write");
        writer.flush().expect("compress flush");
    }
    compressed
}

fn build_header(version: i32, name: &str) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&version.to_le_bytes());
    buf.extend_from_slice(&[
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
        0x01,
    ]);
    write_dotnet_string(&mut buf, name);
    write_dotnet_string(&mut buf, "MelvorBase:Standard");
    buf.extend_from_slice(&0i64.to_le_bytes());
    if version < 9 {
        write_dotnet_string(&mut buf, "LegacyAction");
    } else {
        write_dotnet_string(&mut buf, "Woodcutting");
        write_dotnet_string(&mut buf, "res://icon.png");
        write_dotnet_string(&mut buf, "Normal Tree");
        write_dotnet_string(&mut buf, "res://tree.png");
    }
    buf.extend_from_slice(&1i32.to_le_bytes());
    buf.extend_from_slice(&0i64.to_le_bytes());
    buf.extend_from_slice(&0i64.to_le_bytes());
    if version >= 24 {
        buf.push(0u8); // isDemo
    }
    buf
}

fn make_item(id: &str) -> Item {
    Item {
        id: id.to_string(),
        display_name: id.to_string(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 0,
        },
        bank_tags: Vec::new(),
        ignore_completion: false,
        capabilities: ItemCapabilities::default(),
    }
}

fn encode_queued_timer_v34(state: i32, scheduled: i64, paused: i32) -> Vec<u8> {
    let mut t = Vec::new();
    t.push(0u8); // autoRestart
    t.extend_from_slice(&state.to_le_bytes());
    t.extend_from_slice(&1000i32.to_le_bytes()); // waitTicks
    t.extend_from_slice(&scheduled.to_le_bytes());
    t.extend_from_slice(&paused.to_le_bytes());
    t
}

#[test]
fn r01_f3_bank_placeholders_filtered_against_live_catalog() {
    let mut inv = Vec::new();
    inv.extend_from_slice(&0i32.to_le_bytes()); // defaultNewItemTab
    inv.extend_from_slice(&1i32.to_le_bytes()); // 1 tab
    // StackableInventory header
    inv.extend_from_slice(&100i32.to_le_bytes());
    inv.extend_from_slice(&0i32.to_le_bytes());
    inv.extend_from_slice(&1000i32.to_le_bytes());
    inv.push(1u8);
    inv.push(0u8);
    inv.extend_from_slice(&2i32.to_le_bytes()); // 2 stacks

    // Stack 1: live placeholder
    inv.extend_from_slice(&0i32.to_le_bytes());
    inv.push(1u8); // is_placeholder
    inv.push(0u8); // is_locked
    write_dotnet_string(&mut inv, "MelvorBase:NormalLog");

    // Stack 2: retired/unknown placeholder
    inv.extend_from_slice(&0i32.to_le_bytes());
    inv.push(1u8); // is_placeholder
    inv.push(0u8); // is_locked
    write_dotnet_string(&mut inv, "MelvorBase:RetiredGhostItem");

    // BankTab trailing fields (v34)
    write_dotnet_string(&mut inv, "Main");
    inv.extend_from_slice(&0i32.to_le_bytes()); // tag count
    inv.push(0u8); // hasIcon

    let mut bank_ent = 1i32.to_le_bytes().to_vec();
    write_dotnet_string(&mut bank_ent, "Inventory");
    write_region(&mut bank_ent, &inv);

    let mut raw = build_header(34, "PlaceholderHero");
    raw.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut raw, "MelvorBase:Bank");
    write_region(&mut raw, &bank_ent);
    let compressed = brotli_compress(&raw);

    // Validated catalog drops retired placeholder ID
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:NormalLog".into(),
        make_item("MelvorBase:NormalLog"),
    );
    let validated = import_save_bytes(&compressed, &catalog).expect("import validated");
    assert!(
        validated
            .profile
            .bank_placeholders
            .contains("MelvorBase:NormalLog")
    );
    assert!(
        !validated
            .profile
            .bank_placeholders
            .contains("MelvorBase:RetiredGhostItem")
    );

    // Unvalidated empty catalog retains both
    let unvalidated =
        import_save_bytes(&compressed, &GameCatalog::default()).expect("import unvalidated");
    assert_eq!(unvalidated.profile.bank_placeholders.len(), 2);
}

#[test]
fn r01_f4_farming_plot_filters_unknown_recipe_and_ready_crop_item() {
    let mut passive = Vec::new();
    passive.push(0u8); // HasSelectedCategory
    passive.extend_from_slice(&100i64.to_le_bytes()); // PlotTimerQueue
    passive.extend_from_slice(&4i32.to_le_bytes()); // 4 plots

    let write_plot_prefix = |p: &mut Vec<u8>| {
        p.push(1u8); // isWatered
        p.push(0u8); // autoPlant
        p.push(0u8); // autoHarvest
        p.push(0u8); // autoCompost
        p.push(0u8); // autoWater
        p.push(0u8); // hasSelectedRecipe
        p.push(0u8); // hasSelectedCompost
        p.push(0u8); // hasCurrentCompost
    };

    // Plot 1: Growing (state 2) with unknown recipe
    write_dotnet_string(&mut passive, "MelvorBase:Plot1");
    let mut p1 = Vec::new();
    write_plot_prefix(&mut p1);
    p1.extend_from_slice(&2i32.to_le_bytes());
    write_dotnet_string(&mut p1, "MelvorBase:RemovedRecipe");
    p1.extend_from_slice(&encode_queued_timer_v34(2, 200, 0));
    write_region(&mut passive, &p1);

    // Plot 2: ProvidingBonus (state 5) with unknown recipe
    write_dotnet_string(&mut passive, "MelvorBase:Plot2");
    let mut p2 = Vec::new();
    write_plot_prefix(&mut p2);
    p2.extend_from_slice(&5i32.to_le_bytes());
    write_dotnet_string(&mut p2, "MelvorBase:RemovedFlower");
    p2.extend_from_slice(&encode_queued_timer_v34(2, 500, 0));
    write_region(&mut passive, &p2);

    // Plot 3: Ready/Grown (state 3) with valid recipe but unknown product item
    write_dotnet_string(&mut passive, "MelvorBase:Plot3");
    let mut p3 = Vec::new();
    write_plot_prefix(&mut p3);
    p3.extend_from_slice(&3i32.to_le_bytes());
    write_dotnet_string(&mut p3, "MelvorBase:PotatoRecipe");
    p3.extend_from_slice(&5i32.to_le_bytes());
    write_dotnet_string(&mut p3, "MelvorBase:RemovedPotatoItem");
    p3.extend_from_slice(&1i32.to_le_bytes());
    write_region(&mut passive, &p3);

    // Plot 4: Ready/Grown (state 3) with valid recipe AND valid product item
    write_dotnet_string(&mut passive, "MelvorBase:Plot4");
    let mut p4 = Vec::new();
    write_plot_prefix(&mut p4);
    p4.extend_from_slice(&3i32.to_le_bytes());
    write_dotnet_string(&mut p4, "MelvorBase:PotatoRecipe");
    p4.extend_from_slice(&7i32.to_le_bytes());
    write_dotnet_string(&mut p4, "MelvorBase:Potato");
    p4.extend_from_slice(&2i32.to_le_bytes());
    write_region(&mut passive, &p4);

    let mut farm_ent = 1i32.to_le_bytes().to_vec();
    write_dotnet_string(&mut farm_ent, "Passive");
    write_region(&mut farm_ent, &passive);

    let mut raw = build_header(34, "FarmerHero");
    raw.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut raw, "MelvorBase:Farming");
    write_region(&mut raw, &farm_ent);

    let mut catalog = GameCatalog::default();
    catalog
        .items
        .insert("MelvorBase:Potato".into(), make_item("MelvorBase:Potato"));
    for plot_id in [
        "MelvorBase:Plot1",
        "MelvorBase:Plot2",
        "MelvorBase:Plot3",
        "MelvorBase:Plot4",
    ] {
        catalog.farming_plots.insert(
            plot_id.into(),
            FarmingPlot {
                id: plot_id.into(),
                display_name: plot_id.into(),
                category: "MelvorBase:Allotment".into(),
                costs: Default::default(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }
    catalog.farming_recipes.insert(
        "MelvorBase:PotatoRecipe".into(),
        FarmingRecipe {
            id: "MelvorBase:PotatoRecipe".into(),
            display_name: "Potato".into(),
            icon: String::new(),
            category: "MelvorBase:Allotment".into(),
            base_experience: 10.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "MelvorBase:Potato".into(),
                quantity: 1,
            },
            ingredients: Default::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: Default::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let res = import_save_bytes(&brotli_compress(&raw), &catalog).expect("import farming");
    let plots = &res.profile.farming.plot_assignments;

    let a1 = &plots["MelvorBase:Plot1"];
    assert_eq!(a1.recipe_id, None);
    assert_eq!(a1.is_growing, Some(false));
    assert!(!a1.providing_bonuses);
    assert_eq!(a1.crop, None);

    let a2 = &plots["MelvorBase:Plot2"];
    assert_eq!(a2.recipe_id, None);
    assert_eq!(a2.is_growing, Some(false));
    assert!(!a2.providing_bonuses);
    assert_eq!(a2.crop, None);
    assert!(
        !res.profile
            .farming
            .bonus_ticks_left
            .contains_key("MelvorBase:Plot2")
    );

    let a3 = &plots["MelvorBase:Plot3"];
    assert_eq!(a3.recipe_id.as_deref(), Some("MelvorBase:PotatoRecipe"));
    assert_eq!(a3.crop, None, "unknown Ready crop item_id must be cleared");

    let a4 = &plots["MelvorBase:Plot4"];
    assert_eq!(a4.recipe_id.as_deref(), Some("MelvorBase:PotatoRecipe"));
    assert_eq!(
        a4.crop,
        Some(FarmingCrop::Ready {
            item_id: "MelvorBase:Potato".into(),
            quantity: 7,
            regrows_remaining: 2,
        })
    );
}

#[test]
fn r01_f5_grain_mill_inventory_sums_duplicate_stacks_with_saturation() {
    let mut inv = Vec::new();
    // StackableInventory header (3 * i32 + 2 * bool)
    inv.extend_from_slice(&[0u8; 14]);
    inv.extend_from_slice(&2i32.to_le_bytes()); // 2 stacks of the same item

    // Stack 1: Wheat x100
    inv.extend_from_slice(&100i32.to_le_bytes());
    inv.push(0u8); // placeholder
    inv.push(0u8); // locked (v >= ALPHA_0_4_4)
    write_dotnet_string(&mut inv, "MelvorBase:Wheat");

    // Stack 2: Wheat x250
    inv.extend_from_slice(&250i32.to_le_bytes());
    inv.push(0u8);
    inv.push(0u8);
    write_dotnet_string(&mut inv, "MelvorBase:Wheat");

    let mut farm_ent = 1i32.to_le_bytes().to_vec();
    write_dotnet_string(&mut farm_ent, "GrainMillInventory");
    write_region(&mut farm_ent, &inv);

    let mut raw = build_header(34, "MillerHero");
    raw.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut raw, "MelvorBase:Farming");
    write_region(&mut raw, &farm_ent);

    let res = import_save_bytes(&brotli_compress(&raw), &GameCatalog::default())
        .expect("import mill inventory");
    let mill = res
        .profile
        .farming
        .grain_mill
        .expect("grain mill should be populated");
    assert_eq!(mill.hopper.get("MelvorBase:Wheat"), Some(&350));
}

#[test]
fn r01_f6_combat_stance_falls_back_to_weapon_default_when_saved_stance_invalid() {
    let mut player = Vec::new();
    write_region(&mut player, &100i32.to_le_bytes()); // GlobalHealth
    write_region(&mut player, &[]); // Ward
    write_region(&mut player, &[]); // TurnTimer
    player.extend_from_slice(&0i32.to_le_bytes()); // TurnKind = Idle
    player.push(0u8); // IsExecuting
    player.extend_from_slice(&0i32.to_le_bytes()); // LastAttackDamageDealt
    player.extend_from_slice(&0i64.to_le_bytes()); // CurrentTick
    player.extend_from_slice(&0i32.to_le_bytes()); // DamagedByStancesCount
    player.push(0u8); // ArmourBroken
    player.extend_from_slice(&1i32.to_le_bytes()); // SelectedStancesCount
    write_dotnet_string(&mut player, "MelvorBase:Melee");
    write_dotnet_string(&mut player, "MelvorBase:RetiredStance");

    let mut combat_ent = 1i32.to_le_bytes().to_vec();
    write_dotnet_string(&mut combat_ent, "Player");
    write_region(&mut combat_ent, &player);

    let mut raw = build_header(34, "StanceHero");
    raw.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut raw, "MelvorBase:Combat");
    write_region(&mut raw, &combat_ent);

    let mut catalog = GameCatalog::default();
    catalog
        .items
        .insert("MelvorBase:Dummy".into(), make_item("MelvorBase:Dummy"));
    catalog.weapon_types.insert(
        "MelvorBase:Melee".into(),
        WeaponType {
            id: "MelvorBase:Melee".into(),
            display_name: "Melee".into(),
            stances: vec!["MelvorBase:AlsoRetired".into(), "MelvorBase:Stab".into()],
        },
    );
    catalog.attack_stances.insert(
        "MelvorBase:Stab".into(),
        AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: String::new(),
            accuracy_stat: String::new(),
            experience_gain: Vec::new(),
            bonuses: None,
        },
    );

    let res = import_save_bytes(&brotli_compress(&raw), &catalog).expect("import combat stance");
    let combat = res
        .profile
        .skill_loadouts
        .get("MelvorBase:Combat")
        .expect("combat loadout created");
    assert_eq!(combat.attack_stance.as_deref(), Some("MelvorBase:Stab"));
}

#[test]
fn r01_f7_farming_unknown_state_kind_returns_corrupt_data_warning() {
    let mut passive = Vec::new();
    passive.push(0u8); // HasSelectedCategory
    passive.extend_from_slice(&100i64.to_le_bytes()); // PlotTimerQueue
    passive.extend_from_slice(&1i32.to_le_bytes()); // 1 plot
    write_dotnet_string(&mut passive, "MelvorBase:CorruptPlot");
    let mut p = Vec::new();
    p.extend_from_slice(&[0u8; 8]); // 8 bools
    p.extend_from_slice(&99i32.to_le_bytes()); // invalid StateKind
    write_region(&mut passive, &p);

    let mut farm_ent = 1i32.to_le_bytes().to_vec();
    write_dotnet_string(&mut farm_ent, "Passive");
    write_region(&mut farm_ent, &passive);

    let mut raw = build_header(34, "CorruptFarmHero");
    raw.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut raw, "MelvorBase:Farming");
    write_region(&mut raw, &farm_ent);

    let decoded = decode_uncompressed_save(&raw).expect("component errors isolated to warnings");
    assert!(decoded.farming_plots.is_empty());
    assert!(
        decoded
            .warnings
            .iter()
            .any(|w| w.contains("unknown ActiveFarmingPlot.StateKind 99")),
        "expected StateKind 99 warning, got: {:?}",
        decoded.warnings
    );
}

#[test]
fn r01_f8_hunting_pre_alpha_0_9_0_auto_swap_and_filtered_selected_animal() {
    // Part A: pre-ALPHA_0_9_0 (v15) save ending right after HasSelectedAnimal -> auto_swap = true
    {
        let mut action = Vec::new();
        action.push(0u8); // IsStarted
        action.extend_from_slice(&[0u8; 13]); // TickTimer
        action.extend_from_slice(&0i32.to_le_bytes()); // AnimalCount
        action.push(1u8); // AllowSurveying
        action.push(0u8); // HasSelectedAnimal (region ends here, remaining() == 0)

        let mut hunt_ent = 1i32.to_le_bytes().to_vec();
        write_dotnet_string(&mut hunt_ent, "Action");
        write_region(&mut hunt_ent, &action);

        let mut raw = build_header(15, "LegacyHunter");
        raw.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut raw, "MelvorBase:Hunting");
        write_region(&mut raw, &hunt_ent);

        let res = import_save_bytes(&brotli_compress(&raw), &GameCatalog::default())
            .expect("import v15 hunting");
        assert!(
            res.profile.hunting_auto_swap,
            "pre-ALPHA_0_9_0 saves default hunting_auto_swap to true even with truncated tail"
        );
    }

    // Part B: filtered-out selected animal must NOT populate Hunting skill loadout
    {
        let mut action = Vec::new();
        action.push(0u8);
        action.extend_from_slice(&[0u8; 13]);
        action.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut action, "MelvorBase:RetiredBeast");
        let mut a = Vec::new();
        a.extend_from_slice(&0i32.to_le_bytes());
        a.extend_from_slice(&0i32.to_le_bytes());
        a.extend_from_slice(&2i32.to_le_bytes());
        a.push(1u8); // HasTrap
        write_dotnet_string(&mut a, "MelvorBase:SmallTrap");
        a.push(0u8); // SpeciesSet
        a.push(0u8); // HasSpecies
        a.extend_from_slice(&0i32.to_le_bytes()); // State
        a.push(0u8); // UseBait
        a.extend_from_slice(&0i32.to_le_bytes()); // SurveyFails
        a.push(0u8); // BaitConsumed
        a.extend_from_slice(&0i32.to_le_bytes()); // TrapFailCount
        a.push(1u8); // TraplessEnabled
        write_region(&mut action, &a);
        action.push(1u8); // AllowSurveying
        action.push(1u8); // HasSelectedAnimal
        write_dotnet_string(&mut action, "MelvorBase:RetiredBeast");

        let mut hunt_ent = 1i32.to_le_bytes().to_vec();
        write_dotnet_string(&mut hunt_ent, "Action");
        write_region(&mut hunt_ent, &action);

        let mut raw = build_header(34, "RetiredHuntHero");
        raw.extend_from_slice(&1i32.to_le_bytes());
        write_dotnet_string(&mut raw, "MelvorBase:Hunting");
        write_region(&mut raw, &hunt_ent);

        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "MelvorBase:SmallTrap".into(),
            make_item("MelvorBase:SmallTrap"),
        );

        let res = import_save_bytes(&brotli_compress(&raw), &catalog).expect("import hunting");
        assert_eq!(res.profile.hunting_selected_animal, None);
        assert!(res.profile.hunting_animal_configs.is_empty());
        assert!(
            !res.profile
                .skill_loadouts
                .contains_key("MelvorBase:Hunting"),
            "filtered-out selected animal must not populate Hunting loadout"
        );
    }
}

#[test]
fn r01_f10_woodcutting_overgrowth_unvalidated_and_negative_mastery_progress() {
    let mut entities: Vec<(&str, Vec<u8>)> = Vec::new();

    // Woodcutting::Action with overgrowth stacks
    {
        let mut wc = Vec::new();
        wc.push(0u8); // IsStarted
        wc.extend_from_slice(&[0u8; 13]); // Timer
        wc.push(0u8); // HasTree
        wc.extend_from_slice(&1i32.to_le_bytes()); // TreeCount
        write_dotnet_string(&mut wc, "MelvorBase:NormalTree");
        let mut tree = 5i32.to_le_bytes().to_vec();
        tree.extend_from_slice(&1i32.to_le_bytes()); // EffectCount
        write_dotnet_string(&mut tree, "MelvorBase:OvergrowthA");
        write_region(&mut tree, &4i32.to_le_bytes());
        write_region(&mut wc, &tree);

        let mut ent = 1i32.to_le_bytes().to_vec();
        write_dotnet_string(&mut ent, "Action");
        write_region(&mut ent, &wc);
        entities.push(("MelvorBase:Woodcutting", ent));
    }

    // Mining::MasteryGuild with negative goal_progress
    {
        let mut mg = Vec::new();
        mg.push(0u8); // HasSelectedCategory
        mg.extend_from_slice(&1i32.to_le_bytes()); // TaskCount
        write_dotnet_string(&mut mg, "MelvorBase:MiningTask1");
        let mut task = Vec::new();
        task.push(1u8); // HasActiveGoal
        write_dotnet_string(&mut task, "Goal1");
        let mut goal = Vec::new();
        goal.extend_from_slice(&(-42.5f64).to_le_bytes()); // negative progress
        goal.push(0u8); // isComplete
        goal.push(1u8); // isActive
        write_region(&mut task, &goal);
        task.push(0u8); // TriggerGoalMet
        write_region(&mut mg, &task);

        let mut ent = 1i32.to_le_bytes().to_vec();
        write_dotnet_string(&mut ent, "MasteryGuild");
        write_region(&mut ent, &mg);
        entities.push(("MelvorBase:Mining", ent));
    }

    let mut raw = build_header(34, "OvergrowthMasteryHero");
    raw.extend_from_slice(&(entities.len() as i32).to_le_bytes());
    for (id, body) in entities {
        write_dotnet_string(&mut raw, id);
        write_region(&mut raw, &body);
    }

    let decoded = decode_uncompressed_save(&raw).expect("decode");
    let task = &decoded.mastery_guild_tasks["MelvorBase:Mining"]["MelvorBase:MiningTask1"];
    assert_eq!(
        task.goal_progress, 0.0,
        "negative mastery progress must clamp to 0.0"
    );

    let res = import_save_bytes(&brotli_compress(&raw), &GameCatalog::default())
        .expect("import unvalidated");
    assert_eq!(
        res.profile
            .woodcutting_overgrowth
            .get("MelvorBase:NormalTree"),
        Some(&BTreeMap::from([("MelvorBase:OvergrowthA".into(), 4)]))
    );
}

#[test]
fn import_save_file_rejects_non_regular_path_before_opening() {
    let dir = tempfile::tempdir().expect("tempdir");
    let err = mi2_save::import_save_file(dir.path(), &GameCatalog::default()).unwrap_err();
    assert!(
        matches!(err, mi2_save::SaveError::CorruptData(ref msg) if msg.contains("not a regular file")),
        "expected CorruptData non-regular file error, got {err:?}"
    );
}
