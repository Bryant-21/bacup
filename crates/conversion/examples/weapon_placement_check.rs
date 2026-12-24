//! Weapon placement check: where a weapon NIF ends up in an actor's hand in one animation pose. Compares a converted weapon against its
//! source weapon (same pose, source skeleton) and a vanilla FO4 weapon of the same kind; works for FNV/FO3 (.kf) and Skyrim (.hkx) sources.
//!
//! cargo run -p conversion_native --example weapon_placement_check -- <spec.json>
//! spec: {"models":[{"label":"src","nif":"..","skeleton":"skeleton.nif|skeleton.hkx","clip":"x.kf|x.hkx",
//!   "time":0.0,"skinned":false,"weapon_bone":"Weapon","hand_bone":"Bip01 R Hand"}, ...],
//!   "compare":[["conv","src"],["conv","van"]], "required_nodes":["ProjectileNode"]}
//! Prints one JSON object: per model metrics, per comparison angles/ratios, missing nodes.

use std::collections::HashMap;

use havok_native::animation::parsers::parse_skeleton_xml;
use havok_native::animation::pose::{Pose, PoseSkeleton, QsTransform, quat_rotate};
use nif_core_native::model::{NifFile, NifValue};
use serde_json::{Value, json};

fn skeleton(path: &str) -> PoseSkeleton {
    if path.to_ascii_lowercase().ends_with(".hkx") {
        let xml = havok_native::api::havok_hkx_to_xml(&std::fs::read(path).unwrap()).unwrap();
        let record = parse_skeleton_xml(&xml).unwrap();
        PoseSkeleton {
            bone_names: record.bone_names.clone(),
            parent_indices: record.parent_indices.clone(),
            reference_local: record
                .reference_pose
                .iter()
                .map(|b| QsTransform { translation: b.t, rotation: b.q, scale: b.s })
                .collect(),
        }
    } else {
        let nif = NifFile::load(path).unwrap();
        let s = conv_anims::skeleton::extract_nif_skeleton(&nif, "source", false).unwrap();
        PoseSkeleton {
            bone_names: s.bones.iter().map(|b| b.name.clone()).collect(),
            parent_indices: s.bones.iter().map(|b| b.parent_index).collect(),
            reference_local: s
                .bones
                .iter()
                .map(|b| QsTransform { translation: b.translation, rotation: b.rotation, scale: b.scale })
                .collect(),
        }
    }
}

/// Local bone transforms of the clip at `time` (bones without a track keep the reference pose).
fn posed(skel: &PoseSkeleton, clip: Option<&str>, skel_path: &str, time: f64) -> Vec<QsTransform> {
    let mut local = skel.reference_local.clone();
    let Some(clip) = clip else { return local };
    let index = |name: &str| skel.bone_names.iter().position(|b| b.eq_ignore_ascii_case(name));
    if clip.to_ascii_lowercase().ends_with(".kf") {
        let parsed = conv_anims::parse_kf_bytes(&std::fs::read(clip).unwrap(), clip).unwrap();
        // Gamebryo plays a sequence with its accumulation root at the actor origin.
        let accum = index(&parsed.accum_root);
        for ch in parsed.channels.iter().filter(|ch| index(&ch.bone_name) != accum) {
            let Some(i) = index(&ch.bone_name) else { continue };
            if !ch.translations.is_empty() {
                let (x, y, z) = conv_anims::sample_translation(&ch.translations, time);
                local[i].translation = [x as f32, y as f32, z as f32];
            }
            if !ch.rotations.is_empty() {
                let (x, y, z, w) = conv_anims::sample_rotation(&ch.rotations, time);
                local[i].rotation = [x as f32, y as f32, z as f32, w as f32];
            }
        }
        if let Some(i) = accum {
            local[i] = QsTransform::IDENTITY;
        }
    } else {
        let xml = |p: &str| havok_native::api::havok_hkx_to_xml(&std::fs::read(p).unwrap()).unwrap();
        let record = parse_skeleton_xml(&xml(skel_path)).unwrap();
        let parsed = havok_native::animation::clip::extract_clip(&xml(clip), Some(&record)).unwrap();
        for (track, ch) in parsed.channels.iter().enumerate() {
            // extract_clip names tracks by track index; the binding maps them to bones.
            let name = parsed
                .track_to_bone_indices
                .get(track)
                .map_or(ch.bone_name.as_str(), |&bone| record.bone_names[bone as usize].as_str());
            let Some(i) = index(name) else { continue };
            let pick = |n: usize| (0..n).min_by(|a, b| {
                let ta = |k: usize| (k as f64 / (n.max(2) - 1) as f64 * parsed.duration as f64 - time).abs();
                ta(*a).total_cmp(&ta(*b))
            });
            if let Some(k) = pick(ch.translations.len()) {
                local[i].translation = ch.translations[k].value;
            }
            if let Some(k) = pick(ch.rotations.len()) {
                local[i].rotation = ch.rotations[k].value;
            }
        }
    }
    local
}

fn rotation(value: Option<&NifValue>) -> [f32; 4] {
    let mut block = nif_core_native::model::NifBlock::new(0, "NiNode");
    if let Some(value) = value {
        block.set_field("Rotation", value.clone());
    }
    conv_anims::skeleton::extract_rotation(&block)
}

fn vec3(value: Option<&NifValue>) -> [f32; 3] {
    match value {
        Some(NifValue::Vec3(v)) => *v,
        Some(NifValue::Struct(f)) => ["x", "y", "z"].map(|k| match f.get(k) {
            Some(NifValue::Float(v)) => *v as f32,
            _ => 0.0,
        }),
        _ => [0.0; 3],
    }
}

/// Every named node's transform in the NIF root's parent space (root transform included), plus the render-geometry bounds in that space.
/// nif_core's Matrix33 maps p' = M * p.
fn nif_nodes(nif: &NifFile, with_skinned: bool) -> (HashMap<String, (String, QsTransform)>, [f32; 3], [f32; 3]) {
    let mut out = HashMap::new();
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    let mut stack: Vec<(usize, QsTransform)> = nif
        .header
        .footer_roots
        .iter()
        .filter_map(|r| usize::try_from(*r).ok())
        .map(|r| (r, QsTransform::IDENTITY))
        .collect();
    while let Some((id, parent)) = stack.pop() {
        let Some(block) = nif.blocks.get(id) else { continue };
        let scale = match block.get_field("Scale") {
            Some(NifValue::Float(s)) => *s as f32,
            _ => 1.0,
        };
        let local = QsTransform {
            translation: vec3(block.get_field("Translation")),
            rotation: rotation(block.get_field("Rotation")),
            scale: [scale; 3],
        };
        let world = QsTransform::compose(&parent, &local);
        if let Some(NifValue::String(name)) = block.get_field("Name") {
            out.entry(name.to_ascii_lowercase()).or_insert((name.clone(), world.clone()));
        }
        let points = nif_core_native::operations::access::vertex_positions(block).or_else(|| {
            let data = nif.blocks.get(usize::try_from(block.get_field("Data")?.as_i64()).ok()?)?;
            match data.get_field("Vertices")? {
                NifValue::Array(v) => Some(v.iter().map(|p| vec3(Some(p))).collect()),
                _ => None,
            }
        });
        let skinned = block.get_field("Skin Instance").or(block.get_field("Skin")).is_some_and(|r| r.as_i64() >= 0);
        for p in points.into_iter().flatten().filter(|_| with_skinned || !skinned) {
            let w = apply(&world, p);
            for k in 0..3 {
                lo[k] = lo[k].min(w[k]);
                hi[k] = hi[k].max(w[k]);
            }
        }
        if let Some(NifValue::Array(children)) = block.get_field("Children") {
            for child in children {
                if let Ok(child) = usize::try_from(child.as_i64()) {
                    stack.push((child, world.clone()));
                }
            }
        }
    }
    (out, lo, hi)
}

fn apply(t: &QsTransform, p: [f32; 3]) -> [f32; 3] {
    let r = quat_rotate(&t.rotation, &[p[0] * t.scale[0], p[1] * t.scale[1], p[2] * t.scale[2]]);
    [r[0] + t.translation[0], r[1] + t.translation[1], r[2] + t.translation[2]]
}
fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn len(a: [f32; 3]) -> f32 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}
fn unit(a: [f32; 3]) -> [f32; 3] {
    let l = len(a).max(1e-9);
    [a[0] / l, a[1] / l, a[2] / l]
}
fn angle(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (a, b) = (unit(a), unit(b));
    (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]).clamp(-1.0, 1.0).acos().to_degrees()
}
fn r3(a: [f32; 3]) -> Value {
    json!([(a[0] * 1000.0).round() / 1000.0, (a[1] * 1000.0).round() / 1000.0, (a[2] * 1000.0).round() / 1000.0])
}

struct Metrics {
    json: Value,
    axes: [[f32; 3]; 3],
    body_dir: [f32; 3],
    muzzle_dir: Option<[f32; 3]>,
    projectile_y: Option<[f32; 3]>,
    grip_to_tip: f32,
    extent: f32,
    grip_offset: f32,
    nodes: Vec<String>,
}

fn measure(model: &Value) -> Metrics {
    let s = |k: &str| model[k].as_str().map(str::to_string);
    let nif_path = s("nif").unwrap();
    let skel_path = s("skeleton").unwrap();
    let skel = skeleton(&skel_path);
    let local = posed(&skel, s("clip").as_deref(), &skel_path, model["time"].as_f64().unwrap_or(0.0));
    let world = Pose::from_local(skel.clone(), local).all_model();
    let bone = |name: &str| {
        let i = skel
            .bone_names
            .iter()
            .position(|b| b.eq_ignore_ascii_case(name))
            .unwrap_or_else(|| panic!("{skel_path}: no bone {name}"));
        world[i].clone()
    };
    let weapon = bone(&s("weapon_bone").unwrap());
    let hand = bone(&s("hand_bone").unwrap());
    let nif = NifFile::load(&nif_path).unwrap();
    // Skinned shapes (Skyrim bows, crossbows) are measured in their node space: "skinned": true.
    let (nodes, min, max) = nif_nodes(&nif, model["skinned"].as_bool().unwrap_or(false));
    assert!(min[0] <= max[0], "{nif_path}: no unskinned geometry");
    struct B { min: [f32; 3], max: [f32; 3] }
    let bounds = B { min, max };
    let corners: Vec<[f32; 3]> = (0..8)
        .map(|i| {
            [
                if i & 1 == 0 { bounds.min[0] } else { bounds.max[0] },
                if i & 2 == 0 { bounds.min[1] } else { bounds.max[1] },
                if i & 4 == 0 { bounds.min[2] } else { bounds.max[2] },
            ]
        })
        .collect();
    let center = [0, 1, 2].map(|k| (bounds.min[k] + bounds.max[k]) * 0.5);
    let extent = len(sub(bounds.max, bounds.min));
    // Tip = the bound corner farthest from the grip (the weapon root sits in the hand).
    let tip = corners.iter().copied().max_by(|a, b| len(*a).total_cmp(&len(*b))).unwrap();
    let origin = weapon.translation;
    let center_c = apply(&weapon, center);
    let tip_c = apply(&weapon, tip);
    let body_dir = unit(sub(center_c, origin));
    let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|axis| quat_rotate(&weapon.rotation, &axis));
    let muzzle = nodes.get("projectilenode").map(|(_, t)| t.clone());
    let muzzle_c = muzzle.as_ref().map(|t| apply(&weapon, t.translation));
    let muzzle_dir = muzzle_c.map(|m| unit(sub(m, center_c)));
    let muzzle_axis_y = muzzle.as_ref().map(|t| quat_rotate(&weapon.rotation, &quat_rotate(&t.rotation, &[0.0, 1.0, 0.0])));
    let grip_offset = len(sub(origin, hand.translation));
    // Actor frame from the pose: right = left hand -> right hand, up = pelvis -> head.
    let frame = s("left_hand_bone").zip(s("head_bone")).zip(s("pelvis_bone")).map(|((l, h), p)| {
        let right_ref = s("right_ref_bone").map_or(hand.translation, |r| bone(&r).translation);
        let right = unit(sub(right_ref, bone(&l).translation));
        let up = unit(sub(bone(&h).translation, bone(&p).translation));
        let forward = unit([up[1] * right[2] - up[2] * right[1], up[2] * right[0] - up[0] * right[2], up[0] * right[1] - up[1] * right[0]]);
        json!({"right": r3(right), "up": r3(up), "forward": r3(forward),
            "body_dir_vs_forward_deg": angle(body_dir, forward)})
    });
    let grip_to_tip = len(sub(muzzle_c.unwrap_or(tip_c), hand.translation));
    let mut names: Vec<String> = nodes.values().map(|(n, _)| n.clone()).collect();
    names.sort();
    Metrics {
        json: json!({
            "nif": nif_path, "bounds_min": r3(bounds.min), "bounds_max": r3(bounds.max), "extent": extent,
            "nif_local_body_dir": r3(unit(center)),
            "nif_local_muzzle": muzzle.as_ref().map(|t| r3(t.translation)),
            "weapon_axes_in_actor": (axes.map(r3)), "body_dir_in_actor": r3(body_dir),
            "muzzle_in_actor": muzzle_c.map(r3), "muzzle_dir_in_actor": muzzle_dir.map(r3),
            "projectile_node_y_in_actor": muzzle_axis_y.map(r3),
            "projectile_node_y_vs_barrel_deg": muzzle_axis_y.zip(muzzle_dir).map(|(a, b)| angle(a, b)),
            "hand": r3(hand.translation), "weapon_bone": r3(origin), "grip_offset": grip_offset,
            "grip_to_tip": grip_to_tip, "actor_frame": frame,
            "probes": model["probe_bones"].as_array().map(|names| names.iter().filter_map(Value::as_str)
                .map(|n| (n.to_string(), json!({"t": r3(bone(n).translation), "q": bone(n).rotation})))
                .collect::<serde_json::Map<_, _>>()),
        }),
        axes,
        body_dir,
        muzzle_dir,
        projectile_y: muzzle_axis_y,
        grip_to_tip,
        extent,
        grip_offset,
        nodes: names,
    }
}

fn main() {
    let spec: Value = serde_json::from_slice(&std::fs::read(std::env::args().nth(1).unwrap()).unwrap()).unwrap();
    let mut metrics = HashMap::new();
    let mut out = json!({"models":{}, "compare":[], "missing_nodes":{}});
    for model in spec["models"].as_array().unwrap() {
        let label = model["label"].as_str().unwrap().to_string();
        let m = measure(model);
        out["models"][&label] = m.json.clone();
        out["models"][&label]["nodes"] = json!(m.nodes);
        metrics.insert(label, m);
    }
    for pair in spec["compare"].as_array().into_iter().flatten() {
        let (a, b) = (pair[0].as_str().unwrap(), pair[1].as_str().unwrap());
        let (ma, mb) = (&metrics[a], &metrics[b]);
        out["compare"].as_array_mut().unwrap().push(json!({
            "a": a, "b": b,
            "body_dir_deg": angle(ma.body_dir, mb.body_dir),
            "muzzle_dir_deg": ma.muzzle_dir.zip(mb.muzzle_dir).map(|(x, y)| angle(x, y)),
            "projectile_node_y_deg": ma.projectile_y.zip(mb.projectile_y).map(|(x, y)| angle(x, y)),
            "weapon_axis_deg": ([0, 1, 2].map(|k| angle(ma.axes[k], mb.axes[k]))),
            "extent_ratio": ma.extent / mb.extent,
            "grip_to_tip_ratio": ma.grip_to_tip / mb.grip_to_tip,
            "grip_offset": [ma.grip_offset, mb.grip_offset],
        }));
    }
    for label in spec["check_nodes"].as_array().into_iter().flatten() {
        let label = label.as_str().unwrap();
        let have: Vec<String> = metrics[label].nodes.iter().map(|n| n.to_ascii_lowercase()).collect();
        let missing: Vec<&str> = spec["required_nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|n| !have.contains(&n.to_ascii_lowercase()))
            .collect();
        out["missing_nodes"][label] = json!(missing);
    }
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}
