use super::*;

fn event(time: f64, text: &str) -> AnimationEvent {
    AnimationEvent {
        time,
        source_time: time,
        text: text.into(),
    }
}

#[test]
fn skyrim_weapon_contract_excludes_local_rigs_and_horse_variants() {
    let third = actor_clip_contract("Meshes\\Actors\\Character\\Animations\\Bow_Release.hkx", "Actors/Character/Animations/Set").unwrap();
    let first =
        actor_clip_contract("actors/character/_1stperson/animations/bow_release.hkx", "Actors/Character/_1stPerson/Animations/Set").unwrap();
    assert!(!third.first_person);
    assert!(first.first_person);
    assert_ne!(first.target_skeleton_path, third.target_skeleton_path);
    assert_ne!(first.source_skeleton_path, third.source_skeleton_path);
    assert_eq!(third.output_path, "Actors/Character/Animations/Set/bow_release.hkx");
    let crossbow = actor_clip_contract("actors/character/animations/dlc01/crossbow_release.hkx", "Set").unwrap();
    assert_eq!((crossbow.action, crossbow.output_path.as_str()), (SkyrimWeaponAction::CrossbowRelease, "Set/crossbow_release.hkx"));
    for path in [
        "weapons/bow/animations/bow_release.hkx",
        "actors/character/animations/horse_rider/patch/mc_bow_release.hkx",
        "actors/character/animations/unknown/bow_release.hkx",
        "actors/draugr/animations/bow_release.hkx",
    ] {
        assert!(actor_clip_contract(path, "Set").is_none(), "{path}");
    }
}

#[test]
fn skyrim_reload_arrow_release_never_becomes_weapon_fire() {
    let original = vec![
        event(0.133333, "arrowRelease"),
        event(0.2, "SoundPlay.WPNCrossbowReload"),
        event(0.666667, "arrowAttach"),
    ];
    let mut reload = AnimationClip {
        duration: 2.666667,
        events: original.clone(),
        ..Default::default()
    };
    assert_eq!(
        adapt_action_events(
            &mut reload,
            SkyrimWeaponAction::CrossbowReload,
            SkyrimActorConsumer::Fo4CrossbowGun
        )
        .unwrap()
        .0,
        None
    );
    assert!(
        reload
            .events
            .iter()
            .any(|event| event.text == "reloadComplete" && event.time == 0.666667)
    );
    assert!(reload.events.iter().all(|event| event.text != "weaponFire"));
    let mut release = AnimationClip {
        events: original,
        ..reload
    };
    assert_eq!(
        adapt_action_events(
            &mut release,
            SkyrimWeaponAction::CrossbowRelease,
            SkyrimActorConsumer::Fo4CrossbowGun
        )
        .unwrap()
        .0,
        Some(0.133333)
    );
    assert_eq!(
        release
            .events
            .iter()
            .filter(|event| event.text == "weaponFire")
            .count(),
        1
    );
    assert!(
        release
            .events
            .iter()
            .all(|event| event.text != "arrowAttach")
    );
}

#[test]
fn skyrim_release_rejects_missing_duplicate_and_invalid_shot_annotations() {
    for events in [
        vec![],
        vec![event(0.1, "arrowRelease"), event(0.2, "arrowRelease")],
        vec![event(2.0, "arrowRelease")],
    ] {
        let mut clip = AnimationClip {
            duration: 1.0,
            events,
            ..Default::default()
        };
        assert!(
            adapt_action_events(
                &mut clip,
                SkyrimWeaponAction::CrossbowRelease,
                SkyrimActorConsumer::Fo4CrossbowGun
            )
            .is_err()
        );
        assert!(clip.events.iter().all(|event| event.text != "weaponFire"));
    }
}

#[test]
fn skyrim_weapon_events_require_a_matching_actor_consumer() {
    let mut clip = AnimationClip {
        duration: 1.0,
        events: vec![
            event(0.1, "arrowRelease"),
            event(0.15, "SoundPlay.WPNCrossbowReload"),
            event(0.2, "arrowAttach"),
            event(0.3, "BowDrawn"),
        ],
        ..Default::default()
    };
    assert_eq!(
        adapt_action_events(
            &mut clip,
            SkyrimWeaponAction::BowRelease,
            SkyrimActorConsumer::SourceAnnotations
        )
        .unwrap()
        .0,
        None
    );
    assert_eq!(clip.events.len(), 4);
    assert!(
        adapt_action_events(
            &mut clip,
            SkyrimWeaponAction::BowRelease,
            SkyrimActorConsumer::Fo4CrossbowGun
        )
        .is_err()
    );
    assert_eq!(clip.events.len(), 4);
    let (fire, suppressed) = adapt_action_events(
        &mut clip,
        SkyrimWeaponAction::CrossbowRelease,
        SkyrimActorConsumer::Fo4CrossbowGun,
    )
    .unwrap();
    assert_eq!(fire, Some(0.1));
    assert_eq!(suppressed.len(), 4);
    assert_eq!(clip.events.len(), 1);
    assert_eq!(clip.events[0].text, "weaponFire");
}

#[test]
fn skyrim_crossbow_profile_rejects_a_source_only_reload_consumer() {
    let staged = |leaf: &str, consumer, weapon_fire_time| StagedSkyrimActorClip {
        contract: actor_clip_contract(&format!("Actors/Character/Animations/DLC01/{leaf}.hkx"), "Set").unwrap(),
        consumer,
        weapon_fire_time,
    };
    let result = crossbow_graph::stage_crossbow_actor_profile(
        &[],
        &staged(
            "Crossbow_Release",
            SkyrimActorConsumer::Fo4CrossbowGun,
            Some(0.133333),
        ),
        &staged(
            "Crossbow_Reload",
            SkyrimActorConsumer::SourceAnnotations,
            None,
        ),
        &[],
    );
    assert!(matches!(result, Err(error) if error.to_string().contains("matching FO4 gun")));
}

#[test]
fn skyrim_animation_map_does_not_collapse_skin_aliases() {
    let source_names = [
        "NPC Pelvis [Pelv]",
        "NPC Spine [Spn0]",
        "NPC Spine1 [Spn1]",
        "NPC Spine2 [Spn2]",
        "NPC L UpperArm [LUar]",
        "NPC L Forearm [LLar]",
        "SkirtBBone01",
        "WeaponSword",
        "Weapon",
    ];
    let target_names = [
        "Pelvis",
        "Spine1",
        "Spine2",
        "Chest",
        "LArm_UpperArm",
        "LArm_ForeArm1",
        "Weapon",
    ];
    let skeleton = |names: &[&str]| havok_native::animation::pose::PoseSkeleton {
        bone_names: names.iter().map(|name| (*name).to_string()).collect(),
        parent_indices: vec![-1; names.len()],
        reference_local: vec![havok_native::animation::pose::QsTransform::IDENTITY; names.len()],
    };
    let source = skeleton(&source_names);
    let mut target = skeleton(&target_names);
    let map = actor_bone_map(&source, &target, false).unwrap();
    assert_eq!(
        map.get("NPC Pelvis [Pelv]").map(String::as_str),
        Some("Pelvis")
    );
    assert_eq!(map["NPC Spine [Spn0]"], "Spine1");
    assert_eq!(map["NPC Spine1 [Spn1]"], "Spine2");
    assert_eq!(map["NPC Spine2 [Spn2]"], "Chest");
    assert_eq!(map["NPC L UpperArm [LUar]"], "LArm_UpperArm");
    assert_eq!(map["NPC L Forearm [LLar]"], "LArm_ForeArm1");
    assert!(!map.contains_key("SkirtBBone01"));
    assert!(!map.contains_key("WeaponSword"));
    assert!(!map.contains_key("Weapon"));
    assert_eq!(map.get("WeaponBow").map(String::as_str), Some(""));
    target.bone_names[4] = "LArm_UpperArm_skin".into();
    assert!(
        actor_bone_map(&source, &target, false)
            .unwrap_err()
            .to_string().contains("NPC L UpperArm")
    );
}
