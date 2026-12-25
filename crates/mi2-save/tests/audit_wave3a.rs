use std::io::Write;

use mi2_data::GameCatalog;
use mi2_data::requirements::{Requirement, RequirementKind, evaluate_requirements};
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

fn build_header_v34(name: &str) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&34i32.to_le_bytes());
    buf.extend_from_slice(&[
        0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, 0x3f,
        0x40,
    ]);
    write_dotnet_string(&mut buf, name);
    write_dotnet_string(&mut buf, "MelvorBase:Standard");
    buf.extend_from_slice(&0i64.to_le_bytes());
    write_dotnet_string(&mut buf, "Woodcutting");
    write_dotnet_string(&mut buf, "res://icon.png");
    write_dotnet_string(&mut buf, "Normal Tree");
    write_dotnet_string(&mut buf, "res://tree.png");
    buf.extend_from_slice(&1i32.to_le_bytes());
    buf.extend_from_slice(&0i64.to_le_bytes());
    buf.extend_from_slice(&0i64.to_le_bytes());
    buf.push(0u8); // isDemo = false
    buf
}

fn encode_active_goal(progress: f64, is_complete: bool, is_active: bool) -> Vec<u8> {
    let mut g = Vec::with_capacity(10);
    g.extend_from_slice(&progress.to_le_bytes());
    g.push(u8::from(is_complete));
    g.push(u8::from(is_active));
    g
}

fn encode_quest_task(goals: &[(&str, f64, bool, bool)], visible: bool, state: i32) -> Vec<u8> {
    let mut task = Vec::new();
    task.extend_from_slice(&(goals.len() as i32).to_le_bytes());
    for &(gid, progress, is_complete, is_active) in goals {
        write_dotnet_string(&mut task, gid);
        write_region(
            &mut task,
            &encode_active_goal(progress, is_complete, is_active),
        );
    }
    task.push(u8::from(visible));
    task.extend_from_slice(&state.to_le_bytes());
    task
}

#[test]
fn test_data_10_skip_opaque_active_quest_tasks_without_speculative_decode() {
    let mut quests = Vec::new();
    quests.extend_from_slice(&4i32.to_le_bytes()); // 4 quests

    // Quest 1: Active quest step 1 with non-empty 5-byte task regions
    write_dotnet_string(&mut quests, "MelvorBase:DetailedQuest");
    let mut q1 = Vec::new();
    q1.extend_from_slice(&1i32.to_le_bytes()); // InProgress
    q1.extend_from_slice(&2i32.to_le_bytes()); // 2 steps

    // Step 0: Complete
    write_dotnet_string(&mut q1, "Step0");
    let mut s0 = Vec::new();
    s0.extend_from_slice(&0i32.to_le_bytes());
    s0.push(1u8);
    s0.extend_from_slice(&2i32.to_le_bytes()); // Complete
    write_region(&mut q1, &s0);

    // Step 1: Active with 2 tasks carrying 5-byte trailing flags/state
    write_dotnet_string(&mut q1, "Step1");
    let mut s1 = Vec::new();
    s1.extend_from_slice(&2i32.to_le_bytes());
    write_dotnet_string(&mut s1, "Task0");
    write_region(
        &mut s1,
        &encode_quest_task(&[("GoalA", 5.0, true, false)], true, 2),
    );
    write_dotnet_string(&mut s1, "Task1");
    write_region(
        &mut s1,
        &encode_quest_task(
            &[("GoalB", 2.0, false, true), ("GoalC", 1.0, true, false)],
            true,
            1,
        ),
    );
    s1.push(1u8);
    s1.extend_from_slice(&1i32.to_le_bytes()); // Active
    write_region(&mut q1, &s1);
    write_region(&mut quests, &q1);

    // Quest 2: Active quest with 2-byte trailing flags region (must NOT be speculatively inverted)
    write_dotnet_string(&mut quests, "MelvorBase:TwoByteTaskQuest");
    let mut q2 = Vec::new();
    q2.extend_from_slice(&1i32.to_le_bytes()); // InProgress
    q2.extend_from_slice(&1i32.to_le_bytes()); // 1 step
    write_dotnet_string(&mut q2, "Step0");
    let mut q2_s0 = Vec::new();
    q2_s0.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut q2_s0, "Task0");
    let mut two_byte_payload = 0i32.to_le_bytes().to_vec(); // 0 goals
    two_byte_payload.push(1u8);
    two_byte_payload.push(0u8);
    write_region(&mut q2_s0, &two_byte_payload);
    q2_s0.push(1u8);
    q2_s0.extend_from_slice(&1i32.to_le_bytes()); // Active
    write_region(&mut q2, &q2_s0);
    write_region(&mut quests, &q2);

    // Quest 3: Claimable quest (state = 2)
    write_dotnet_string(&mut quests, "MelvorBase:ClaimableQuest");
    let mut q3 = Vec::new();
    q3.extend_from_slice(&2i32.to_le_bytes());
    q3.extend_from_slice(&0i32.to_le_bytes());
    write_region(&mut quests, &q3);

    // Quest 4: Completed quest (state = 3)
    write_dotnet_string(&mut quests, "MelvorBase:CompletedQuest");
    let mut q4 = Vec::new();
    q4.extend_from_slice(&3i32.to_le_bytes());
    q4.extend_from_slice(&0i32.to_le_bytes());
    write_region(&mut quests, &q4);

    let mut entity = 1i32.to_le_bytes().to_vec();
    write_dotnet_string(&mut entity, "Quests");
    write_region(&mut entity, &quests);

    let mut raw = build_header_v34("QuestTaskHero");
    raw.extend_from_slice(&1i32.to_le_bytes());
    write_dotnet_string(&mut raw, "MelvorBase:Quests");
    write_region(&mut raw, &entity);

    let catalog = GameCatalog::default();
    let result =
        import_save_bytes(&brotli_compress(&raw), &catalog).expect("import quest tasks save");
    let profile = &result.profile;

    assert_eq!(
        profile.active_quest_steps.get("MelvorBase:DetailedQuest"),
        Some(&1)
    );
    assert_eq!(
        profile
            .active_quest_steps
            .get("MelvorBase:TwoByteTaskQuest"),
        Some(&0)
    );
    assert!(
        profile
            .claimable_quests
            .contains("MelvorBase:ClaimableQuest")
    );
    assert!(
        profile
            .completed_quests
            .contains("MelvorBase:CompletedQuest")
    );
    // Deferred pending DLL / live `.sav` verification: decoder must not emit speculative task progress.
    assert!(profile.active_quest_step_progress.is_empty());

    // Step-level active checks fall back cleanly when task progress is absent.
    let req_step = vec![Requirement {
        is_or: false,
        kind: RequirementKind::QuestStepActive {
            quest_id: "MelvorBase:DetailedQuest".into(),
            step: 1,
            task: Some(0),
            goal_id_incomplete: None,
        },
    }];
    let req_goal = vec![Requirement {
        is_or: false,
        kind: RequirementKind::QuestTaskGoalActive {
            quest_id: "MelvorBase:TwoByteTaskQuest".into(),
            step: 0,
            task: 0,
            goal_id: "GoalA".into(),
        },
    }];
    assert!(evaluate_requirements(&req_step, profile, &catalog).is_unlocked());
    assert!(evaluate_requirements(&req_goal, profile, &catalog).is_unlocked());
}

#[test]
fn test_data_11_preserve_slayer_is_extended_and_non_selected_hunting_configs() {
    let mut raw = build_header_v34("SlayerHuntHero");
    let mut entities: Vec<(&str, Vec<u8>)> = Vec::new();

    // 1. Slayer::Tasks with three masters: extended active, non-extended active, stale extended with no task
    {
        let mut ent = 1i32.to_le_bytes().to_vec();
        write_dotnet_string(&mut ent, "Tasks");
        let mut tasks = 3i32.to_le_bytes().to_vec();

        // Master 1: extended active task
        write_dotnet_string(&mut tasks, "MelvorBase:EasySlayerMaster");
        let mut m1 = Vec::new();
        m1.push(1u8); // hasCurrentTask
        write_dotnet_string(&mut m1, "MelvorBase:Goblin");
        m1.extend_from_slice(&80i32.to_le_bytes()); // taskLength
        m1.extend_from_slice(&15i32.to_le_bytes()); // taskProgress
        m1.push(1u8); // isExtended = true
        m1.push(0u8); // autoSlayer = false
        m1.extend_from_slice(&0i32.to_le_bytes()); // blockSlotCount
        write_region(&mut tasks, &m1);

        // Master 2: non-extended active task
        write_dotnet_string(&mut tasks, "MelvorBase:HardSlayerMaster");
        let mut m2 = Vec::new();
        m2.push(1u8); // hasCurrentTask
        write_dotnet_string(&mut m2, "MelvorBase:Dragon");
        m2.extend_from_slice(&40i32.to_le_bytes());
        m2.extend_from_slice(&5i32.to_le_bytes());
        m2.push(0u8); // isExtended = false
        m2.push(1u8); // autoSlayer = true
        m2.extend_from_slice(&0i32.to_le_bytes());
        write_region(&mut tasks, &m2);

        // Master 3: NO active task, stale isExtended = true (must NOT be recorded)
        write_dotnet_string(&mut tasks, "MelvorBase:IdleSlayerMaster");
        let mut m3 = Vec::new();
        m3.push(0u8); // hasCurrentTask = false
        m3.extend_from_slice(&0i32.to_le_bytes());
        m3.extend_from_slice(&0i32.to_le_bytes());
        m3.push(1u8); // stale isExtended = true
        m3.push(0u8);
        m3.extend_from_slice(&0i32.to_le_bytes());
        write_region(&mut tasks, &m3);

        write_region(&mut ent, &tasks);
        entities.push(("MelvorBase:Slayer", ent));
    }

    // 2. Hunting::Action with 2 configured animals (Rabbit selected, Deer non-selected)
    {
        let mut ent = 1i32.to_le_bytes().to_vec();
        write_dotnet_string(&mut ent, "Action");
        let mut action = Vec::new();
        action.push(0u8); // IsStarted
        action.extend_from_slice(&[0u8; 13]); // TickTimer
        action.extend_from_slice(&2i32.to_le_bytes()); // AnimalCount = 2

        // Animal 1: Rabbit (selected)
        write_dotnet_string(&mut action, "MelvorBase:Rabbit");
        let mut a1 = Vec::new();
        a1.extend_from_slice(&0i32.to_le_bytes()); // tracks
        a1.extend_from_slice(&0i32.to_le_bytes()); // cur_step
        a1.extend_from_slice(&3i32.to_le_bytes()); // req_step
        a1.push(1u8); // hasTrap
        write_dotnet_string(&mut a1, "MelvorBase:SmallTrap");
        a1.push(0u8); // speciesSet
        a1.push(0u8); // hasSpecies
        a1.extend_from_slice(&0i32.to_le_bytes()); // state
        a1.push(1u8); // useBait = true
        a1.extend_from_slice(&0i32.to_le_bytes()); // surveyFails
        a1.push(0u8); // baitConsumed (v >= ALPHA_0_8_3)
        a1.extend_from_slice(&0i32.to_le_bytes()); // trapFailCount (v >= ALPHA_0_9_0)
        a1.push(0u8); // traplessEnabled = false
        write_region(&mut action, &a1);

        // Animal 2: Deer (NOT selected, has LargeTrap + traplessEnabled = true)
        write_dotnet_string(&mut action, "MelvorBase:Deer");
        let mut a2 = Vec::new();
        a2.extend_from_slice(&0i32.to_le_bytes());
        a2.extend_from_slice(&0i32.to_le_bytes());
        a2.extend_from_slice(&4i32.to_le_bytes());
        a2.push(1u8); // hasTrap
        write_dotnet_string(&mut a2, "MelvorBase:LargeTrap");
        a2.push(0u8);
        a2.push(0u8);
        a2.extend_from_slice(&0i32.to_le_bytes());
        a2.push(0u8); // useBait = false
        a2.extend_from_slice(&0i32.to_le_bytes());
        a2.push(0u8); // baitConsumed
        a2.extend_from_slice(&0i32.to_le_bytes());
        a2.push(1u8); // traplessEnabled = true
        write_region(&mut action, &a2);

        action.push(1u8); // AllowSurveying
        action.push(1u8); // HasSelectedAnimal
        write_dotnet_string(&mut action, "MelvorBase:Rabbit");
        write_region(&mut ent, &action);
        entities.push(("MelvorBase:Hunting", ent));
    }

    raw.extend_from_slice(&(entities.len() as i32).to_le_bytes());
    for (id, body) in entities {
        write_dotnet_string(&mut raw, id);
        write_region(&mut raw, &body);
    }

    let result = import_save_bytes(&brotli_compress(&raw), &GameCatalog::default())
        .expect("import slayer + hunting save");
    let profile = &result.profile;

    // DATA-11: ActiveSlayerMaster.IsExtended preserved
    assert!(profile.is_slayer_current_task_extended("MelvorBase:EasySlayerMaster"));
    assert!(!profile.is_slayer_current_task_extended("MelvorBase:HardSlayerMaster"));
    assert!(!profile.is_slayer_current_task_extended("MelvorBase:IdleSlayerMaster"));

    // DATA-11: Selected AND non-selected Hunting animal configs preserved
    assert_eq!(
        profile.hunting_selected_animal.as_deref(),
        Some("MelvorBase:Rabbit")
    );
    let rabbit = profile
        .hunting_animal_configs
        .get("MelvorBase:Rabbit")
        .expect("selected Rabbit config preserved");
    assert_eq!(
        rabbit.selected_trap.as_deref(),
        Some("MelvorBase:SmallTrap")
    );
    assert!(rabbit.use_bait);
    assert!(!rabbit.trapless_enabled);

    let deer = profile
        .hunting_animal_configs
        .get("MelvorBase:Deer")
        .expect("non-selected Deer config must be preserved");
    assert_eq!(deer.selected_trap.as_deref(), Some("MelvorBase:LargeTrap"));
    assert!(!deer.use_bait);
    assert!(deer.trapless_enabled);

    // JSON round-trip preserves all new fields
    let json = serde_json::to_value(profile).expect("serialize profile");
    let restored: mi2_data::profile::PlayerProfile =
        serde_json::from_value(json).expect("deserialize profile");
    assert!(restored.is_slayer_current_task_extended("MelvorBase:EasySlayerMaster"));
    assert_eq!(
        restored.hunting_animal_configs,
        profile.hunting_animal_configs
    );
    assert_eq!(
        restored.hunting_selected_animal,
        profile.hunting_selected_animal
    );
}
