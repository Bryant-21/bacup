//! FO3/FNV's first-person Pip-Boy arm on FO4's skeleton, under the clip names FO4's arm graph plays: the raise (`pipboy.kf`) as
//! `PipboyUp`, the same raise backwards as `PipboyDown`, and the hold with the open Pip-Boy's sway (`1stppipboywaver.kf`) as
//! `PipboyIdle`. The source raise ends with the screen below the view where FO4 draws its menu, so the raise is bent onto FO4's
//! own hold and the idle sways about it; FO4's other Pip-Boy clips start from that hold. The right arm keeps the source's pose.

use std::path::{Path, PathBuf};

use conv_core::error::ConversionError;
use havok_native::animation::bridge::skyrim::slerp;
use havok_native::animation::pose::{PoseSkeleton, QsTransform, quat_conjugate, quat_mul};

use super::legacy_weapons::{encode_weapon_clip, load_legacy_rigs, load_vanilla_clip, neutralize_accum_root, resolve_source, write_asset};
use super::weapon_retarget::{
    FNV_BONES, fold_pelvis_into_com, humanoid_bone_map, pair_forearm_twist, retarget_weapon_clip, sample_pose, weapon_retarget_reference,
};
use super::{AnimationClip, AnimationEvent, AnimationKeyframe, BoneChannel, Interpolation};

const RAISE: &str = "meshes/characters/_1stperson/locomotion/male/pipboy.kf";
const SWAY: &str = "meshes/characters/_male/idleanims/1stppipboywaver.kf";
const VANILLA_CLIPS: &str = "meshes/Actors/Character/_1stPerson/Animations/Pipboy";
const SKELETON: &str = "Actors/Character/_1stPerson/CharacterAssets/Skeleton.hkx";
const KEYS_PER_SECOND: f64 = 30.0;
const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// The arm graph's clip folder for a game's converted clips (meshes-relative, as SAPT names it).
pub fn clip_folder(game_tag: &str) -> String {
    format!(r"{game_tag}\Actors\Character\_1stPerson\Animations\Pipboy")
}

fn keeps_source_pose(bone: &str) -> bool {
    bone.starts_with("RArm_") || bone == "Weapon"
}

/// Writes `PipboyUp`, `PipboyIdle` and `PipboyDown` into `folder` (from [`clip_folder`]) below `meshes_root`;
/// returns their meshes-relative paths. FO4's own skeleton and clips are read below `target_root`.
pub fn stage_pipboy_arm_clips(
    source_roots: &[PathBuf],
    target_root: &Path,
    meshes_root: &Path,
    folder: &str,
) -> Result<Vec<String>, ConversionError> {
    let (source, record, target) = load_legacy_rigs(source_roots, target_root, true)?;
    let map = humanoid_bone_map()?;
    let reference = weapon_retarget_reference(&target, &source, &map, &FNV_BONES, None);
    let retarget = |relative: &str| -> Result<AnimationClip, ConversionError> {
        let bytes = source_vfs::read(resolve_source(source_roots, relative)?).map_err(ConversionError::external)?;
        let mut parsed = super::parse_kf_bytes(&bytes, relative).map_err(ConversionError::external)?;
        neutralize_accum_root(&mut parsed);
        // The neutralized accumulation root sits at the actor origin, not at its bind: mapped, it would drop FO4's Root.
        let mut bones = map.clone();
        bones.retain(|bone, _| !bone.eq_ignore_ascii_case(&parsed.accum_root));
        let (mut clip, _) = retarget_weapon_clip(&parsed, &source, &reference, &bones, KEYS_PER_SECOND, 1.0)?;
        fold_pelvis_into_com(&mut clip, &target)?;
        pair_forearm_twist(&mut clip, &target)?;
        Ok(clip)
    };
    let vanilla = |stem: &str| -> Result<AnimationClip, ConversionError> {
        load_vanilla_clip(&target_root.join(format!("{VANILLA_CLIPS}/{stem}.hkx")), &record, &AnimationClip::default())?
            .ok_or_else(|| ConversionError::InvalidData(format!("Fallout 4's {stem} is additive")))
    };
    let (vanilla_up, vanilla_down) = (vanilla("PipboyUp")?, vanilla("PipboyDown")?);
    let hold = local_pose(&vanilla_up, &target, vanilla_up.duration);
    let up = raise_onto(&retarget(RAISE)?, &target, &hold, vanilla_up.events);
    let rest = local_pose(&up, &target, up.duration);
    let idle = sway_about(&retarget(SWAY)?, &target, &rest);
    let down = reversed(&up, "PipboyDown", vanilla_down.events);
    let mut written = Vec::new();
    for clip in [up, idle, down] {
        let path = format!("{}/{}.hkx", folder.replace('\\', "/"), clip.name);
        let packed = encode_weapon_clip(&clip, &record, &target, SKELETON, &path)?;
        write_asset(&meshes_root.join(&path), &packed)?;
        written.push(path);
    }
    Ok(written)
}

fn local_pose(clip: &AnimationClip, target: &PoseSkeleton, time: f64) -> Vec<QsTransform> {
    let pose = sample_pose(clip, target, time);
    (0..target.bone_names.len()).map(|bone| pose.local_at(bone).clone()).collect()
}

/// Every bone keyed at [`KEYS_PER_SECOND`] from `pose_at`, each rotation on the same side as the one before it.
fn clip_of(
    name: &str,
    duration: f64,
    looping: bool,
    target: &PoseSkeleton,
    events: Vec<AnimationEvent>,
    pose_at: impl Fn(f64) -> Vec<QsTransform>,
) -> AnimationClip {
    let frames = (duration * KEYS_PER_SECOND).round().max(1.0) as usize;
    let mut poses: Vec<(f64, Vec<QsTransform>)> = (0..=frames)
        .map(|frame| (frame as f64 / KEYS_PER_SECOND).min(duration))
        .map(|time| (time, pose_at(time)))
        .collect();
    for frame in 1..poses.len() {
        for bone in 0..target.bone_names.len() {
            let before = poses[frame - 1].1[bone].rotation;
            let rotation = &mut poses[frame].1[bone].rotation;
            if before.iter().zip(rotation.iter()).map(|(a, b)| a * b).sum::<f32>() < 0.0 {
                *rotation = rotation.map(|value| -value);
            }
        }
    }
    let key = |time: f64, value: &[f32]| AnimationKeyframe {
        time,
        value: value.iter().map(|&v| f64::from(v)).collect(),
        interpolation: Interpolation::Linear,
    };
    let channels = target
        .bone_names
        .iter()
        .enumerate()
        .map(|(bone, name)| BoneChannel {
            bone_name: name.clone(),
            rotations: poses.iter().map(|(time, pose)| key(*time, &pose[bone].rotation)).collect(),
            translations: poses.iter().map(|(time, pose)| key(*time, &pose[bone].translation)).collect(),
            scales: Vec::new(),
        })
        .collect();
    let events = events.into_iter().map(|event| AnimationEvent { time: event.time.min(duration), ..event }).collect();
    AnimationClip {
        name: name.into(),
        duration,
        cycle_type: if looping { "loop" } else { "clamp" }.into(),
        frequency: 1.0,
        channels,
        events,
        ..Default::default()
    }
}

/// `raise` ending on `hold`: each bone's difference from the hold grows in from nothing over the clip (eased at both
/// ends), so the raise keeps its own path and pace and lands on the hold. Bones of the right arm stay as raised.
fn raise_onto(raise: &AnimationClip, target: &PoseSkeleton, hold: &[QsTransform], events: Vec<AnimationEvent>) -> AnimationClip {
    let end = local_pose(raise, target, raise.duration);
    clip_of("PipboyUp", raise.duration, false, target, events, |time| {
        let progress = (time / raise.duration).clamp(0.0, 1.0);
        let weight = (progress * progress * (3.0 - 2.0 * progress)) as f32;
        local_pose(raise, target, time)
            .into_iter()
            .enumerate()
            .map(|(bone, local)| {
                if keeps_source_pose(&target.bone_names[bone]) {
                    return local;
                }
                let turn = quat_mul(&quat_conjugate(&end[bone].rotation), &hold[bone].rotation);
                QsTransform {
                    rotation: quat_mul(&local.rotation, &slerp(IDENTITY, turn, weight)),
                    translation: std::array::from_fn(|axis| local.translation[axis] + weight * (hold[bone].translation[axis] - end[bone].translation[axis])),
                    scale: local.scale,
                }
            })
            .collect()
    })
}

/// `rest` moved as `sway` moves each bone it keys away from its own first frame. The last frame is the first, so
/// the loop never jumps.
fn sway_about(sway: &AnimationClip, target: &PoseSkeleton, rest: &[QsTransform]) -> AnimationClip {
    let first = local_pose(sway, target, 0.0);
    let keyed: Vec<bool> = target
        .bone_names
        .iter()
        .map(|name| sway.channels.iter().any(|channel| channel.bone_name == *name && !channel.rotations.is_empty()))
        .collect();
    clip_of("PipboyIdle", sway.duration, true, target, Vec::new(), |time| {
        let now = local_pose(sway, target, if time >= sway.duration { 0.0 } else { time });
        rest.iter()
            .enumerate()
            .map(|(bone, held)| {
                if !keyed[bone] {
                    return held.clone();
                }
                QsTransform {
                    rotation: quat_mul(&held.rotation, &quat_mul(&quat_conjugate(&first[bone].rotation), &now[bone].rotation)),
                    translation: std::array::from_fn(|axis| held.translation[axis] + now[bone].translation[axis] - first[bone].translation[axis]),
                    scale: held.scale,
                }
            })
            .collect()
    })
}

fn reversed(clip: &AnimationClip, name: &str, events: Vec<AnimationEvent>) -> AnimationClip {
    let back = |keys: &[AnimationKeyframe]| -> Vec<AnimationKeyframe> {
        keys.iter().rev().map(|key| AnimationKeyframe { time: clip.duration - key.time, ..key.clone() }).collect()
    };
    AnimationClip {
        name: name.into(),
        channels: clip
            .channels
            .iter()
            .map(|channel| BoneChannel {
                bone_name: channel.bone_name.clone(),
                rotations: back(&channel.rotations),
                translations: back(&channel.translations),
                scales: back(&channel.scales),
            })
            .collect(),
        events: events.into_iter().map(|event| AnimationEvent { time: event.time.min(clip.duration), ..event }).collect(),
        ..clip.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::weapon_retarget::{rigid_inverse, rigid_mul};
    use super::*;

    fn extracted(var: &str) -> Option<PathBuf> {
        std::env::var_os(var).map(PathBuf::from).filter(|path| source_vfs::is_dir(&path))
    }

    /// The converted clips with FO3's extracted data (`FO3_EXTRACTED_DIR`) and FO4's (`FO4_EXTRACTED_DIR`).
    #[test]
    fn the_fo3_raise_ends_on_fallout_4s_hold() {
        let (Some(fo3), Some(fo4)) = (extracted("FO3_EXTRACTED_DIR"), extracted("FO4_EXTRACTED_DIR")) else { return };
        let out = tempfile::tempdir().unwrap();
        let folder = clip_folder("fo3");
        let written = stage_pipboy_arm_clips(&[fo3.clone()], &fo4, out.path(), &folder).unwrap();
        assert_eq!(written.len(), 3);
        let (_, record, target) = load_legacy_rigs(&[fo3], &fo4, true).unwrap();
        let load = |path: PathBuf| load_vanilla_clip(&path, &record, &AnimationClip::default()).unwrap().unwrap();
        let ours = |stem: &str| load(out.path().join(format!("{}/{stem}.hkx", folder.replace('\\', "/"))));
        let vanilla = |stem: &str| load(fo4.join(format!("{VANILLA_CLIPS}/{stem}.hkx")));
        let bone = |name: &str| target.bone_names.iter().position(|bone| bone == name).unwrap();
        let (camera, pipboy, hand) = (bone("Camera"), bone("PipboyBone"), bone("RArm_Hand"));
        let in_camera = |clip: &AnimationClip, time: f64, of: usize| {
            let world = sample_pose(clip, &target, time).all_model();
            rigid_mul(&rigid_inverse(&(world[camera].rotation, world[camera].translation)), &(world[of].rotation, world[of].translation))
        };
        let apart = |(a, p): ([f32; 4], [f32; 3]), (b, q): ([f32; 4], [f32; 3])| {
            let dot = a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>().abs().min(1.0);
            (2.0 * dot.acos().to_degrees(), (0..3).map(|k| (p[k] - q[k]).powi(2)).sum::<f32>().sqrt())
        };
        let (up, idle, down, held) = (ours("PipboyUp"), ours("PipboyIdle"), ours("PipboyDown"), vanilla("PipboyIdle"));
        let (turn, moved) = apart(in_camera(&up, up.duration, pipboy), in_camera(&held, 0.0, pipboy));
        assert!(turn < 0.5 && moved < 0.05, "the raise ends {turn} deg, {moved} off Fallout 4's hold");
        let (turn, moved) = apart(in_camera(&idle, 0.0, pipboy), in_camera(&up, up.duration, pipboy));
        assert!(turn < 0.5 && moved < 0.05, "the idle starts {turn} deg, {moved} off the raise's end");
        let (turn, moved) = apart(in_camera(&idle, 0.0, pipboy), in_camera(&idle, idle.duration, pipboy));
        assert!(turn < 0.5 && moved < 0.05, "the idle loop jumps {turn} deg, {moved}");
        let (turn, moved) = apart(in_camera(&down, 0.0, pipboy), in_camera(&up, up.duration, pipboy));
        assert!(turn < 0.5 && moved < 0.05, "the lowering starts {turn} deg, {moved} off the hold");
        assert!(up.events.iter().any(|event| event.text == "SoundPlay.UIPipBoyAccessUp"), "{:?}", up.events);
        assert!(down.events.iter().any(|event| event.text == "SoundPlay.UIPipBoyAccessDown"), "{:?}", down.events);
        // FO4's camera looks down its -Z: the hand stays outside the 80 deg (16:9) first-person view.
        let (_, [x, y, z]) = in_camera(&up, up.duration, hand);
        let (right, high) = (x.atan2(-z).to_degrees().abs(), y.atan2(-z).to_degrees().abs());
        assert!(z > 0.0 || right > 40.0 || high > 25.3, "the right hand shows at {right} deg right, {high} deg up");
        let sway = (0..=60)
            .map(|step| apart(in_camera(&idle, idle.duration * f64::from(step) / 60.0, pipboy), in_camera(&idle, 0.0, pipboy)).1)
            .fold(0.0f32, f32::max);
        println!("idle sways the screen up to {sway:.2} units; clips {written:?}");
    }
}
