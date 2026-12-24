use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};

use havok_native::animation::parsers::SkeletonRecord;
use havok_native::animation::pose::{
    Pose, PoseSkeleton, QsTransform, quat_conjugate, quat_mul, quat_normalize, quat_rotate,
};

use super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation, SortedKeys, keys_from};

pub(crate) fn target_reference_pose(record: &SkeletonRecord) -> Result<PoseSkeleton, ConversionError> {
    let pose = PoseSkeleton {
        bone_names: record.bone_names.clone(),
        parent_indices: record.parent_indices.clone(),
        reference_local: record
            .reference_pose
            .iter()
            .map(|bone| QsTransform {
                translation: bone.t,
                rotation: bone.q,
                scale: bone.s,
            })
            .collect(),
    };
    validate_skeleton(&pose)?;
    Ok(pose)
}

pub(crate) fn humanoid_bone_map() -> Result<HashMap<String, String>, ConversionError> {
    #[derive(serde::Deserialize)]
    struct Table {
        bones: HashMap<String, String>,
    }

    let table: Table = serde_saphyr::from_str(include_str!(
        "../../embedded/translation_maps/skeleton_fo3_to_fo4.yaml"
    )).map_err(ConversionError::external)?;
    Ok(table.bones)
}

pub(super) fn skyrim_actor_bone_map(
    source: &PoseSkeleton,
    target: &PoseSkeleton,
) -> Result<HashMap<String, String>, ConversionError> {
    #[derive(serde::Deserialize)]
    struct Table {
        bones: HashMap<String, String>,
    }
    let table: Table = serde_saphyr::from_str(include_str!(
        "../../embedded/translation_maps/skeleton_skyrimse_to_fo4.yaml"
    )).map_err(ConversionError::external)?;
    let mut result = HashMap::new();
    let mut targets = HashSet::new();
    for name in &source.bone_names {
        // Weight aliases for skirts and holsters cannot share an animation track.
        if !name.starts_with("NPC ") {
            continue;
        }
        let Some((_, target_name)) = table
            .bones
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
        else {
            continue;
        };
        let target_name = match name.as_str() {
            "NPC Spine [Spn0]" => "Spine1",
            "NPC Spine1 [Spn1]" => "Spine2",
            "NPC Spine2 [Spn2]" => "Chest",
            _ => target_name.strip_suffix("_skin").unwrap_or(target_name),
        };
        let Some(target_name) = target
            .bone_names
            .iter()
            .find(|bone| bone.eq_ignore_ascii_case(target_name))
        else {
            continue;
        };
        if !targets.insert(target_name.to_ascii_lowercase()) {
            return Err(ConversionError::InvalidData(format!("ambiguous Skyrim actor target bone {target_name}")));
        }
        result.insert(name.clone(), target_name.clone());
    }
    Ok(result)
}

pub(crate) fn retarget_weapon_clip(
    clip: &AnimationClip,
    source: &PoseSkeleton,
    target: &PoseSkeleton,
    bone_map: &HashMap<String, String>,
    sample_rate: f64,
    playback_speed: f64,
) -> Result<(AnimationClip, Vec<String>), ConversionError> {
    validate_skeleton(source)?;
    validate_skeleton(target)?;
    if !sample_rate.is_finite()
        || sample_rate <= 0.0
        || !playback_speed.is_finite()
        || playback_speed <= 0.0
        || !clip.duration.is_finite()
        || clip.duration < 0.0
    {
        return Err(ConversionError::InvalidData("invalid weapon animation duration or playback rate".into()));
    }
    let source_by_name: HashMap<_, _> = source
        .bone_names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.to_ascii_lowercase(), index))
        .collect();
    let target_by_name: HashMap<_, _> = target
        .bone_names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.to_ascii_lowercase(), index))
        .collect();
    let map: HashMap<_, _> = bone_map
        .iter()
        .map(|(source, target)| (source.to_ascii_lowercase(), target.to_ascii_lowercase()))
        .collect();
    let mut target_to_source = vec![None; target.bone_count()];
    for (source_index, name) in source.bone_names.iter().enumerate() {
        let normalized = name.to_ascii_lowercase();
        // Skin aliases share weights; animation needs the actual joint, with motion inherited through Neck1.
        if matches!(
            normalized.as_str(),
            "bip01 neck1" | "bip01 lpauldron" | "bip01 rpauldron"
        ) || (normalized == "bip" && source_by_name.contains_key("bip01"))
        {
            continue;
        }
        let target_name = map.get(&normalized).unwrap_or(&normalized);
        let Some(&target_index) = target_by_name.get(target_name) else {
            continue;
        };
        if target_to_source[target_index]
            .replace(source_index)
            .is_some()
        {
            return Err(ConversionError::InvalidData(format!(
                "ambiguous animation mapping for {}",
                target.bone_names[target_index]
            )));
        }
    }
    let mut channels_by_source = HashMap::new();
    let mut omitted = Vec::new();
    for channel in &clip.channels {
        let Some(&index) = source_by_name.get(&channel.bone_name.to_ascii_lowercase()) else {
            omitted.push(channel.bone_name.clone());
            continue;
        };
        // Gamebryo applies a sequence's controlled blocks in order, so of two for one bone the later one shows.
        channels_by_source.insert(index, (channel, SortedKeys::of(channel)));
    }
    if !target_to_source.iter().flatten().any(|index| {
        let mut ancestor = *index as i32;
        while ancestor >= 0 {
            if channels_by_source.contains_key(&(ancestor as usize)) {
                return true;
            }
            ancestor = source.parent_indices[ancestor as usize];
        }
        false
    }) {
        return Err(ConversionError::InvalidData("weapon animation has no mapped actor channels".into()));
    }
    let source_reference = Pose::from_reference(source.clone()).all_model();
    let target_reference = Pose::from_reference(target.clone()).all_model();
    let mapped_source: HashSet<_> = target_to_source.iter().flatten().copied().collect();
    let source_parents: Vec<_> = (0..source.bone_count())
        .map(|index| {
            let mut parent = source.parent_indices[index];
            while parent >= 0 && !mapped_source.contains(&(parent as usize)) {
                parent = source.parent_indices[parent as usize];
            }
            parent
        })
        .collect();
    let duration = clip.duration / playback_speed;
    let frame_count = super::target_sample_count(duration, sample_rate);
    let mut output = clip.clone();
    output.duration = duration;
    output.float_channels.clear();
    output.channels = target
        .bone_names
        .iter()
        .map(|name| BoneChannel {
            bone_name: name.clone(),
            rotations: Vec::with_capacity(frame_count),
            translations: Vec::with_capacity(frame_count),
            scales: Vec::with_capacity(frame_count),
        })
        .collect();
    for event in &mut output.events {
        event.time /= playback_speed;
    }

    for frame in 0..frame_count {
        let time = if frame_count > 1 {
            duration * frame as f64 / (frame_count - 1) as f64
        } else {
            0.0
        };
        let mut source_local = source.reference_local.clone();
        for (&index, &(channel, sorted)) in &channels_by_source {
            source_local[index] =
                sample_sorted_channel(channel, sorted, &source_local[index], time * playback_speed);
        }
        let source_model = Pose::from_local(source.clone(), source_local.clone()).all_model();
        let mut target_model: Vec<QsTransform> = Vec::with_capacity(target.bone_count());
        for (target_index, source_index) in target_to_source.iter().enumerate() {
            let parent_index = target.parent_indices[target_index];
            let parent = if parent_index < 0 {
                &QsTransform::IDENTITY
            } else {
                &target_model[parent_index as usize]
            };
            let mut local = target.reference_local[target_index].clone();
            if let Some(source_index) = *source_index {
                // Source-bind-relative: absolute source rotations would turn FO4's different bone axes at rest.
                let delta = quat_mul(
                    &source_model[source_index].rotation,
                    &quat_conjugate(&source_reference[source_index].rotation),
                );
                let desired = quat_mul(&delta, &target_reference[target_index].rotation);
                local.rotation =
                    quat_normalize(&quat_mul(&quat_conjugate(&parent.rotation), &desired));
                let source_parent = source_parents[source_index];
                let (animated_parent, reference_parent) = if source_parent < 0 {
                    (&QsTransform::IDENTITY, &QsTransform::IDENTITY)
                } else {
                    (
                        &source_model[source_parent as usize],
                        &source_reference[source_parent as usize],
                    )
                };
                // These first-person nodes have no FO4 counterpart; their motion goes to the next mapped child.
                let animated_translation =
                    relative_translation(&source_model[source_index], animated_parent);
                let reference_translation =
                    relative_translation(&source_reference[source_index], reference_parent);
                let translation_delta = std::array::from_fn(|axis| {
                    (animated_translation[axis] - reference_translation[axis])
                        * animated_parent.scale[axis]
                });
                let model_delta = quat_rotate(&animated_parent.rotation, &translation_delta);
                let local_delta = quat_rotate(&quat_conjugate(&parent.rotation), &model_delta);
                for axis in 0..3 {
                    local.translation[axis] += local_delta[axis] / parent.scale[axis];
                }
                for axis in 0..3 {
                    local.scale[axis] *= source_local[source_index].scale[axis]
                        / source.reference_local[source_index].scale[axis];
                }
            }
            if local
                .translation
                .iter()
                .chain(local.rotation.iter())
                .chain(local.scale.iter())
                .any(|value| !value.is_finite())
            {
                return Err(ConversionError::InvalidData(format!(
                    "nonfinite retargeted pose on {}",
                    target.bone_names[target_index]
                )));
            }
            let channel = &mut output.channels[target_index];
            channel.rotations.push(key(
                time,
                local.rotation.iter().map(|v| *v as f64).collect(),
            ));
            channel.translations.push(key(
                time,
                local.translation.iter().map(|v| *v as f64).collect(),
            ));
            channel
                .scales
                .push(key(time, local.scale.iter().map(|v| *v as f64).collect()));
            target_model.push(QsTransform::compose(parent, &local));
        }
    }
    output.channels = output
        .channels
        .into_iter()
        .zip(target_to_source)
        .filter_map(|(channel, source)| source.map(|_| channel))
        .collect();
    Ok((output, omitted))
}

/// Re-poses both arms with two-bone IK so each hand sits where the source put it relative to an anchor: the camera in
/// first person (see `SourceBones::first_person_top`), the right shoulder in third. The hand keeps its retargeted world rotation.
/// `lead` is the hand (0 right, 1 left) whose shift the other takes because both hold one weapon; `None` frames each on its own.
#[allow(clippy::too_many_arguments)]
pub(super) fn match_source_hands(
    source_clip: &AnimationClip,
    target_clip: &mut AnimationClip,
    source: &PoseSkeleton,
    target: &PoseSkeleton,
    bones: &SourceBones,
    first_person: bool,
    lead: Option<usize>,
    scale: f32,
    playback_speed: f64,
) -> Result<(), ConversionError> {
    let index = |skeleton: &PoseSkeleton, name: &str| {
        skeleton
            .bone_names
            .iter()
            .position(|bone| bone.eq_ignore_ascii_case(name))
            .ok_or_else(|| ConversionError::InvalidData(format!("hand matching requires bone {name}")))
    };
    let (source_anchor, target_anchor) = if first_person {
        (index(source, bones.camera)?, index(target, "Camera")?)
    } else {
        (index(source, bones.upper_arm)?, index(target, "RArm_UpperArm")?)
    };
    let source_hands = [index(source, bones.hands[0])?, index(source, bones.hands[1])?];
    // Scale right/up offsets by the frustum ratio so the hand lands on the source's screen spot.
    let view = FO4_FIRST_PERSON_TOP / bones.first_person_top;
    let reframe = first_person && view != 1.0;
    let source_sorted = sorted_channels(source_clip);
    pin_hands(target_clip, target, |_, time, side, world| {
        let source_pose = sample_pose_sorted(source_clip, &source_sorted, source, time * playback_speed).all_model();
        let offset = |hand: usize| -> [f32; 3] {
            std::array::from_fn(|axis| source_pose[source_hands[hand]].translation[axis] - source_pose[source_anchor].translation[axis])
        };
        // The source rigs' model space is the view's: X right, Y forward, Z up.
        let framed = |offset: [f32; 3]| [view * offset[0], offset[1], view * offset[2]];
        let place = match lead {
            _ if !reframe => offset(side),
            Some(lead) => {
                let (leading, own) = (offset(lead), offset(side));
                let shifted = framed(leading);
                std::array::from_fn(|axis| shifted[axis] + own[axis] - leading[axis])
            }
            None => framed(offset(side)),
        };
        let anchor = &world[target_anchor].translation;
        Some((std::array::from_fn(|axis| anchor[axis] + scale * place[axis]), None))
    })
}

/// Two-bone IK (upper arm, forearm) per frame onto `goal(frame, time, side, world)` (side 0 = right,
/// 1 = left): the wrist position, plus the hand's world rotation when given (else it keeps its own).
pub(super) fn pin_hands(
    target_clip: &mut AnimationClip,
    target: &PoseSkeleton,
    mut goal: impl FnMut(usize, f64, usize, &[QsTransform]) -> Option<([f32; 3], Option<[f32; 4]>)>,
) -> Result<(), ConversionError> {
    let index = |name: &str| {
        target
            .bone_names
            .iter()
            .position(|bone| bone.eq_ignore_ascii_case(name))
            .ok_or_else(|| ConversionError::InvalidData(format!("hand matching requires bone {name}")))
    };
    let mut arms = Vec::new();
    for (side, prefix) in ["R", "L"].into_iter().enumerate() {
        let bones = [
            index(&format!("{prefix}Arm_UpperArm"))?,
            index(&format!("{prefix}Arm_ForeArm1"))?,
            index(&format!("{prefix}Arm_Hand"))?,
        ];
        let channels = bones.map(|bone| {
            target_clip.channels.iter().position(|c| c.bone_name.eq_ignore_ascii_case(&target.bone_names[bone]))
        });
        let [Some(upper), Some(fore), Some(hand)] = channels else { continue };
        arms.push((side, bones, [upper, fore, hand]));
    }
    let frames = arms.first().map_or(0, |(_, _, [_, _, hand])| target_clip.channels[*hand].rotations.len());
    // The loop rewrites key values only, so the flags hold for every frame.
    let sorted = sorted_channels(target_clip);
    for frame in 0..frames {
        let time = target_clip.channels[arms[0].2[2]].rotations[frame].time;
        for &(side, [upper, fore, hand], [upper_channel, fore_channel, hand_channel]) in &arms {
            let pose = sample_pose_sorted(target_clip, &sorted, target, time);
            let world = pose.clone().all_model();
            let Some((goal, hand_rotation)) = goal(frame, time, side, &world) else { continue };
            let (shoulder, elbow, wrist) = (world[upper].translation, world[fore].translation, world[hand].translation);
            let (upper_length, fore_length) = (distance(&shoulder, &elbow), distance(&elbow, &wrist));
            let reach = distance(&shoulder, &goal)
                .clamp((upper_length - fore_length).abs() + 1.0e-3, upper_length + fore_length - 1.0e-3);
            let to_shoulder = sub3(&shoulder, &elbow);
            let to_wrist = sub3(&wrist, &elbow);
            let normal = cross(&to_shoulder, &to_wrist);
            let elbow_turn = if length(&normal) > 1.0e-4 {
                let current = angle_between(&to_shoulder, &to_wrist);
                let wanted = ((upper_length.powi(2) + fore_length.powi(2) - reach.powi(2)) / (2.0 * upper_length * fore_length))
                    .clamp(-1.0, 1.0)
                    .acos();
                havok_native::animation::pose::quat_from_axis_angle(&scale3(&normal, 1.0 / length(&normal)), wanted - current)
            } else {
                QsTransform::IDENTITY.rotation
            };
            let bent_wrist = add3(&elbow, &quat_rotate(&elbow_turn, &to_wrist));
            let swing = rotation_between(&sub3(&bent_wrist, &shoulder), &sub3(&goal, &shoulder));
            let upper_world = quat_normalize(&quat_mul(&swing, &world[upper].rotation));
            let fore_world = quat_normalize(&quat_mul(&swing, &quat_mul(&elbow_turn, &world[fore].rotation)));
            let hand_world = hand_rotation.unwrap_or(world[hand].rotation);
            let parent_rotation = |world: &[QsTransform], bone: usize| world[target.parent_indices[bone] as usize].rotation;
            let mut locals: Vec<QsTransform> = (0..target.bone_count()).map(|bone| pose.local_at(bone).clone()).collect();
            locals[upper].rotation = quat_normalize(&quat_mul(&quat_conjugate(&parent_rotation(&world, upper)), &upper_world));
            locals[fore].rotation = quat_normalize(&quat_mul(&quat_conjugate(&upper_world), &fore_world));
            let posed = Pose::from_local(target.clone(), locals.clone()).all_model();
            locals[hand].rotation = quat_normalize(&quat_mul(&quat_conjugate(&parent_rotation(&posed, hand)), &hand_world));
            for (bone, channel) in [(upper, upper_channel), (fore, fore_channel), (hand, hand_channel)] {
                let keys = &mut target_clip.channels[channel].rotations;
                if keys.len() != frames {
                    return Err(ConversionError::InvalidData("hand matching needs per-frame arm keys".into()));
                }
                keys[frame].value = locals[bone].rotation.iter().map(|&v| f64::from(v)).collect();
            }
        }
    }
    Ok(())
}

/// Returns `target` with each hand turned so its knuckle frame (palm normal, middle knuckle direction) matches the source bind's, as the retarget reference only;
/// otherwise the FO4 hand stays palm up around the gun. `sides` = [(source hand, index, middle, pinky), (target hand, index, middle, pinky)].
pub(super) fn align_hands(target: &PoseSkeleton, source: &PoseSkeleton, sides: &[[[&str; 4]; 2]]) -> PoseSkeleton {
    let frame = |skeleton: &PoseSkeleton, world: &[QsTransform], names: &[&str; 4]| {
        let p = names.map(|name| {
            skeleton.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(name)).map(|b| world[b].translation)
        });
        let [Some(hand), Some(index), Some(middle), Some(pinky)] = p else { return None };
        Some((sub3(&middle, &hand), cross(&sub3(&index, &hand), &sub3(&pinky, &hand))))
    };
    let source_world = Pose::from_reference(source.clone()).all_model();
    let target_world = Pose::from_reference(target.clone()).all_model();
    let mut out = target.clone();
    for [source_names, target_names] in sides {
        let (Some((source_axis, source_normal)), Some((target_axis, target_normal)), Some(hand)) = (
            frame(source, &source_world, source_names),
            frame(target, &target_world, target_names),
            target.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(target_names[0])),
        ) else {
            continue;
        };
        let swing = rotation_between(&target_axis, &source_axis);
        let axis = scale3(&source_axis, 1.0 / length(&source_axis));
        let flat = |v: [f32; 3]| sub3(&v, &scale3(&axis, v.iter().zip(&axis).map(|(a, b)| a * b).sum::<f32>()));
        let twist = rotation_between(&flat(quat_rotate(&swing, &target_normal)), &flat(source_normal));
        let world = quat_normalize(&quat_mul(&quat_mul(&twist, &swing), &target_world[hand].rotation));
        let parent = target.parent_indices[hand];
        let parent_world = if parent < 0 { [0.0, 0.0, 0.0, 1.0] } else { target_world[parent as usize].rotation };
        out.reference_local[hand].rotation = quat_normalize(&quat_mul(&quat_conjugate(&parent_world), &world));
    }
    out
}

pub(super) const LEGACY_HANDS: [[[&str; 4]; 2]; 2] = [
    [
        ["Bip01 R Hand", "Bip01 R Finger1", "Bip01 R Finger2", "Bip01 R Finger4"],
        ["RArm_Hand", "RArm_Finger21", "RArm_Finger31", "RArm_Finger51"],
    ],
    [
        ["Bip01 L Hand", "Bip01 L Finger1", "Bip01 L Finger2", "Bip01 L Finger4"],
        ["LArm_Hand", "LArm_Finger21", "LArm_Finger31", "LArm_Finger51"],
    ],
];

pub(crate) struct SourceBones {
    pub camera: &'static str,
    pub upper_arm: &'static str,
    pub hands: [&'static str; 2],
    pub head: &'static str,
    pub knuckles: [[[&'static str; 4]; 2]; 2],
    /// tan of half the vertical FOV the source framed its arms for.
    pub first_person_top: f32,
}

const TAN_40_DEG: f32 = 0.839_099_6;

/// FO4 draws first person at fDefault1stPersonFOV 80 as horizontal: the frustum top is tan(FOV / 2) x 0.5625 at any aspect.
pub(super) const FO4_FIRST_PERSON_TOP: f32 = 0.5625 * TAN_40_DEG;

pub(super) const FNV_BONES: SourceBones = SourceBones {
    camera: "Camera1st",
    upper_arm: "Bip01 R UpperArm",
    hands: ["Bip01 R Hand", "Bip01 L Hand"],
    head: "Bip01 Head",
    knuckles: LEGACY_HANDS,
    // Not measured for FNV/FO3 or Oblivion: their holds keep the source's offsets from the camera.
    first_person_top: FO4_FIRST_PERSON_TOP,
};

/// Oblivion's Bip01 rig names its bones as FNV's does; its first-person camera is `Camera01`.
pub(super) const OBLIVION_BONES: SourceBones = SourceBones { camera: "Camera01", ..FNV_BONES };

pub(super) const SKYRIM_BONES: SourceBones = SourceBones {
    camera: "Camera1st [Cam1]",
    upper_arm: "NPC R UpperArm [RUar]",
    hands: ["NPC R Hand [RHnd]", "NPC L Hand [LHnd]"],
    head: "NPC Head [Head]",
    knuckles: [
        [
            ["NPC R Hand [RHnd]", "NPC R Finger10 [RF10]", "NPC R Finger20 [RF20]", "NPC R Finger40 [RF40]"],
            ["RArm_Hand", "RArm_Finger21", "RArm_Finger31", "RArm_Finger51"],
        ],
        [
            ["NPC L Hand [LHnd]", "NPC L Finger10 [LF10]", "NPC L Finger20 [LF20]", "NPC L Finger40 [LF40]"],
            ["LArm_Hand", "LArm_Finger21", "LArm_Finger31", "LArm_Finger51"],
        ],
    ],
    // Skyrim uses FOV 80 as Hor+ from 4:3 (sides scale by aspect x 0.75): a third more view above and below than FO4.
    first_person_top: 0.75 * TAN_40_DEG,
};

/// The retarget reference every weapon clip of one rig pair converts against: FO4's bind with hands and fingers matched to the
/// source bind, and in third person (`rest` = source idle, FO4 idle, model space) the collarbones rested on FO4's idle.
pub(super) fn weapon_retarget_reference(
    target: &PoseSkeleton,
    source: &PoseSkeleton,
    bone_map: &HashMap<String, String>,
    bones: &SourceBones,
    rest: Option<(&[QsTransform], &[QsTransform])>,
) -> PoseSkeleton {
    let fingers = straighten_fingers(&align_hands(target, source, &bones.knuckles), source, bone_map);
    match rest {
        Some((source_idle, rest)) => rest_collarbones(&fingers, source, source_idle, rest, bone_map),
        None => fingers,
    }
}

/// FO4's bind hand is a loose fist and FNV's is flat, so the retarget would close FNV grips too far through the handle.
/// Returns `target` with each mapped finger joint swung (minimal swing, FO4's roll kept) onto the source bind's direction.
pub(super) fn straighten_fingers(
    target: &PoseSkeleton,
    source: &PoseSkeleton,
    bone_map: &HashMap<String, String>,
) -> PoseSkeleton {
    let source_model = Pose::from_reference(source.clone()).all_model();
    let source_of = |target_bone: usize| {
        let name = &target.bone_names[target_bone];
        bone_map
            .iter()
            .find(|(_, mapped)| mapped.eq_ignore_ascii_case(name))
            .and_then(|(from, _)| source.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(from)))
    };
    let unit = |v: [f32; 3]| scale3(&v, 1.0 / length(&v).max(1.0e-6));
    let mut out = target.clone();
    let mut world: Vec<QsTransform> = Vec::with_capacity(target.bone_count());
    for bone in 0..target.bone_count() {
        let parent = target.parent_indices[bone];
        let parent_world = if parent < 0 { QsTransform::IDENTITY } else { world[parent as usize].clone() };
        if target.bone_names[bone].to_ascii_lowercase().contains("finger") {
            if let Some(source_bone) = source_of(bone) {
                let current = QsTransform::compose(&parent_world, &out.reference_local[bone]);
                // A bone's length axis: toward its mapped child, or for a tip its own offset from its parent.
                let child = (bone + 1..target.bone_count())
                    .find(|&c| target.parent_indices[c] == bone as i32)
                    .and_then(|c| source_of(c).map(|s| (c, s)));
                let (target_dir, source_dir) = match child {
                    Some((child, source_child)) => (
                        quat_rotate(&current.rotation, &target.reference_local[child].translation),
                        sub3(&source_model[source_child].translation, &source_model[source_bone].translation),
                    ),
                    None => (
                        quat_rotate(&current.rotation, &unit(target.reference_local[bone].translation)),
                        quat_rotate(
                            &source_model[source_bone].rotation,
                            &unit(source.reference_local[source_bone].translation),
                        ),
                    ),
                };
                let turned = quat_normalize(&quat_mul(&rotation_between(&target_dir, &source_dir), &current.rotation));
                out.reference_local[bone].rotation =
                    quat_normalize(&quat_mul(&quat_conjugate(&parent_world.rotation), &turned));
            }
        }
        world.push(QsTransform::compose(&parent_world, &out.reference_local[bone]));
    }
    out
}

/// The retarget stacked FNV's collarbone drop on FO4's sloped bind and sagged 3P shoulders. Returns `reference` with each collarbone turned so the source idle
/// (`source_idle`) lands on `rest` (a vanilla FO4 idle), children's world rotations kept. Retarget reference only, so FNV's shoulder motion stays relative.
pub(super) fn rest_collarbones(
    reference: &PoseSkeleton,
    source: &PoseSkeleton,
    source_idle: &[QsTransform],
    rest: &[QsTransform],
    bone_map: &HashMap<String, String>,
) -> PoseSkeleton {
    let source_bind = Pose::from_reference(source.clone()).all_model();
    let old_world = Pose::from_reference(reference.clone()).all_model();
    let mut out = reference.clone();
    for (from, to) in bone_map {
        // Pauldrons map onto the collarbones too, but the retarget skips them.
        if !to.to_ascii_lowercase().ends_with("_collarbone") || !from.to_ascii_lowercase().contains("clavicle") {
            continue;
        }
        let (Some(s), Some(t)) = (
            source.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(from)),
            reference.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(to)),
        ) else {
            continue;
        };
        let idle_turn = quat_mul(&source_idle[s].rotation, &quat_conjugate(&source_bind[s].rotation));
        let world = quat_normalize(&quat_mul(&quat_conjugate(&idle_turn), &rest[t].rotation));
        let parent = reference.parent_indices[t];
        let parent_world = if parent < 0 { [0.0, 0.0, 0.0, 1.0] } else { old_world[parent as usize].rotation };
        out.reference_local[t].rotation = quat_normalize(&quat_mul(&quat_conjugate(&parent_world), &world));
        for child in 0..reference.bone_count() {
            if reference.parent_indices[child] == t as i32 {
                out.reference_local[child].rotation =
                    quat_normalize(&quat_mul(&quat_conjugate(&world), &old_world[child].rotation));
            }
        }
    }
    out
}

fn sub3(a: &[f32; 3], b: &[f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

fn add3(a: &[f32; 3], b: &[f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| a[axis] + b[axis])
}

fn scale3(a: &[f32; 3], s: f32) -> [f32; 3] {
    a.map(|v| v * s)
}

fn cross(a: &[f32; 3], b: &[f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn length(a: &[f32; 3]) -> f32 {
    a.iter().map(|v| v * v).sum::<f32>().sqrt()
}

fn distance(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    length(&sub3(a, b))
}

fn angle_between(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    (a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>() / (length(a) * length(b))).clamp(-1.0, 1.0).acos()
}

fn rotation_between(from: &[f32; 3], to: &[f32; 3]) -> [f32; 4] {
    let axis = cross(from, to);
    if length(&axis) < 1.0e-6 {
        return QsTransform::IDENTITY.rotation;
    }
    havok_native::animation::pose::quat_from_axis_angle(&scale3(&axis, 1.0 / length(&axis)), angle_between(from, to))
}

/// Moves Pelvis's local rotation into COM and counter-rotates COM's other children, so every world transform is unchanged.
/// FNV's COM source never rotates, which left the hip turn in Pelvis; the engine blends weapon layers in local space and bent bodies backward.
pub(super) fn fold_pelvis_into_com(clip: &mut AnimationClip, target: &PoseSkeleton) -> Result<(), ConversionError> {
    let index = |name: &str| target.bone_names.iter().position(|bone| bone == name);
    let channel = |clip: &AnimationClip, name: &str| clip.channels.iter().position(|c| c.bone_name == name);
    let (Some(com), Some(pelvis_bone)) = (index("COM"), index("Pelvis")) else {
        return Ok(());
    };
    let (Some(com_channel), Some(pelvis_channel)) = (channel(clip, "COM"), channel(clip, "Pelvis")) else {
        return Ok(());
    };
    let mut siblings = Vec::new();
    for (bone, name) in target.bone_names.iter().enumerate() {
        if target.parent_indices[bone] == com as i32 && bone != pelvis_bone {
            // An untracked sibling would hold its bind under the turned COM and move in world.
            let Some(sibling) = channel(clip, name) else { return Ok(()) };
            siblings.push(sibling);
        }
    }
    let frames = clip.channels[pelvis_channel].rotations.len();
    if [com_channel, pelvis_channel].iter().chain(&siblings).any(|&c| {
        clip.channels[c].rotations.len() != frames || clip.channels[c].translations.len() != frames
    }) {
        return Err(ConversionError::InvalidData("COM fold needs per-frame COM, Pelvis and sibling keys".into()));
    }
    let quat = |values: &[f64]| -> [f32; 4] { std::array::from_fn(|axis| values[axis] as f32) };
    let store = |values: &mut Vec<f64>, q: &[f32]| *values = q.iter().map(|&v| f64::from(v)).collect();
    for frame in 0..frames {
        let turn = quat_normalize(&quat(&clip.channels[pelvis_channel].rotations[frame].value));
        let inverse = quat_conjugate(&turn);
        let com_rotation = quat(&clip.channels[com_channel].rotations[frame].value);
        store(&mut clip.channels[com_channel].rotations[frame].value, &quat_normalize(&quat_mul(&com_rotation, &turn)));
        store(&mut clip.channels[pelvis_channel].rotations[frame].value, &[0.0, 0.0, 0.0, 1.0]);
        for &c in std::iter::once(&pelvis_channel).chain(&siblings) {
            let translation = quat(&[clip.channels[c].translations[frame].value.as_slice(), &[0.0]].concat());
            let moved = quat_rotate(&inverse, &[translation[0], translation[1], translation[2]]);
            store(&mut clip.channels[c].translations[frame].value, &moved);
            if c != pelvis_channel {
                let rotation = quat(&clip.channels[c].rotations[frame].value);
                store(&mut clip.channels[c].rotations[frame].value, &quat_normalize(&quat_mul(&inverse, &rotation)));
            }
        }
    }
    Ok(())
}

fn relative_translation(child: &QsTransform, parent: &QsTransform) -> [f32; 3] {
    let difference = std::array::from_fn(|axis| child.translation[axis] - parent.translation[axis]);
    let rotated = quat_rotate(&quat_conjugate(&parent.rotation), &difference);
    std::array::from_fn(|axis| rotated[axis] / parent.scale[axis])
}

fn key(time: f64, value: Vec<f64>) -> AnimationKeyframe {
    AnimationKeyframe {
        time,
        value,
        interpolation: Interpolation::Linear,
    }
}

pub(super) fn sample_channel(
    channel: &BoneChannel,
    reference: &QsTransform,
    time: f64,
) -> QsTransform {
    sample_sorted_channel(channel, SortedKeys::default(), reference, time)
}

fn sample_sorted_channel(
    channel: &BoneChannel,
    sorted: SortedKeys,
    reference: &QsTransform,
    time: f64,
) -> QsTransform {
    let mut pose = reference.clone();
    if !channel.translations.is_empty() {
        let (x, y, z) = super::sample_translation(keys_from(&channel.translations, time, sorted.translations), time);
        pose.translation = [x as f32, y as f32, z as f32];
    }
    if !channel.rotations.is_empty() {
        let (x, y, z, w) = super::sample_rotation(keys_from(&channel.rotations, time, sorted.rotations), time);
        pose.rotation = [x as f32, y as f32, z as f32, w as f32];
    }
    if !channel.scales.is_empty() {
        pose.scale = super::sample_scale_axes(keys_from(&channel.scales, time, sorted.scales), time).map(|value| value as f32);
    }
    pose
}

pub(super) fn preserve_weapon_attachments(
    source_clip: &AnimationClip,
    target_clip: &mut AnimationClip,
    source: &PoseSkeleton,
    target: &PoseSkeleton,
    bindings: &[(&str, &str, &str, &str)],
    sample_rate: f64,
) -> Result<(), ConversionError> {
    let bone = |skeleton: &PoseSkeleton, name: &str| {
        skeleton
            .bone_names
            .iter()
            .position(|bone| bone == name)
            .ok_or_else(|| ConversionError::InvalidData(format!("weapon requires attachment bone {name}")))
    };
    let mut attachments = Vec::new();
    for &(source_name, target_name, source_hand, target_hand) in bindings {
        let target_index = bone(target, target_name)?;
        let parent = usize::try_from(target.parent_indices[target_index])
            .map_err(|_| ConversionError::InvalidData(format!("weapon attachment {target_name} has no parent")))?;
        let channel = target_clip
            .channels
            .iter()
            .position(|channel| channel.bone_name == target_name)
            .ok_or_else(|| ConversionError::InvalidData(format!("weapon has no {target_name} output track")))?;
        attachments.push((
            bone(source, source_name)?,
            channel,
            parent,
            bone(source, source_hand)?,
            bone(target, target_hand)?,
        ));
    }
    let samples = super::target_sample_count(target_clip.duration, sample_rate);
    for frame in 0..samples {
        let time = if samples > 1 {
            target_clip.duration * frame as f64 / (samples - 1) as f64
        } else {
            0.0
        };
        let source_pose = sample_pose(source_clip, source, time).all_model();
        let target_pose = sample_pose(target_clip, target, time).all_model();
        for &(source_bone, channel, parent, source_hand, target_hand) in &attachments {
            let attachment = &source_pose[source_bone];
            let parent = &target_pose[parent];
            // Source-owned weapon geometry retains its original attachment axes.
            let position = std::array::from_fn(|axis| {
                target_pose[target_hand].translation[axis] + attachment.translation[axis]
                    - source_pose[source_hand].translation[axis]
                    - parent.translation[axis]
            });
            let translation = quat_rotate(&quat_conjugate(&parent.rotation), &position);
            let rotation = quat_normalize(&quat_mul(
                &quat_conjugate(&parent.rotation),
                &attachment.rotation,
            ));
            let track = &mut target_clip.channels[channel];
            for axis in 0..3 {
                track.translations[frame].value[axis] =
                    (translation[axis] / parent.scale[axis]) as f64;
                track.scales[frame].value[axis] =
                    (attachment.scale[axis] / parent.scale[axis]) as f64;
            }
            track.rotations[frame].value = rotation.into_iter().map(f64::from).collect();
        }
    }
    Ok(())
}

/// Writes the target weapon bone so the converted weapon lands where the source weapon was: world rotation = source weapon world
/// rotation * inv(`basis`) (`basis` is the rotation the weapon NIF conversion put under the NIF root), position = target hand +
/// `scale` * (source weapon - source hand). `target_clip` is `source_clip` retargeted at `playback_speed`.
#[allow(clippy::too_many_arguments)]
pub(super) fn place_source_weapon(
    source_clip: &AnimationClip,
    target_clip: &mut AnimationClip,
    source: &PoseSkeleton,
    target: &PoseSkeleton,
    bones: [&str; 4],
    basis: [f32; 4],
    scale: f32,
    playback_speed: f64,
) -> Result<(), ConversionError> {
    let [source_weapon, target_weapon, source_hand, target_hand] = bones;
    let index = |skeleton: &PoseSkeleton, name: &str| {
        skeleton
            .bone_names
            .iter()
            .position(|bone| bone.eq_ignore_ascii_case(name))
            .ok_or_else(|| ConversionError::InvalidData(format!("weapon requires bone {name}")))
    };
    let (sw, tw, sh, th) = (
        index(source, source_weapon)?,
        index(target, target_weapon)?,
        index(source, source_hand)?,
        index(target, target_hand)?,
    );
    let parent = usize::try_from(target.parent_indices[tw])
        .map_err(|_| ConversionError::InvalidData(format!("{target_weapon} has no parent")))?;
    let channel = target_clip
        .channels
        .iter()
        .position(|channel| channel.bone_name.eq_ignore_ascii_case(target_weapon))
        .ok_or_else(|| ConversionError::InvalidData(format!("weapon has no {target_weapon} output track")))?;
    let inverse_basis = quat_conjugate(&basis);
    // The loop rewrites key values only, so the flags hold for every frame.
    let (source_sorted, target_sorted) = (sorted_channels(source_clip), sorted_channels(target_clip));
    for frame in 0..target_clip.channels[channel].rotations.len() {
        let time = target_clip.channels[channel].rotations[frame].time;
        let source_pose = sample_pose_sorted(source_clip, &source_sorted, source, time * playback_speed).all_model();
        let target_pose = sample_pose_sorted(target_clip, &target_sorted, target, time).all_model();
        let parent = &target_pose[parent];
        let position: [f32; 3] = std::array::from_fn(|axis| {
            target_pose[th].translation[axis]
                + scale * (source_pose[sw].translation[axis] - source_pose[sh].translation[axis])
                - parent.translation[axis]
        });
        let translation = quat_rotate(&quat_conjugate(&parent.rotation), &position);
        let rotation = quat_normalize(&quat_mul(
            &quat_conjugate(&parent.rotation),
            &quat_mul(&source_pose[sw].rotation, &inverse_basis),
        ));
        let track = &mut target_clip.channels[channel];
        for axis in 0..3 {
            track.translations[frame].value[axis] = f64::from(translation[axis] / parent.scale[axis]);
        }
        track.rotations[frame].value = rotation.into_iter().map(f64::from).collect();
    }
    Ok(())
}

pub(super) type Rigid = ([f32; 4], [f32; 3]);

pub(super) fn rigid_mul(a: &Rigid, b: &Rigid) -> Rigid {
    let t = quat_rotate(&a.0, &b.1);
    (quat_normalize(&quat_mul(&a.0, &b.0)), [a.1[0] + t[0], a.1[1] + t[1], a.1[2] + t[2]])
}

pub(super) fn rigid_inverse(a: &Rigid) -> Rigid {
    let rotation = quat_conjugate(&a.0);
    let t = quat_rotate(&rotation, &a.1);
    (rotation, [-t[0], -t[1], -t[2]])
}

/// A sighted FO4 weapon's axes in the 1P camera's (x right, y up, z back), as FO4's and FNV's aimed holds
/// key them: the weapon's x right, its barrel (y) down the camera's axis, its z up.
const SIGHTED_WEAPON_IN_CAMERA: [f32; 4] = [-std::f32::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2];

/// The camera-space move that puts `clip`'s weapon, at its first frame, on the camera's axis: level, the barrel
/// straight ahead and centred, at the hold's own height and distance. None when it is within 1 unit and 1 deg.
pub(super) fn sight_alignment(clip: &AnimationClip, target: &PoseSkeleton) -> Option<Rigid> {
    let (rotation, position) = weapon_in_camera(clip, target)?;
    let turn = quat_normalize(&quat_mul(&SIGHTED_WEAPON_IN_CAMERA, &quat_conjugate(&rotation)));
    let degrees = 2.0 * turn[3].abs().min(1.0).acos().to_degrees();
    if position[0].abs() < 1.0 && degrees < 1.0 {
        return None;
    }
    let turned = quat_rotate(&turn, &position);
    Some((turn, [-turned[0], position[1] - turned[1], position[2] - turned[2]]))
}

pub(super) fn weapon_in_camera(clip: &AnimationClip, target: &PoseSkeleton) -> Option<Rigid> {
    let index = |name: &str| target.bone_names.iter().position(|bone| bone == name);
    let (camera, weapon) = (index("Camera")?, index("Weapon")?);
    let mut pose = sample_pose(clip, target, 0.0);
    let (camera, weapon) = (pose.model_at(camera), pose.model_at(weapon));
    Some(rigid_mul(&rigid_inverse(&(camera.rotation, camera.translation)), &(weapon.rotation, weapon.translation)))
}

/// Moves everything under COM (both arms and the weapon) by `correction` in the camera's space at every frame,
/// so the hold changes by the same amount against a camera that moves. COM is rekeyed at 30 fps.
pub(super) fn move_rig_in_camera_space(clip: &mut AnimationClip, target: &PoseSkeleton, correction: &Rigid) -> Result<(), ConversionError> {
    let index = |name: &str| target.bone_names.iter().position(|bone| bone == name);
    let (Some(camera), Some(com)) = (index("Camera"), index("COM")) else {
        return Err(ConversionError::InvalidData("moving a 1P hold needs Camera and COM bones".into()));
    };
    let parent = usize::try_from(target.parent_indices[com]).ok();
    let sorted = sorted_channels(clip);
    let rigid = |transform: QsTransform| (transform.rotation, transform.translation);
    let frames = (clip.duration * 30.0).round() as usize;
    let (mut rotations, mut translations) = (Vec::with_capacity(frames + 1), Vec::with_capacity(frames + 1));
    for frame in 0..=frames {
        let time = (frame as f64 / 30.0).min(clip.duration);
        let mut pose = sample_pose_sorted(clip, &sorted, target, time);
        let camera = rigid(pose.model_at(camera));
        let parent = parent.map_or((QsTransform::IDENTITY.rotation, [0.0; 3]), |parent| rigid(pose.model_at(parent)));
        let moved = rigid_mul(&rigid_mul(&rigid_mul(&camera, correction), &rigid_inverse(&camera)), &rigid(pose.model_at(com)));
        let (rotation, translation) = rigid_mul(&rigid_inverse(&parent), &moved);
        rotations.push(key(time, rotation.iter().map(|&v| f64::from(v)).collect()));
        translations.push(key(time, translation.iter().map(|&v| f64::from(v)).collect()));
    }
    match clip.channels.iter_mut().find(|channel| channel.bone_name == target.bone_names[com]) {
        Some(channel) => (channel.rotations, channel.translations) = (rotations, translations),
        None => clip.channels.push(BoneChannel { bone_name: target.bone_names[com].clone(), rotations, translations, scales: vec![] }),
    }
    Ok(())
}

/// Holds the 1P `Camera` bone at its bind place and moves everything under COM by the opposite at every frame, so the arms and weapon
/// keep their place in view. FO4's own 1P clips never move the camera; FNV's fire kicks it forward. The camera's turn is kept.
pub(super) fn steady_first_person_camera(clip: &mut AnimationClip, target: &PoseSkeleton) -> Result<(), ConversionError> {
    let index = |name: &str| target.bone_names.iter().position(|bone| bone == name);
    let (Some(camera), Some(com)) = (index("Camera"), index("COM")) else {
        return Err(ConversionError::InvalidData("steadying a 1P camera needs Camera and COM bones".into()));
    };
    let bind = Pose::from_reference(target.clone()).all_model()[camera].translation;
    let parents = [camera, com].map(|bone| usize::try_from(target.parent_indices[bone]).ok());
    let sorted = sorted_channels(clip);
    let rigid = |transform: QsTransform| (transform.rotation, transform.translation);
    let frames = (clip.duration * 30.0).round() as usize;
    let mut keyed: [(Vec<AnimationKeyframe>, Vec<AnimationKeyframe>); 2] = Default::default();
    let mut moved = false;
    for frame in 0..=frames {
        let time = (frame as f64 / 30.0).min(clip.duration);
        let mut pose = sample_pose_sorted(clip, &sorted, target, time);
        let at = pose.model_at(camera).translation;
        let drift: [f32; 3] = std::array::from_fn(|axis| at[axis] - bind[axis]);
        moved |= drift.iter().any(|value| value.abs() > 0.01);
        for (slot, bone) in [camera, com].into_iter().enumerate() {
            let (rotation, translation) = rigid(pose.model_at(bone));
            let steadied = (rotation, std::array::from_fn(|axis| translation[axis] - drift[axis]));
            let parent = parents[slot].map_or((QsTransform::IDENTITY.rotation, [0.0; 3]), |parent| rigid(pose.model_at(parent)));
            let (rotation, translation) = rigid_mul(&rigid_inverse(&parent), &steadied);
            keyed[slot].0.push(key(time, rotation.iter().map(|&v| f64::from(v)).collect()));
            keyed[slot].1.push(key(time, translation.iter().map(|&v| f64::from(v)).collect()));
        }
    }
    if !moved {
        return Ok(());
    }
    for (bone, (rotations, translations)) in [camera, com].into_iter().zip(keyed) {
        match clip.channels.iter_mut().find(|channel| channel.bone_name == target.bone_names[bone]) {
            Some(channel) => (channel.rotations, channel.translations) = (rotations, translations),
            None => clip.channels.push(BoneChannel { bone_name: target.bone_names[bone].clone(), rotations, translations, scales: vec![] }),
        }
    }
    Ok(())
}

/// The `bone` channel's local transform at each of its rotation keys (translation keys share them).
pub(super) fn channel_locals(clip: &AnimationClip, bone: &str) -> Option<Vec<Rigid>> {
    let channel = clip.channels.iter().find(|channel| channel.bone_name.eq_ignore_ascii_case(bone))?;
    let value = |key: &AnimationKeyframe, len| (0..len).map(|i| key.value[i] as f32).collect::<Vec<_>>();
    channel
        .rotations
        .iter()
        .zip(&channel.translations)
        .map(|(r, t)| {
            let (r, t) = (value(r, 4), value(t, 3));
            Some(([r[0], r[1], r[2], r[3]], [t[0], t[1], t[2]]))
        })
        .collect()
}

/// Post-multiplies every key of the `bone` channel (`Weapon`, `WeaponLeft`) by `inverse_grip`: the converted weapon NIF carries the grip under its root.
pub(super) fn reparent_weapon_grip(clip: &mut AnimationClip, bone: &str, inverse_grip: &Rigid) -> Result<(), ConversionError> {
    let locals = channel_locals(clip, bone)
        .ok_or_else(|| ConversionError::InvalidData(format!("weapon clip has no keyed {bone} track")))?;
    let channel = clip.channels.iter_mut().find(|channel| channel.bone_name.eq_ignore_ascii_case(bone)).unwrap();
    for (frame, local) in locals.iter().enumerate() {
        let (rotation, translation) = rigid_mul(local, inverse_grip);
        channel.rotations[frame].value = rotation.iter().map(|v| f64::from(*v)).collect();
        channel.translations[frame].value = translation.iter().map(|v| f64::from(*v)).collect();
    }
    Ok(())
}

/// Whether the source holds every forearm twist bone of `side` unturned through the whole clip, as most FNV/FO3 idles do.
fn forearm_twist_unkeyed(source_clip: &AnimationClip, bone_map: &HashMap<String, String>, side: &str) -> bool {
    let twists: Vec<_> = bone_map
        .iter()
        .filter(|(_, target)| ["ForeArm2", "ForeArm3"].iter().any(|bone| target.eq_ignore_ascii_case(&format!("{side}Arm_{bone}"))))
        .map(|(source, _)| source_clip.channels.iter().find(|c| c.bone_name.eq_ignore_ascii_case(source)))
        .collect();
    !twists.is_empty() && twists.iter().all(|c| c.is_some_and(|c| !c.rotations.is_empty() && c.rotations.iter().all(|key| key.value[3].abs() > 0.99999)))
}

/// Gives the hand's roll to the forearm where the source left its twist bones still. Run before `pair_forearm_twist`.
pub(super) fn share_unkeyed_forearm_roll(source_clip: &AnimationClip, clip: &mut AnimationClip, target: &PoseSkeleton, bone_map: &HashMap<String, String>) {
    for side in ["L", "R"] {
        if forearm_twist_unkeyed(source_clip, bone_map, side) {
            lift_forearm_roll(clip, target, side);
        }
    }
}

/// FO4's own clips split the forearm roll a third each between `ForeArm2`, `ForeArm3` and the hand; left all in the hand, it wrings the wrist. This lifts two thirds
/// of the hand's roll from its bind onto `ForeArm2` for `pair_forearm_twist` to share with `ForeArm3`. The bind's own 90 deg roll from `ForeArm3` stays, or the wrist skin wrings.
pub(super) fn lift_forearm_roll(clip: &mut AnimationClip, target: &PoseSkeleton, side: &str) {
    let position = |clip: &AnimationClip, name: &str| clip.channels.iter().position(|c| c.bone_name.eq_ignore_ascii_case(name));
    let bone = |name: &str| target.bone_names.iter().position(|b| b.eq_ignore_ascii_case(name));
    let quat = |key: &AnimationKeyframe| [key.value[0] as f32, key.value[1] as f32, key.value[2] as f32, key.value[3] as f32];
    let Some(hand) = position(clip, &format!("{side}Arm_Hand")) else { return };
    let (Some(f2_bone), Some(hand_bone)) = (bone(&format!("{side}Arm_ForeArm2")), bone(&format!("{side}Arm_Hand"))) else { return };
    let bind = quat_conjugate(&target.reference_local[hand_bone].rotation);
    let frames = clip.channels[hand].rotations.len();
    let f2_name = target.bone_names[f2_bone].clone();
    let f2_old: Vec<[f32; 4]> = match position(clip, &f2_name) {
        Some(f2) if clip.channels[f2].rotations.len() == frames => clip.channels[f2].rotations.iter().map(quat).collect(),
        _ => vec![[0.0, 0.0, 0.0, 1.0]; frames],
    };
    let mut rolls = Vec::with_capacity(frames);
    for frame in 0..frames {
        let h = quat_mul(&f2_old[frame], &quat(&clip.channels[hand].rotations[frame]));
        let from_bind = quat_mul(&h, &bind);
        let sign = from_bind[3].signum();
        let half_angle = 2.0 / 3.0 * (sign * from_bind[0]).atan2(sign * from_bind[3]);
        let twist = [half_angle.sin(), 0.0, 0.0, half_angle.cos()];
        let rest = quat_normalize(&quat_mul(&quat_conjugate(&twist), &h));
        clip.channels[hand].rotations[frame].value = rest.iter().map(|v| f64::from(*v)).collect();
        rolls.push(key(clip.channels[hand].rotations[frame].time, twist.iter().map(|v| f64::from(*v)).collect()));
    }
    clip.channels.retain(|c| !c.bone_name.eq_ignore_ascii_case(&f2_name));
    let translation = target.reference_local[f2_bone].translation.iter().map(|v| f64::from(*v)).collect();
    clip.channels.push(BoneChannel { bone_name: f2_name, rotations: rolls, translations: vec![key(0.0, translation)], scales: Vec::new() });
}

/// FO4's own clips key the two in-chain forearm twist bones alike (a pure roll, ForeArm2 = ForeArm3) and the upper-arm twist helpers near rest; the FNV twist helpers carried
/// swing and the whole roll onto one bone, bending wrists and arms. Skyrim has two of them, one per FO4 twist bone. The hand keeps its world turn. Run before `match_source_hands`.
pub(super) fn pair_forearm_twist(clip: &mut AnimationClip, target: &PoseSkeleton) -> Result<(), ConversionError> {
    let position = |clip: &AnimationClip, name: &str| clip.channels.iter().position(|c| c.bone_name.eq_ignore_ascii_case(name));
    let quat = |key: &AnimationKeyframe| [key.value[0] as f32, key.value[1] as f32, key.value[2] as f32, key.value[3] as f32];
    for side in ["L", "R"] {
        clip.channels.retain(|c| !c.bone_name.eq_ignore_ascii_case(&format!("{side}Arm_UpperTwist1"))
            && !c.bone_name.eq_ignore_ascii_case(&format!("{side}Arm_UpperTwist2")));
        let (f2_name, f3_name) = (format!("{side}Arm_ForeArm2"), format!("{side}Arm_ForeArm3"));
        let (Some(f2), Some(hand)) = (position(clip, &f2_name), position(clip, &format!("{side}Arm_Hand"))) else { continue };
        let Some(f3_bone) = target.bone_names.iter().position(|b| b.eq_ignore_ascii_case(&f3_name)) else { continue };
        let f3_reference = &target.reference_local[f3_bone];
        let frames = clip.channels[f2].rotations.len();
        if clip.channels[hand].rotations.len() != frames {
            return Err(ConversionError::InvalidData(format!("{f2_name} and its hand are keyed at different frames")));
        }
        let f3_old: Vec<[f32; 4]> = match position(clip, &f3_name) {
            Some(f3) if clip.channels[f3].rotations.len() == frames => clip.channels[f3].rotations.iter().map(quat).collect(),
            _ => vec![f3_reference.rotation; frames],
        };
        let mut halves = Vec::with_capacity(frames);
        let mut roll = 0.0f32;
        for frame in 0..frames {
            let old = quat_mul(&quat(&clip.channels[f2].rotations[frame]), &f3_old[frame]);
            // A quaternion and its negative are one rotation but read a full turn apart, which would put half a turn on each twist
            // bone and pinch the forearm to a thread: take the turn nearest the last frame's.
            let read = 2.0 * old[0].atan2(old[3]);
            roll = read - std::f32::consts::TAU * ((read - roll) / std::f32::consts::TAU).round();
            let half = [(roll / 4.0).sin(), 0.0, 0.0, (roll / 4.0).cos()];
            let chain = quat_mul(&old, &quat(&clip.channels[hand].rotations[frame]));
            let hand_local = quat_normalize(&quat_mul(&quat_conjugate(&quat_mul(&half, &half)), &chain));
            clip.channels[hand].rotations[frame].value = hand_local.iter().map(|v| f64::from(*v)).collect();
            clip.channels[f2].rotations[frame].value = half.iter().map(|v| f64::from(*v)).collect();
            halves.push(key(clip.channels[f2].rotations[frame].time, half.iter().map(|v| f64::from(*v)).collect()));
        }
        clip.channels.retain(|c| !c.bone_name.eq_ignore_ascii_case(&f3_name));
        clip.channels.push(BoneChannel {
            bone_name: target.bone_names[f3_bone].clone(),
            rotations: halves,
            translations: vec![key(0.0, f3_reference.translation.iter().map(|v| f64::from(*v)).collect())],
            scales: vec![],
        });
    }
    Ok(())
}

pub(super) fn sample_pose(clip: &AnimationClip, skeleton: &PoseSkeleton, time: f64) -> Pose {
    sample_pose_sorted(clip, &[], skeleton, time)
}

/// `SortedKeys` per channel of `clip`, for `sample_pose_sorted` in a per-frame loop (sorting once avoids rescanning); valid while the clip keeps its channels and keys.
pub(super) fn sorted_channels(clip: &AnimationClip) -> Vec<SortedKeys> {
    clip.channels.iter().map(SortedKeys::of).collect()
}

/// `sample_pose` with `sorted` from `sorted_channels(clip)`. A channel `sorted` does not cover is scanned.
pub(super) fn sample_pose_sorted(clip: &AnimationClip, sorted: &[SortedKeys], skeleton: &PoseSkeleton, time: f64) -> Pose {
    let mut locals = skeleton.reference_local.clone();
    for (track, channel) in clip.channels.iter().enumerate() {
        if let Some(index) = skeleton
            .bone_names
            .iter()
            .position(|name| name == &channel.bone_name)
        {
            let sorted = sorted.get(track).copied().unwrap_or_default();
            locals[index] = sample_sorted_channel(channel, sorted, &locals[index], time);
        }
    }
    Pose::from_local(skeleton.clone(), locals)
}

fn validate_skeleton(skeleton: &PoseSkeleton) -> Result<(), ConversionError> {
    let count = skeleton.bone_count();
    if count == 0
        || skeleton.parent_indices.len() != count
        || skeleton.reference_local.len() != count
    {
        return Err(ConversionError::InvalidData("invalid retarget skeleton dimensions".into()));
    }
    let mut names = HashSet::new();
    for (index, name) in skeleton.bone_names.iter().enumerate() {
        if name.is_empty() || !names.insert(name.to_ascii_lowercase()) {
            return Err(ConversionError::Conflict(format!("duplicate or empty skeleton bone {name:?}")));
        }
        let parent = skeleton.parent_indices[index];
        if parent < -1 || parent >= index as i32 {
            return Err(ConversionError::InvalidData(format!("invalid parent for skeleton bone {name}")));
        }
        let pose = &skeleton.reference_local[index];
        if pose
            .translation
            .iter()
            .chain(pose.rotation.iter())
            .chain(pose.scale.iter())
            .any(|value| !value.is_finite())
            || pose.scale.iter().any(|value| value.abs() < 1.0e-8)
        {
            return Err(ConversionError::InvalidData(format!(
                "invalid reference transform for skeleton bone {name}"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rig(rotation: [f32; 4], length: f32) -> PoseSkeleton {
        PoseSkeleton {
            bone_names: vec!["Root".into(), "Hand".into()],
            parent_indices: vec![-1, 0],
            reference_local: vec![
                QsTransform::IDENTITY,
                QsTransform {
                    rotation,
                    translation: [length, 0.0, 0.0],
                    scale: [1.0; 3],
                },
            ],
        }
    }

    fn clip(rotation: [f32; 4]) -> AnimationClip {
        AnimationClip {
            duration: 1.0,
            channels: vec![BoneChannel {
                bone_name: "Hand".into(),
                rotations: vec![key(0.0, rotation.iter().map(|v| *v as f64).collect())],
                translations: vec![],
                scales: vec![],
            }],
            ..Default::default()
        }
    }

    /// `sample_pose_sorted` must give `sample_pose`'s pose for any mix of sorted key lists.
    #[test]
    fn sorted_pose_sampling_matches_the_scan_for_each_key_list() {
        let skeleton = rig([0.0, 0.0, 0.0, 1.0], 4.0);
        let keys = |times: &[f64], width: usize| -> Vec<AnimationKeyframe> {
            times
                .iter()
                .enumerate()
                .map(|(index, &time)| key(time, (0..width).map(|axis| 0.3 + (index * 3 + axis) as f64 * 0.17).collect()))
                .collect()
        };
        let (in_order, out_of_order) = ([0.0, 0.5, 0.5, 1.0, 2.0], [0.0, 1.5, 0.5, 1.0, 2.0]);
        for unsorted in 0..4 {
            let times = |list: usize| if list == unsorted { &out_of_order } else { &in_order };
            let clip = AnimationClip {
                duration: 2.0,
                channels: vec![
                    BoneChannel {
                        bone_name: "Hand".into(),
                        translations: keys(times(0), 3),
                        rotations: keys(times(1), 4),
                        scales: keys(times(2), 3),
                    },
                    BoneChannel { bone_name: "Root".into(), translations: keys(&in_order, 3), rotations: vec![], scales: vec![] },
                ],
                ..Default::default()
            };
            let sorted = sorted_channels(&clip);
            assert_eq!(
                [sorted[0].translations, sorted[0].rotations, sorted[0].scales],
                std::array::from_fn(|list| list != unsorted)
            );
            for step in -2..=22 {
                let time = f64::from(step) * 0.1;
                let (fast, scan) = (sample_pose_sorted(&clip, &sorted, &skeleton, time), sample_pose(&clip, &skeleton, time));
                for bone in 0..2 {
                    assert_eq!(fast.local_at(bone), scan.local_at(bone), "bone {bone} at {time}, unsorted list {unsorted}");
                }
            }
        }
    }

    #[test]
    fn forearm_roll_splits_onto_both_twist_bones_and_the_hand_keeps_its_turn() {
        let at = |x: f32| QsTransform { translation: [x, 0.0, 0.0], ..QsTransform::IDENTITY };
        let skeleton = PoseSkeleton {
            bone_names: ["RArm_ForeArm2", "RArm_ForeArm3", "RArm_Hand", "RArm_UpperTwist1"].map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 1, -1],
            reference_local: vec![at(0.0), at(6.0), at(6.0), at(0.0)],
        };
        let rotate = |q: [f32; 4]| key(0.0, q.iter().map(|v| f64::from(*v)).collect());
        let channel = |name: &str, q: [f32; 4]| BoneChannel { bone_name: name.into(), rotations: vec![rotate(q)], translations: vec![], scales: vec![] };
        let f2 = quat_normalize(&[0.5, 0.1, -0.05, 0.85]);
        let hand = quat_normalize(&[0.7, -0.1, 0.1, 0.6]);
        let mut clip = AnimationClip {
            duration: 1.0,
            channels: vec![channel("RArm_ForeArm2", f2), channel("RArm_Hand", hand), channel("RArm_UpperTwist1", f2)],
            ..Default::default()
        };
        pair_forearm_twist(&mut clip, &skeleton).unwrap();
        let get = |name: &str| {
            let v = &clip.channels.iter().find(|c| c.bone_name == name).unwrap().rotations[0].value;
            [v[0] as f32, v[1] as f32, v[2] as f32, v[3] as f32]
        };
        let (new_f2, new_f3) = (get("RArm_ForeArm2"), get("RArm_ForeArm3"));
        assert_eq!(new_f2, new_f3);
        assert!(new_f2[1].abs() < 1e-6 && new_f2[2].abs() < 1e-6);
        let before = quat_mul(&f2, &hand);
        let after = quat_mul(&quat_mul(&new_f2, &new_f3), &get("RArm_Hand"));
        assert!(before.iter().zip(&after).map(|(a, b)| a * b).sum::<f32>().abs() > 0.99999);
        assert!(clip.channels.iter().all(|c| c.bone_name != "RArm_UpperTwist1"));
    }

    #[test]
    fn a_forearm_twist_the_source_never_turns_takes_two_thirds_of_the_hands_roll() {
        let at = |x: f32| QsTransform { translation: [x, 0.0, 0.0], ..QsTransform::IDENTITY };
        let skeleton = PoseSkeleton {
            bone_names: ["LArm_ForeArm2", "LArm_ForeArm3", "LArm_Hand"].map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 1],
            reference_local: vec![at(0.0), at(6.0), at(6.0)],
        };
        let roll = |degrees: f32| havok_native::animation::pose::quat_from_axis_angle(&[1.0, 0.0, 0.0], degrees.to_radians());
        let channel = |name: &str, turns: &[f32]| BoneChannel {
            bone_name: name.into(),
            rotations: turns.iter().enumerate().map(|(frame, turn)| key(frame as f64, roll(*turn).map(f64::from).to_vec())).collect(),
            translations: vec![],
            scales: vec![],
        };
        let map = HashMap::from([("Bip01 L ForeTwist".to_string(), "LArm_ForeArm2".to_string())]);
        let shared = |source_twist: &[f32]| {
            let source = AnimationClip { duration: 1.0, channels: vec![channel("Bip01 L ForeTwist", source_twist)], ..Default::default() };
            // FNV binds `ForeTwist` 18 degrees turned, so held unturned it comes out of the retarget turned back.
            let mut clip = AnimationClip { duration: 1.0, channels: vec![channel("LArm_ForeArm2", &[18.0, 18.0]), channel("LArm_Hand", &[-18.0, -108.0])], ..Default::default() };
            share_unkeyed_forearm_roll(&source, &mut clip, &skeleton, &map);
            pair_forearm_twist(&mut clip, &skeleton).unwrap();
            ["LArm_ForeArm2", "LArm_ForeArm3", "LArm_Hand"].map(|name| {
                let last = &clip.channels.iter().find(|c| c.bone_name == name).unwrap().rotations[1].value;
                (2.0 * last[0].atan2(last[3])).to_degrees().round()
            })
        };
        assert_eq!(shared(&[0.0]), [-30.0, -30.0, -30.0]);
        assert_eq!(shared(&[0.0, 40.0]), [9.0, 9.0, -108.0], "a twist the source keys stays its own");
    }

    /// Skyrim keys two forearm twist bones, and a retargeted key can come out as the quaternion's negative.
    #[test]
    fn forearm_roll_counts_both_source_twists_and_survives_a_flipped_quaternion() {
        let at = |x: f32| QsTransform { translation: [x, 0.0, 0.0], ..QsTransform::IDENTITY };
        let skeleton = PoseSkeleton {
            bone_names: ["RArm_ForeArm2", "RArm_ForeArm3", "RArm_Hand"].map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 1],
            reference_local: vec![at(0.0), at(6.0), at(6.0)],
        };
        let roll = |degrees: f32| havok_native::animation::pose::quat_from_axis_angle(&[1.0, 0.0, 0.0], degrees.to_radians());
        // Past half a turn on the last frame: the roll goes on instead of jumping back.
        let (f2, f3) = ([20.0, 20.0, 80.0, 110.0], [40.0, 40.0, 90.0, 100.0]);
        let channel = |name: &str, turns: [f32; 4], flipped: usize| BoneChannel {
            bone_name: name.into(),
            rotations: (0..4).map(|frame| key(frame as f64, roll(turns[frame]).map(|v| f64::from(if frame == flipped { -v } else { v })).to_vec())).collect(),
            translations: vec![],
            scales: vec![],
        };
        let mut clip = AnimationClip {
            duration: 3.0,
            channels: vec![channel("RArm_ForeArm2", f2, 1), channel("RArm_ForeArm3", f3, 4), channel("RArm_Hand", [10.0; 4], 4)],
            ..Default::default()
        };
        pair_forearm_twist(&mut clip, &skeleton).unwrap();
        for name in ["RArm_ForeArm2", "RArm_ForeArm3", "RArm_Hand"] {
            let turns: Vec<f64> = clip.channels.iter().find(|c| c.bone_name == name).unwrap().rotations.iter()
                .map(|key| (2.0 * key.value[0].atan2(key.value[3])).to_degrees())
                .collect();
            let expected = if name == "RArm_Hand" { [10.0; 4] } else { [30.0, 30.0, 85.0, 105.0] };
            for (turn, expected) in turns.iter().zip(expected) {
                let off = (turn - expected + 180.0).rem_euclid(360.0) - 180.0;
                assert!(off.abs() < 0.01, "{name}: {turns:?}, expected {expected}");
            }
        }
    }

    #[test]
    fn straightened_fingers_carry_the_source_curl_not_source_plus_target_bind() {
        let turn = |degrees: f32| havok_native::animation::pose::quat_from_axis_angle(&[0.0, 0.0, 1.0], degrees.to_radians());
        let bone = |rotation: [f32; 4], length: f32| QsTransform { rotation, translation: [length, 0.0, 0.0], scale: [1.0; 3] };
        let chain = |names: [&str; 4], bind: f32| PoseSkeleton {
            bone_names: names.map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 1, 2],
            reference_local: vec![QsTransform::IDENTITY, bone(turn(bind), 1.0), bone(turn(bind), 1.0), bone(turn(bind), 1.0)],
        };
        let source = chain(["Hand", "SF", "SF1", "SF2"], 0.0);
        let target = chain(["Hand", "RArm_Finger31", "RArm_Finger32", "RArm_Finger33"], 45.0);
        let map: HashMap<String, String> = [("SF", "RArm_Finger31"), ("SF1", "RArm_Finger32"), ("SF2", "RArm_Finger33")]
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .into();
        let curl = turn(30.0).iter().map(|v| *v as f64).collect::<Vec<_>>();
        let animation = AnimationClip {
            duration: 1.0,
            channels: ["SF", "SF1", "SF2"]
                .map(|name| BoneChannel { bone_name: name.into(), rotations: vec![key(0.0, curl.clone())], translations: vec![], scales: vec![] })
                .to_vec(),
            ..Default::default()
        };
        let direction = |reference: &PoseSkeleton| {
            let (converted, _) = retarget_weapon_clip(&animation, &source, reference, &map, 30.0, 1.0).unwrap();
            let world = sample_pose(&converted, &target, 0.0).all_model();
            (2..4).map(|bone| {
                let d = sub3(&world[bone].translation, &world[bone - 1].translation);
                d[1].atan2(d[0]).to_degrees()
            }).collect::<Vec<_>>()
        };
        let straight = direction(&straighten_fingers(&target, &source, &map));
        assert!((straight[0] - 30.0).abs() < 0.01 && (straight[1] - 60.0).abs() < 0.01, "{straight:?}");
        let stacked = direction(&target);
        assert!((stacked[0] - 75.0).abs() < 0.01, "{stacked:?}");
    }

    #[test]
    fn aligned_hand_takes_the_source_knuckle_frame() {
        let at = |x: f32, y: f32| QsTransform { rotation: QsTransform::IDENTITY.rotation, translation: [x, y, 0.0], scale: [1.0; 3] };
        let hand = |names: [&str; 5], roll: f32| PoseSkeleton {
            bone_names: names.map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 1, 1, 1],
            reference_local: vec![
                QsTransform::IDENTITY,
                QsTransform {
                    rotation: havok_native::animation::pose::quat_from_axis_angle(&[1.0, 0.0, 0.0], roll.to_radians()),
                    translation: [5.0, 0.0, 0.0],
                    scale: [1.0; 3],
                },
                at(1.0, 0.3),
                at(1.0, 0.0),
                at(1.0, -0.3),
            ],
        };
        let source = hand(["Arm", "SH", "SI", "SM", "SP"], 0.0);
        let target = hand(["Arm", "TH", "TI", "TM", "TP"], 30.0);
        let aligned = align_hands(&target, &source, &[[["SH", "SI", "SM", "SP"], ["TH", "TI", "TM", "TP"]]]);
        let world = Pose::from_reference(aligned).all_model();
        let source_world = Pose::from_reference(source).all_model();
        for bone in 2..5 {
            assert!(distance(&world[bone].translation, &source_world[bone].translation) < 1.0e-4, "{bone}");
        }
    }

    #[test]
    fn rested_collarbone_maps_the_source_idle_onto_the_fo4_idle_and_keeps_the_arm() {
        let turn = |degrees: f32| havok_native::animation::pose::quat_from_axis_angle(&[0.0, 1.0, 0.0], degrees.to_radians());
        let bone = |rotation: [f32; 4]| QsTransform { rotation, translation: [1.0, 0.0, 0.0], scale: [1.0; 3] };
        let chain = |names: [&str; 3], collar: f32| PoseSkeleton {
            bone_names: names.map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 1],
            reference_local: vec![QsTransform::IDENTITY, bone(turn(collar)), bone(turn(-collar))],
        };
        let source = chain(["Chest", "Clavicle", "Upper"], 14.0);
        let target = chain(["Chest", "RArm_Collarbone", "RArm_UpperArm"], 24.0);
        let map: HashMap<String, String> =
            [("Clavicle", "RArm_Collarbone"), ("Upper", "RArm_UpperArm")].map(|(a, b)| (a.to_string(), b.to_string())).into();
        let drop = |degrees: f32| AnimationClip {
            duration: 1.0,
            channels: vec![BoneChannel {
                bone_name: "Clavicle".into(),
                rotations: vec![key(0.0, turn(degrees).iter().map(|v| *v as f64).collect())],
                translations: vec![],
                scales: vec![],
            }],
            ..Default::default()
        };
        let source_idle = sample_pose(&drop(17.0), &source, 0.0).all_model();
        let rest = Pose::from_local(target.clone(), vec![QsTransform::IDENTITY, bone(turn(3.0)), bone(turn(-3.0))]).all_model();
        let reference = rest_collarbones(&target, &source, &source_idle, &rest, &map);
        let reference_world = Pose::from_reference(reference.clone()).all_model();
        let bind_world = Pose::from_reference(target.clone()).all_model();
        assert!(quat_mul(&reference_world[2].rotation, &quat_conjugate(&bind_world[2].rotation))[3].abs() > 0.99999);
        let pitch = |clip: &AnimationClip| {
            let (converted, _) = retarget_weapon_clip(clip, &source, &reference, &map, 30.0, 1.0).unwrap();
            let world = sample_pose(&converted, &target, 0.0).all_model();
            let d = sub3(&world[2].translation, &world[1].translation);
            d[2].atan2(d[0]).to_degrees()
        };
        assert!((pitch(&drop(17.0)) + 3.0).abs() < 0.01, "{}", pitch(&drop(17.0)));
        assert!((pitch(&drop(27.0)) + 13.0).abs() < 0.01, "{}", pitch(&drop(27.0)));
    }

    #[test]
    fn source_bind_pose_becomes_target_bind_pose_with_target_lengths() {
        let source_rotation =
            havok_native::animation::pose::quat_from_axis_angle(&[0.0, 0.0, 1.0], 1.0);
        let target_rotation =
            havok_native::animation::pose::quat_from_axis_angle(&[1.0, 0.0, 0.0], 0.7);
        let (converted, _) = retarget_weapon_clip(
            &clip(source_rotation),
            &rig(source_rotation, 2.0),
            &rig(target_rotation, 4.0),
            &HashMap::new(),
            30.0,
            1.0,
        )
        .unwrap();
        let pose = sample_channel(&converted.channels[1], &QsTransform::IDENTITY, 0.0);
        assert_eq!(pose.translation, [4.0, 0.0, 0.0]);
        for (actual, expected) in pose.rotation.iter().zip(target_rotation) {
            assert!((actual - expected).abs() < 1.0e-5);
        }
    }

    #[test]
    fn hands_land_on_the_source_offset_from_the_camera_and_keep_their_turn() {
        let at = |x: f32, y: f32, z: f32| QsTransform { translation: [x, y, z], ..QsTransform::IDENTITY };
        let names = ["Root", "Camera", "RArm_UpperArm", "RArm_ForeArm1", "RArm_Hand", "LArm_UpperArm", "LArm_ForeArm1", "LArm_Hand"];
        let target = PoseSkeleton {
            bone_names: names.iter().map(|n| n.to_string()).collect(),
            parent_indices: vec![-1, 0, 0, 2, 3, 0, 5, 6],
            reference_local: vec![
                QsTransform::IDENTITY, at(0.0, 0.0, 0.0), at(10.0, 0.0, 0.0), at(10.0, 0.0, 0.0), at(10.0, 0.0, 0.0),
                at(-10.0, 0.0, 0.0), at(-10.0, 0.0, 0.0), at(-10.0, 0.0, 0.0),
            ],
        };
        let source = PoseSkeleton {
            bone_names: ["Root", "Camera1st", "Bip01 R Hand", "Bip01 L Hand"].iter().map(|n| n.to_string()).collect(),
            parent_indices: vec![-1, 0, 0, 0],
            reference_local: vec![QsTransform::IDENTITY, at(0.0, 0.0, 5.0), at(22.0, 8.0, 5.0), at(-18.0, 10.0, 5.0)],
        };
        let hand_turn = havok_native::animation::pose::quat_from_axis_angle(&[0.0, 1.0, 0.0], 0.6);
        let arm = |name: &str, x: f32, q: [f32; 4]| BoneChannel {
            bone_name: name.into(),
            rotations: vec![key(0.0, q.iter().map(|v| *v as f64).collect())],
            translations: vec![key(0.0, vec![x as f64, 0.0, 0.0])],
            scales: vec![],
        };
        let fresh = || AnimationClip {
            duration: 0.0,
            channels: vec![
                arm("RArm_UpperArm", 10.0, QsTransform::IDENTITY.rotation),
                arm("RArm_ForeArm1", 10.0, havok_native::animation::pose::quat_from_axis_angle(&[0.0, 0.0, 1.0], 1.2)),
                arm("RArm_Hand", 10.0, hand_turn),
                arm("LArm_UpperArm", -10.0, QsTransform::IDENTITY.rotation),
                arm("LArm_ForeArm1", -10.0, havok_native::animation::pose::quat_from_axis_angle(&[0.0, 0.0, 1.0], -1.2)),
                arm("LArm_Hand", -10.0, QsTransform::IDENTITY.rotation),
            ],
            ..Default::default()
        };
        let hand_world_before = sample_pose(&fresh(), &target, 0.0).all_model()[4].rotation;
        let source_clip = AnimationClip { duration: 0.0, ..Default::default() };
        let wider = SourceBones { first_person_top: FO4_FIRST_PERSON_TOP / 0.8, ..FNV_BONES };
        for (bones, lead, goals) in [
            (&FNV_BONES, None, [[22.0, 8.0, 0.0], [-18.0, 10.0, 0.0]]),
            (&wider, None, [[17.6, 8.0, 0.0], [-14.4, 10.0, 0.0]]),
            (&wider, Some(0), [[17.6, 8.0, 0.0], [-22.4, 10.0, 0.0]]),
        ] {
            let mut clip = fresh();
            match_source_hands(&source_clip, &mut clip, &source, &target, bones, true, lead, 1.0, 1.0).unwrap();
            let world = sample_pose(&clip, &target, 0.0).all_model();
            for (hand, goal) in [4, 7].into_iter().zip(goals) {
                assert!(distance(&world[hand].translation, &goal) < 1.0e-2, "lead {lead:?}: {:?} vs {goal:?}", world[hand].translation);
            }
            let dot: f32 = world[4].rotation.iter().zip(hand_world_before).map(|(a, b)| a * b).sum();
            assert!(dot.abs() > 0.9999);
        }
    }

    #[test]
    fn pelvis_fold_moves_the_hip_turn_into_com_without_moving_anything() {
        let names = ["Root", "COM", "Pelvis", "Thigh", "Spine1"];
        let target = PoseSkeleton {
            bone_names: names.iter().map(|n| n.to_string()).collect(),
            parent_indices: vec![-1, 0, 1, 2, 1],
            reference_local: vec![QsTransform::IDENTITY; 5],
        };
        let axis_angle = |axis: [f32; 3], angle: f32| havok_native::animation::pose::quat_from_axis_angle(&axis, angle);
        let track = |name: &str, t: [f32; 3], q: [f32; 4]| BoneChannel {
            bone_name: name.into(),
            rotations: vec![key(0.0, q.iter().map(|v| *v as f64).collect())],
            translations: vec![key(0.0, t.iter().map(|v| *v as f64).collect())],
            scales: vec![key(0.0, vec![1.0; 3])],
        };
        let mut clip = AnimationClip {
            duration: 0.0,
            channels: vec![
                track("COM", [0.0, 0.0, 68.0], axis_angle([0.0, 0.0, 1.0], -1.57)),
                track("Pelvis", [0.5, 0.2, 0.0], axis_angle([1.0, 0.0, 0.0], 0.8)),
                track("Thigh", [0.0, 0.0, 6.6], axis_angle([0.0, 1.0, 0.0], 0.3)),
                track("Spine1", [3.8, 0.0, 0.0], axis_angle([1.0, 0.0, 0.0], -0.9)),
            ],
            ..Default::default()
        };
        let before = sample_pose(&clip, &target, 0.0).all_model();
        fold_pelvis_into_com(&mut clip, &target).unwrap();
        let after = sample_pose(&clip, &target, 0.0).all_model();
        for (bone, (a, b)) in before.iter().zip(&after).enumerate() {
            for axis in 0..3 {
                assert!((a.translation[axis] - b.translation[axis]).abs() < 1.0e-3);
            }
            let dot = a.rotation.iter().zip(b.rotation).map(|(x, y)| x * y).sum::<f32>().abs();
            assert!(bone == 1 || dot > 0.9999, "bone {bone} rotation moved: dot {dot}");
        }
        assert_eq!(clip.channels[1].rotations[0].value, vec![0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn unmapped_intermediate_bone_motion_reaches_mapped_child() {
        let source = PoseSkeleton {
            bone_names: vec!["Root".into(), "NeckHelper".into(), "Hand".into()],
            parent_indices: vec![-1, 0, 1],
            reference_local: vec![QsTransform::IDENTITY; 3],
        };
        let target = rig(QsTransform::IDENTITY.rotation, 4.0);
        let quarter_turn = havok_native::animation::pose::quat_from_axis_angle(
            &[0.0, 0.0, 1.0],
            std::f32::consts::FRAC_PI_2,
        );
        let mut animation = clip(QsTransform::IDENTITY.rotation);
        let mut helper = animation.channels[0].clone();
        helper.bone_name = "NeckHelper".into();
        helper.rotations[0].value = quarter_turn.iter().map(|v| *v as f64).collect();
        animation.channels.push(helper);
        let (converted, _) =
            retarget_weapon_clip(&animation, &source, &target, &HashMap::new(), 30.0, 1.0).unwrap();
        let actual = sample_channel(&converted.channels[1], &QsTransform::IDENTITY, 0.0).rotation;
        for (actual, expected) in actual.iter().zip(quarter_turn) {
            assert!((actual - expected).abs() < 1.0e-5);
        }
    }

    #[test]
    fn nested_first_person_bip_motion_reaches_pelvis_without_duplicate_root() {
        let source = PoseSkeleton {
            bone_names: vec![
                "Bip01".into(),
                "Bip01 NonAccum".into(),
                "Bip".into(),
                "Bip01 Pelvis".into(),
            ],
            parent_indices: vec![-1, 0, 1, 2],
            reference_local: vec![QsTransform::IDENTITY; 4],
        };
        let target = PoseSkeleton {
            bone_names: vec!["Root".into(), "COM".into(), "Pelvis".into()],
            parent_indices: vec![-1, 0, 1],
            reference_local: vec![QsTransform::IDENTITY; 3],
        };
        let animation = AnimationClip {
            duration: 1.0,
            channels: vec![BoneChannel {
                bone_name: "Bip".into(),
                rotations: vec![],
                translations: vec![key(0.0, vec![2.0, 3.0, 4.0])],
                scales: vec![],
            }],
            ..Default::default()
        };
        let (converted, _) = retarget_weapon_clip(
            &animation,
            &source,
            &target,
            &humanoid_bone_map().unwrap(),
            30.0,
            1.0,
        )
        .unwrap();
        assert_eq!(converted.channels[0].translations[0].value, vec![0.0; 3]);
        assert_eq!(
            converted.channels[2].translations[0].value,
            vec![2.0, 3.0, 4.0]
        );
    }
}
