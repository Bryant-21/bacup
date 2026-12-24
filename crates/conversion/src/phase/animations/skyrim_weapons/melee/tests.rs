use super::*;
use havok_native::animation::pose::quat_rotate;

fn event(time: f64, text: &str) -> AnimationEvent {
    AnimationEvent { time, source_time: time, text: text.into() }
}

#[test]
fn melee_events_rename_source_and_fill_missing_fo4_annotations_proportionally() {
    let source = AnimationClip { duration: 1.0, events: vec![event(0.1, "SoundPlay.WPNSwingBlade")], ..Default::default() };
    let triggers = SourceTriggers {
        events: vec![(0.3, false, "weaponSwing".into()), (0.4, false, "HitFrame".into()), (-0.1, true, "attackStop".into())],
    };
    let vanilla = AnimationClip {
        duration: 2.0,
        events: vec![event(0.5, "preHitFrame"), event(0.8, "HitFrame"), event(1.0, "attackBlendOut")],
        ..Default::default()
    };
    let allowed: HashSet<String> =
        ["weaponSwing", "HitFrame", "attackStop", "preHitFrame", "attackBlendOut"].map(String::from).into();
    let (events, dropped) = merge_events(&source, Some(&triggers), Some(&vanilla), &allowed);
    let rendered: Vec<_> = events.iter().map(|e| format!("{:.2}:{}", e.time, e.text)).collect();
    assert_eq!(rendered, ["0.25:preHitFrame", "0.30:weaponSwing", "0.40:HitFrame", "0.50:attackBlendOut", "0.90:attackStop"]);
    assert_eq!(dropped, ["SoundPlay.WPNSwingBlade"]);
}

#[test]
fn source_triggers_resolve_event_ids_and_end_relative_times() {
    let xml = r##"<hkpackfile><hksection>
<hkobject name="#1" class="hkbClipGenerator"><hkparam name="animationName">Animations\1HM_AttackRight.hkx</hkparam><hkparam name="triggers">#2</hkparam></hkobject>
<hkobject name="#2" class="hkbClipTriggerArray"><hkparam name="triggers" numelements="2">
<hkobject><hkparam name="localTime">0.2</hkparam><hkparam name="event"><hkobject><hkparam name="id">1</hkparam></hkobject></hkparam><hkparam name="relativeToEndOfClip">false</hkparam></hkobject>
<hkobject><hkparam name="localTime">-0.1</hkparam><hkparam name="event"><hkobject><hkparam name="id">0</hkparam></hkobject></hkparam><hkparam name="relativeToEndOfClip">true</hkparam></hkobject>
</hkparam></hkobject>
<hkobject name="#3" class="hkbBehaviorGraphStringData"><hkparam name="eventNames" numelements="2"><hkcstring>attackStop</hkcstring><hkcstring>HitFrame</hkcstring></hkparam></hkobject>
</hksection></hkpackfile>"##;
    let index = source_triggers(xml).unwrap();
    let events = &index["1hm_attackright.hkx"].events;
    assert_eq!(events, &[(0.2, false, "HitFrame".to_string()), (-0.1, true, "attackStop".to_string())]);
}

pub(crate) fn repo() -> std::path::PathBuf {
    std::env::var_os("B21_REPO")
        .map_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."), std::path::PathBuf::from)
}

pub(crate) fn roots() -> (std::path::PathBuf, std::path::PathBuf) {
    let root = repo().join("extracted");
    (root.join("skyrimse/meshes"), root.join("fo4/meshes"))
}

/// Orthonormal hand frame from the wrist and the index, middle and pinky knuckles (model space): x along the
/// middle knuckle, z the palm normal, as `align_hands` measures it.
pub(crate) fn hand_frame(world: &[havok_native::animation::pose::QsTransform], skeleton: &PoseSkeleton, names: &[&str; 4]) -> ([[f32; 3]; 3], [f32; 3]) {
    let at = |name: &str| world[skeleton.bone_names.iter().position(|bone| bone == name).unwrap_or_else(|| panic!("{name}"))].translation;
    let [hand, index, middle, pinky] = names.map(at);
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let unit = |a: [f32; 3]| {
        let length = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
        a.map(|v| v / length)
    };
    let x = unit(sub(middle, hand));
    let z = unit(cross(sub(index, hand), sub(pinky, hand)));
    let y = cross(z, x);
    ([x, y, z], hand)
}

/// `rotation` and `point - origin` in `frame` (rows are the frame axes).
pub(crate) fn in_frame(frame: &([[f32; 3]; 3], [f32; 3]), rotation: [f32; 4], point: [f32; 3]) -> ([[f32; 3]; 3], [f32; 3]) {
    let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|axis| quat_rotate(&rotation, &axis));
    let dot = |a: &[f32; 3], b: &[f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let offset = [point[0] - frame.1[0], point[1] - frame.1[1], point[2] - frame.1[2]];
    (axes.map(|axis| frame.0.map(|row| dot(&row, &axis))), frame.0.map(|row| dot(&row, &offset)))
}

#[test]
fn reversed_clip_mirrors_keys_and_turns_the_draw_into_the_sheathe() {
    use super::super::super::{AnimationKeyframe, BoneChannel, Interpolation};
    let key = |time: f64, x: f64| AnimationKeyframe { time, value: vec![x, 0.0, 0.0], interpolation: Interpolation::Linear };
    let clip = AnimationClip {
        duration: 1.0,
        channels: vec![BoneChannel {
            bone_name: "Weapon".into(),
            rotations: Vec::new(),
            translations: vec![key(0.0, 1.0), key(0.25, 2.0), key(1.0, 3.0)],
            scales: Vec::new(),
        }],
        events: vec![event(0.1, "SoundPlay.WPNStaffHandDraw"), event(0.4, "weaponDraw")],
        ..Default::default()
    };
    let back = reversed(&clip);
    let keys: Vec<_> = back.channels[0].translations.iter().map(|key| (key.time, key.value[0])).collect();
    assert_eq!(keys, [(0.0, 3.0), (0.75, 2.0), (1.0, 1.0)]);
    let events: Vec<_> = back.events.iter().map(|e| format!("{:.2}:{}", e.time, e.text)).collect();
    assert_eq!(events, ["0.60:weaponSheathe", "0.90:SoundPlay.WPNStaffHandDraw"]);
}

/// The grip check the FNV tests make, for every Skyrim melee family and the staff in both perspectives: the weapon the converted NIF draws must sit in the converted
/// FO4 hand where Skyrim's sits in Skyrim's, measured in each hand's knuckle frame.
#[test]
#[ignore = "requires extracted Skyrim SE and Fallout 4 character assets (B21_REPO)"]
fn skyrim_melee_weapons_sit_in_the_fo4_hand_where_skyrim_holds_them() {
    use super::super::super::legacy_weapons::VanillaTracks;
    use super::super::super::weapon_retarget::{SKYRIM_BONES, rigid_mul};
    use super::super::hand_states::{Kind, NEXT_CLIP, stage_clips};
    let (source, target) = roots();
    let target_root = target.parent().unwrap().to_path_buf();
    let out = tempfile::tempdir().unwrap();
    let tracks = VanillaTracks::default();
    let mut worst = (0.0f32, 0.0f32);
    for animation_type in [1u8, 2, 5, 6, 8] {
        let profile = melee_profile(animation_type).unwrap();
        for first in [false, true] {
            let graph = if first {
                format!("Actors/Character/_1stPerson/Behaviors/{}_MeleeWrappingBehavior.hkx", if profile.legacy_animation_type() == 1 { "1HM" } else { "2HM" })
            } else {
                "Actors/Character/Behaviors/MeleeBehavior.hkx".to_string()
            };
            let events = graph_event_names(&super::super::unpack(&source_vfs::read(target.join(graph)).unwrap()).unwrap());
            let donor_paths: Vec<String> =
                profile.fo4_chain.iter().map(|folder| format!("{}/Animations/{folder}", actor_root(first))).collect();
            let set = stage_melee_set(&profile, first, &format!("Test/{}", profile.key), &source, &target_root, out.path(), &donor_paths, &events, &tracks)
                .unwrap_or_else(|error| panic!("{} first={first}: {error}", profile.key));
            // No grip: FO4's own clips hold the weapon where they hold a FO4 one.
            assert!(set.grip.is_none(), "{} first={first} carries a grip {:?}", profile.key, set.grip);
            assert_eq!(set.receipt["weapon_grip"], serde_json::Value::Null);
            let grip = ([0.0, 0.0, 0.0, 1.0], [0.0; 3]);
            let idle = vanilla_clip(&target, &profile, first, "Idle").unwrap();
            let rig = load_rig(&source, &target, first, &format!("{}_idle", profile.family), &idle).unwrap();
            let skeletons = &rig.skeletons;
            let decode_source = |leaf: &str| {
                let (leaf, path) = source_clip(&source, &profile, first, &[leaf]).unwrap_or_else(|| panic!("{leaf}"));
                let clip = super::super::decode_actor_clip(&super::super::unpack(&source_vfs::read(path).unwrap()).unwrap(), &skeletons.source_record).unwrap();
                if leaf == format!("{STAFF_UNEQUIP}.hkx") { reversed(&clip) } else { clip }
            };
            let read_set_clip = |stem: &str| {
                let path = out.path().join(format!("{}/Animations/Test/{}/{stem}.hkx", actor_root(first), profile.key));
                decode_reference_clip(&source_vfs::read(path).unwrap(), &skeletons.target_record).unwrap()
            };
            let mut pairs: Vec<(String, AnimationClip, AnimationClip)> = Vec::new();
            if profile.key == "Staff" {
                for (stem, leaf) in [("Idle", "staffright_idle"), ("Equip", "staffright_equip"), ("UnEquip", STAFF_UNEQUIP)] {
                    pairs.push((stem.into(), read_set_clip(stem), decode_source(leaf)));
                }
                let (staged, assets) = stage_clips(Kind::Staff, first, "Test", &source, &target, &events, None).unwrap();
                let casts: HashMap<_, _> = assets
                    .iter()
                    .map(|(path, bytes)| (path.rsplit('/').next().unwrap().trim_end_matches(".hkx").to_string(), decode_reference_clip(bytes, &skeletons.target_record).unwrap()))
                    .collect();
                assert!(staged.clips.iter().all(|clip| clip.starts_with(&format!("{}/Animations/Test_Weapons/Staff/", actor_root(first)))));
                let has = |stem: &str, text: &str| casts[stem].events.iter().any(|event| event.text == text);
                assert!(has("MAG_ReleaseRight", "MRh_SpellFire_Event") && has("MAG_ReleaseRight", NEXT_CLIP), "the release fires the staff");
                assert!(has("MAG_PreChargeRight", "BeginCastRight") && has("MAG_PreConcentrationRight", "BeginCastRight"));
                for (stem, leaf) in [("MAG_ReleaseRight", "stfmagicright_release"), ("MAG_ReadyLoopRight", "stfmagicright_readyloop")] {
                    pairs.push((stem.into(), casts[stem].clone(), decode_source(leaf)));
                }
            } else {
                let stems: &[(&str, &str)] = if first {
                    &[("Idle", "{f}_idle"), ("AttackA", "{f}_attackright"), ("AttackPowerStanding", "{f}_attackpower")]
                } else {
                    &[("Idle", "{f}_idle"), ("AttackStandingA", "{f}_attackright"), ("AttackStandingPower", "{f}_attackpower")]
                };
                for (stem, leaf) in stems {
                    pairs.push(((*stem).into(), read_set_clip(stem), decode_source(leaf)));
                }
            }
            for (stem, converted, original) in &pairs {
                let weapon = |skeleton: &PoseSkeleton| skeleton.bone_names.iter().position(|bone| bone == "Weapon").unwrap();
                let (mut miss, mut turn) = (0.0f32, 0.0f32);
                for step in 0..=8 {
                    let time = converted.duration * f64::from(step) / 8.0;
                    let target_world = sample_pose(&converted, &skeletons.target, time).all_model();
                    let source_world = sample_pose(&original, &skeletons.source, time).all_model();
                    let bone = &target_world[weapon(&skeletons.target)];
                    let (rotation, translation) = rigid_mul(&(bone.rotation, bone.translation), &grip);
                    let ours = in_frame(&hand_frame(&target_world, &skeletons.target, &SKYRIM_BONES.knuckles[0][1]), rotation, translation);
                    let bone = &source_world[weapon(&skeletons.source)];
                    let theirs = in_frame(&hand_frame(&source_world, &skeletons.source, &SKYRIM_BONES.knuckles[0][0]), bone.rotation, bone.translation);
                    let offset = (0..3).map(|k| (ours.1[k] - rig.scale * theirs.1[k]).powi(2)).sum::<f32>().sqrt();
                    let trace: f32 = (0..3).map(|k| (0..3).map(|j| ours.0[k][j] * theirs.0[k][j]).sum::<f32>()).sum();
                    let degrees = ((trace - 1.0) / 2.0).clamp(-1.0, 1.0).acos().to_degrees();
                    miss = miss.max(offset);
                    turn = turn.max(degrees);
                }
                eprintln!("{} first={first} {stem}: weapon in hand off Skyrim's by {miss:.2} units, {turn:.2} deg", profile.key);
                worst = (worst.0.max(miss), worst.1.max(turn));
                assert!(miss < 0.5 && turn < 5.0, "{} first={first} {stem}: weapon leaves the hand ({miss:.2} units, {turn:.2} deg)", profile.key);
            }
        }
    }
    eprintln!("worst: {:.2} units, {:.2} deg", worst.0, worst.1);
}

/// First person on real data: FO4 draws the view narrower than Skyrim (frustum top tan 40 x 0.5625 against 0.75), so the right hand must land on the screen spot Skyrim draws it at
/// and the greatsword's left hand must stay on the hilt. The run plays Skyrim's 1P arms (`{f}_1stp_run`), not `{f}_runforward`, whose arms Skyrim never shows.
#[test]
#[ignore = "requires extracted Skyrim SE and Fallout 4 character assets (B21_REPO)"]
fn first_person_hands_land_where_skyrim_draws_them() {
    use super::super::super::legacy_weapons::VanillaTracks;
    use super::super::super::weapon_retarget::{FO4_FIRST_PERSON_TOP, SKYRIM_BONES};
    let (source, target) = roots();
    let target_root = target.parent().unwrap().to_path_buf();
    let out = tempfile::tempdir().unwrap();
    for (animation_type, run) in [(2u8, "1hm_1stp_run"), (5, "2hm_1stp_run")] {
        let profile = melee_profile(animation_type).unwrap();
        let graph = format!("Actors/Character/_1stPerson/Behaviors/{}_MeleeWrappingBehavior.hkx", if animation_type == 2 { "1HM" } else { "2HM" });
        let events = graph_event_names(&super::super::unpack(&source_vfs::read(target.join(graph)).unwrap()).unwrap());
        let donor_paths: Vec<String> = profile.fo4_chain.iter().map(|folder| format!("{}/Animations/{folder}", actor_root(true))).collect();
        let set = stage_melee_set(&profile, true, &format!("Test/{}", profile.key), &source, &target_root, out.path(), &donor_paths, &events, &VanillaTracks::default())
            .unwrap();
        assert!(set.receipt["clips"].to_string().contains(run), "{} RunForward is not {run}", profile.key);
        let idle = vanilla_clip(&target, &profile, true, "Idle").unwrap();
        let rig = load_rig(&source, &target, true, &format!("{}_idle", profile.family), &idle).unwrap();
        let skeletons = &rig.skeletons;
        for (stem, leaf) in [("Idle", format!("{}_idle", profile.family)), ("AttackA", format!("{}_attackright", profile.family)), ("RunForward", run.to_string())] {
            let path = out.path().join(format!("{}/Animations/Test/{}/{stem}.hkx", actor_root(true), profile.key));
            let ours = decode_reference_clip(&source_vfs::read(path).unwrap(), &skeletons.target_record).unwrap();
            let (_, path) = source_clip(&source, &profile, true, &[leaf.as_str()]).unwrap();
            let theirs = super::super::decode_actor_clip(&super::super::unpack(&source_vfs::read(path).unwrap()).unwrap(), &skeletons.source_record).unwrap();
            let (mut screen_error, mut grip_error, mut lowest) = (0.0f32, 0.0f32, f32::MAX);
            for step in 0..=16 {
                let time = ours.duration * f64::from(step) / 16.0;
                let from_camera = |clip: &AnimationClip, skeleton: &PoseSkeleton, camera: &str, hands: [&str; 2]| {
                    let world = sample_pose(clip, skeleton, time).all_model();
                    let at = |name: &str| world[skeleton.bone_names.iter().position(|bone| bone == name).unwrap()].translation;
                    let eye = at(camera);
                    hands.map(|hand| -> [f32; 3] { std::array::from_fn(|axis| at(hand)[axis] - eye[axis]) })
                };
                let [ours_right, ours_left] = from_camera(&ours, &skeletons.target, "Camera", ["RArm_Hand", "LArm_Hand"]);
                let [their_right, their_left] = from_camera(&theirs, &skeletons.source, SKYRIM_BONES.camera, SKYRIM_BONES.hands);
                let screen = |hand: [f32; 3], top: f32| [hand[0] / hand[1] / top, hand[2] / hand[1] / top];
                if their_right[1] > 5.0 {
                    let (a, b) = (screen(ours_right, FO4_FIRST_PERSON_TOP), screen(their_right, SKYRIM_BONES.first_person_top));
                    screen_error = screen_error.max(((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt());
                    lowest = lowest.min(a[1]);
                }
                if animation_type == 5 {
                    let span = |right: [f32; 3], left: [f32; 3], scale: f32| -> [f32; 3] { std::array::from_fn(|axis| scale * (left[axis] - right[axis])) };
                    let (a, b) = (span(ours_right, ours_left, 1.0), span(their_right, their_left, rig.scale));
                    grip_error = grip_error.max((0..3).map(|axis| (a[axis] - b[axis]).powi(2)).sum::<f32>().sqrt());
                }
            }
            eprintln!("{} {stem}: right hand off Skyrim's screen spot by {screen_error:.3}, lowest at {lowest:.2}; left hand off the grip by {grip_error:.2} units", profile.key);
            assert!(screen_error < 0.05, "{} {stem}: the right hand leaves Skyrim's screen spot by {screen_error:.3}", profile.key);
            assert!(grip_error < 0.5, "{} {stem}: the left hand leaves the hilt by {grip_error:.2} units", profile.key);
        }
    }
}
