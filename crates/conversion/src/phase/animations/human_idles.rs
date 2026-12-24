//! Human idles that packages, idle markers and scripts play: the source clip retargeted to FO4's third-person human skeleton as
//! the weapon clips are, written where the FO4 dynamic IDLE's `GNAM` points. FO4's explicit-path dynamic idles have no
//! AnimTextData entry, so the human graph's `dyn_Activation` route plays the file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use conv_anims::{KfParseError, parse_kf_sequence_bytes};
use conv_core::error::ConversionError;
use conv_rules_legacy::translate::Family;
use conv_rules_legacy::translate::idles::{ANIM_OBJECT_UNLOAD, HUMAN_IDLE_EVENT, HumanIdle};
use havok_native::animation::bridge::skyrim::{BoundMotion, parse_bound_anims};
use havok_native::animation::pose::quat_mul;
use rayon::prelude::*;

use super::{AnimationClip, AnimationEvent, AnimationKeyframe, BoneChannel, Interpolation};
use super::legacy_weapons::{encode_weapon_clip, legacy_weapon_scale, load_legacy_rigs, neutralize_accum_root, resolve_source, write_asset};
use super::oblivion_weapons::THUMBS;
use super::skyrim_weapons::melee::{self, Rig, Skeletons};
use super::tes_weapons::{oblivion_bone_map, oblivion_pose, oblivion_skeletons, source_reader};
use super::weapon_retarget::{FNV_BONES, OBLIVION_BONES, SKYRIM_BONES, SourceBones, humanoid_bone_map, weapon_retarget_reference};
use crate::hkx_post::inject_anim_object_loads::{DRAW_TIME, LOAD_TIME, UNEQUIP_BEFORE_END};

const ACCUM_ROOT: &str = "Bip01";
const BODY_ROOT: &str = "Bip01 NonAccum";
/// How long before a cart exit ends it raises `climbs_down`. FO4's dynamic idle state leaves a clip 0.343 s before its end
/// and drops what the clip raises after that.
const EXIT_TAIL: f64 = 0.6;
/// FO4's endless idle state holds the head still until its clip raises this event.
const HEAD_TRACKING: &str = "EnableHeadTracking";
/// The FNV and FO3 curve by which a clip keeps the head: the engine drops whom the actor looks at from `HEAD_KEPT_FROM` up.
const HEAD_KEPT: &str = "HeadTrack";
const HEAD_KEPT_FROM: f64 = 90.0;
/// Below any standing, kneeling or lying hip height a full-body clip keys.
const FLOOR_HEIGHT: f64 = 5.0;

/// A source bone that anim objects hang on and clips move by itself, the FO4 bone that takes its place in every frame of
/// a clip that holds one, and the hand both go by. `nif_core`'s rows hang the models there unturned.
type HeldBone = ([&'static str; 4], [f32; 4]);
const UNTURNED: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const OBLIVION_HELD: [HeldBone; 2] = [
    (["Weapon", "AnimObjectR1", "Bip01 R Hand", "RArm_Hand"], UNTURNED),
    (["Torch", "AnimObjectL1", "Bip01 L Hand", "LArm_Hand"], UNTURNED),
];
const SKYRIM_HELD: [HeldBone; 6] = [
    (["AnimObjectR", "AnimObjectR1", "NPC R Hand [RHnd]", "RArm_Hand"], UNTURNED),
    (["AnimObjectL", "AnimObjectL1", "NPC L Hand [LHnd]", "LArm_Hand"], UNTURNED),
    (["NPC R MagicNode [RMag]", "AnimObjectR2", "NPC R Hand [RHnd]", "RArm_Hand"], UNTURNED),
    (["NPC L MagicNode [LMag]", "AnimObjectL2", "NPC L Hand [LHnd]", "LArm_Hand"], UNTURNED),
    // shortcut: right for a note in the hands, while the log halves on a chopping block drift up to 4 units with the hand;
    // go by the root there once more than the one placed wood chopper needs it.
    (["AnimObjectA", "AnimObjectA", "NPC R Hand [RHnd]", "RArm_Hand"], UNTURNED),
    (["AnimObjectB", "AnimObjectB", "NPC R Hand [RHnd]", "RArm_Hand"], UNTURNED),
];

fn with_held_bones(mut map: HashMap<String, String>, held: &[HeldBone]) -> HashMap<String, String> {
    map.extend(held.iter().map(|([source, target, ..], _)| (source.to_string(), target.to_string())));
    map
}

/// The player's first-person scenes key a legless rig at the actor's origin, which would sink FO4's whole body into the floor.
fn keyed_at_the_origin(clip: &AnimationClip) -> bool {
    let has = |part: &str| clip.channels.iter().any(|channel| channel.bone_name.contains(part));
    let height = clip.channels.iter().find(|channel| channel.bone_name.eq_ignore_ascii_case(BODY_ROOT)).and_then(|channel| channel.translations.first()).map(|key| key.value[2]);
    !has("Thigh") && height.is_none_or(|z| z < FLOOR_HEIGHT)
}

/// Each idle's clip, in input order: written, or why not.
pub(crate) type Staged = Result<Vec<Result<(), String>>, ConversionError>;

fn stage(
    idles: &[HumanIdle],
    rig: &Rig,
    meshes_root: &Path,
    travels: &HashMap<String, BoundMotion>,
    held: &[HeldBone],
    head_tracks: impl Fn(&HumanIdle, &AnimationClip) -> bool + Sync,
    decode: impl Fn(&HumanIdle) -> Result<AnimationClip, ConversionError> + Sync,
) -> Vec<Result<(), String>> {
    // Idles that share a clip must not write it at the same time.
    let path = |idle: &HumanIdle| idle.clip.to_ascii_lowercase();
    let unique: HashMap<String, &HumanIdle> = idles.iter().map(|idle| (path(idle), idle)).collect();
    let results: HashMap<String, Result<(), String>> = unique
        .into_par_iter()
        .map(|(key, idle)| {
            let runtime = idle.clip.replace('\\', "/");
            // shortcut: the source's text keys (sound, footstep) carry no FO4 annotation contract yet; the clip plays silent.
            let written = decode(idle)
                .and_then(|clip| {
                    let time = (clip.duration - EXIT_TAIL).max(0.0);
                    let mut events: Vec<_> = idle.climbs_down.map(|text| AnimationEvent { time, source_time: time, text: text.into() }).into_iter().collect();
                    events.extend(idle_events(idle, clip.duration, head_tracks(idle, &clip)));
                    let (packed, mut clip) = melee::encode_clip(rig, &clip, events, if idle.holds.is_empty() { &[] } else { held }, None, None, None, 0.0, &runtime)?;
                    if idle.climbs_down.is_none() {
                        return Ok(packed);
                    }
                    let travel = travels.get(&file_name(&idle.source_kf)).ok_or_else(|| ConversionError::Missing(format!("root motion of {}", idle.source_kf)))?;
                    carry_bound_motion(&mut clip, travel, rig)?;
                    encode_weapon_clip(&clip, &rig.skeletons.target_record, &rig.skeletons.target, &rig.skeletons.target_path, &runtime)
                })
                .and_then(|packed| write_asset(&meshes_root.join(&runtime), &packed));
            (key, written.map_err(|error| error.to_string()))
        })
        .collect();
    idles.iter().map(|idle| results[&path(idle)].clone()).collect()
}

/// FO4 loads an anim object on the clip's annotation and puts it away on `AnimObjUnequip`. An endless idle keeps it until
/// the actor stops.
fn idle_events(idle: &HumanIdle, duration: f64, head_tracks: bool) -> Vec<AnimationEvent> {
    let event = |time: f64, text: String| AnimationEvent { time, source_time: time, text };
    let mut events = Vec::new();
    for (_, object) in &idle.holds {
        events.push(event(f64::from(LOAD_TIME), format!("AnimObjLoad.{object}")));
        events.push(event(f64::from(DRAW_TIME), format!("AnimObjDraw.{object}")));
    }
    if !events.is_empty() && idle.event == HUMAN_IDLE_EVENT {
        events.push(event((duration - f64::from(UNEQUIP_BEFORE_END)).max(f64::from(DRAW_TIME)), ANIM_OBJECT_UNLOAD.into()));
    }
    if head_tracks {
        events.push(event(f64::from(LOAD_TIME), HEAD_TRACKING.into()));
    }
    events.sort_by(|a, b| a.time.total_cmp(&b.time));
    events
}

fn leaves_the_head(clip: &AnimationClip) -> bool {
    let mut curves = clip.float_channels.iter().filter(|channel| channel.slot_name.contains(HEAD_KEPT));
    curves.all(|curve| curve.keyframes.iter().all(|key| key.value[0] < HEAD_KEPT_FROM))
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_ascii_lowercase()
}

/// Skyrim keeps a human clip's root motion beside it (`animationdata`): by lower-case clip file name.
fn bound_motions(meshes: &Path) -> Result<HashMap<String, BoundMotion>, ConversionError> {
    let data = meshes.join("animationdata");
    let names = source_vfs::read_to_string(data.join("defaultmale.txt")).map_err(ConversionError::external)?;
    let motions = parse_bound_anims(&source_vfs::read_to_string(data.join("boundanims/anims_defaultmale.txt")).map_err(ConversionError::external)?)
        .map_err(ConversionError::InvalidData)?;
    let lines: Vec<&str> = names.lines().map(str::trim).collect();
    // A clip's block is its generator's name, then the index of its motion.
    Ok(lines
        .windows(2)
        .filter(|pair| pair[0].to_ascii_lowercase().ends_with(".hkx") && !pair[0].contains('\\'))
        .filter_map(|pair| Some((pair[0].to_ascii_lowercase(), motions.get(&pair[1].parse().ok()?)?.clone())))
        .collect())
}

/// `travel` on FO4's Root, which the encoder bakes into the clip's reference frame. FO4 takes no height from it.
fn carry_bound_motion(clip: &mut AnimationClip, travel: &BoundMotion, rig: &Rig) -> Result<(), ConversionError> {
    let target = &rig.skeletons.target;
    let root = target.bone_names.iter().position(|bone| bone == "Root").ok_or_else(|| ConversionError::Missing("FO4 Root bone".into()))?;
    let bind = &target.reference_local[root];
    let key = |time: f32, value: Vec<f64>| AnimationKeyframe { time: f64::from(time), value, interpolation: Interpolation::Linear };
    let place = |at: &[f32; 3]| vec![f64::from(bind.translation[0] + at[0]), f64::from(bind.translation[1] + at[1]), f64::from(bind.translation[2])];
    clip.channels.retain(|channel| channel.bone_name != "Root");
    clip.channels.push(BoneChannel {
        bone_name: "Root".into(),
        translations: travel.translations.iter().map(|step| key(step.time, place(&step.value))).collect(),
        rotations: travel.rotations.iter().map(|turn| key(turn.time, quat_mul(&turn.value, &bind.rotation).map(f64::from).to_vec())).collect(),
        scales: Vec::new(),
    });
    clip.accum_root = "Root".into();
    Ok(())
}

fn rig(skeletons: Skeletons, map: HashMap<String, String>, bones: &'static SourceBones) -> Result<Rig, ConversionError> {
    let scale = legacy_weapon_scale(&skeletons.source, &skeletons.target, false, bones)?;
    let reference = weapon_retarget_reference(&skeletons.target, &skeletons.source, &map, bones, None);
    Ok(Rig { first: false, skeletons, map, reference, scale, bones })
}

/// FNV, FO3 and Oblivion: KFs on the Bip01 rig.
pub(crate) fn stage_legacy(idles: &[HumanIdle], family: Family, source_roots: &[PathBuf], target_root: &Path, meshes_root: &Path) -> Staged {
    let Some(source_root) = source_roots.first().filter(|_| !idles.is_empty()) else { return Ok(Vec::new()) };
    let mut oblivion = (family == Family::Oblivion).then(|| source_reader(source_root));
    let (pose, mut map, bones) = match &mut oblivion {
        Some(read) => {
            let mut map = oblivion_bone_map()?;
            map.extend(THUMBS.iter().map(|(from, to)| (from.to_string(), to.to_string())));
            (oblivion_pose(read, false)?, map, &OBLIVION_BONES)
        }
        None => (load_legacy_rigs(source_roots, target_root, false)?.0, humanoid_bone_map()?, &FNV_BONES),
    };
    // The neutralized accumulation root sits at the actor origin, not at its bind.
    map.remove(ACCUM_ROOT);
    let held: &[HeldBone] = if oblivion.is_some() { &OBLIVION_HELD } else { &[] };
    let rig = rig(oblivion_skeletons(pose, &target_root.join("meshes"), false)?, with_held_bones(map, held), bones)?;
    let mut sources: HashMap<&str, Result<Vec<u8>, String>> = HashMap::new();
    for idle in idles {
        sources.entry(&idle.source_kf).or_insert_with(|| {
            let path = format!("meshes/{}", idle.source_kf.replace('\\', "/"));
            let bytes = match &mut oblivion {
                Some(read) => read(&path.to_ascii_lowercase()),
                None => resolve_source(source_roots, &path).and_then(|file| melee::read(&file)),
            };
            bytes.map_err(|error| error.to_string())
        });
    }
    let head_tracks = |_: &HumanIdle, clip: &AnimationClip| family != Family::Oblivion && leaves_the_head(clip);
    Ok(stage(idles, &rig, meshes_root, &HashMap::new(), held, head_tracks, |idle| {
        let bytes = sources[idle.source_kf.as_str()].as_ref().map_err(|error| ConversionError::Missing(error.clone()))?;
        let mut clip = match super::parse_kf_bytes(bytes, &idle.source_kf) {
            // The terminal or radio in use may carry its own sequences beside the actor's.
            Err(KfParseError::MultipleSequences { names, .. }) if actor_sequence(&names).is_some() => {
                parse_kf_sequence_bytes(bytes, &idle.source_kf, actor_sequence(&names).unwrap_or_default())
            }
            parsed => parsed,
        }
        .map_err(ConversionError::external)?;
        if keyed_at_the_origin(&clip) {
            clip.channels.retain(|channel| ![ACCUM_ROOT, BODY_ROOT].iter().any(|root| channel.bone_name.eq_ignore_ascii_case(root)));
            // Its spine is folded into the origin too.
            clip.channels.iter_mut().for_each(|channel| channel.translations.clear());
        } else if clip.accum_root.eq_ignore_ascii_case(ACCUM_ROOT) {
            neutralize_accum_root(&mut clip);
        }
        Ok(clip)
    }))
}

fn actor_sequence(names: &[String]) -> Option<usize> {
    names.iter().position(|name| name.to_ascii_lowercase().starts_with("specialidle_"))
}

fn skyrim_rig(source_root: &Path, target_root: &Path) -> Result<Rig, ConversionError> {
    let skeletons = melee::load_skeletons(&source_root.join("meshes"), &target_root.join("meshes"), false)?;
    let map = super::skyrim_weapons::actor_bone_map(&skeletons.source, &skeletons.target, false)?;
    rig(skeletons, with_held_bones(map, &SKYRIM_HELD), &SKYRIM_BONES)
}

/// Skyrim: Havok clips on its own human rig.
pub(crate) fn stage_skyrim(idles: &[HumanIdle], source_roots: &[PathBuf], target_root: &Path, meshes_root: &Path) -> Staged {
    let Some(source_root) = source_roots.first().filter(|_| !idles.is_empty()) else { return Ok(Vec::new()) };
    let rig = skyrim_rig(source_root, target_root)?;
    let travels = if idles.iter().any(|idle| idle.climbs_down.is_some()) { bound_motions(&source_root.join("meshes"))? } else { HashMap::new() };
    Ok(stage(idles, &rig, meshes_root, &travels, &SKYRIM_HELD, |idle, _| idle.head_tracks, |idle| {
        let bytes = melee::read(&resolve_source(source_roots, &format!("meshes\\{}", idle.source_kf))?)?;
        super::skyrim_weapons::decode_actor_clip(&super::skyrim_weapons::unpack(&bytes)?, &rig.skeletons.source_record)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_loads_what_its_idle_holds() {
        let mut idle = HumanIdle {
            key: conv_translate::site::FormKey { plugin: 0, local: 0x01FC19 },
            editor_id: "LooseReadPaperOnHandA".into(),
            source_kf: String::new(),
            clip: String::new(),
            event: HUMAN_IDLE_EVENT,
            on_command: false,
            climbs_down: None,
            holds: vec![(conv_translate::site::FormKey { plugin: 0, local: 0x01FC1A }, "aoExamPaperA".into())],
            head_tracks: false,
        };
        let texts = |idle: &HumanIdle| idle_events(idle, 5.0, idle.head_tracks).into_iter().map(|event| event.text).collect::<Vec<_>>();
        assert_eq!(texts(&idle), ["AnimObjLoad.aoExamPaperA", "AnimObjDraw.aoExamPaperA", "AnimObjUnequip"]);
        idle.event = conv_rules_legacy::translate::idles::HUMAN_IDLE_LOOP_EVENT;
        assert_eq!(texts(&idle).len(), 2, "an endless idle keeps it");
        idle.holds.clear();
        assert!(texts(&idle).is_empty());
        idle.head_tracks = true;
        assert_eq!(texts(&idle), ["EnableHeadTracking"]);
    }

    #[test]
    fn a_clip_keeps_the_head_from_90_up() {
        let clip = |curve: &[f64]| AnimationClip {
            float_channels: vec![super::super::FloatChannel {
                slot_name: "Bip01 Head|HeadTrack".into(),
                target_name: "Bip01 Head".into(),
                keyframes: curve.iter().map(|value| AnimationKeyframe { time: 0.0, value: vec![*value], interpolation: Interpolation::Linear }).collect(),
            }],
            ..AnimationClip::default()
        };
        assert!(leaves_the_head(&AnimationClip::default()));
        assert!(leaves_the_head(&clip(&[0.0, 89.0])));
        assert!(!leaves_the_head(&clip(&[90.0])));
        assert!(!leaves_the_head(&clip(&[100.0, 0.0])), "the event cannot wait for the drop: nothing switches it off as the clip loops");
    }

    /// FNV and FO3 idles FO4 loops: people talk with a free head, and the rest keep the clip's.
    #[test]
    #[ignore = "requires extracted FNV, FO3 and Fallout 4 character assets (B21_REPO)"]
    fn talking_idles_turn_their_heads() {
        let root = PathBuf::from(std::env::var("B21_REPO").unwrap()).join("extracted");
        let games = [
            (Family::Fnv, "fnv", &[
                ("DialogArmsCrossedListenA", true), ("DialogArmsCrossedTalkB", true), ("DialogArmsCrossedTalkE", true),
                ("DialogBodyShiftRightFemaleListenA", true), ("2hrCrouch", true), ("CG03DadSmileStanding", false),
            ][..]),
            (Family::Fo3, "fo3", &[("PushUps", false), ("StandingMourning", false), ("3rdP_Cowering", false), ("2hrCrouch", true), ("DLCAnchMilitaryAttention", true)][..]),
        ];
        for (family, game, clips) in games {
            let out = tempfile::tempdir().unwrap();
            let idle = |stem: &str| HumanIdle {
                key: conv_translate::site::FormKey { plugin: 0, local: 0x800 },
                editor_id: stem.into(),
                source_kf: format!("Characters\\_Male\\IdleAnims\\{stem}.kf"),
                clip: format!("{stem}.hkx"),
                event: conv_rules_legacy::translate::idles::HUMAN_IDLE_LOOP_EVENT,
                on_command: false,
                climbs_down: None,
                holds: Vec::new(),
                head_tracks: false,
            };
            let idles: Vec<_> = clips.iter().map(|(stem, _)| idle(stem)).collect();
            for (result, (stem, tracks)) in stage_legacy(&idles, family, &[root.join(game)], &root.join("fo4"), out.path()).unwrap().into_iter().zip(clips) {
                result.unwrap();
                let clip = super::super::skyrim_weapons::unpack(&std::fs::read(out.path().join(format!("{stem}.hkx"))).unwrap()).unwrap();
                assert_eq!(clip.contains(HEAD_TRACKING), *tracks, "{game} {stem}");
            }
        }
    }

    /// Rolls past a right angle between neighbours pinch the forearm to a thread, as they did on the Helgen cart's bound riders.
    #[test]
    #[ignore = "requires extracted Skyrim SE and Fallout 4 character assets (B21_REPO)"]
    fn cart_riders_forearms_twist_evenly() {
        use super::super::weapon_retarget::sample_pose;
        let root = PathBuf::from(std::env::var("B21_REPO").unwrap()).join("extracted");
        let rig = skyrim_rig(&root.join("skyrimse"), &root.join("fo4")).unwrap();
        let target = &rig.skeletons.target;
        let index = |name: String| target.bone_names.iter().position(|bone| *bone == name).unwrap();
        let mut worst = (0.0f32, String::new());
        for clip in ["cartprisoneraidle", "cartprisonerbidle", "cartprisonercidle", "cartprisonerdidle", "cartdriveridle"] {
            let bytes = melee::read(&root.join(format!("skyrimse/meshes/actors/character/animations/{clip}.hkx"))).unwrap();
            let source = super::super::skyrim_weapons::decode_actor_clip(&super::super::skyrim_weapons::unpack(&bytes).unwrap(), &rig.skeletons.source_record).unwrap();
            let (_, converted) = melee::encode_clip(&rig, &source, Vec::new(), &[], None, None, None, 0.0, "test.hkx").unwrap();
            for side in ["L", "R"] {
                let mut most = [0.0f32; 3];
                for step in 0..=20 {
                    let pose = sample_pose(&converted, target, converted.duration * f64::from(step) / 20.0);
                    for (joint, bone) in ["ForeArm2", "ForeArm3", "Hand"].into_iter().enumerate() {
                        let bone = index(format!("{side}Arm_{bone}"));
                        let from_bind = quat_mul(&havok_native::animation::pose::quat_conjugate(&target.reference_local[bone].rotation), &pose.local_at(bone).rotation);
                        let roll = (2.0 * from_bind[0].atan2(from_bind[3])).to_degrees();
                        let roll = (roll + 540.0).rem_euclid(360.0) - 180.0;
                        if roll.abs() > most[joint].abs() {
                            most[joint] = roll;
                        }
                    }
                }
                println!("{clip} {side}: ForeArm2 {:.0}, ForeArm3 {:.0}, hand {:.0}", most[0], most[1], most[2]);
                for roll in most {
                    if roll.abs() > worst.0 {
                        worst = (roll.abs(), format!("{clip} {side} {most:?}"));
                    }
                }
            }
        }
        assert!(worst.0 < 90.0, "{worst:?}");
    }
}
