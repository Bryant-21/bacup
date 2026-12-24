use super::*;

fn colossus_core() -> Vec<u8> {
    use havok_native::hkx::types::HkxValue::{Array, Bool, F32, I32, Object, Pointer};
    use havok_native::test_support::{file, member, object, string};
    let triggers = |event, time| {
        let trigger = Object(vec![
            member("localTime", F32(time)),
            member("event", Object(vec![member("id", I32(event))])),
            member("relativeToEndOfClip", Bool(true)),
        ]);
        object("hkbClipTriggerArray", 0, vec![member("triggers", Array(vec![trigger]))])
    };
    let clip = |name: &str, triggers| {
        object("hkbClipGenerator", 0, vec![
            member("name", string(name)),
            member("animationName", string(&format!(r"Animations\{name}.hkx"))),
            member("playbackSpeed", F32(1.0)),
            member("triggers", Pointer(Some(triggers))),
        ])
    };
    let events = Array(vec![string("SpawnExplosionOnGround"), string("SoundPlay")]);
    file(11, "hk_2014.1.0-r1", vec![
        object("hkbBehaviorGraphStringData", 0, vec![member("eventNames", events)]),
        triggers(0, 0.5),
        clip("AttackFear", 1),
        triggers(1, 0.25),
        clip("AttackSummon", 3),
    ])
    .save()
}

#[test]
fn player_fear_cache_gains_hit_frames_from_the_core_graph() {
    let temp = tempfile::tempdir().unwrap();
    let core = r"actors\TestColossus\behaviors\TestWendigoColossusCoreBehavior.hkx";
    let graph = temp.path().join(core.replace('\\', "/"));
    std::fs::create_dir_all(graph.parent().unwrap()).unwrap();
    let original = colossus_core();
    std::fs::write(&graph, &original).unwrap();
    let entries = clip_generator_entries(&graph);
    assert_eq!(entries.len(), 2);
    let bucket = temp.path().join(format!(
        "AnimTextData/ClipGeneratorData/{}.txt",
        name_id(core)
    ));
    std::fs::create_dir_all(bucket.parent().unwrap()).unwrap();
    std::fs::write(&bucket, clip_generator_data_body(core, &entries)).unwrap();
    let subgraphs = [SubgraphInput {
        core_behavior: core.into(),
        sapt_chain: vec![],
        race_dir: None,
    }];
    let mut fear = fear_entry("AttackFear", -0.5, 1);
    fear.triggers.push(ClipTrigger { name: "HitFrame".into(), time: -0.5, flag: 1 });
    let mut summon = fear_entry("AttackSummon", -0.25, 1);
    summon.anim_name = "AttackSummon".into();
    summon.triggers[0].name = "SoundPlay".into();
    let expected = clip_generator_data_body(core, &[fear, summon]);
    for _ in 0..2 {
        write_selection_timing(&subgraphs, temp.path(), temp.path()).unwrap();
        assert_eq!(source_vfs::read(&bucket).unwrap(), expected);
        assert_eq!(source_vfs::read(&graph).unwrap(), original);
    }
}

fn fear_entry(name: &str, time: f32, flag: u8) -> ClipGenEntry {
    ClipGenEntry {
        clip_name: name.into(),
        anim_name: "AttackFear".into(),
        playback_speed: 1.0,
        crop_start: 0.0,
        crop_end: 0.0,
        x0: 0,
        dynamic: false,
        triggers: vec![ClipTrigger {
            name: "SpawnExplosionOnGround".into(),
            time,
            flag,
        }],
    }
}

#[test]
fn player_fear_selection_preserves_authored_timing_and_existing_hits() {
    let mut entries = [
        fear_entry("AttackFear", 0.5, 1),
        fear_entry("AttackSummon", 2.5, 0),
    ];
    assert!(add_selection_time(&mut entries));
    assert_eq!(entries[0].triggers[1].name, "HitFrame");
    assert_eq!(entries[0].triggers[1].time, 0.5);
    assert_eq!(entries[0].triggers[1].flag, 1);
    assert_eq!(entries[1].triggers.len(), 1);
    entries[0].triggers[1].time = 1.25;
    assert!(!add_selection_time(&mut entries));
    assert_eq!(entries[0].triggers[1].time, 1.25);
}
