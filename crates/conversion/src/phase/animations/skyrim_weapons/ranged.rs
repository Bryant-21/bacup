//! Skyrim bows and crossbows on the FO4 rifle subgraphs, through the weapon pipeline the FNV/FO3 and Skyrim melee sets use (`legacy_weapons`).
//! Each set stages the Skyrim clips on the FO4 rig in its own folder (bow on WeaponLeft, crossbow on Weapon); FO4's idle and locomotion stems play them under the FO4 name,
//! and the bow attack (`bow_graph`) and crossbow clips (`crossbow_graph`) are staged at their own file names. FO4's other rifle clips are staged for the bow too.

use conv_core::error::ConversionError;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use havok_native::animation::pose::{PoseSkeleton, quat_conjugate, quat_mul, quat_normalize};
use havok_native::behavior_eval::ReferenceFrame;
use rayon::prelude::*;
use serde_json::json;

use super::super::legacy_weapons::{
    PendingClip, StagedActorSet, VanillaTracks, convert_weapon_clip, finish_actor_set, load_vanilla_clip, movement_clips,
    rifle_3p_variants, vanilla_clip_path, vanilla_track,
};
use super::super::weapon_retarget::{sample_pose_sorted, sorted_channels};
use super::super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation};
use super::melee::{
    LEFT_WEAPON, RIGHT_WEAPON, Rig, SKYRIM_WEAPON_BASIS, SourceClip, SourceTriggers, actor_root, decode_reference_clip,
    load_rig, merge_events, read, source_trigger_index,
};
use super::{SkyrimActorConsumer, SkyrimWeaponAction, StagedSkyrimActorClip, actor_clip_contract, adapt_action_events};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RangedKind {
    Bow,
    Crossbow,
}

impl RangedKind {
    /// Skyrim WEAP DNAM animation type -> ranged set.
    pub(super) fn from_category(category: u8) -> Option<Self> {
        match category {
            7 => Some(Self::Bow),
            9 => Some(Self::Crossbow),
            _ => None,
        }
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Bow => "Bow",
            Self::Crossbow => "Crossbow",
        }
    }

    /// `{w}` in the stem tables: the Skyrim clip family under `Animations/`.
    fn family(self) -> &'static str {
        match self {
            Self::Bow => "bow",
            Self::Crossbow => "dlc01/crossbow",
        }
    }

    fn sprint(self) -> &'static str {
        match self {
            Self::Bow => "bow_sprint",
            Self::Crossbow => "dlc01/crossbowsprintforward",
        }
    }

    /// The bow hangs on Skyrim's Shield (FO4 WeaponLeft), its arrow on Weapon; the crossbow on Weapon.
    fn weapons(self) -> &'static [([&'static str; 4], [f32; 4])] {
        match self {
            Self::Bow => &[(LEFT_WEAPON, SKYRIM_WEAPON_BASIS), (RIGHT_WEAPON, SKYRIM_WEAPON_BASIS)],
            Self::Crossbow => &[(RIGHT_WEAPON, SKYRIM_WEAPON_BASIS)],
        }
    }

    /// The bone the converted NIF hangs on (its `Prn`).
    pub(crate) fn grip_bone(self) -> &'static str {
        self.weapons()[0].0[1]
    }

    /// The Skyrim clips the set's graph names directly, under `Animations/` (the bow's come from its source graph).
    fn graph_clips(self, source_meshes: &Path, first: bool) -> Result<Vec<String>, ConversionError> {
        Ok(match self {
            Self::Bow => super::bow_graph::graph_clips(source_meshes, first)?.into_iter().collect(),
            Self::Crossbow => {
                ["Crossbow_Release", "Crossbow_Reload", "Crossbow_IdleHeld", "Crossbow_IdleDrawn", "SneakCrossbow_IdleDrawn", "Crossbow_Equip"]
                    .map(|leaf| format!("Animations/DLC01/{leaf}.hkx"))
                    .into()
            }
        })
    }
}

/// Skyrim clip (`{w}` = family, `{sprint}`) -> the FO4 rifle stems it plays as, third person. Skyrim has no 3P sneak locomotion and one held idle for ready
/// and relaxed; FO4's sneak clips hold the weapon (the bow through `rest_bow_in_vanilla_clips`).
const THIRD_PERSON: &[(&str, &[&str])] = &[
    ("{w}_idleheld", &["WPNIdleReady"]),
    ("{w}_walkforward", &["WPNWalkForwardReady", "WPNWalkForwardRelaxed"]),
    ("{w}_walkforwardleft", &["WPNWalkForwardLeftReady", "WPNWalkForwardLeftRelaxed", "WPNWalkForwardLeftReady_Back"]),
    ("{w}_walkforwardright", &["WPNWalkForwardRightReady", "WPNWalkForwardRightRelaxed"]),
    ("{w}_walkleft", &["WPNWalkLeftReady", "WPNWalkLeftRelaxed", "WPNWalkLeftRelaxed_Back"]),
    ("{w}_walkright", &["WPNWalkRightReady", "WPNWalkRightRelaxed", "WPNWalkRightRelaxed_Back"]),
    ("{w}_walkbackward", &["WPNWalkBackwardReady", "WPNWalkBackwardRelaxed"]),
    ("{w}_walkbackwardleft", &["WPNWalkBackwardLeftReady", "WPNWalkBackwardLeftRelaxed"]),
    ("{w}_walkbackwardright", &["WPNWalkBackwardRightReady", "WPNWalkBackwardRightRelaxed", "WPNWalkBackwardRightReady_Forward"]),
    ("{w}_runforward", &["WPNRunForwardReady", "WPNRunForwardRelaxed"]),
    ("{w}_runforwardleft", &["WPNRunForwardLeftReady", "WPNRunForwardLeftRelaxed", "WPNRunForwardLeftReady_Back"]),
    ("{w}_runforwardright", &["WPNRunForwardRightReady", "WPNRunForwardRightRelaxed"]),
    ("{w}_runleft", &["WPNRunLeftReady", "WPNRunLeftRelaxed", "WPNRunLeftRelaxed_Back"]),
    ("{w}_runright", &["WPNRunRightReady", "WPNRunRightRelaxed", "WPNRunRightRelaxed_Back"]),
    ("{w}_runbackward", &["WPNRunBackpedalReady", "WPNRunBackpedalRelaxed"]),
    ("{w}_runbackwardleft", &["WPNRunBackpedalLeftReady", "WPNRunBackpedalLeftRelaxed"]),
    ("{w}_runbackwardright", &["WPNRunBackpedalRightReady", "WPNRunBackpedalRightRelaxed", "WPNRunBackpedalRightReady_Forward"]),
    ("{sprint}", &["WPNSprint"]),
];

/// First person: FO4's 1P gun graph only walks forward and runs forward and sideways.
const FIRST_PERSON: &[(&str, &[&str])] = &[
    ("{w}_idleheld", &["WPNIdleReady", "WPNIdleReadyA", "WPNIdleReadyB", "WPNIdleReadyC", "WPNIdleReadyD", "WPNIdleGunDown"]),
    ("{w}_1stp_walk", &["WPNWalkForwardReady"]),
    ("{w}_1stp_run", &["WPNRunForwardReady", "WPNRunGunDown"]),
    ("{w}_runleft", &["WPNRunLeftReady"]),
    ("{w}_runright", &["WPNRunRightReady"]),
    ("{sprint}", &["WPNSprint"]),
];

pub(in crate::phase::animations) struct RangedSet {
    pub(in crate::phase::animations) actor: StagedActorSet,
    pub(in crate::phase::animations) graph_clips: Vec<StagedSkyrimActorClip>,
}

pub(crate) enum Job {
    /// A clip FO4's idle and locomotion `stems` play; `source` names it in the receipt.
    Stems { source: String, stems: &'static [&'static str], clip: SourceClip },
    /// A clip the graph names directly, decoded from `contract.source_path` unless already `decoded`.
    Graph { contract: super::SkyrimActorClipContract, decoded: Option<AnimationClip> },
}

/// Skyrim template (`{w}` = the ranged family) -> the FO4 rifle stems it plays as.
pub(crate) fn rifle_stems(first: bool, template: &str) -> Option<&'static [&'static str]> {
    (if first { FIRST_PERSON } else { THIRD_PERSON }).iter().find(|(known, _)| *known == template).map(|(_, stems)| *stems)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn stage_ranged_set(
    kind: RangedKind,
    first: bool,
    set_id: &str,
    source_meshes: &Path,
    target_root: &Path,
    meshes_root: &Path,
    donor_paths: &[String],
    graph_events: &HashSet<String>,
    tracks: &VanillaTracks,
) -> Result<RangedSet, ConversionError> {
    let target_meshes = target_root.join("meshes");
    let actor = actor_root(first);
    let idle = vanilla_clip_path(target_root, first, donor_paths, &["WPNIdleReady"])
        .ok_or(ConversionError::Missing("FO4 rifle idle".into()))?;
    let mut rig = load_rig(source_meshes, &target_meshes, first, &format!("{}_idleheld", kind.family()), &idle)?;
    if kind == RangedKind::Bow {
        rig.map.insert(LEFT_WEAPON[0].into(), LEFT_WEAPON[1].into());
    }
    if !first {
        // The shared tail keys FO4's own 3P camera on this channel.
        rig.map.insert("Camera3rd [Cam3]".into(), "Camera".into());
    }
    let triggers =
        source_trigger_index(source_meshes, first, &["1hm_behavior.hkx", "1hm_locomotion.hkx", "sprintbehavior.hkx", "weapequip.hkx"])?;
    let folder = format!("{actor}/Animations/{set_id}");
    let mut jobs = Vec::new();
    for (template, stems) in if first { FIRST_PERSON } else { THIRD_PERSON } {
        let leaf = format!("{}.hkx", template.replace("{w}", kind.family()).replace("{sprint}", kind.sprint()));
        let path = source_meshes.join(actor).join("Animations").join(&leaf);
        if source_vfs::is_file(&path) {
            jobs.push(Job::Stems { source: format!("{actor}/Animations/{leaf}"), stems, clip: SourceClip::Skyrim { leaf, path } });
        }
    }
    for path in kind.graph_clips(source_meshes, first)? {
        let contract = actor_clip_contract(&format!("{actor}/{path}"), &folder)
            .ok_or_else(|| ConversionError::InvalidData(format!("unrecognized Skyrim {} clip {path}", kind.key())))?;
        jobs.push(Job::Graph { contract, decoded: None });
    }
    if kind == RangedKind::Crossbow {
        let (contract, clip) = super::crossbow_graph::source_unequip(source_meshes, first, &folder, &rig.skeletons.source_record)?;
        jobs.push(Job::Graph { contract, decoded: Some(clip) });
    }
    stage_ranged_jobs(kind, first, set_id, &rig, kind.weapons(), &triggers, jobs, source_meshes, target_root, meshes_root, donor_paths, graph_events, tracks)
}

/// The shared part of `stage_ranged_set`: converts `jobs` on `rig` (`weapons` placed where the source held them), merges the stem clips' events with FO4's, and finishes the set.
#[allow(clippy::too_many_arguments)]
pub(in crate::phase::animations) fn stage_ranged_jobs(
    kind: RangedKind,
    first: bool,
    set_id: &str,
    rig: &Rig,
    weapons: &[([&str; 4], [f32; 4])],
    triggers: &HashMap<String, SourceTriggers>,
    jobs: Vec<Job>,
    source_meshes: &Path,
    target_root: &Path,
    meshes_root: &Path,
    donor_paths: &[String],
    graph_events: &HashSet<String>,
    tracks: &VanillaTracks,
) -> Result<RangedSet, ConversionError> {
    let actor = actor_root(first);
    let folder = format!("{actor}/Animations/{set_id}");
    let converted = jobs
        .par_iter()
        .map(|job| -> Result<_, ConversionError> {
            let decode = |path: &Path| super::decode_actor_clip(&super::unpack(&read(path)?)?, &rig.skeletons.source_record);
            let (mut source, consumer, dropped, travels) = match job {
                Job::Stems { stems, clip, .. } => {
                    let (mut source, triggers) = match clip {
                        SourceClip::Skyrim { leaf, path } => (decode(path)?, triggers.get(leaf.rsplit('/').next().unwrap_or(leaf))),
                        SourceClip::Decoded(clip) => (clip.clone(), None),
                    };
                    let vanilla = vanilla_clip_path(target_root, first, donor_paths, &[stems[0]])
                        .map(|path| read(&path).and_then(|bytes| decode_reference_clip(&bytes, &rig.skeletons.target_record)))
                        .transpose()?;
                    let (events, dropped) = merge_events(&source, triggers, vanilla.as_ref(), graph_events);
                    source.events = events;
                    let travels = if first {
                        Vec::new()
                    } else {
                        stems
                            .iter()
                            .map(|stem| {
                                vanilla_clip_path(target_root, first, donor_paths, &[*stem])
                                    .map(|path| read(&path).and_then(|bytes| vanilla_travel(&bytes)))
                                    .transpose()
                                    .map(Option::flatten)
                            })
                            .collect::<Result<Vec<_>, _>>()?
                    };
                    (source, None, dropped, travels)
                }
                Job::Graph { contract, decoded } => {
                    let source = match decoded {
                        Some(clip) => clip.clone(),
                        None => decode(&source_meshes.join(&contract.source_path))?,
                    };
                    let consumer = if matches!(contract.action, SkyrimWeaponAction::CrossbowRelease | SkyrimWeaponAction::CrossbowReload) {
                        SkyrimActorConsumer::Fo4CrossbowGun
                    } else {
                        SkyrimActorConsumer::SourceAnnotations
                    };
                    (source, Some(consumer), Vec::new(), Vec::new())
                }
            };
            let fire = match (job, consumer) {
                (Job::Graph { contract, .. }, Some(consumer)) => adapt_action_events(&mut source, contract.action, consumer)?.0,
                _ => None,
            };
            let (clip, omitted) = convert_weapon_clip(
                &source,
                &rig.skeletons.source,
                &rig.reference,
                &rig.skeletons.target,
                &rig.map,
                rig.bones,
                first,
                weapons,
                // The bow hand carries the string hand; the crossbow's trigger hand carries the stock hand.
                weapons.first().map(|(weapon, _)| usize::from(weapon[3] == LEFT_WEAPON[3])),
                rig.scale,
                1.0,
            )?;
            Ok((clip, consumer, fire, dropped, omitted, travels))
        })
        .collect::<Vec<_>>();
    let (mut pending, mut receipts, mut attachment_events, mut graph_clips) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (job, converted) in jobs.into_iter().zip(converted) {
        let (clip, consumer, weapon_fire_time, dropped, omitted, travels) = converted?;
        for event in &clip.events {
            if matches!(event.text.as_str(), "weaponDraw" | "weaponSheathe") && !attachment_events.contains(&event.text) {
                attachment_events.push(event.text.clone());
            }
        }
        let events: Vec<_> = clip.events.iter().map(|event| format!("{:.3}:{}", event.time, event.text)).collect();
        match job {
            Job::Stems { source, stems, .. } => {
                receipts.push(json!({"source": source, "stems": stems, "duration": clip.duration,
                    "events": events, "dropped_source_events": dropped, "omitted_actor_channels": omitted}));
                let variants = stems.iter().flat_map(|stem| if first { &[][..] } else { rifle_3p_variants(stem) });
                for (index, stem) in stems.iter().chain(variants).enumerate() {
                    let camera = (!first).then(|| [stem.to_string(), stems[0].to_string(), "WPNIdleReady".to_string()]);
                    let mut clip = clip.clone();
                    if let Some(Some(travel)) = travels.get(index) {
                        carry_travel(&mut clip, travel, &rig.skeletons.target)?;
                    }
                    pending.push((format!("{folder}/{stem}.hkx"), clip, camera));
                }
            }
            Job::Graph { contract, .. } => {
                receipts.push(json!({"source": contract.source_path, "output": contract.output_path, "duration": clip.duration,
                    "events": events, "omitted_actor_channels": omitted, "weapon_fire_time": weapon_fire_time}));
                let camera = (!first).then(|| {
                    let slot = match contract.action {
                        SkyrimWeaponAction::BowEquip | SkyrimWeaponAction::CrossbowEquip => "WPNEquip",
                        SkyrimWeaponAction::BowUnequip | SkyrimWeaponAction::CrossbowUnequip => "WPNUnequip",
                        SkyrimWeaponAction::CrossbowIdleDrawn if contract.source_path.contains("sneakcrossbow") => "SneakWPNIdleReady",
                        SkyrimWeaponAction::CrossbowIdleDrawn => "WPNIdleSighted",
                        _ => "WPNIdleReady",
                    };
                    [slot.to_string(), "WPNIdleReady".to_string(), "WPNIdleReady".to_string()]
                });
                pending.push((contract.output_path.clone(), clip, camera));
                graph_clips.push(StagedSkyrimActorClip {
                    contract,
                    consumer: consumer.unwrap_or(SkyrimActorConsumer::SourceAnnotations),
                    weapon_fire_time,
                });
            }
        }
    }
    if kind == RangedKind::Bow {
        let rested = rest_bow_in_vanilla_clips(first, target_root, donor_paths, &rig.skeletons, &folder, &pending, tracks)?;
        receipts.push(json!({"bow_rest_clips": rested.iter().map(|(path, _, _)| path.as_str()).collect::<Vec<_>>()}));
        pending.extend(rested);
    }
    let finished = finish_actor_set(
        pending,
        &mut receipts,
        first,
        false,
        true,
        (&rig.skeletons.target_record, &rig.skeletons.target),
        target_root,
        meshes_root,
        donor_paths,
        tracks,
        kind.grip_bone(),
    )?;
    Ok(RangedSet {
        actor: StagedActorSet {
            folder,
            clips: finished.clips,
            attachment_events,
            attack_timing: None,
            automatic_timing: None,
            clip_durations: finished.clip_durations,
            grip: None,
            reload_capacity: None,
            sighted_hold: None,
            receipt: json!({"id": format!("{set_id}_{}", if first { "1P" } else { "3P" }), "ranged_set": kind.key(), "first_person": first,
                "clips": receipts, "still_locomotion": finished.still_locomotion, "weapon_grip": null, "weapon_scale": rig.scale}),
        },
        graph_clips,
    })
}

/// Bow +X (arrow) -> +Y, bow +Y (limbs) -> +Z: 120 deg about (1, 1, 1).
const BOW_ON_BARREL: [f32; 4] = [0.5, 0.5, 0.5, 0.5];

/// FO4's gun graph plays a bow through FO4's own rifle clips wherever the set has none of its own. Those clips key WeaponLeft for no weapon (rifles never hang on it),
/// which turned the arrow off the barrel. Each such clip is staged in the set folder with WeaponLeft keyed for the bow: arrow along the barrel (Weapon +Y), limbs along
/// the gun's up (Weapon +Z), handle where FO4's idle keys WeaponLeft. Additive clips and FO4's 1P movement clips (which `finish_actor_set` builds from our hold) are left out.
fn rest_bow_in_vanilla_clips(
    first: bool,
    target_root: &Path,
    donor_paths: &[String],
    skeletons: &super::melee::Skeletons,
    folder: &str,
    pending: &[PendingClip],
    tracks: &VanillaTracks,
) -> Result<Vec<PendingClip>, ConversionError> {
    let core = super::phase::ranged_core_graph(first);
    let target_meshes = target_root.join("meshes");
    let mut names = BTreeSet::new();
    super::super::starfield_weapons_phase::graph_clip_names(core, &target_meshes, &mut BTreeSet::new(), &mut names)?;
    let stem_of = |file: &str| file.rsplit_once('.').map_or(file, |(stem, _)| stem).to_ascii_lowercase();
    let mut taken: HashSet<String> = pending.iter().map(|(path, _, _)| stem_of(path.rsplit('/').next().unwrap_or(path))).collect();
    if first {
        taken.extend(movement_clips(false).iter().map(|(name, _, _)| name.to_ascii_lowercase()));
    }
    let mut jobs = Vec::new();
    for name in &names {
        // FO4 finds a clip by its file name in the subgraph's folders (the 1P graph names every clip under
        // `Animations\44Pistol\`), and a 3P clip under plain `Animations\` in the character's own folder.
        let Some((directory, file)) = name.rsplit_once('\\') else { continue };
        if !taken.insert(stem_of(file)) {
            continue;
        }
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        let own = directory
            .eq_ignore_ascii_case("Animations")
            .then(|| super::super::weapon_actor_graph::resolve_reference(core, &format!("Animations/{stem}.hkx")))
            .transpose()?;
        let found = donor_paths
            .iter()
            .map(|donor| target_meshes.join(donor.replace('\\', "/")).join(format!("{stem}.hkx")))
            .chain(own.map(|path| target_meshes.join(path)))
            .find(|path| source_vfs::is_file(&path));
        if let Some(path) = found {
            jobs.push((stem.to_string(), path));
        }
    }
    let handle = vanilla_track(target_root, &skeletons.target_record, first, donor_paths, &["WPNIdleReady"], LEFT_WEAPON[1], tracks)?
        .and_then(|track| track.first().copied())
        .ok_or(ConversionError::Missing("FO4 rifle idle WeaponLeft".into()))?
        .1;
    let like = &pending.first().ok_or(ConversionError::InvalidData("bow set staged no clips".into()))?.1;
    let target = &skeletons.target;
    let bone = |name: &str| {
        target.bone_names.iter().position(|bone| bone == name).ok_or_else(|| ConversionError::Missing(format!("FO4 bone {name}")))
    };
    // WeaponLeft hangs on the left hand in 3P and on another bone in 1P: keyed in whatever its parent is.
    let parent = usize::try_from(target.parent_indices[bone(LEFT_WEAPON[1])?]).map_err(|_| ConversionError::InvalidData("FO4 WeaponLeft has no parent".into()))?;
    let weapon = bone(RIGHT_WEAPON[1])?;
    let key = |time: f64, value: &[f32]| AnimationKeyframe {
        time,
        value: value.iter().map(|&v| f64::from(v)).collect(),
        interpolation: Interpolation::Linear,
    };
    let rested = jobs
        .par_iter()
        .map(|(stem, path)| -> Result<_, ConversionError> {
            let Some(mut clip) = load_vanilla_clip(path, &skeletons.target_record, like)? else { return Ok(None) };
            let sorted = sorted_channels(&clip);
            let frames = ((clip.duration * 30.0).round() as usize).max(1);
            let mut previous = [0.0, 0.0, 0.0, 1.0];
            let rotations = (0..=frames)
                .map(|frame| {
                    let time = clip.duration * frame as f64 / frames as f64;
                    let model = sample_pose_sorted(&clip, &sorted, target, time).all_model();
                    let bow = quat_mul(&model[weapon].rotation, &BOW_ON_BARREL);
                    let mut local = quat_normalize(&quat_mul(&quat_conjugate(&model[parent].rotation), &bow));
                    // Keys interpolate linearly: each stays in its predecessor's hemisphere.
                    if (0..4).map(|i| local[i] * previous[i]).sum::<f32>() < 0.0 {
                        local = local.map(|v| -v);
                    }
                    previous = local;
                    key(time, &local)
                })
                .collect();
            let channel = BoneChannel { bone_name: LEFT_WEAPON[1].into(), rotations, translations: vec![key(0.0, &handle)], scales: Vec::new() };
            clip.channels.retain(|channel| channel.bone_name != LEFT_WEAPON[1]);
            clip.channels.push(channel);
            Ok(Some((format!("{folder}/{stem}.hkx"), clip, None)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rested.into_iter().flatten().collect())
}

/// An FO4 clip's root motion (its baked reference frame), if the clip travels.
pub(crate) fn vanilla_travel(bytes: &[u8]) -> Result<Option<ReferenceFrame>, ConversionError> {
    let packfile = havok_native::hkx::read_packfile(bytes).map_err(ConversionError::external)?;
    let frame = ReferenceFrame::from_packfile(&packfile).map_err(ConversionError::external)?;
    Ok(frame.samples.iter().any(|step| step.x.hypot(step.y) > 1.0e-3).then_some(frame))
}

/// FO4 moves a 3P actor by its locomotion clips' root motion (AnimationSpeedInfo is built from it), which Skyrim keeps out of its clips. The clip takes the FO4 clip's
/// planar travel at the FO4 speed on Root, the accumulation root the encoder bakes into the clip's reference frame.
pub(crate) fn carry_travel(clip: &mut AnimationClip, travel: &ReferenceFrame, target: &PoseSkeleton) -> Result<(), ConversionError> {
    let root = target
        .bone_names
        .iter()
        .position(|bone| bone == "Root")
        .ok_or(ConversionError::Missing("FO4 Root bone".into()))?;
    let bind = &target.reference_local[root];
    let existing = clip.channels.iter().position(|channel| channel.bone_name == "Root");
    let first = |keys: &[AnimationKeyframe], fallback: &[f32]| {
        keys.first().map_or_else(|| fallback.iter().map(|&value| f64::from(value)).collect(), |key| key.value.clone())
    };
    let (base, rotation) = match existing.map(|at| &clip.channels[at]) {
        Some(channel) => (first(&channel.translations, &bind.translation), first(&channel.rotations, &bind.rotation)),
        None => (first(&[], &bind.translation), first(&[], &bind.rotation)),
    };
    // FO4 seconds per clip second: the travel is resampled onto the clip and scaled to keep FO4's speed.
    let ratio = f64::from(travel.duration) / clip.duration.max(f64::EPSILON);
    let frames = ((clip.duration * 30.0).round() as usize).max(1);
    let key = |time: f64, value: Vec<f64>| AnimationKeyframe { time, value, interpolation: Interpolation::Linear };
    let translations = (0..=frames)
        .map(|frame| {
            let time = clip.duration * frame as f64 / frames as f64;
            let step = travel.sample((time * ratio) as f32);
            key(time, vec![base[0] + f64::from(step.x) / ratio, base[1] + f64::from(step.y) / ratio, base[2]])
        })
        .collect();
    let channel = BoneChannel { bone_name: "Root".into(), rotations: vec![key(0.0, rotation)], translations, scales: Vec::new() };
    match existing {
        Some(at) => clip.channels[at] = channel,
        None => clip.channels.push(channel),
    }
    clip.accum_root = "Root".into();
    Ok(())
}

#[cfg(test)]
mod tests;
