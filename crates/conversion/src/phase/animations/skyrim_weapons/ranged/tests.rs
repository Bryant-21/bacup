use super::*;
use havok_native::animation::pose::PoseSkeleton;

use super::super::super::weapon_actor_graph::{TriggerRetime, VanillaClipDurations, stage_source_attachment_graphs};
use super::super::super::weapon_retarget::{SKYRIM_BONES, rigid_mul, sample_pose};
use super::super::melee::graph_event_names;
use super::super::melee::tests::{hand_frame, in_frame, roots};
use super::super::unpack;

/// The player's rifle folders (`player_donor_paths` of the rifle donor).
fn rifle_folders(first: bool) -> Vec<String> {
    if first {
        vec!["Actors/Character/_1stPerson/Animations/Rifle".into()]
    } else {
        vec!["Actors/Character/Animations/Player".into(), "Actors/Character/Animations/Weapon/Rifle".into()]
    }
}

fn strings(doc: &roxmltree::Document<'_>, name: &str) -> Vec<String> {
    doc.descendants()
        .find(|node| node.attribute("name") == Some(name))
        .into_iter()
        .flat_map(|node| node.children().filter(roxmltree::Node::is_element))
        .filter_map(|node| node.text().map(str::to_string))
        .collect()
}

fn parameter(node: roxmltree::Node<'_, '_>, name: &str) -> String {
    node.children().find(|child| child.attribute("name") == Some(name)).and_then(|child| child.text()).unwrap_or("").to_string()
}

#[test]
fn travel_keeps_the_fo4_speed_on_a_clip_of_another_length() {
    let identity = havok_native::animation::pose::QsTransform::IDENTITY;
    let skeleton =
        PoseSkeleton { bone_names: vec!["Root".into(), "COM".into()], parent_indices: vec![-1, 0], reference_local: vec![identity; 2] };
    let mut clip = AnimationClip { duration: 1.0, ..Default::default() };
    let samples = [0.0, 100.0, 200.0].map(|y| havok_native::behavior_eval::RootTranslation { x: 0.0, y, z: 0.0 });
    carry_travel(&mut clip, &ReferenceFrame { duration: 2.0, samples: samples.to_vec() }, &skeleton).unwrap();
    let root = clip.channels.iter().find(|channel| channel.bone_name == "Root").unwrap();
    assert_eq!(clip.accum_root, "Root");
    assert_eq!(root.translations[15].value, [0.0, 50.0, 0.0], "half the clip, half the FO4 clip's travel per second");
    assert_eq!(root.translations.last().unwrap().value, [0.0, 100.0, 0.0], "FO4's 100 units/s over one second");
}

/// The grip check of the melee sets, for bows and crossbows in both perspectives, through the held idle, locomotion, equip, unequip and the shot. The shot clips keep what fires them
/// (bow: arrowRelease; crossbow: weaponFire), and the rifle graph clone plays Skyrim's clips in its idle, equip, fire/reload and locomotion slots.
#[test]
#[ignore = "requires extracted Skyrim SE and Fallout 4 character assets (B21_REPO)"]
fn skyrim_bows_and_crossbows_sit_in_the_fo4_hand_where_skyrim_holds_them() {
    let (source, target) = roots();
    let target_root = target.parent().unwrap().to_path_buf();
    let out = tempfile::tempdir().unwrap();
    let tracks = VanillaTracks::default();
    let clip_lengths = VanillaClipDurations::default();
    let mut worst = (0.0f32, 0.0f32);
    for kind in [RangedKind::Bow, RangedKind::Crossbow] {
        for first in [false, true] {
            let label = format!("{} first={first}", kind.key());
            let core = super::super::phase::ranged_core_graph(first);
            let core_bytes = source_vfs::read(target.join(core)).unwrap();
            let events = graph_event_names(&unpack(&core_bytes).unwrap());
            let donor_paths = rifle_folders(first);
            let set_id = format!("Test/{}", kind.key());
            let set = stage_ranged_set(kind, first, &set_id, &source, &target_root, out.path(), &donor_paths, &events, &tracks)
                .unwrap_or_else(|error| panic!("{label}: {error}"));
            // No grip: it turned the bolt and the arrow off a FO4 rifle's barrel in FO4's own clips.
            assert!(set.actor.grip.is_none(), "{label}: grip {:?}", set.actor.grip);
            let grip = ([0.0, 0.0, 0.0, 1.0], [0.0; 3]);
            let folder = format!("{}/Animations/{set_id}", actor_root(first));
            assert!(set.actor.clips.iter().all(|clip| clip.starts_with(&folder)), "{label}: clips leave the set folder");
            let travel = |path: &std::path::Path| vanilla_travel(&source_vfs::read(path).unwrap()).unwrap();
            let ours = |stem: &str| travel(&out.path().join(format!("{folder}/{stem}.hkx")));
            if first {
                assert!(ours("WPNRunForwardReady").is_none(), "{label}: 1P clips never travel");
            } else {
                assert!(ours("WPNIdleReady").is_none(), "{label}: the idle travels");
                // FO4 moves the 3P actor at its locomotion clips' root speed; ours keep FO4's speed and heading.
                for stem in ["WPNWalkForwardReady", "WPNWalkLeftReady", "WPNRunForwardReady", "WPNRunBackpedalReady", "WPNSprint"] {
                    let velocity = |frame: ReferenceFrame| {
                        let end = frame.samples.last().copied().unwrap();
                        [end.x / frame.duration, end.y / frame.duration]
                    };
                    let mine = velocity(ours(stem).unwrap_or_else(|| panic!("{label} {stem}: no travel")));
                    let vanilla = velocity(travel(&vanilla_clip_path(&target_root, first, &donor_paths, &[stem]).unwrap()).unwrap());
                    let miss = (mine[0] - vanilla[0]).hypot(mine[1] - vanilla[1]);
                    eprintln!("{label} {stem}: travel {:.1} units/s, FO4 {:.1}", mine[0].hypot(mine[1]), vanilla[0].hypot(vanilla[1]));
                    assert!(miss < 0.01 * vanilla[0].hypot(vanilla[1]), "{label} {stem}: travel {mine:?} vs FO4 {vanilla:?}");
                }
            }
            let idle = vanilla_clip_path(&target_root, first, &donor_paths, &["WPNIdleReady"]).unwrap();
            let rig = load_rig(&source, &target, first, &format!("{}_idleheld", kind.family()), &idle).unwrap();
            let skeletons = &rig.skeletons;
            let staged = |path: &str| decode_reference_clip(&source_vfs::read(out.path().join(path)).unwrap(), &skeletons.target_record).unwrap();
            let original = |path: &std::path::Path| {
                super::super::decode_actor_clip(&unpack(&source_vfs::read(path).unwrap()).unwrap(), &skeletons.source_record).unwrap()
            };
            let leaf = |stem: &str| source.join(actor_root(first)).join("Animations").join(format!("{}{stem}.hkx", kind.family()));
            let mut pairs = vec![
                ("WPNIdleReady".to_string(), staged(&format!("{folder}/WPNIdleReady.hkx")), original(&leaf("_idleheld"))),
                ("WPNRunForwardReady".to_string(), staged(&format!("{folder}/WPNRunForwardReady.hkx")), original(&leaf(if first { "_1stp_run" } else { "_runforward" }))),
            ];
            if !first {
                pairs.push(("WPNWalkLeftReady".into(), staged(&format!("{folder}/WPNWalkLeftReady.hkx")), original(&leaf("_walkleft"))));
            }
            for clip in &set.graph_clips {
                let source_clip = match clip.contract.action {
                    SkyrimWeaponAction::CrossbowUnequip => {
                        super::super::crossbow_graph::source_unequip(&source, first, &folder, &skeletons.source_record).unwrap().1
                    }
                    _ => original(&source.join(&clip.contract.source_path)),
                };
                pairs.push((clip.contract.output_path.clone(), staged(&clip.contract.output_path), source_clip));
            }
            let ([source_bone, target_bone, _, _], _) = kind.weapons()[0];
            let side = usize::from(kind == RangedKind::Bow);
            let index = |skeleton: &PoseSkeleton, name: &str| skeleton.bone_names.iter().position(|bone| bone == name).unwrap();
            for (name, converted, original) in &pairs {
                let (mut miss, mut turn) = (0.0f32, 0.0f32);
                for step in 0..=8 {
                    let time = converted.duration * f64::from(step) / 8.0;
                    let target_world = sample_pose(converted, &skeletons.target, time).all_model();
                    let source_world = sample_pose(original, &skeletons.source, time).all_model();
                    let bone = &target_world[index(&skeletons.target, target_bone)];
                    let (rotation, translation) = rigid_mul(&(bone.rotation, bone.translation), &grip);
                    let ours = in_frame(&hand_frame(&target_world, &skeletons.target, &SKYRIM_BONES.knuckles[side][1]), rotation, translation);
                    let bone = &source_world[index(&skeletons.source, source_bone)];
                    let theirs = in_frame(&hand_frame(&source_world, &skeletons.source, &SKYRIM_BONES.knuckles[side][0]), bone.rotation, bone.translation);
                    let offset = (0..3).map(|k| (ours.1[k] - rig.scale * theirs.1[k]).powi(2)).sum::<f32>().sqrt();
                    let trace: f32 = (0..3).map(|k| (0..3).map(|j| ours.0[k][j] * theirs.0[k][j]).sum::<f32>()).sum();
                    let degrees = ((trace - 1.0) / 2.0).clamp(-1.0, 1.0).acos().to_degrees();
                    miss = miss.max(offset);
                    turn = turn.max(degrees);
                }
                eprintln!("{label} {name}: {target_bone} in hand off Skyrim's by {miss:.2} units, {turn:.2} deg");
                worst = (worst.0.max(miss), worst.1.max(turn));
                assert!(miss < 0.5 && turn < 5.0, "{label} {name}: weapon leaves the hand ({miss:.2} units, {turn:.2} deg)");
            }
            let events_of = |action: SkyrimWeaponAction| -> Vec<String> {
                let clip = set.graph_clips.iter().find(|clip| clip.contract.action == action).unwrap_or_else(|| panic!("{label}: no {action:?}"));
                staged(&clip.contract.output_path).events.iter().map(|event| event.text.clone()).collect()
            };
            let count = |events: &[String], text: &str| events.iter().filter(|event| *event == text).count();
            let (equip, unequip, release) = match kind {
                RangedKind::Bow => {
                    assert_eq!(count(&events_of(SkyrimWeaponAction::BowDrawLight), "arrowAttach"), 1, "{label}: the draw nocks");
                    (SkyrimWeaponAction::BowEquip, SkyrimWeaponAction::BowUnequip, SkyrimWeaponAction::BowRelease)
                }
                RangedKind::Crossbow => {
                    let release = events_of(SkyrimWeaponAction::CrossbowRelease);
                    assert_eq!((count(&release, "weaponFire"), count(&release, "arrowRelease")), (1, 0), "{label}: FO4 fires the shot");
                    assert_eq!(count(&events_of(SkyrimWeaponAction::CrossbowReload), "reloadComplete"), 1, "{label}: the reload completes");
                    (SkyrimWeaponAction::CrossbowEquip, SkyrimWeaponAction::CrossbowUnequip, SkyrimWeaponAction::CrossbowRelease)
                }
            };
            assert_eq!(count(&events_of(equip), "weaponDraw"), 1, "{label}: equip draws");
            assert_eq!(count(&events_of(unequip), "weaponSheathe"), 1, "{label}: unequip sheathes");
            if kind == RangedKind::Bow {
                assert_eq!(count(&events_of(release), "arrowRelease"), 1, "{label}: Northern Fables fires on the release");
            }

            // The bow in FO4's own rifle clips the gun graph plays: their WeaponLeft keys turned its arrow off the barrel, so the set folder holds each with
            // WeaponLeft keyed for the bow: arrow (+X) along the barrel (Weapon +Y), limbs (+Y) along the gun's up.
            let rested: Vec<String> = set.actor.receipt["clips"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|receipt| receipt["bow_rest_clips"].as_array())
                .flatten()
                .map(|path| path.as_str().unwrap().to_string())
                .collect();
            let expected: &[&str] = match (kind, first) {
                (RangedKind::Crossbow, _) => &[],
                (RangedKind::Bow, true) => &["WPNReload", "WPNMelee"],
                (RangedKind::Bow, false) => {
                    &["RifleHitBackHead1", "StaggerBackSmall", "RifleCoverStandingIdle", "RifleIdleReadyCoverRightKneel", "WPNJumpInPlace", "posea_idle1"]
                }
            };
            if kind == RangedKind::Bow {
                for stem in expected {
                    assert!(
                        rested.iter().any(|path| path.eq_ignore_ascii_case(&format!("{folder}/{stem}.hkx"))),
                        "{label}: {stem} is not rested for the bow ({} rested)",
                        rested.len()
                    );
                }
                let axis = |q: &[f32; 4], v: [f32; 3]| havok_native::animation::pose::quat_rotate(q, &v);
                let degrees = |a: [f32; 3], b: [f32; 3]| (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]).clamp(-1.0, 1.0).acos().to_degrees();
                let (left, weapon) = (index(&skeletons.target, LEFT_WEAPON[1]), index(&skeletons.target, RIGHT_WEAPON[1]));
                let mut worst = (0.0f32, 0.0f32);
                for path in &rested {
                    let clip = staged(path);
                    for step in 0..=8 {
                        // On a 30 fps key: between keys of a clip that snaps the rifle in one frame, WeaponLeft and the rifle interpolate apart.
                        let time = (clip.duration * f64::from(step) / 8.0 * 30.0).round() / 30.0;
                        let world = sample_pose(&clip, &skeletons.target, time.min(clip.duration)).all_model();
                        let (bow, gun) = (&world[left].rotation, &world[weapon].rotation);
                        worst.0 = worst.0.max(degrees(axis(bow, [1.0, 0.0, 0.0]), axis(gun, [0.0, 1.0, 0.0])));
                        worst.1 = worst.1.max(degrees(axis(bow, [0.0, 1.0, 0.0]), axis(gun, [0.0, 0.0, 1.0])));
                    }
                }
                eprintln!("{label}: {} rested clips, arrow off the barrel by {:.2} deg, limbs off the gun's up by {:.2}", rested.len(), worst.0, worst.1);
                assert!(worst.0 < 10.0 && worst.1 < 10.0, "{label}: bow off the rifle in FO4's clips {worst:?}");
            } else {
                assert!(rested.is_empty(), "{label}: rested {rested:?}");
            }

            let slotted = match kind {
                RangedKind::Bow => super::super::bow_graph::stage_profile(&source, &target, &core_bytes, first, &set.graph_clips).unwrap(),
                RangedKind::Crossbow => {
                    let clip = |action| set.graph_clips.iter().find(|clip| clip.contract.action == action).unwrap();
                    let support: Vec<_> = set
                        .graph_clips
                        .iter()
                        .filter(|clip| !matches!(clip.contract.action, SkyrimWeaponAction::CrossbowRelease | SkyrimWeaponAction::CrossbowReload))
                        .cloned()
                        .collect();
                    let profile = super::super::crossbow_graph::stage_crossbow_actor_profile(
                        &core_bytes,
                        clip(SkyrimWeaponAction::CrossbowRelease),
                        clip(SkyrimWeaponAction::CrossbowReload),
                        &support,
                    )
                    .unwrap();
                    // 3P: the shots and reloads NPC gun AI plays; 1P: the player's ready/sighted shots and reload.
                    assert_eq!(
                        (profile.replaced_fire_clips, profile.replaced_reload_clips),
                        if first { (4, 1) } else { (13, 5) },
                        "{label}: crossbow gun slots"
                    );
                    profile.graph_bytes
                }
            };
            let retime = TriggerRetime { emitted: &set.actor.clip_durations, vanilla: &clip_lengths, donor_folders: &donor_paths, refire: None, reload_capacity: None, aims_from_fire: false };
            let attachment: Vec<_> = set.actor.attachment_events.iter().map(String::as_str).collect();
            let cloned = stage_source_attachment_graphs(core, &slotted, &target, "Test", &attachment, &set.actor.clips, Some(&retime)).unwrap();
            let (_, bytes) = cloned.assets.iter().find(|(path, _)| *path == cloned.wrapper_path).unwrap();
            let xml = unpack(bytes).unwrap();
            let doc = roxmltree::Document::parse(&xml).unwrap();
            let animations: Vec<String> = doc
                .descendants()
                .filter(|node| node.attribute("class") == Some("hkbClipGenerator"))
                .map(|node| parameter(node, "animationName").replace('\\', "/").to_ascii_lowercase())
                .collect();
            let plays = |file: &str| animations.iter().any(|animation| animation.ends_with(&format!("/{}", file.to_ascii_lowercase())));
            for file in ["WPNRunForwardReady.hkx", "WPNSprint.hkx"] {
                assert!(plays(file), "{label}: the clone does not play our {file}");
            }
            for stem in expected {
                assert!(plays(&format!("{stem}.hkx")), "{label}: the clone does not play the rested {stem}");
            }
            let set_folder = format!("animations/{}/", set_id.to_ascii_lowercase());
            let named: &[&str] = match kind {
                RangedKind::Bow => &["bow_idleheld", "bow_equip", "bow_unequip", "bow_drawlight", "bow_idledrawn", "bow_release"],
                RangedKind::Crossbow => &["crossbow_idleheld", "crossbow_idledrawn", "crossbow_equip", "crossbow_unequip", "crossbow_release", "crossbow_reload"],
            };
            for stem in named {
                assert!(
                    animations.iter().any(|animation| animation.contains(&set_folder) && animation.ends_with(&format!("/{stem}.hkx"))),
                    "{label}: the graph does not name {stem} in the set folder"
                );
            }
            let variables = strings(&doc, "variableNames");
            let names = strings(&doc, "eventNames");
            match kind {
                RangedKind::Bow => {
                    assert!(variables.iter().any(|name| name == "B21SourceBowActive"));
                    for event in ["arrowRelease", "BowDrawn", "BowZoomStart", "BowZoomStop", "weaponDraw", "weaponSheathe"] {
                        assert!(names.iter().any(|name| name == event), "{label}: missing {event}");
                    }
                    for node in [
                        "BowAttackModifierList",
                        "BowAttackSpineTwistModifier",
                        "bowZoomStart_EEM",
                        "bowReset_OnDeactivateMod",
                        "arrowDetach_OnDeactivateMod",
                    ] {
                        assert!(doc.descendants().any(|object| parameter(object, "name") == node), "{label}: missing {node}");
                    }
                    let aim = doc
                        .descendants()
                        .find(|object| parameter(*object, "name") == "BSDirectAtModifier_Bow")
                        .unwrap_or_else(|| panic!("{label}: missing BSDirectAtModifier_Bow"));
                    assert_eq!((parameter(aim, "target").as_str(), parameter(aim, "context").as_str()), ("AppSupplied", "BowAttack"));
                    let speeds: std::collections::BTreeSet<i32> = doc
                        .descendants()
                        .filter(|node| {
                            node.attribute("class") == Some("hkbClipGenerator")
                                && parameter(*node, "animationName").to_ascii_lowercase().ends_with("bow_drawlight.hkx")
                        })
                        .map(|node| (parameter(node, "playbackSpeed").parse::<f32>().unwrap() * 100.0).round() as i32)
                        .collect();
                    assert!(speeds.contains(&100) && speeds.contains(&200), "{label}: draw speeds {speeds:?}");
                    assert!(xml.contains("bowZoomAmt = IsAttacking"), "{label}: the bow zoom follows the attack");
                }
                RangedKind::Crossbow => {
                    assert!(variables.iter().any(|name| name == "B21SourceCrossbowActive"));
                    let (mut fire, mut reload) = (0, 0);
                    for clip in doc.descendants().filter(|node| node.attribute("class") == Some("hkbClipGenerator")) {
                        let animation = parameter(clip, "animationName").to_ascii_lowercase();
                        let mut completion = if animation.ends_with("crossbow_release.hkx") {
                            fire += 1;
                            vec!["BowRelease", "initiateStart", "reloadStart"]
                        } else if animation.ends_with("crossbow_reload.hkx") {
                            reload += 1;
                            vec!["Reload", "initiateStart", "reloadEnd"]
                        } else {
                            continue;
                        };
                        if parameter(clip, "name").starts_with("RifleReloadCover") {
                            completion.push("00NextClip");
                        }
                        assert_eq!(parameter(clip, "mode"), "MODE_SINGLE_PLAY");
                        let triggers = parameter(clip, "triggers");
                        let array = doc.descendants().find(|node| node.attribute("name") == Some(triggers.as_str())).unwrap();
                        let ids: Vec<_> = array
                            .descendants()
                            .filter(|node| node.attribute("name") == Some("id"))
                            .map(|node| names[node.text().unwrap().parse::<usize>().unwrap()].as_str())
                            .collect();
                        assert_eq!(ids, completion, "{label}: shot/reload completion");
                    }
                    assert!(fire > 0 && reload > 0, "{label}: the gun's fire and reload slots play the crossbow");
                    let plays_as = |generator: &str, file: &str| {
                        doc.descendants().any(|node| {
                            node.attribute("class") == Some("hkbClipGenerator")
                                && parameter(node, "name") == generator
                                && parameter(node, "animationName").to_ascii_lowercase().ends_with(file)
                        })
                    };
                    if !first {
                        for generator in [
                            "RifleCoverStandingRightFireSingleBlind",
                            "RifleCoverStandingSightedFireSingle",
                            "RifleIdleReadyKneelRightBlindFireSingle",
                            "RifleIdleReadyKneelRightBlindFireOverSingle",
                            "RifleIdleReadyKneelRightSightedFireSingle",
                            "RifleSneakFireSingleLeft",
                            "CoverSightedOverRightFire",
                        ] {
                            assert!(plays_as(generator, "crossbow_release.hkx"), "{label}: NPC {generator} keeps FO4's rifle shot");
                        }
                        for generator in
                            ["RifleReloadCoverStanding", "RifleReloadCoverStandingLeft", "RifleReloadCoverRightKneel", "RifleReloadCoverLeftKneel"]
                        {
                            assert!(plays_as(generator, "crossbow_reload.hkx"), "{label}: NPC {generator} keeps FO4's rifle reload");
                        }
                    }
                }
            }
        }
    }
    eprintln!("worst: {:.2} units, {:.2} deg", worst.0, worst.1);
}

