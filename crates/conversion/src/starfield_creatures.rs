//! Starfield creature -> FO4 creature: the `.rig` becomes a FO4 `skeleton.hkx` and `skeleton.nif` (bone tree, embedded
//! ragdoll, CharacterController), the `.af` clips become `.hkx` clips, and a new FO4 root + core behavior graph plays them.
//! The FO4 side keeps the Starfield bone names; translations are FO4 game units (69.99125 per metre) in the NIF and Havok files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use conv_anims::{
    AnimationClip, AnimationEvent, AnimationKeyframe, BoneChannel, FnvClipMotion, FnvExtractedMotionPolicy, Interpolation,
    clip_to_havok_xml_and_samples,
};
use conv_anims::skeleton::{NifSkeleton, SkeletonBone, skeleton_to_hkx_xml, validate_packed_skeleton_xml};
use conv_rigs::{
    BoneDecl, CapabilityBlenderChild, CapabilityClipRole, CapabilityGraphManifest, CapabilityLocomotionDirection,
    CapabilityRoleGenerator, Capsule, ClipBinding, ClipDecl, ClipMotionPolicy, CreatureClipRole, CreatureControllerDecl,
    CreatureGraphTemplate, CreatureManifest, EventDecl, EventUsage, GraphDeclarations, NoRagdollReason, RagdollDisposition,
    PropertyDecl, ScaffoldPaths, SkeletonDecl, SourceOwnedRagdollReceipt, VariableDecl, VariableType, VariableValue, pack_capability_scaffold,
};
use havok_native::animation::pose::{quat_conjugate, quat_mul};
use havok_native::convert::creature_ragdoll::{
    QsTransformIr, RigBoneIr, RigSkeletonIr, lower_primitive_shapes_to_fo4_convex_hulls, reconstruct_fo4_creature_ragdoll_packfile,
};
use havok_native::starfield_anim::af::{AfTarget, decode_af};
use havok_native::starfield_anim::afx::{AfxData, parse_afx_str};
use havok_native::starfield_anim::rig::{RigData, parse_rig_bytes};
use nif_core_native::creature_ragdoll::{install_fo4_creature_controller_collision, install_fo4_creature_ragdoll_collision};
use nif_core_native::model::{NifFile, NifValue};
use nif_core_native::starfield_ragdoll::read_starfield_ragdoll;

use crate::ConversionError;

pub const FO4_UNITS_PER_METRE: f32 = 69.99125;
const FPS: f64 = 30.0;
/// BSXFlags of the vanilla FO4 creature skeleton.nif (Havok, ragdoll, complex, articulated).
const SKELETON_BSX: u64 = 198;
const RAGDOLL_HULL_SEGMENTS: usize = 8;

/// The clips a role takes, first stem that exists wins (some families add a `relaxed_` / `ready_` stance prefix).
const ROLE_CLIPS: &[(Role, &[&str])] = &[
    (Role::Idle, &["relaxed_idle", "idle", "ready_idle", "alert_idle"]),
    (Role::Walk, &["walkforward", "relaxed_walkforward", "ready_walkforward"]),
    (Role::Run, &["runforward", "relaxed_runforward", "ready_runforward", "jogforward", "relaxed_jogforward", "ready_jogforward"]),
    (Role::TurnLeft, &["turninplace_left90", "relaxed_turninplace_left90", "ready_turninplace_left90"]),
    (Role::TurnRight, &["turninplace_right90", "relaxed_turninplace_right90", "ready_turninplace_right90"]),
    (Role::Hurt, &["staggerbackwardsmall", "staggerforward", "flinch_torso01", "flinch_torso", "staggerbackwardmedium", "flinch01"]),
    (Role::Death, &["death_forward01", "death_backward01", "death_moving_forward01", "death01"]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Idle,
    Walk,
    Run,
    TurnLeft,
    TurnRight,
    Hurt,
    Death,
    Melee,
    Ranged,
}

#[derive(Debug, Clone)]
pub struct CreatureSource {
    /// Folder under the Starfield `meshes/actors/`.
    pub actor_dir: String,
    /// FO4 output folder under `meshes/actors/`, also the Havok project name.
    pub folder: String,
    /// The race's `ATKE` attack events; each one whose clip exists becomes a FO4 melee state triggered by [`fo4_attack_event`].
    pub attack_events: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConvertedClip {
    pub role: Role,
    pub stem: String,
    /// Data-relative runtime path.
    pub path: String,
    pub trigger_event: Option<String>,
    pub frames: usize,
    pub events: Vec<String>,
    /// Root speed in game units per second (planar).
    pub speed: f32,
    pub animation_driven: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CreatureReport {
    pub bone_count: usize,
    pub skeleton_hkx: PathBuf,
    pub skeleton_nif: PathBuf,
    pub ragdoll_hkx: Option<PathBuf>,
    pub ragdoll_bodies: usize,
    pub clips: Vec<ConvertedClip>,
    /// Data-relative runtime paths of the project, character, root and core behaviors.
    pub behavior_files: Vec<PathBuf>,
    /// FO4 project path the RACE's behavior graph slot points at.
    pub project: String,
    pub skeleton_model: String,
    /// Melee events with their clip, the RACE `ATKE` values to write.
    pub melee_events: Vec<String>,
    pub notes: Vec<String>,
}

pub use conv_rules_starfield::translate::actors::{fo4_attack_event, fo4_folder, fo4_ranged_event, ranged_clips, NATIVE_CREATURE, NATIVE_FAMILIES};

fn invalid(message: impl Into<String>) -> ConversionError {
    ConversionError::InvalidData(message.into())
}

fn read(path: &Path) -> Result<Vec<u8>, ConversionError> {
    source_vfs::read(path).map_err(|err| invalid(format!("{}: {err}", path.display())))
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), ConversionError> {
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|err| invalid(format!("{}: {err}", path.display())))?;
    std::fs::write(path, bytes).map_err(|err| invalid(format!("{}: {err}", path.display())))
}

fn data_path(out_data: &Path, runtime: &str) -> PathBuf {
    runtime.split('\\').fold(out_data.join("meshes"), |path, part| path.join(part))
}

fn units(v: [f32; 3]) -> [f32; 3] {
    v.map(|c| c * FO4_UNITS_PER_METRE)
}

pub fn convert_starfield_creature(sf_meshes: &Path, out_data: &Path, source: &CreatureSource) -> Result<CreatureReport, ConversionError> {
    let actor = sf_meshes.join("actors").join(&source.actor_dir);
    let rig = parse_rig_bytes(&read(&actor.join("characterassets/skeleton.rig"))?).map_err(|err| invalid(format!("{}: {err}", source.actor_dir)))?;
    let folder = &source.folder;
    let root = format!("Actors\\{folder}");
    let mut report = CreatureReport {
        bone_count: rig.bone_names.len(),
        project: format!("{root}\\{folder}Project.hkx"),
        skeleton_model: format!("{root}\\CharacterAssets\\skeleton.nif"),
        ..CreatureReport::default()
    };

    let skeleton = NifSkeleton {
        name: folder.clone(),
        bones: (0..rig.bone_names.len())
            .map(|bone| SkeletonBone {
                name: rig.bone_names[bone].clone(),
                parent_index: rig.parent_indices[bone],
                translation: units(rig.reference_pose[bone].translation),
                rotation: rig.reference_pose[bone].rotation_xyzw,
                scale: [1.0; 3],
            })
            .collect(),
        float_slot_names: Vec::new(),
    };
    let skeleton_runtime = format!("{root}\\CharacterAssets\\skeleton.hkx");
    let skeleton_xml = skeleton_to_hkx_xml(&skeleton);
    let skeleton_hkx = havok_native::api::havok_xml_to_hkx(&skeleton_xml).map_err(|err| invalid(format!("pack skeleton.hkx: {err}")))?;
    validate_packed_skeleton_xml(
        &havok_native::api::havok_hkx_to_xml(&skeleton_hkx).map_err(|err| invalid(format!("re-read skeleton.hkx: {err}")))?,
        &skeleton,
    )?;
    report.skeleton_hkx = data_path(out_data, &skeleton_runtime);
    write(&report.skeleton_hkx, &skeleton_hkx)?;

    let animation_skeleton = RigSkeletonIr {
        name: folder.clone(),
        bones: skeleton
            .bones
            .iter()
            .map(|bone| RigBoneIr {
                name: bone.name.clone(),
                parent: usize::try_from(bone.parent_index).ok(),
                reference_pose: QsTransformIr { translation: bone.translation, rotation: bone.rotation, scale: [1.0; 3] },
                lock_translation: false,
            })
            .collect(),
    };
    let mut nif = skeleton_nif(&rig)?;
    let ragdoll_source = actor.join("characterassets/skeleton_ref.nif");
    let ragdoll = match NifFile::load(&ragdoll_source) {
        // Turrets, cameras and larvae ship a skeleton_ref with collision but no ragdoll system.
        Ok(vanilla) if !vanilla.blocks.iter().any(|b| b.type_name == "bhkRagdollSystem") => {
            report.notes.push(format!("no ragdoll: {} has no bhkRagdollSystem", ragdoll_source.display()));
            RagdollDisposition::NoRagdoll { reason: NoRagdollReason::SourceHasNoRagdoll }
        }
        Ok(vanilla) => {
            let ir = read_starfield_ragdoll(&vanilla, animation_skeleton).map_err(|err| invalid(format!("{}: {err}", ragdoll_source.display())))?;
            let lowered = lower_primitive_shapes_to_fo4_convex_hulls(&ir, RAGDOLL_HULL_SEGMENTS).map_err(|err| invalid(format!("ragdoll hulls: {err}")))?;
            report.ragdoll_bodies = install_fo4_creature_ragdoll_collision(&mut nif, &lowered).map_err(|err| invalid(format!("install ragdoll: {err}")))?;
            let bytes = reconstruct_fo4_creature_ragdoll_packfile(&lowered).map_err(|err| invalid(format!("Ragdoll.hkx: {err}")))?;
            let runtime = format!("{root}\\CharacterAssets\\Ragdoll.hkx");
            let path = data_path(out_data, &runtime);
            write(&path, &bytes)?;
            report.ragdoll_hkx = Some(path);
            RagdollDisposition::SourceOwned {
                runtime_path: runtime,
                receipt: SourceOwnedRagdollReceipt { byte_len: bytes.len() as u64, blake3: blake3::hash(&bytes).to_hex().to_string(), powered_ragdoll: None },
            }
        }
        Err(err) => {
            report.notes.push(format!("no ragdoll: {}: {err}", ragdoll_source.display()));
            RagdollDisposition::NoRagdoll { reason: NoRagdollReason::SourceHasNoRagdoll }
        }
    };
    let (height, radius) = controller_capsule(&rig);
    install_fo4_creature_controller_collision(&mut nif, height / FO4_UNITS_PER_METRE, radius / FO4_UNITS_PER_METRE, [0.0, 0.0, 1.0])
        .map_err(|err| invalid(format!("CharacterController: {err}")))?;
    report.skeleton_nif = data_path(out_data, &report.skeleton_model);
    let bytes = nif.to_bytes().map_err(|err| invalid(format!("skeleton.nif: {err}")))?;
    write(&report.skeleton_nif, &bytes)?;

    let anims = actor.join("animations");
    let mut picks: Vec<(Role, String, Option<String>)> = Vec::new();
    for (role, stems) in ROLE_CLIPS {
        match stems.iter().find(|stem| source_vfs::is_file(&anims.join(format!("{stem}.af"))) && !is_additive(&anims, stem)) {
            Some(stem) => picks.push((*role, stem.to_string(), None)),
            None => report.notes.push(format!("no {role:?} clip (tried {})", stems.join(", "))),
        }
    }
    let melee_clips = melee_stems(&anims);
    let mut seen = BTreeSet::new();
    for event in &source.attack_events {
        let trigger = fo4_attack_event(event);
        if !seen.insert(trigger.to_ascii_lowercase()) {
            continue;
        }
        match attack_clip(event, &melee_clips) {
            Some(stem) => {
                if !stem.eq_ignore_ascii_case(event) {
                    report.notes.push(format!("attack event {event} plays {stem}"));
                }
                picks.push((Role::Melee, stem, Some(trigger)));
            }
            None => report.notes.push(format!("attack event {event} has no clip")),
        }
    }
    for (ordinal, stem) in ranged_clips(&source.actor_dir).iter().enumerate() {
        if source_vfs::is_file(&anims.join(format!("{stem}.af"))) {
            picks.push((Role::Ranged, stem.to_string(), Some(fo4_ranged_event(&source.actor_dir, ordinal + 1))));
        } else {
            report.notes.push(format!("ranged clip {stem} is missing"));
        }
    }
    let binding = ClipBinding {
        skeleton_path: skeleton_runtime.clone(),
        original_skeleton_name: folder.clone(),
        declared_transform_tracks: rig.bone_names.len(),
        transform_track_to_bone_indices: (0..rig.bone_names.len()).collect(),
        declared_float_tracks: 0,
        float_track_to_float_slot_indices: Vec::new(),
    };
    let mut clip_decls: Vec<ClipDecl> = Vec::new();
    for (role, stem, trigger) in picks {
        let runtime = format!("{root}\\Animations\\{stem}.hkx");
        // Attacks sharing a clip convert it once.
        if let Some(done) = report.clips.iter().find(|c| c.stem == stem).cloned() {
            report.clips.push(ConvertedClip { role, trigger_event: trigger, ..done });
            continue;
        }
        let afx = source_vfs::read_to_string(anims.join(format!("{stem}.afx"))).ok().and_then(|text| parse_afx_str(&text).ok());
        let (clip, flattened) = to_fo4_clip(&read(&anims.join(format!("{stem}.af")))?, afx.as_ref(), &rig, &stem)?;
        if flattened {
            report.notes.push(format!("{stem}: vertical/pitch/roll root motion flattened to planar + yaw"));
        }
        let decl = ClipDecl { name: stem.clone(), path: runtime.clone(), binding: binding.clone(), looping: matches!(role, Role::Idle | Role::Walk | Role::Run) };
        let (xml, samples, motion) = clip_to_havok_xml_and_samples(&clip, &decl, &[], folder, FPS, FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame)
            .map_err(|err| invalid(format!("{stem}: {err}")))?;
        let bytes = conv_anims::pack_clip_xml(&xml, samples).map_err(|err| invalid(format!("pack {stem}: {err}")))?;
        conv_anims::validate_staged_fo4_animation(&bytes).map_err(|err| invalid(format!("re-read {stem}: {err}")))?;
        write(&data_path(out_data, &runtime), &bytes)?;
        let (frames, end) = match motion {
            FnvClipMotion::InPlace => (0, [0.0; 2]),
            FnvClipMotion::ExtractedPlanar { sample_count, end_displacement, .. } | FnvClipMotion::ExtractedPlanarYaw { sample_count, end_displacement, .. } => (sample_count, end_displacement),
        };
        let speed = if clip.duration > 0.0 { (end[0].hypot(end[1]) / clip.duration) as f32 } else { 0.0 };
        report.clips.push(ConvertedClip {
            role,
            stem: stem.clone(),
            path: runtime,
            trigger_event: trigger,
            frames,
            events: clip.events.iter().map(|e| e.text.clone()).collect(),
            speed,
            animation_driven: frames > 0 && !matches!(role, Role::Idle | Role::Walk | Role::Run),
        });
        clip_decls.push(decl);
    }

    let graph = capability_graph(&report.clips, locomotion(&source.actor_dir))?;
    let head_bone = turret_head_bone(&rig);
    let core = declarations(&graph, false, head_bone);
    let root_declarations = declarations(&graph, matches!(ragdoll, RagdollDisposition::SourceOwned { .. }), head_bone);
    let manifest = CreatureManifest {
        creature_name: folder.clone(),
        visual_skeleton_nif: report.skeleton_model.clone(),
        animation_skeleton: SkeletonDecl {
            path: skeleton_runtime.clone(),
            runtime_name: folder.clone(),
            bones: skeleton
                .bones
                .iter()
                .map(|bone| BoneDecl { name: bone.name.clone(), parent_index: usize::try_from(bone.parent_index).ok() })
                .collect(),
            float_slots: Vec::new(),
        },
        controller: CreatureControllerDecl {
            collision_filter_info: 1,
            rigid_body_type: 255,
            model_up_ms: [0.0, 0.0, 1.0, 0.0],
            model_forward_ms: [0.0, 1.0, 0.0, 0.0],
            model_right_ms: [1.0, 0.0, 0.0, 0.0],
            model_scale: 1.0,
        },
        ragdoll,
        clips: clip_decls,
        property_sequences: Vec::new(),
        idle_clip: report.clips.iter().find(|c| c.role == Role::Idle).map(|c| c.stem.clone()).ok_or_else(|| invalid("no idle clip"))?,
        capsule: Capsule { height: height / FO4_UNITS_PER_METRE, radius: radius / FO4_UNITS_PER_METRE },
        paths: ScaffoldPaths {
            project: report.project.clone(),
            character: format!("{root}\\Characters\\{folder}.hkx"),
            root_behavior: format!("{root}\\Behaviors\\{folder}RootBehavior.hkx"),
            core_behavior: format!("{root}\\Behaviors\\{folder}CoreBehavior.hkx"),
        },
        root: root_declarations,
        core,
    };
    let packed = pack_capability_scaffold(&manifest, &graph, out_data.join("meshes")).map_err(|err| invalid(format!("{folder} behavior: {err}")))?;
    report.behavior_files = packed.artifacts.iter().map(|a| a.hkx_path.clone()).collect();
    report.melee_events = report.clips.iter().filter_map(|c| c.trigger_event.clone()).collect();
    Ok(report)
}

/// Full-pose melee attack clips under `animations\` (lowercase stems).
fn melee_stems(anims: &Path) -> Vec<String> {
    let mut stems: Vec<String> = source_vfs::read_dir(anims)
        .into_iter()
        .flatten()
        .filter_map(|e| e.file_name()?.to_str()?.strip_suffix(".af").map(str::to_ascii_lowercase))
        .filter(|stem| stem.starts_with("meleeattack") && !is_additive(anims, stem))
        .collect();
    stems.sort();
    stems
}

/// The clip a Starfield attack event plays: its own, else a clip of the same attack kind (power and numbering
/// aside), else the family's `meleeattack01`, else its first melee clip.
/// shortcut: Starfield picks clips through the `.agx` attack tables; upgrade by reading them.
fn attack_clip(event: &str, stems: &[String]) -> Option<String> {
    let own = event.to_ascii_lowercase();
    let kind = |s: &str| s.replace("power", "").trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
    stems
        .iter()
        .find(|s| **s == own)
        .or_else(|| stems.iter().find(|s| kind(s) == kind(&own)))
        .or_else(|| stems.iter().find(|s| *s == "meleeattack01"))
        .or_else(|| stems.first())
        .cloned()
}

/// Whether the clip's sidecar marks it additive (an offset on another pose, not a full pose).
fn is_additive(anims: &Path, stem: &str) -> bool {
    source_vfs::read_to_string(anims.join(format!("{stem}.afx")))
        .ok()
        .and_then(|text| parse_afx_str(&text).ok())
        .is_some_and(|afx| afx.flags.iter().any(|f| f.eq_ignore_ascii_case("Additive")))
}

/// Starfield `.afx` event -> FO4 clip annotation; `None` drops it (foley, camera, pathing markers).
fn fo4_annotation(name: &str) -> Option<&'static str> {
    Some(match name {
        "FootLeft" => "FootLeft",
        "FootRight" => "FootRight",
        "SyncLeftFoot" => "SyncLeft",
        "SyncRightFoot" => "SyncRight",
        "HitFrame" => "HitFrame",
        "PreHitFrame" => "preHitFrame",
        "WeaponSwing" => "weaponSwing",
        "WeaponFire" => "weaponFire",
        // Starfield deaths hand over with AddRagdollToWorld (paired with RemoveCharacterControllerFromWorld).
        "AddRagdollToWorld" => "Ragdoll",
        _ => return None,
    })
}

fn quat_matrix(q: [f32; 4]) -> [[f32; 3]; 3] {
    let [x, y, z, w] = q;
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

/// The vanilla FO4 creature `skeleton.nif` shape: `SkeletonExport` (BSX, BBX) over the bone tree.
fn skeleton_nif(rig: &RigData) -> Result<NifFile, ConversionError> {
    let mut nif = NifFile::new("fo4");
    nif.blocks[0].type_name = "NiNode".into();
    nif.header.block_type_names[0] = "NiNode".into();
    nif.blocks[0].set_field("Name", NifValue::String("SkeletonExport".into()));
    let (min, max) = model_bounds(rig);
    let center = [(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0, (min[2] + max[2]) / 2.0];
    let half = [(max[0] - min[0]) / 2.0, (max[1] - min[1]) / 2.0, (max[2] - min[2]) / 2.0];
    let vec = |v: [f32; 3]| NifValue::Struct(["x", "y", "z"].into_iter().zip(v).map(|(k, c)| (k.to_string(), NifValue::Float(f64::from(c)))).collect());
    let bsx = nif.add_block("BSXFlags", Some([("Name".to_string(), NifValue::String("BSX".into())), ("Integer Data".to_string(), NifValue::UInt(SKELETON_BSX))].into_iter().collect()));
    let bbx = nif.add_block(
        "BSBound",
        Some([("Name".to_string(), NifValue::String("BBX".into())), ("Center".to_string(), vec(center)), ("Dimensions".to_string(), vec(half))].into_iter().collect()),
    );
    nif.blocks[0].set_field("Num Extra Data List", NifValue::UInt(2));
    nif.blocks[0].set_field("Extra Data List", NifValue::Array(vec![NifValue::Ref(bsx as i32), NifValue::Ref(bbx as i32)]));
    let mut nodes = Vec::with_capacity(rig.bone_names.len());
    for bone in 0..rig.bone_names.len() {
        let pose = &rig.reference_pose[bone];
        let fields = [
            ("Name".to_string(), NifValue::String(rig.bone_names[bone].clone())),
            ("Flags".to_string(), NifValue::UInt(14)),
            ("Translation".to_string(), NifValue::Vec3(units(pose.translation))),
            ("Rotation".to_string(), NifValue::Matrix33(quat_matrix(pose.rotation_xyzw))),
            ("Scale".to_string(), NifValue::Float(1.0)),
        ];
        nodes.push(nif.add_block("NiNode", Some(fields.into_iter().collect())));
    }
    let mut children: BTreeMap<usize, Vec<i32>> = BTreeMap::new();
    for (bone, node) in nodes.iter().enumerate() {
        let parent = usize::try_from(rig.parent_indices[bone]).map_or(0, |p| nodes[p]);
        children.entry(parent).or_default().push(*node as i32);
    }
    for (parent, kids) in children {
        nif.blocks[parent].set_field("Num Children", NifValue::UInt(kids.len() as u64));
        nif.blocks[parent].set_field("Children", NifValue::Array(kids.into_iter().map(NifValue::Ref).collect()));
    }
    Ok(nif)
}

/// Model-space bone positions, game units.
fn model_positions(rig: &RigData) -> Vec<[f32; 3]> {
    let mut rotation: Vec<[f32; 4]> = Vec::with_capacity(rig.bone_names.len());
    let mut position: Vec<[f32; 3]> = Vec::with_capacity(rig.bone_names.len());
    for bone in 0..rig.bone_names.len() {
        let pose = &rig.reference_pose[bone];
        let local = units(pose.translation);
        match usize::try_from(rig.parent_indices[bone]) {
            Ok(parent) => {
                let m = quat_matrix(rotation[parent]);
                let p = position[parent];
                position.push(std::array::from_fn(|i| p[i] + m[i][0] * local[0] + m[i][1] * local[1] + m[i][2] * local[2]));
                rotation.push(quat_mul(&rotation[parent], &pose.rotation_xyzw));
            }
            Err(_) => {
                position.push(local);
                rotation.push(pose.rotation_xyzw);
            }
        }
    }
    position
}

fn model_bounds(rig: &RigData) -> ([f32; 3], [f32; 3]) {
    let positions = model_positions(rig);
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    for p in &positions {
        for i in 0..3 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    min[2] = min[2].min(0.0);
    (min, max)
}

/// Controller capsule (height, radius), game units: the rest pose's bounds, radius the narrower
/// horizontal half-extent.
// shortcut: bone bounds, not the skinned mesh's; vanilla FO4 races also size the capsule from RACE data.
fn controller_capsule(rig: &RigData) -> (f32, f32) {
    let (min, max) = model_bounds(rig);
    let radius = ((max[0] - min[0]).min(max[1] - min[1]) / 2.0).max(5.0);
    let height = (max[2] - min[2]).max(radius * 2.0 + 1.0);
    (height, radius)
}

fn yaw(q: [f32; 4]) -> f32 {
    let [x, y, z, w] = q;
    (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z))
}

fn key(time: f64, value: impl IntoIterator<Item = f32>) -> AnimationKeyframe {
    AnimationKeyframe { time, value: value.into_iter().map(f64::from).collect(), interpolation: Interpolation::Linear }
}

/// A decoded `.af` as a FO4 clip in game units, every bone keyed every frame. The root keeps only
/// planar travel and yaw (FO4 extracts those as the reference frame); returns whether it dropped more.
fn to_fo4_clip(bytes: &[u8], afx: Option<&AfxData>, rig: &RigData, stem: &str) -> Result<(AnimationClip, bool), ConversionError> {
    let af = decode_af(bytes, rig).map_err(|err| invalid(format!("{stem}: {err}")))?;
    let frames = usize::from(af.frame_count.max(1));
    let duration = (frames - 1) as f64 / FPS;
    let tracks: BTreeMap<u16, _> = af
        .tracks
        .iter()
        .filter_map(|track| match track.target {
            AfTarget::Bone(bone) => Some((bone, track)),
            AfTarget::NameHash(_) => None,
        })
        .collect();
    let mut flattened = false;
    let channels = (0..rig.bone_names.len())
        .map(|bone| {
            let rest = &rig.reference_pose[bone];
            let track = tracks.get(&(bone as u16));
            let mut rotations = Vec::with_capacity(frames);
            let mut translations = Vec::with_capacity(frames);
            let start_rotation = track.and_then(|t| t.rotation_at(0)).map_or(rest.rotation_xyzw, |k| quat_mul(&rest.rotation_xyzw, &k));
            let start_z = rest.translation[2] + track.and_then(|t| t.translation_at(0)).map_or(0.0, |k| k[2]);
            for frame in 0..frames {
                let time = frame as f64 / FPS;
                let mut rotation = track.and_then(|t| t.rotation_at(frame as u16)).map_or(rest.rotation_xyzw, |k| quat_mul(&rest.rotation_xyzw, &k));
                let mut translation: [f32; 3] = std::array::from_fn(|i| rest.translation[i] + track.and_then(|t| t.translation_at(frame as u16)).map_or(0.0, |k| k[i]));
                if bone == 0 {
                    let delta = quat_mul(&quat_conjugate(&start_rotation), &rotation);
                    let turn = yaw(delta) / 2.0;
                    let planar = quat_mul(&start_rotation, &[0.0, 0.0, turn.sin(), turn.cos()]);
                    if (translation[2] - start_z).abs() > 1e-4 || quat_mul(&quat_conjugate(&planar), &rotation)[3].abs() < 1.0 - 1e-6 {
                        flattened = true;
                    }
                    rotation = planar;
                    translation[2] = start_z;
                }
                rotations.push(key(time, rotation));
                translations.push(key(time, units(translation)));
            }
            BoneChannel { bone_name: rig.bone_names[bone].clone(), rotations, translations, scales: Vec::new() }
        })
        .collect();
    let last = frames as i32 - 1;
    let events = afx
        .map(|afx| {
            afx.events
                .iter()
                .filter_map(|event| {
                    let time = f64::from(event.frame.clamp(0, last)) / FPS;
                    fo4_annotation(&event.name).map(|text| AnimationEvent { time, source_time: time, text: text.to_string() })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((
        AnimationClip {
            name: stem.to_string(),
            source_start_time: 0.0,
            source_stop_time: duration,
            duration,
            cycle_type: "loop".into(),
            frequency: 1.0,
            accum_root: rig.bone_names[0].clone(),
            channels,
            events,
            ..AnimationClip::default()
        },
        flattened,
    ))
}

fn event(name: &str, usage: EventUsage) -> EventDecl {
    EventDecl { name: name.to_string(), usage, flags: 0 }
}

fn role(role: CreatureClipRole, clip: &ConvertedClip, state: &str, trigger: Option<&str>, generator: CapabilityRoleGenerator) -> CapabilityClipRole {
    CapabilityClipRole {
        equipment_index: None,
        role,
        state_name: state.to_string(),
        clip_name: clip.stem.clone(),
        generator,
        trigger_event: trigger.map(str::to_string),
        trigger_aliases: Vec::new(),
        motion: ClipMotionPolicy { animation_driven: clip.animation_driven, extracted_planar_reference_frames: if clip.animation_driven { clip.frames } else { 0 } },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locomotion {
    Ground,
    Fly,
    Swim,
    Stationary,
}

/// Starfield families that hover/fly, swim, or stand fixed.
pub fn locomotion(actor_dir: &str) -> Locomotion {
    match actor_dir.to_ascii_lowercase().as_str() {
        "flyera" | "mantaa" | "floatera" => Locomotion::Fly,
        "swimmera" => Locomotion::Swim,
        "ballisticturret" | "laserturret" | "securitycamera" => Locomotion::Stationary,
        _ => Locomotion::Ground,
    }
}

/// The FO4 capability graph over the converted clips, with FO4's standard trigger events (`conv_rigs::deterministic_standard_event`).
fn capability_graph(clips: &[ConvertedClip], locomotion: Locomotion) -> Result<CapabilityGraphManifest, ConversionError> {
    let find = |r: Role| clips.iter().find(|c| c.role == r);
    let idle = find(Role::Idle).ok_or_else(|| invalid("no idle clip"))?;
    let idle_role = if locomotion == Locomotion::Stationary { CreatureClipRole::StationaryIdle } else { CreatureClipRole::Idle };
    let mut roles = vec![role(idle_role, idle, &idle.stem, None, CapabilityRoleGenerator::Single)];
    let mut events: BTreeMap<String, EventDecl> = BTreeMap::new();
    let mut add = |name: &str, usage| {
        events.insert(name.to_ascii_lowercase(), event(name, usage));
    };
    add("Idle", EventUsage::Generic);
    let forward = find(Role::Walk).or_else(|| find(Role::Run)).filter(|_| locomotion != Locomotion::Stationary);
    if let Some(walk) = forward {
        let speeds: Vec<CapabilityBlenderChild> = [Role::Walk, Role::Run]
            .into_iter()
            .filter_map(find)
            .map(|clip| CapabilityBlenderChild { clip_name: clip.stem.clone(), weight_bits: clip.speed.to_bits(), world_from_model_weight_bits: 1.0_f32.to_bits() })
            .collect();
        add("moveStart", EventUsage::Generic);
        let travel = CapabilityRoleGenerator::Locomotion { directions: vec![CapabilityLocomotionDirection { direction_bits: 0.0_f32.to_bits(), speeds }] };
        roles.push(role(CreatureClipRole::GroundForward, walk, "moveStart", Some("moveStart"), travel));
        // FO4's engine does not drive this mode for these races (B21_ToTheStars sends the events): idle and forward play the family's own clips.
        let mode = match locomotion {
            Locomotion::Fly => Some((CreatureClipRole::FlyIdle, "FlyStart", CreatureClipRole::FlyForward, "FlyForward")),
            Locomotion::Swim => Some((CreatureClipRole::SwimIdle, "SwimStart", CreatureClipRole::SwimForward, "SwimForward")),
            _ => None,
        };
        if let Some((idle_kind, idle_event, forward_kind, forward_event)) = mode {
            add(idle_event, EventUsage::Generic);
            add(forward_event, EventUsage::Generic);
            roles.push(role(idle_kind, idle, idle_event, Some(idle_event), CapabilityRoleGenerator::Single));
            roles.push(role(forward_kind, walk, forward_event, Some(forward_event), CapabilityRoleGenerator::Single));
        }
    }
    let turns = [(Role::TurnLeft, CreatureClipRole::TurnLeft90, "TurnLeft90"), (Role::TurnRight, CreatureClipRole::TurnRight90, "TurnRight90")];
    let reactions = [(Role::Hurt, CreatureClipRole::Hurt, "staggerStart"), (Role::Death, CreatureClipRole::Death, "Death")];
    let moves: &[(Role, CreatureClipRole, &str)] = if locomotion == Locomotion::Stationary { &[] } else { &turns };
    for (r, fo4, trigger) in moves.iter().chain(&reactions) {
        if let Some(clip) = find(*r) {
            add(trigger, EventUsage::Generic);
            roles.push(role(*fo4, clip, trigger, Some(trigger), CapabilityRoleGenerator::Single));
        }
    }
    if find(Role::Death).is_some() {
        add("B21_DeathAnimationComplete", EventUsage::Generic);
    }
    let melee: Vec<&ConvertedClip> = clips.iter().filter(|c| c.role == Role::Melee && locomotion != Locomotion::Stationary).collect();
    if !melee.is_empty() {
        for name in ["preHitFrame", "weaponSwing", "HitFrame", "attackWinStart", "attackStop"] {
            add(name, EventUsage::Generic);
        }
    }
    for clip in &melee {
        let trigger = clip.trigger_event.as_deref().unwrap();
        add(trigger, EventUsage::MeleeAttack);
        roles.push(role(CreatureClipRole::MeleeAttack, clip, trigger, Some(trigger), CapabilityRoleGenerator::Single));
    }
    let ranged: Vec<&ConvertedClip> = clips.iter().filter(|c| c.role == Role::Ranged).collect();
    if !ranged.is_empty() {
        // attackState notifies the engine on entering and leaving a ranged attack state.
        for name in ["attackState", "weaponFire", "attackStop"] {
            add(name, EventUsage::Generic);
        }
    }
    for clip in &ranged {
        let trigger = clip.trigger_event.as_deref().unwrap();
        add(trigger, EventUsage::Generic);
        roles.push(role(CreatureClipRole::ProjectileAttack, clip, trigger, Some(trigger), CapabilityRoleGenerator::Single));
    }
    let template = match (locomotion, forward.is_some(), melee.is_empty(), ranged.is_empty()) {
        (Locomotion::Stationary, ..) => CreatureGraphTemplate::StationaryTurret,
        (Locomotion::Fly, true, ..) => CreatureGraphTemplate::GroundFly,
        (Locomotion::Swim, true, ..) => CreatureGraphTemplate::GroundSwim,
        (_, _, false, false) => CreatureGraphTemplate::GroundMeleeRanged,
        (_, _, true, false) => CreatureGraphTemplate::GroundRangedProjectile,
        (_, _, false, true) => CreatureGraphTemplate::GroundMelee,
        (_, _, true, true) => CreatureGraphTemplate::PassiveGround,
    };
    Ok(CapabilityGraphManifest {
        source_channels: Vec::new(),
        template,
        roles,
        candidate_attack_bindings: Vec::new(),
        source_inert_attack_receipts: Vec::new(),
        idle_event: "Idle".into(),
        explicit_events: events.into_values().collect(),
        overlays: Vec::new(),
    })
}

/// Graph events and variables the capability emitter reads; the root graph also declares the ragdoll hand-off events, a turret its aim.
fn declarations(graph: &CapabilityGraphManifest, ragdoll: bool, head_bone: usize) -> GraphDeclarations {
    let mut events = graph.explicit_events.clone();
    if graph.any_animation_driven() {
        events.push(event("startAnimationDriven", EventUsage::Generic));
    }
    if ragdoll {
        for name in ["Ragdoll", "RagdollInstant", "g_InitializeGraph", "g_InitializeGraphInstant", "AddRagdollToWorld", "RemoveCharacterControllerFromWorld"] {
            events.push(event(name, EventUsage::Generic));
        }
    }
    events.sort_by_key(|e| e.name.to_ascii_lowercase());
    events.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
    let real = |name: &str, value: f32| VariableDecl { name: name.into(), variable_type: VariableType::Real, initial_value: VariableValue::Real(value) };
    let mut variables = vec![VariableDecl { name: "bGraphDriven".into(), variable_type: VariableType::Bool, initial_value: VariableValue::Bool(true) }];
    if graph.roles.iter().any(|r| matches!(r.generator, CapabilityRoleGenerator::Locomotion { .. })) {
        variables.extend([real("Speed", 0.0), real("Direction", 0.0)]);
    }
    if graph.roles.iter().any(|r| r.role == CreatureClipRole::Death) {
        variables.push(VariableDecl { name: "bSupportedDeathAnim".into(), variable_type: VariableType::Bool, initial_value: VariableValue::Bool(true) });
    }
    if graph.any_animation_driven() {
        variables.push(VariableDecl { name: "bAnimationDriven".into(), variable_type: VariableType::Bool, initial_value: VariableValue::Bool(false) });
    }
    let mut character_properties = Vec::new();
    if graph.template == CreatureGraphTemplate::StationaryTurret {
        // The vanilla FO4 turret aim set (conv_rules_legacy `add_stationary_aim_declarations`).
        for (name, value) in [
            ("AimHeadingMaxCCW", 90.0),
            ("AimHeadingMaxCW", 90.0),
            ("fDirectAtHeadingSavedGain", 0.0),
            ("AimHeadingCurrent", 0.0),
            ("AimPitchCurrent", 0.0),
            ("fAimOnGain", 0.05),
            ("camerafromx", 0.0),
            ("camerafromy", 0.0),
            ("camerafromz", 0.0),
        ] {
            variables.push(real(name, value));
        }
        variables.push(VariableDecl { name: "bAimActive".into(), variable_type: VariableType::Bool, initial_value: VariableValue::Bool(false) });
        for (name, value) in [("DirectAtHeadingSourceBoneIndex", 0), ("DirectAtHeadingBoneIndex", head_bone as i32)] {
            character_properties.push(PropertyDecl { name: name.into(), variable_type: VariableType::Int32, initial_value: VariableValue::Int32(value) });
        }
    }
    GraphDeclarations { events, variables, character_properties }
}

/// The bone a turret's aim turns: its head or barrel mount, else the root's first child.
fn turret_head_bone(rig: &RigData) -> usize {
    let named = |key: &str| rig.bone_names.iter().position(|n| n.to_ascii_lowercase().contains(key));
    named("head").or_else(|| named("turret")).or_else(|| named("gun")).unwrap_or(1.min(rig.bone_names.len().saturating_sub(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Converts every native family on the extracted Starfield data (skipped without it) and checks the outputs
    /// re-read and round-trip. `SF_CREATURES_OUT` keeps the output; `SF_CREATURES_ONLY=a,b` limits the families.
    #[test]
    fn vanilla_families_convert_end_to_end() {
        let extracted = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/starfield");
        let sf_meshes = std::env::var("STARFIELD_EXTRACTED_DIR").map(PathBuf::from).unwrap_or(extracted).join("meshes");
        if !source_vfs::is_file(&sf_meshes.join("actors/terrormorph/characterassets/skeleton.rig")) {
            eprintln!("skipped: no extracted Starfield meshes at {}", sf_meshes.display());
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let out = std::env::var("SF_CREATURES_OUT").map(PathBuf::from).unwrap_or_else(|_| temp.path().to_path_buf());
        let only: Option<Vec<String>> = std::env::var("SF_CREATURES_ONLY").ok().map(|v| v.split(',').map(str::to_string).collect());
        let maps = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/embedded/translation_maps");
        let mut failures = Vec::new();
        for (dir, _) in NATIVE_FAMILIES.iter().filter(|(d, _)| only.as_ref().is_none_or(|o| o.iter().any(|x| x == d))) {
            let actor = sf_meshes.join("actors").join(dir);
            let mut attacks: Vec<String> = melee_stems(&actor.join("animations")).iter().map(|s| format!("M{}", &s[1..])).collect();
            attacks.push("MeleeAttackPower_Unlisted09".into());
            let source = CreatureSource { actor_dir: dir.to_string(), folder: fo4_folder(dir), attack_events: attacks };
            let result = std::panic::catch_unwind(|| check_family(&sf_meshes, &out, &maps, &source));
            match result {
                Ok(Ok(line)) => eprintln!("{line}"),
                Ok(Err(e)) => failures.push(format!("{dir}: {e}")),
                Err(panic) => failures.push(format!("{dir}: {}", panic.downcast_ref::<String>().cloned().unwrap_or_default())),
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn check_family(sf_meshes: &Path, out: &Path, maps: &Path, source: &CreatureSource) -> Result<String, String> {
        let dir = source.actor_dir.as_str();
        let actor = sf_meshes.join("actors").join(dir);
        let report = convert_starfield_creature(sf_meshes, out, source).map_err(|e| e.to_string())?;
        let roles: BTreeSet<Role> = report.clips.iter().map(|c| c.role).collect();
        let stationary = locomotion(dir) == Locomotion::Stationary;
        let mut wanted = vec![Role::Idle];
        if !stationary {
            wanted.push(Role::Walk);
        }
        if !ranged_clips(dir).is_empty() {
            wanted.push(Role::Ranged);
        }
        if !stationary && !melee_stems(&actor.join("animations")).is_empty() {
            wanted.push(Role::Melee);
        }
        for role in wanted {
            assert!(roles.contains(&role), "no {role:?} clip; {:?}", report.notes);
        }
        assert_eq!(report.ragdoll_hkx.is_some(), report.ragdoll_bodies > 0, "ragdoll bodies iff Ragdoll.hkx; {:?}", report.notes);
        let melee_events = report.clips.iter().filter(|c| c.role == Role::Melee).count();
        assert_eq!(melee_events, if stationary { 0 } else { source.attack_events.len() }, "every attack event has a state; {:?}", report.notes);

        let folder = out.join("meshes/Actors").join(&source.folder);
        let mut hkx = Vec::new();
        let mut pending = vec![folder.clone()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if source_vfs::is_dir(&path) {
                    pending.push(path);
                } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("hkx")) {
                    hkx.push(path);
                }
            }
        }
        let stems: BTreeSet<&str> = report.clips.iter().map(|c| c.stem.as_str()).collect();
        assert_eq!(hkx.len(), stems.len() + 1 + usize::from(report.ragdoll_hkx.is_some()) + 4, "clips + skeleton + ragdoll + project/character/root/core");
        for path in &hkx {
            let bytes = source_vfs::read(path).unwrap();
            havok_native::hkx::HkxFile::read(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            havok_native::api::havok_hkx_to_xml(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        }

        let rig = parse_rig_bytes(&source_vfs::read(actor.join("characterassets/skeleton.rig")).unwrap()).unwrap();
        let nif = NifFile::load(&report.skeleton_nif).unwrap();
        for (bone, name) in rig.bone_names.iter().enumerate() {
            let node = nif.blocks.iter().find(|b| b.type_name == "NiNode" && matches!(b.get_field("Name"), Some(NifValue::String(n)) if n == name)).unwrap_or_else(|| panic!("no node {name}"));
            let t = match node.get_field("Translation") {
                Some(NifValue::Vec3(v)) => *v,
                Some(NifValue::Struct(f)) => ["x", "y", "z"].map(|k| match f.get(k) {
                    Some(NifValue::Float(v)) => *v as f32,
                    _ => f32::NAN,
                }),
                other => panic!("{name}: translation {other:?}"),
            };
            let expected = units(rig.reference_pose[bone].translation);
            assert!(t.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-3), "{name}: {t:?} vs {expected:?}");
        }
        assert_eq!(nif.blocks.iter().filter(|b| b.type_name == "bhkNPCollisionObject").count(), report.ragdoll_bodies + 1, "ragdoll bodies + controller");

        let root = format!("Actors\\{}", source.folder);
        let subgraph = ck_native::anim_text_data::emit::SubgraphInput {
            core_behavior: format!("{root}\\Behaviors\\{}CoreBehavior.hkx", source.folder),
            sapt_chain: vec![format!("{root}\\Animations")],
            race_dir: Some(root.clone()),
        };
        let written = crate::fixups::havok::anim_text_data_emit::generate_anim_text_data_for_subgraphs(vec![subgraph], &out.join("meshes"), &out.join("meshes"), None, &mut |_| {})
            .map_err(|e| format!("AnimTextData: {e}"))?;
        assert!(written > 0, "no AnimTextData written");

        let mut meshes: Vec<PathBuf> = Vec::new();
        let mut pending = vec![actor.join("mesh")];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if source_vfs::is_dir(&path) {
                    pending.push(path);
                } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("nif")) {
                    meshes.push(path);
                }
            }
        }
        meshes.sort();
        let options = nif_core_native::sf_convert::SfConvertOptions {
            geometries_root: sf_meshes.parent().unwrap().join("geometries"),
            material_path_rewriter: None,
            target_skeleton: Some(report.skeleton_nif.clone()),
            translation_maps_dir: Some(maps.to_path_buf()),
            weapon_role: None,
            cloth_companions: Vec::new(),
            animation: None,
            weapon_animation: None,
        };
        let mut body = None;
        let mut errors = Vec::new();
        for mesh in meshes.iter().take(6) {
            let rel = mesh.strip_prefix(sf_meshes).unwrap();
            let body_out = out.join("meshes").join(rel);
            std::fs::create_dir_all(body_out.parent().unwrap()).unwrap();
            match nif_core_native::sf_convert::convert_starfield_nif(mesh, &body_out, &options) {
                Ok(done) if done.skinned_shapes > 0 => {
                    NifFile::load(&body_out).map_err(|e| format!("body re-read: {e}"))?;
                    body = Some((rel.display().to_string(), done.skinned_shapes, done.max_discarded_skin_weight));
                    break;
                }
                Ok(_) => {}
                Err(e) => errors.push(format!("{}: {e}", rel.display())),
            }
        }
        // ModelT ships only its rig and clips in the extracted data; its body mesh lives elsewhere.
        let (body, shapes, discarded) = match body {
            Some(found) => found,
            None if meshes.is_empty() => ("none (no mesh folder in the source)".to_string(), 0, 0.0),
            None => return Err(format!("no family mesh skins onto the skeleton: {errors:?}")),
        };
        let template = format!("{:?}", capability_graph(&report.clips, locomotion(dir)).map_err(|e| e.to_string())?.template);
        Ok(format!(
            "{dir}: {template}, {} bones, {} ragdoll bodies, {} clips, {written} AnimTextData files, body {body} {shapes} skinned shapes (max discarded weight {discarded:.3}); notes {:?}",
            report.bone_count,
            report.ragdoll_bodies,
            stems.len(),
            report.notes
        ))
    }
}
