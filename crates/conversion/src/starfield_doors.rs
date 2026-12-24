//! FO4 door NIF -> Starfield animated door: the NIF's `Open` / `Close` `NiControllerSequence`s become `open.af` /
//! `close.af` (+ `.afx`) on a `.rig` whose bones are the nodes they move; keys are deltas on the rig reference pose.
//! A door model with no `Open`/`Close` motion converts as a static with a one-bone rig and still clips, so its graph loads.

use conv_anims::{AnimationClip, AnimationKeyframe, parse_kf_sequence};
use havok_native::starfield_anim::af::{AfClip, AfKey, AfTarget, AfTrack, encode_af};
use havok_native::starfield_anim::afx::{AfxData, write_afx};
use havok_native::starfield_anim::rig::{RigData, RigTransform, TwistDriver, write_rig};
use nif_core_native::bone_edit::quat_util::{mat_to_quat, quat_conjugate, quat_multiply, quat_normalize, quat_to_matrix};
use nif_core_native::model::{NifBlock, NifFile, NifValue};
use nif_core_native::starfield_write::{self, AnimatedNode, CollisionMode, StarfieldMeshOut, Xf};

use crate::ConversionError;
use crate::starfield_anims::{FO4_UNITS_PER_METRE, FPS};
pub use conv_rules_starfield::fo4_starfield::objects::{DOOR_MODEL, door_graph_paths};

const CLIPS: [(&str, &str); 2] = [("Open", "open"), ("Close", "close")];
const BONE_MAP_SLOTS: usize = 157;
const EPS: f64 = 1e-5;

/// The converted NIF plus the rig and clip files, `(path under Data, bytes)`.
pub struct ConvertedDoor {
    pub mesh: StarfieldMeshOut,
    pub files: Vec<(String, Vec<u8>)>,
    /// Nodes the clips move; empty = still clips on a static door.
    pub animated: Vec<String>,
}

fn name(block: &NifBlock) -> Option<String> {
    match block.get_field("Name") {
        Some(NifValue::String(name)) => Some(name.clone()),
        _ => None,
    }
}

/// The FO4 `Open` and `Close` clips, when the NIF has both.
fn door_clips(nif: &NifFile, rel_path: &str) -> Result<Option<[AnimationClip; 2]>, ConversionError> {
    let find = |tag: &str| nif.blocks.iter().position(|b| b.type_name == "NiControllerSequence" && name(b).is_some_and(|n| n.eq_ignore_ascii_case(tag)));
    let (Some(open), Some(close)) = (find(CLIPS[0].0), find(CLIPS[1].0)) else { return Ok(None) };
    let parse = |at| parse_kf_sequence(nif, at, rel_path).map_err(|e| ConversionError::InvalidData(format!("{rel_path}: {e}")));
    Ok(Some([parse(open)?, parse(close)?]))
}

pub fn convert_fo4_door(nif: &NifFile, rel_path: &str, mat_path_for: &dyn Fn(&NifBlock) -> String) -> Result<ConvertedDoor, ConversionError> {
    let clips = door_clips(nif, rel_path)?;
    let moving = |ch: &&conv_anims::BoneChannel| !ch.rotations.is_empty() || !ch.translations.is_empty();
    let mut ids: Vec<usize> = Vec::new();
    for channel in clips.iter().flatten().flat_map(|clip| clip.channels.iter().filter(moving)) {
        if let Some(id) = nif.blocks.iter().position(|b| matches!(b.type_name.as_str(), "NiNode" | "BSFadeNode") && name(b).as_deref() == Some(channel.bone_name.as_str())) {
            ids.push(id);
        }
    }
    let fail = |error: String| ConversionError::InvalidData(format!("{rel_path}: {error}"));
    let nodes = starfield_write::animated_rest_pose(nif, &ids);
    let mesh = if nodes.is_empty() {
        starfield_write::convert_fo4_nif_to_starfield_parsed(nif, mat_path_for, CollisionMode::FromFo4Prims, None)
    } else {
        starfield_write::convert_fo4_animated_nif_to_starfield(nif, mat_path_for, &ids)
    }
    .map_err(fail)?;

    let root = nif.blocks.iter().find(|b| matches!(b.type_name.as_str(), "NiNode" | "BSFadeNode")).and_then(name).unwrap_or_default();
    let rig = build_rig(&root, &nodes);
    let (rig_path, animations) = door_graph_paths(rel_path);
    let at = |rel: &str| format!("meshes/{}", rel.replace('\\', "/"));
    let mut files = vec![(at(&rig_path), write_rig(&rig))];
    for (i, (tag, stem)) in CLIPS.iter().enumerate() {
        let af = to_af(nif, clips.as_ref().map(|c| &c[i]), &nodes, &rig);
        files.push((at(&format!("{animations}\\{stem}.af")), encode_af(&af, &rig)));
        let afx = AfxData { is_state: false, tag: tag.to_string(), filename: format!("{tag}.af"), ..AfxData::default() };
        files.push((at(&format!("{animations}\\{stem}.afx")), write_afx(&afx).into_bytes()));
    }
    Ok(ConvertedDoor { mesh, files, animated: nodes.into_iter().map(|n| n.name).collect() })
}

fn metres(v: [f64; 3]) -> [f32; 3] {
    v.map(|c| (c / f64::from(FO4_UNITS_PER_METRE)) as f32)
}

fn quat(rotation: &[[f64; 3]; 3]) -> [f64; 4] {
    quat_normalize(mat_to_quat(rotation))
}

/// Root bone (the NIF root, identity) + one bone per animated node at its rest pose, like vanilla door rigs: no bone map, mirror = self, no twist drivers, LOD 0.
fn build_rig(root: &str, nodes: &[AnimatedNode]) -> RigData {
    let count = nodes.len() + 1;
    let mut names = vec![root.to_string()];
    let mut parents = vec![-1];
    let mut pose = vec![RigTransform { translation: [0.0; 3], rotation_xyzw: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] }];
    let mut model = vec![[0.0f64, 0.0, 0.0, 1.0]];
    for node in nodes {
        let parent = node.parent.map_or(0, |p| p + 1);
        let q = quat(&node.local.rotation);
        names.push(node.name.clone());
        parents.push(parent as i32);
        pose.push(RigTransform { translation: metres(node.local.translation), rotation_xyzw: q.map(|c| c as f32), scale: [1.0; 3] });
        model.push(quat_normalize(quat_multiply(model[parent], q)));
    }
    RigData {
        name: root.to_string(),
        version: 5,
        bone_count: count as u16,
        animated_bone_count: count as u16,
        low_precision: 0.031_25,
        high_precision: 0.000_25,
        bone_names: names,
        parent_indices: parents,
        reference_pose: pose,
        bone_types: vec![-1; count],
        mirror_indices: (0..count as i32).collect(),
        twist_drivers: vec![TwistDriver { driver_index: -1, mqn_index: -1, weight: 0.0 }; count],
        bone_map: vec![-1; BONE_MAP_SLOTS],
        model_rotations_xyzw: model.into_iter().map(|q| q.map(|c| c as f32)).collect(),
        lod_levels: vec![0; count],
        unknown_88: vec![0.0; count],
        padding_92: vec![[0; 4]; count],
        header_pointers: [0; 3],
        header_padding: [0; 16],
    }
}

fn sample(keys: &[AnimationKeyframe], time: f64, rotation: bool) -> Option<Vec<f64>> {
    let next = keys.partition_point(|key| key.time <= time);
    let (prev, next) = match (next.checked_sub(1).map(|i| &keys[i]), keys.get(next)) {
        (None, first) => return first.map(|k| k.value.clone()),
        (Some(prev), None) => return Some(prev.value.clone()),
        (Some(prev), Some(next)) => (prev, next),
    };
    let span = next.time - prev.time;
    let t = if span > 0.0 { (time - prev.time) / span } else { 0.0 };
    let sign = if rotation && prev.value.iter().zip(&next.value).map(|(a, b)| a * b).sum::<f64>() < 0.0 { -1.0 } else { 1.0 };
    let blended: Vec<f64> = prev.value.iter().zip(&next.value).map(|(a, b)| a + (sign * b - a) * t).collect();
    if !rotation {
        return Some(blended);
    }
    let length = blended.iter().map(|c| c * c).sum::<f64>().sqrt();
    Some(blended.into_iter().map(|c| c / length).collect())
}

/// Every frame's value, or none when it never leaves `rest` (one key when constant).
fn keys<const N: usize>(values: Vec<[f64; N]>, rest: [f64; N]) -> Vec<AfKey<[f32; N]>> {
    let near = |a: &[f64; N], b: &[f64; N]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < EPS);
    if values.iter().all(|v| near(v, &rest)) {
        return Vec::new();
    }
    let count = if values.iter().all(|v| near(v, &values[0])) { 1 } else { values.len() };
    values.into_iter().take(count).enumerate().map(|(frame, v)| AfKey { frame: frame as u16, value: v.map(|c| c as f32) }).collect()
}

/// `clip` sampled at 30 fps on `rig` (bone `i + 1` = `nodes[i]`); no clip = one still frame.
fn to_af(nif: &NifFile, clip: Option<&AnimationClip>, nodes: &[AnimatedNode], rig: &RigData) -> AfClip {
    let frames = clip.map_or(1, |c| (c.duration * f64::from(FPS)).round() as u16 + 1);
    let mut tracks = vec![AfTrack { target: AfTarget::Bone(0), rotations: Vec::new(), translations: Vec::new(), scalars: Vec::new(), priorities: Vec::new() }];
    for (i, node) in nodes.iter().enumerate() {
        let channel = clip.and_then(|c| c.channels.iter().find(|ch| ch.bone_name == node.name));
        // Channels without keys hold the FO4 node's own local transform (`local = parent_frame * it`).
        let fo4_rest = Xf::from_block(&nif.blocks[node.node]);
        let rest_q = quat(&node.local.rotation);
        let (mut rotations, mut translations) = (Vec::new(), Vec::new());
        for frame in 0..frames {
            let time = (f64::from(frame) / f64::from(FPS)).min(clip.map_or(0.0, |c| c.duration));
            let q = channel.and_then(|ch| sample(&ch.rotations, time, true)).map_or(fo4_rest.rotation, |q| quat_to_matrix([q[0], q[1], q[2], q[3]]));
            let t = channel.and_then(|ch| sample(&ch.translations, time, false)).map_or(fo4_rest.translation, |t| [t[0], t[1], t[2]]);
            let local = node.parent_frame.compose(&Xf { rotation: q, translation: t, scale: fo4_rest.scale });
            let mut delta = quat_normalize(quat_multiply(quat_conjugate(rest_q), quat(&local.rotation)));
            if delta[3] < 0.0 {
                delta = delta.map(|c| -c);
            }
            rotations.push(delta);
            translations.push(metres(std::array::from_fn(|k| local.translation[k] - node.local.translation[k])).map(f64::from));
        }
        tracks.push(AfTrack { target: AfTarget::Bone((i + 1) as u16), rotations: keys(rotations, [0.0, 0.0, 0.0, 1.0]), translations: keys(translations, [0.0; 3]), scalars: Vec::new(), priorities: Vec::new() });
    }
    debug_assert_eq!(tracks.len(), rig.bone_names.len());
    AfClip { frame_count: frames, root_rotation_xyzw: [0.0, 0.0, 0.0, 1.0], root_translation: [0.0; 3], header_extra: [0.0, -0.0, 0.0], preamble: Vec::new(), tracks }
}

#[cfg(test)]
mod tests {
    use super::*;
    use havok_native::starfield_anim::af::decode_af;
    use havok_native::starfield_anim::rig::parse_rig_bytes;

    /// `open.af` turns the door node from rest to about 90 deg and `close.af` brings it back; both bind to the NIF's node names.
    #[test]
    #[ignore = "needs FO4_EXTRACTED_DIR (the extracted FO4 Data)"]
    fn fo4_painted_wood_door_opens_on_its_hinge() {
        let path = std::path::Path::new(&std::env::var("FO4_EXTRACTED_DIR").expect("FO4_EXTRACTED_DIR")).join("meshes/setdressing/doors/paintedwooddoor01.nif");
        let nif = NifFile::from_bytes(&source_vfs::read(&path).expect("extracted FO4 door"), None).unwrap();
        let door = convert_fo4_door(&nif, r"SetDressing\Doors\PaintedWoodDoor01.nif", &|_| String::new()).unwrap();
        assert_eq!(door.animated, ["PaintedWoodDoorA01"]);
        let file = |suffix: &str| &door.files.iter().find(|(p, _)| p.ends_with(suffix)).unwrap_or_else(|| panic!("{suffix}")).1;
        assert!(door.files.iter().all(|(p, _)| p.starts_with("meshes/setdressing/doors/paintedwooddoor01/")));
        let rig = parse_rig_bytes(file("characterassets/skeleton.rig")).unwrap();
        assert_eq!(rig.bone_names, ["PaintedWoodDoor01", "PaintedWoodDoorA01"]);
        let out = NifFile::from_bytes(&door.mesh.nif_bytes, None).unwrap();
        let kept = out.blocks.iter().find(|b| name(b).as_deref() == Some("PaintedWoodDoorA01")).expect("animated node kept");
        assert!(matches!(kept.get_field("Collision Object"), Some(NifValue::Ref(id)) if *id >= 0), "the door's collision moves with it");
        let angle = |q: [f32; 4]| 2.0 * q[3].clamp(-1.0, 1.0).acos().to_degrees();
        for (clip, start, end) in [("open.af", 0.0, 90.0), ("close.af", 90.0, 0.0)] {
            let af = decode_af(file(clip), &rig).unwrap();
            let turn = &af.tracks[1].rotations;
            assert!(turn.len() > 2, "{clip} animates");
            for (key, want) in [(turn.first().unwrap(), start), (turn.last().unwrap(), end)] {
                assert!((angle(key.value) - want).abs() < 10.0, "{clip}: {:?} is not {want} deg", key.value);
            }
        }
        assert!(String::from_utf8_lossy(file("open.afx")).contains("<tag>Open</tag>"));
    }

    #[test]
    fn a_door_without_open_close_gets_still_clips() {
        let rig = build_rig("Ladder", &[]);
        let af = to_af(&NifFile::default(), None, &[], &rig);
        let bytes = encode_af(&af, &rig);
        let back = decode_af(&bytes, &parse_rig_bytes(&write_rig(&rig)).unwrap()).unwrap();
        assert_eq!((back.frame_count, back.tracks.len()), (1, 1));
    }
}
