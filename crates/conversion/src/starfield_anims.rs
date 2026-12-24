//! FO4 creature animation -> Starfield: the Havok skeleton becomes a `.rig`, every clip an `.af`
//! with an `.afx` sidecar, named after the tags of a vanilla Starfield creature graph.
//! `.af` keys are deltas on the rig reference pose: rotation = ref * key, translation = ref + key.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use havok_native::animation::clip::{
    AnimationClip, AnimationEvent, AnimationKeyframe, extract_clip,
};
use havok_native::animation::parsers::{SkeletonRecord, parse_skeleton_xml};
use havok_native::animation::pose::{QsTransform, quat_conjugate, quat_from_axis_angle, quat_mul};
use havok_native::api::havok_hkx_to_xml;
use havok_native::convert::creature_ragdoll::{QsTransformIr, RigBoneIr, RigSkeletonIr, extract_fo4_hknp_creature_ragdoll};
use havok_native::hkx::HkxFile;
use havok_native::starfield_anim::af::{AfClip, AfKey, AfTarget, AfTrack, encode_af};
use havok_native::starfield_anim::afx::{AfxAudio, AfxData, AfxEvent, AfxVariable, write_afx};
use havok_native::starfield_anim::agx::parse_agx;
use havok_native::starfield_anim::rig::{RigData, RigTransform, TwistDriver, write_rig};

use nif_core_native::starfield_ragdoll::{StarfieldRagdoll, ragdoll_blob, ragdoll_body_nodes, write_starfield_ragdoll};

use crate::ConversionError;
pub use conv_rules_starfield::fo4_starfield::creature::{ADMITTED_CREATURES, ATTACK_TAGS, Creature, Family, turret_folder};

pub const FO4_UNITS_PER_METRE: f32 = 69.99125;
pub const FPS: f32 = 30.0;
pub const CREATURE_STRAFING_GRAPH: &str = "AnimTextData\\Tables\\Graphs\\Creature_Strafing.agx";
/// `.af` header +52..64: the same three floats in every vanilla creature clip.
const AF_HEADER_EXTRA: [f32; 3] = [0.0, -0.0, -3.019_920_3e-7];
const BONE_MAP_SLOTS: usize = 157;
const BONE_MAP_ROOT_SLOT: usize = 0;
const BONE_MAP_COM_SLOT: usize = 9;
const EPS: f32 = 1e-5;
const VANILLA_CREATURE_BSX: u64 = 74;
/// The vanilla skeleton.nif (under the Starfield extracted dir) whose COM and CharacterController physics we copy.
pub const COLLISION_TEMPLATE: &str = "meshes/actors/critter/characterassets/skeleton.nif";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Direct,
    /// No source clip for this tag; the nearest one is reused as is.
    Reuse,
    /// The opposite-side clip with its root motion mirrored (yaw and sideways travel negated); limbs play the source side.
    MirrorRoot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipRoute {
    pub prefix: Option<&'static str>,
    pub tag: &'static str,
    /// File stem; empty = `Prefix_Tag` (vanilla naming).
    pub file: &'static str,
    /// FO4 clip path under the creature's clip folder, no extension.
    pub source: String,
    pub fit: Fit,
}

impl ClipRoute {
    pub fn key(&self) -> String {
        match self.prefix {
            Some(prefix) => format!("{prefix}:{}", self.tag),
            None => self.tag.to_string(),
        }
    }

    pub fn file_stem(&self) -> String {
        match (self.file, self.prefix) {
            ("", Some(prefix)) => format!("{prefix}_{}", self.tag),
            ("", None) => self.tag.to_string(),
            (file, _) => file.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CreatureSpec {
    /// Folder under `meshes/actors/` (written with this case).
    pub actor_folder: &'static str,
    /// Clip subfolder under FO4 `animations/` and our `Animations/` ("" = the whole folder).
    pub clips: &'static str,
    /// FO4 bone filling the rig's centre-of-mass slot; `None` = [`find_com_bone`].
    pub com_bone: Option<&'static str>,
    pub graph: &'static str,
    /// A hand-tuned table; empty = [`route_clips`] of `tags` over the clips that decode.
    pub routes: Vec<ClipRoute>,
    pub tags: Vec<(Option<&'static str>, &'static str)>,
    /// FO4 actor folder of the clips (its `<dir>_` clip-name prefix is ignored when routing).
    pub actor_dir: &'static str,
    /// FO4 skeleton `.hkx`/`.nif` under `meshes/actors/`, no extension ([`Creature::rig_stem`]); its folder's `<dir>_` clip prefix is ignored too.
    pub rig: String,
    pub ragdoll_template: &'static str,
    pub aim: Option<Aim>,
}

/// The FO4 bones a turret's `BSDirectAtModifier` turns: heading (yaw about Z) and pitch (about X).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aim {
    pub heading: &'static str,
    pub pitch: &'static str,
}

impl CreatureSpec {
    pub fn routes_for(&self, stems: &[String]) -> Vec<ClipRoute> {
        match self.routes.is_empty() {
            true => {
                let rig_dir = self.rig.rsplit_once("/characterassets/").map_or(self.actor_dir, |(dir, _)| dir);
                route_clips(&self.tags, stems, &[self.actor_dir, rig_dir])
            }
            false => self.routes.clone(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub rig_path: PathBuf,
    pub bone_count: usize,
    pub com_bone: String,
    pub routes: Vec<ClipRoute>,
    /// FO4 clips no route uses, written under `Animations/Unrouted/` (outside the subgraph Path).
    pub unrouted: Vec<String>,
    pub failed_clips: Vec<(String, String)>,
    pub dropped_annotations: BTreeSet<String>,
    pub skeleton_nif: Option<PathBuf>,
    pub skeleton_ref_nif: Option<PathBuf>,
    pub ragdoll: Option<StarfieldRagdoll>,
    pub ragdoll_skipped: Option<String>,
    pub look_directions: Option<PathBuf>,
}


/// A `ragdoll_template` of `None` skips the ragdoll and logs it.
pub fn convert_fo4_creature(
    fo4_actors: &Path,
    collision_template: &Path,
    ragdoll_template: Option<&Path>,
    out_data_dir: &Path,
    spec: &CreatureSpec,
) -> Result<Report, ConversionError> {
    let fo4_actor_dir = fo4_actors.join(spec.actor_dir);
    let skeleton = parse_skeleton_xml(&hkx_xml(&fo4_actors.join(format!("{}.hkx", spec.rig)))?)
        .map_err(|err| ConversionError::InvalidData(format!("FO4 skeleton: {err}")))?;
    let com_bone = match spec.com_bone {
        Some(bone) => bone.to_string(),
        None => find_com_bone(&skeleton.bone_names, &skeleton.parent_indices)
            .ok_or_else(|| ConversionError::Missing("a centre-of-mass bone".into()))?,
    };
    let mut rig = build_rig(&skeleton, &com_bone)?;
    let aim = spec.aim.map(|aim| aim_bones(&rig, aim)).transpose()?;
    if let Some((heading, pitch)) = aim {
        // Vanilla turret rig slots: 29/30 yaw/pitch spine, 137 DirectAt node (the COM here).
        for (slot, bone) in [(TURRET_HEADING_SLOT, heading), (TURRET_PITCH_SLOT, pitch), (TURRET_DIRECT_AT_SLOT, rig.bone_map[BONE_MAP_COM_SLOT] as usize)] {
            rig.bone_map[slot] = bone as i16;
        }
    }
    let actor_out = out_data_dir.join("meshes/actors").join(spec.actor_folder);
    let rig_path = actor_out.join("CharacterAssets/skeleton.rig");
    write_file(&rig_path, &write_rig(&rig))?;
    let skeleton_nif = actor_out.join("CharacterAssets/skeleton.nif");
    let fo4_nif = fo4_actors.join(format!("{}.nif", spec.rig));
    write_file(&skeleton_nif, &build_skeleton_nif(&fo4_nif, collision_template, &rig, spec, None)?)?;
    let (mut ragdoll, mut ragdoll_skipped, mut skeleton_ref_nif) = (None, None, None);
    match ragdoll_template.ok_or_else(|| format!("no vanilla {}", spec.ragdoll_template)).and_then(|template| fo4_ragdoll(&fo4_nif, template, &skeleton)) {
        Ok((template, built)) => {
            let path = actor_out.join("CharacterAssets/skeleton_ref.nif");
            write_file(&path, &build_skeleton_nif(&fo4_nif, collision_template, &rig, spec, Some((&template, &built)))?)?;
            (ragdoll, skeleton_ref_nif) = (Some(built), Some(path));
        }
        Err(reason) => ragdoll_skipped = Some(reason),
    }

    let anim_in = fo4_actor_dir.join("animations").join(spec.clips);
    let mut clips = BTreeMap::new();
    let mut failed_clips = Vec::new();
    for source in hkx_stems(&anim_in, &anim_in)? {
        let xml = hkx_xml(&anim_in.join(format!("{source}.hkx")))?;
        match extract_clip(&xml, Some(&skeleton)) {
            Ok(clip) => {
                clips.insert(source, (clip, reference_frame_samples(&xml)));
            }
            Err(err) => failed_clips.push((source, err.to_string())),
        }
    }

    let anim_out = match spec.clips {
        "" => actor_out.join("Animations"),
        sub => actor_out.join("Animations").join(sub),
    };
    let decoded: Vec<String> = clips.keys().cloned().collect();
    let mut report = Report {
        rig_path,
        bone_count: rig.bone_names.len(),
        com_bone,
        routes: spec.routes_for(&decoded),
        failed_clips,
        skeleton_nif: Some(skeleton_nif),
        skeleton_ref_nif,
        ragdoll,
        ragdoll_skipped,
        ..Report::default()
    };
    for route in &report.routes.clone() {
        let (clip, motion) = clips
            .get(&route.source)
            .ok_or_else(|| ConversionError::Missing(format!("FO4 clip {}", route.source)))?;
        let stem = route.file_stem();
        write_clip(
            &anim_out.join(&stem),
            clip,
            motion,
            &skeleton,
            &rig,
            route.fit == Fit::MirrorRoot,
            &match aim {
                Some(_) => turret_afx(route.prefix, route.tag, &stem, frame_count(clip)),
                None => afx_for(route.prefix, route.tag, &stem),
            },
            &mut report.dropped_annotations,
        )?;
    }
    if let Some((heading, pitch)) = aim {
        let path = anim_out.join("LookDirections.af");
        write_file(&path, &encode_af(&look_directions(&rig, heading, pitch), &rig))?;
        let afx = turret_afx(None, "LookDirections", "LookDirections", LOOK_DIRECTIONS_FRAMES);
        write_file(&path.with_extension("afx"), write_afx(&afx).as_bytes())?;
        report.look_directions = Some(path);
    }
    let routed: BTreeSet<String> = report.routes.iter().map(|route| route.source.clone()).collect();
    for (source, (clip, motion)) in &clips {
        if routed.contains(source.as_str()) {
            continue;
        }
        let stem = source.rsplit('/').next().unwrap_or(source);
        write_clip(
            &anim_out.join("Unrouted").join(source),
            clip,
            motion,
            &skeleton,
            &rig,
            false,
            &afx_for(None, stem, stem),
            &mut report.dropped_annotations,
        )?;
        report.unrouted.push(source.clone());
    }
    Ok(report)
}

fn fo4_ragdoll(
    fo4_nif: &Path,
    template: &Path,
    skeleton: &SkeletonRecord,
) -> Result<(nif_core_native::model::NifFile, StarfieldRagdoll), String> {
    use nif_core_native::model::NifFile;
    let read = |path: &Path| {
        source_vfs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| NifFile::from_bytes(&bytes, None).map_err(|e| e.to_string()))
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    let fo4 = read(fo4_nif)?;
    let blob = ragdoll_blob(&fo4).ok_or("the FO4 skeleton.nif has no bhkRagdollSystem")?;
    let mut nodes = ragdoll_body_nodes(&fo4);
    nodes.sort();
    if nodes.iter().enumerate().any(|(i, (id, _))| *id != i) {
        return Err(format!("FO4 ragdoll Body IDs are not 0..{}", nodes.len()));
    }
    let body_bones: Vec<String> = nodes
        .into_iter()
        .map(|(_, name)| skeleton.bone_names.iter().find(|bone| bone.eq_ignore_ascii_case(&name)).cloned().unwrap_or(name))
        .collect();
    let source = HkxFile::read(&blob).map_err(|e| format!("FO4 ragdoll: {e}"))?;
    let bones = (0..skeleton.bone_names.len())
        .map(|i| RigBoneIr {
            name: skeleton.bone_names[i].clone(),
            parent: usize::try_from(skeleton.parent_indices[i]).ok(),
            reference_pose: QsTransformIr { translation: skeleton.reference_pose[i].t, rotation: skeleton.reference_pose[i].q, scale: [1.0; 3] },
            lock_translation: skeleton.lock_translation.get(i).copied().unwrap_or(false),
        })
        .collect();
    let animation = RigSkeletonIr { name: skeleton.name.clone(), bones };
    let (ir, repairs) = extract_fo4_hknp_creature_ragdoll(&source, &body_bones, animation).map_err(|e| format!("FO4 ragdoll: {e}"))?;
    let template_nif = read(template)?;
    let template_blob = ragdoll_blob(&template_nif).ok_or_else(|| format!("{} has no bhkRagdollSystem", template.display()))?;
    let mut built = write_starfield_ragdoll(&template_blob, &ir).map_err(|e| format!("Starfield ragdoll: {e}"))?;
    built.notes.splice(0..0, repairs.into_iter().map(|r| format!("repaired FO4 data defect: {r}")));
    Ok((template_nif, built))
}

/// Tags the graph tree rooted at `graph` names, following its graph refs.
pub fn graph_tag_names(
    graphs_dir: &Path,
    graph: &str,
) -> Result<BTreeSet<String>, ConversionError> {
    let root = graph.rsplit(['\\', '/']).next().unwrap_or(graph);
    let mut pending = vec![root.trim_end_matches(".agx").to_string()];
    let mut seen = BTreeSet::new();
    let mut tags = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        let path = graphs_dir.join(format!("{}.agx", name.to_ascii_lowercase()));
        let data = parse_agx(&path)
            .map_err(|err| ConversionError::InvalidData(format!("{}: {err}", path.display())))?;
        tags.extend(data.tag_names.into_iter().filter(|tag| tag != "None"));
        pending.extend(data.graph_refs);
    }
    Ok(tags)
}

/// The vanilla creature `skeleton.nif` shape: `<Actor>_mrRigRoot` (BBX, BSX) -> Root -> COM bone plus a `CharacterController`
/// node, physics copied from [`COLLISION_TEMPLATE`]. With `ragdoll` it builds `skeleton_ref.nif` instead: every rig bone as a
/// node, the template's `bhkRagdollSystem` carrying our blob, and one `bhkNPCollisionObject` per body (Body ID = body index).
fn build_skeleton_nif(
    fo4_nif: &Path,
    sf_template: &Path,
    rig: &RigData,
    spec: &CreatureSpec,
    ragdoll: Option<(&nif_core_native::model::NifFile, &StarfieldRagdoll)>,
) -> Result<Vec<u8>, ConversionError> {
    use nif_core_native::model::{NifFile, NifHeader, NifValue};
    let invalid =
        |err: String| ConversionError::InvalidData(format!("{}: {err}", fo4_nif.display()));
    let bytes = source_vfs::read(fo4_nif).map_err(|err| invalid(err.to_string()))?;
    let fo4 = NifFile::from_bytes(&bytes, None).map_err(|err| invalid(err.to_string()))?;
    let invalid_template =
        |err: String| ConversionError::InvalidData(format!("{}: {err}", sf_template.display()));
    let bytes = source_vfs::read(sf_template).map_err(|err| invalid_template(err.to_string()))?;
    let template = NifFile::from_bytes(&bytes, None).map_err(|err| invalid_template(err.to_string()))?;
    let template_physics = |name: &str| {
        let node = template
            .blocks
            .iter()
            .find(|b| b.type_name == "NiNode" && matches!(b.fields.get("Name"), Some(NifValue::String(n)) if n == name));
        let block_at = |field: &str, fields: &indexmap::IndexMap<String, NifValue>| match fields.get(field) {
            Some(NifValue::Ref(at)) => template.blocks.get(*at as usize),
            _ => None,
        };
        let object = node.and_then(|n| block_at("Collision Object", &n.fields));
        let system = object.and_then(|o| block_at("Data", &o.fields)).filter(|s| s.type_name == "bhkPhysicsSystem");
        object
            .zip(system)
            .map(|(o, s)| (o.fields.clone(), s.fields.clone()))
            .ok_or_else(|| invalid_template(format!("no {name} bhkNPCollisionObject -> bhkPhysicsSystem")))
    };
    let com_physics = template_physics("COM")?;
    let mut controller_physics = template_physics("CharacterController")?;
    let block = |type_name: &str| {
        fo4.blocks
            .iter()
            .find(|block| block.type_name == type_name)
            .map(|block| block.fields.clone())
            .ok_or_else(|| invalid(format!("no {type_name} block")))
    };
    let node_fields = block("NiNode")?;
    // shortcut: a FO4 skeleton without a BBX (the wall-mounted bubble turret) takes the template's
    // (already metres) critter-sized one; derive one from the skinned mesh bounds if its CC matters.
    let fo4_bound = block("BSBound").ok();
    let scale = if fo4_bound.is_some() { f64::from(FO4_UNITS_PER_METRE) } else { 1.0 };
    let template_bound = || template.blocks.iter().find(|b| b.type_name == "BSBound").map(|b| b.fields.clone()).ok_or_else(|| invalid("no BSBound block in the FO4 skeleton or the template".into()));
    let mut bound = match fo4_bound {
        Some(bound) => bound,
        None => template_bound()?,
    };
    for key in ["Center", "Dimensions"] {
        if let Some(NifValue::Struct(axes)) = bound.get_mut(key) {
            for value in axes.values_mut() {
                if let NifValue::Float(v) = value {
                    *v /= scale;
                }
            }
        }
    }
    let axes = |key: &str| {
        let Some(NifValue::Struct(axes)) = bound.get(key) else { return [0.0; 3] };
        ["x", "y", "z"].map(|k| match axes.get(k) {
            Some(NifValue::Float(v)) => *v as f32,
            _ => 0.0,
        })
    };
    // Vanilla CC capsules run along Y through the BBX centre, radius the narrower of half-width and half-height.
    let (center, half) = (axes("Center"), axes("Dimensions"));
    let radius = half[0].min(half[2]);
    let reach = (half[1] - radius).max(0.0);
    let end = |sign: f32| [center[0], center[1] + sign * reach, center[2]];
    let cc_blob = controller_physics
        .1
        .get("Binary Data")
        .and_then(|data| nif_core_native::cloth::byte_array_to_bytes(data).ok())
        .ok_or_else(|| invalid_template("CharacterController bhkPhysicsSystem has no Binary Data".into()))?;
    let cc_blob = nif_core_native::starfield_collision::starfield_capsule_from_template(&cc_blob, end(1.0), end(-1.0), radius)
        .map_err(invalid_template)?;
    controller_physics.1.insert("Binary Data".into(), nif_core_native::cloth::bytes_to_byte_array(&cc_blob));

    let mut nif = NifFile {
        header: NifHeader {
            header_string: "Gamebryo File Format, Version 20.2.0.7".to_string(),
            version: (20, 2, 0, 7),
            version_packed: 0x1402_0007,
            endian_type: 1,
            user_version: 12,
            bs_version: 173,
            creator: "\0".to_string(),
            export_info: vec!["\0".to_string()],
            sf_export_data: vec![0],
            ..Default::default()
        },
        ..NifFile::default()
    };
    let add_node = |nif: &mut NifFile, name: &str, translation: [f32; 3], extra: Vec<i32>| {
        let mut fields = node_fields.clone();
        fields.insert("Name".into(), NifValue::String(name.into()));
        fields.insert(
            "Translation".into(),
            NifValue::Struct(
                ["x", "y", "z"]
                    .into_iter()
                    .zip(translation)
                    .map(|(k, v)| (k.into(), NifValue::Float(f64::from(v))))
                    .collect(),
            ),
        );
        fields.insert(
            "Num Extra Data List".into(),
            NifValue::UInt(extra.len() as u64),
        );
        fields.insert(
            "Extra Data List".into(),
            NifValue::Array(extra.into_iter().map(NifValue::Ref).collect()),
        );
        fields.insert("Collision Object".into(), NifValue::Ref(-1));
        fields.insert("Num Children".into(), NifValue::UInt(0));
        fields.insert("Children".into(), NifValue::Array(Vec::new()));
        nif.add_block("NiNode", Some(fields)) as i32
    };
    let add_physics = |nif: &mut NifFile, node: i32, (mut object, system): (indexmap::IndexMap<String, NifValue>, indexmap::IndexMap<String, NifValue>)| {
        let at = nif.blocks.len() as i32;
        object.insert("Target".into(), NifValue::Ref(node));
        object.insert("Data".into(), NifValue::Ref(at + 1));
        nif.add_block("bhkNPCollisionObject", Some(object));
        nif.add_block("bhkPhysicsSystem", Some(system));
        nif.blocks[node as usize].set_field("Collision Object", NifValue::Ref(at));
    };
    let keep = |nif: &mut NifFile| {
        let fields = [("Name", "sgoKeep"), ("String Data", "sgoKeep")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), NifValue::String(v.into())))
            .collect();
        nif.add_block("NiStringExtraData", Some(fields)) as i32
    };
    let rig_root = add_node(
        &mut nif,
        &format!("{}_mrRigRoot", spec.actor_folder.rsplit('\\').next().unwrap_or(spec.actor_folder)),
        [0.0; 3],
        vec![1, 2],
    );
    nif.add_block("BSBound", Some(bound));
    let bsx = [
        ("Name".to_string(), NifValue::String("BSX".into())),
        (
            "Integer Data".to_string(),
            NifValue::UInt(VANILLA_CREATURE_BSX),
        ),
    ];
    nif.add_block("BSXFlags", Some(bsx.into_iter().collect()));
    let keep_root = keep(&mut nif);
    let root = add_node(&mut nif, &rig.bone_names[0], [0.0; 3], vec![keep_root]);
    let mut tree = Vec::new();
    match ragdoll {
        None => {
            let com = rig.bone_map[BONE_MAP_COM_SLOT] as usize;
            let keep_com = keep(&mut nif);
            let com = add_node(
                &mut nif,
                &rig.bone_names[com],
                rig.reference_pose[com].translation,
                vec![keep_com],
            );
            add_physics(&mut nif, com, com_physics);
            tree.push((root, vec![com]));
        }
        Some((template_ref, built)) => {
            let fo4_rotation: HashMap<String, &NifValue> = fo4
                .blocks
                .iter()
                .filter(|b| b.type_name == "NiNode")
                .filter_map(|b| match (b.fields.get("Name"), b.fields.get("Rotation")) {
                    (Some(NifValue::String(name)), Some(rotation)) => Some((name.to_ascii_lowercase(), rotation)),
                    _ => None,
                })
                .collect();
            let mut nodes = vec![root];
            for bone in 1..rig.bone_names.len() {
                let keep_bone = keep(&mut nif);
                nodes.push(add_node(&mut nif, &rig.bone_names[bone], rig.reference_pose[bone].translation, vec![keep_bone]));
            }
            let mut children: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
            for (bone, node) in nodes.iter().enumerate() {
                if let Some(rotation) = fo4_rotation.get(&rig.bone_names[bone].to_ascii_lowercase()) {
                    nif.blocks[*node as usize].set_field("Rotation", (*rotation).clone());
                }
                if bone > 0 {
                    let parent = usize::try_from(rig.parent_indices[bone]).map_or(root, |p| nodes[p]);
                    children.entry(parent).or_default().push(*node);
                }
            }
            tree.extend(children);
            let template_block = |type_name: &str| {
                template_ref
                    .blocks
                    .iter()
                    .find(|b| b.type_name == type_name)
                    .map(|b| b.fields.clone())
                    .ok_or_else(|| invalid_template(format!("skeleton_ref.nif has no {type_name}")))
            };
            let mut system = template_block("bhkRagdollSystem")?;
            system.insert("Binary Data".into(), nif_core_native::cloth::bytes_to_byte_array(&built.binary_data));
            let object = template_block("bhkNPCollisionObject")?;
            let mut system_at = None;
            for (body, bone) in built.body_bones.iter().enumerate() {
                let index = rig
                    .bone_names
                    .iter()
                    .position(|name| name == bone)
                    .ok_or_else(|| invalid(format!("ragdoll body bone {bone} is not a rig bone")))?;
                let at = nif.blocks.len() as i32;
                let data = *system_at.get_or_insert(at + 1);
                let mut fields = object.clone();
                fields.insert("Target".into(), NifValue::Ref(nodes[index]));
                fields.insert("Data".into(), NifValue::Ref(data));
                fields.insert("Body ID".into(), NifValue::UInt(body as u64));
                nif.add_block("bhkNPCollisionObject", Some(fields));
                if data == at + 1 {
                    nif.add_block("bhkRagdollSystem", Some(system.clone()));
                }
                nif.blocks[nodes[index] as usize].set_field("Collision Object", NifValue::Ref(at));
            }
        }
    }
    let controller = add_node(&mut nif, "CharacterController", [0.0; 3], Vec::new());
    add_physics(&mut nif, controller, controller_physics);
    tree.push((rig_root, vec![root, controller]));
    for (parent, children) in tree {
        let block = &mut nif.blocks[parent as usize];
        block.set_field("Num Children", NifValue::UInt(children.len() as u64));
        block.set_field(
            "Children",
            NifValue::Array(children.into_iter().map(NifValue::Ref).collect()),
        );
    }
    nif.header.footer_roots = vec![rig_root];
    nif.to_bytes().map_err(|err| invalid(err.to_string()))
}

fn hkx_xml(path: &Path) -> Result<String, ConversionError> {
    let bytes = source_vfs::read(path)
        .map_err(|err| ConversionError::InvalidData(format!("{}: {err}", path.display())))?;
    havok_hkx_to_xml(&bytes)
        .map_err(|err| ConversionError::InvalidData(format!("{}: {err}", path.display())))
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), ConversionError> {
    let fail =
        |err: std::io::Error| ConversionError::InvalidData(format!("{}: {err}", path.display()));
    std::fs::create_dir_all(path.parent().unwrap()).map_err(fail)?;
    std::fs::write(path, bytes).map_err(fail)
}

fn hkx_stems(dir: &Path, base: &Path) -> Result<Vec<String>, ConversionError> {
    let entries = source_vfs::read_dir(dir)
        .map_err(|err| ConversionError::InvalidData(format!("{}: {err}", dir.display())))?;
    let mut stems = Vec::new();
    for path in entries {
        if source_vfs::is_dir(&path) {
            stems.extend(hkx_stems(&path, base)?);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("hkx"))
        {
            let relative = path.strip_prefix(base).unwrap().with_extension("");
            stems.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(stems)
}

/// `hkaDefaultAnimatedReferenceFrame` samples: FO4-unit displacement xyz, yaw about +Z in w.
fn reference_frame_samples(xml: &str) -> Vec<[f32; 4]> {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    doc.descendants()
        .find(|node| node.attribute("class") == Some("hkaDefaultAnimatedReferenceFrame"))
        .and_then(|frame| {
            frame
                .children()
                .find(|param| param.attribute("name") == Some("referenceFrameSamples"))
        })
        .and_then(|param| param.text())
        .map(|text| {
            text.split(['(', ')'])
                .filter_map(|tuple| {
                    let values: Vec<f32> = tuple
                        .split_whitespace()
                        .filter_map(|v| v.parse().ok())
                        .collect();
                    <[f32; 4]>::try_from(values).ok()
                })
                .collect()
        })
        .unwrap_or_default()
}

fn to_metres(fo4: [f32; 3]) -> [f32; 3] {
    fo4.map(|value| value / FO4_UNITS_PER_METRE)
}

fn build_rig(skeleton: &SkeletonRecord, com_bone: &str) -> Result<RigData, ConversionError> {
    let names = &skeleton.bone_names;
    let count = names.len();
    let com = names
        .iter()
        .position(|name| name == com_bone)
        .ok_or_else(|| ConversionError::Missing(format!("centre-of-mass bone {com_bone}")))?;
    let reference_pose: Vec<RigTransform> = skeleton
        .reference_pose
        .iter()
        .map(|pose| RigTransform {
            translation: to_metres(pose.t),
            rotation_xyzw: pose.q,
            scale: [1.0; 3],
        })
        .collect();
    let mut model_rotations: Vec<[f32; 4]> = Vec::with_capacity(count);
    for (bone, pose) in reference_pose.iter().enumerate() {
        let rotation = match usize::try_from(skeleton.parent_indices[bone]) {
            Ok(parent) => quat_mul(&model_rotations[parent], &pose.rotation_xyzw),
            Err(_) => pose.rotation_xyzw,
        };
        model_rotations.push(rotation);
    }
    let mut bone_map = vec![-1i16; BONE_MAP_SLOTS];
    bone_map[BONE_MAP_ROOT_SLOT] = 0;
    bone_map[BONE_MAP_COM_SLOT] = com as i16;
    let mut header_padding = [0u8; 16];
    header_padding[1] = 1;
    Ok(RigData {
        name: names[0].clone(),
        version: 5,
        bone_count: count as u16,
        animated_bone_count: count as u16,
        // Every vanilla rig uses 1/32 m prefix and 0.25 mm suffix translation steps.
        low_precision: 0.031_25,
        high_precision: 0.000_25,
        bone_names: names.clone(),
        parent_indices: skeleton.parent_indices.clone(),
        reference_pose,
        bone_types: vec![-1; count],
        mirror_indices: (0..count)
            .map(|bone| mirror_index(names, bone) as i32)
            .collect(),
        twist_drivers: vec![
            TwistDriver {
                driver_index: -1,
                mqn_index: -1,
                weight: 0.0,
            };
            count
        ],
        bone_map,
        model_rotations_xyzw: model_rotations,
        lod_levels: (0..count)
            .map(|bone| if bone == 0 { 5 } else { 4 })
            .collect(),
        unknown_88: vec![1.0; count],
        padding_92: vec![[0; 4]; count],
        header_pointers: [0; 3],
        header_padding,
    })
}

fn mirror_index(names: &[String], bone: usize) -> usize {
    let name = names[bone].as_bytes();
    (0..name.len())
        .filter_map(|at| {
            let swapped = match name[at] {
                b'L' => b'R',
                b'R' => b'L',
                _ => return None,
            };
            let mut candidate = name.to_vec();
            candidate[at] = swapped;
            names.iter().position(|other| other.as_bytes() == candidate)
        })
        .next()
        .unwrap_or(bone)
}

fn sample<const N: usize>(
    keys: &[AnimationKeyframe<[f32; N]>],
    time: f32,
    blend: impl Fn([f32; N], [f32; N], f32) -> [f32; N],
) -> Option<[f32; N]> {
    let next = keys.partition_point(|key| key.time <= time);
    match (next.checked_sub(1).map(|i| &keys[i]), keys.get(next)) {
        (None, first) => first.map(|key| key.value),
        (Some(prev), None) => Some(prev.value),
        (Some(prev), Some(next)) => {
            let span = next.time - prev.time;
            let t = if span > 0.0 {
                (time - prev.time) / span
            } else {
                0.0
            };
            Some(blend(prev.value, next.value, t))
        }
    }
}

fn nlerp(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let sign = if a.iter().zip(&b).map(|(x, y)| x * y).sum::<f32>() < 0.0 {
        -1.0
    } else {
        1.0
    };
    let q: [f32; 4] = std::array::from_fn(|i| a[i] + (sign * b[i] - a[i]) * t);
    let length = q.iter().map(|c| c * c).sum::<f32>().sqrt();
    q.map(|c| c / length)
}

/// FO4 local transform of every bone at `time`, translations in metres.
fn fo4_local_pose(clip: &AnimationClip, skeleton: &SkeletonRecord, time: f32) -> Vec<QsTransform> {
    let channels: HashMap<&str, _> = clip
        .channels
        .iter()
        .map(|ch| (ch.bone_name.as_str(), ch))
        .collect();
    skeleton
        .bone_names
        .iter()
        .zip(&skeleton.reference_pose)
        .map(|(name, pose)| {
            let channel = channels.get(name.as_str());
            QsTransform {
                rotation: channel
                    .and_then(|ch| sample(&ch.rotations, time, nlerp))
                    .unwrap_or(pose.q),
                translation: to_metres(
                    channel
                        .and_then(|ch| {
                            sample(&ch.translations, time, |a, b, t| {
                                std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
                            })
                        })
                        .unwrap_or(pose.t),
                ),
                scale: [1.0; 3],
            }
        })
        .collect()
}

fn root_motion(samples: &[[f32; 4]], duration: f32, time: f32, mirror: bool) -> QsTransform {
    let Some(last) = samples.len().checked_sub(1) else {
        return QsTransform::IDENTITY;
    };
    let position = if duration > 0.0 {
        (time / duration * last as f32).clamp(0.0, last as f32)
    } else {
        0.0
    };
    let (lo, frac) = (position.floor() as usize, position.fract());
    let hi = (lo + 1).min(last);
    let value: [f32; 4] =
        std::array::from_fn(|i| samples[lo][i] + (samples[hi][i] - samples[lo][i]) * frac);
    let side = if mirror { -1.0 } else { 1.0 };
    QsTransform {
        translation: to_metres([value[0] * side, value[1], value[2]]),
        rotation: quat_from_axis_angle(&[0.0, 0.0, 1.0], value[3] * side),
        scale: [1.0; 3],
    }
}

/// Keys for one channel: none when it never leaves `rest`, one when constant, else every frame.
fn channel_keys<const N: usize>(values: Vec<[f32; N]>, rest: [f32; N]) -> Vec<AfKey<[f32; N]>> {
    let near = |a: &[f32; N], b: &[f32; N]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < EPS);
    if values.iter().all(|value| near(value, &rest)) {
        return Vec::new();
    }
    let count = if values.iter().all(|value| near(value, &values[0])) {
        1
    } else {
        values.len()
    };
    values
        .into_iter()
        .take(count)
        .enumerate()
        .map(|(frame, value)| AfKey {
            frame: frame as u16,
            value,
        })
        .collect()
}

fn frame_count(clip: &AnimationClip) -> u16 {
    (clip.duration * FPS).round() as u16 + 1
}

fn to_af(
    clip: &AnimationClip,
    motion: &[[f32; 4]],
    skeleton: &SkeletonRecord,
    rig: &RigData,
    mirror_root: bool,
) -> AfClip {
    let frames = frame_count(clip);
    let poses: Vec<Vec<QsTransform>> = (0..frames)
        .map(|frame| {
            let time = (f32::from(frame) / FPS).min(clip.duration);
            let mut pose = fo4_local_pose(clip, skeleton, time);
            pose[0] = QsTransform::compose(
                &root_motion(motion, clip.duration, time, mirror_root),
                &pose[0],
            );
            pose
        })
        .collect();
    let tracks = rig
        .reference_pose
        .iter()
        .enumerate()
        .map(|(bone, rest)| {
            let inverse = quat_conjugate(&rest.rotation_xyzw);
            let rotations = poses
                .iter()
                .map(|pose| {
                    let delta = quat_mul(&inverse, &pose[bone].rotation);
                    if delta[3] < 0.0 {
                        delta.map(|c| -c)
                    } else {
                        delta
                    }
                })
                .collect();
            let translations = poses
                .iter()
                .map(|pose| {
                    std::array::from_fn(|i| pose[bone].translation[i] - rest.translation[i])
                })
                .collect();
            AfTrack {
                target: AfTarget::Bone(bone as u16),
                rotations: channel_keys(rotations, [0.0, 0.0, 0.0, 1.0]),
                translations: channel_keys(translations, [0.0; 3]),
                scalars: Vec::new(),
                priorities: Vec::new(),
            }
        })
        .collect();
    let end = root_motion(motion, clip.duration, clip.duration, mirror_root);
    AfClip {
        frame_count: frames,
        root_rotation_xyzw: end.rotation,
        root_translation: end.translation,
        header_extra: AF_HEADER_EXTRA,
        // shortcut: vanilla preambles hold opaque per-frame float curves we cannot author yet.
        preamble: Vec::new(),
        tracks,
    }
}

enum Annotation {
    Events(&'static [&'static str]),
    Flag(&'static str),
    Drop,
}

/// FO4 annotation -> Starfield `.afx` event or flag. `SoundPlay.*` has no Starfield foley id.
fn map_annotation(text: &str) -> Annotation {
    match text.to_ascii_lowercase().as_str() {
        "footleft" => Annotation::Events(&["FootLeft"]),
        "footright" => Annotation::Events(&["FootRight"]),
        "syncleft" => Annotation::Events(&["SyncLeftFoot"]),
        "syncright" => Annotation::Events(&["SyncRightFoot"]),
        "hitframe" => Annotation::Events(&["HitFrame"]),
        "prehitframe" => Annotation::Events(&["PreHitFrame"]),
        "weaponswing" => Annotation::Events(&["WeaponSwing"]),
        "weaponfire" => Annotation::Events(&["WeaponFire"]),
        "ragdoll" => {
            Annotation::Events(&["RemoveCharacterControllerFromWorld", "AddRagdollToWorld"])
        }
        "startanimationdriven" => Annotation::Flag("Animation Driven"),
        "startallowrotation" => Annotation::Flag("Allow Rotation"),
        _ => Annotation::Drop,
    }
}

fn apply_annotations(
    afx: &mut AfxData,
    events: &[AnimationEvent],
    frames: u16,
    dropped: &mut BTreeSet<String>,
) {
    for event in events {
        let frame = ((event.time * FPS).round() as i32).clamp(0, i32::from(frames) - 1);
        match map_annotation(&event.text) {
            Annotation::Events(names) => afx.events.extend(names.iter().map(|name| AfxEvent {
                frame,
                name: name.to_string(),
                payload: String::new(),
            })),
            Annotation::Flag(flag) => {
                if !afx.flags.iter().any(|f| f == flag) {
                    afx.flags.push(flag.to_string());
                }
            }
            Annotation::Drop => {
                dropped.insert(event.text.clone());
            }
        }
    }
    afx.events.sort_by_key(|event| event.frame);
}

/// `is_state` and flags the way the vanilla hexapod sidecars set them per tag family.
fn afx_for(prefix: Option<&str>, tag: &str, stem: &str) -> AfxData {
    let starts = |families: &[&str]| families.iter().any(|family| tag.starts_with(family));
    let one_shot = starts(&[
        "MeleeAttack",
        "FireSingle",
        "Dodge",
        "Evade",
        "GetUp",
        "Knockdown",
        "Stagger",
        "Tunnel",
        "TurnInPlace",
        "Idle_Flavor",
        "Start",
        "Stop",
    ]) || (tag.starts_with("Jump") && !tag.ends_with("Loop"))
        || tag.ends_with("_Start")
        || tag.ends_with("_Stop");
    let mut flags = Vec::new();
    if tag.starts_with("TurnInPlace") {
        flags.push("Turn Animation".to_string());
    } else if one_shot && !tag.starts_with("Idle_Flavor")
        || starts(&["Death_", "Threat_", "Idle_Taunt", "RunDeparture"])
    {
        flags.push("Animation Driven".to_string());
    }
    AfxData {
        is_state: !one_shot,
        tag: tag.to_string(),
        filename: format!("{stem}.af"),
        prefix: prefix.map(str::to_string),
        flags,
        ..AfxData::default()
    }
}

/// `.afx` sidecars set like the vanilla `BallisticTurret` ones. Event frames keep the same fraction of
/// our `frames`-long clip; `WeaponFire` comes from the FO4 `weaponFire` annotations.
fn turret_afx(prefix: Option<&str>, tag: &str, stem: &str, frames: u16) -> AfxData {
    let last = i32::from(frames.max(1) - 1);
    let at = |fraction: f32| (fraction * last as f32).round() as i32;
    let event = |frame: i32, name: &str| AfxEvent { frame, name: name.to_string(), payload: String::new() };
    let foley = |name: &str| vec![AfxAudio { frame: 0, foley: name.to_string(), ..AfxAudio::default() }];
    let no_aim = || vec![AfxVariable { name: "bNoAim".to_string(), start: 0, end: last }];
    let mut afx = AfxData { is_state: true, tag: tag.to_string(), filename: format!("{stem}.af"), prefix: prefix.map(str::to_string), ..AfxData::default() };
    match (prefix, tag) {
        (None, "ChargeUp") => (afx.is_state, afx.audios) = (false, foley("NPC_Turret_01_Weapon_Charge_Play")),
        (None, "FireSingle") => afx.is_state = false,
        (None, "Equip") => (afx.is_state, afx.events, afx.audios) = (false, vec![event(0, "ReadyStart")], foley("NPC_Turret_Target_Lock_Play")),
        (None, "Death01") => {
            afx.flags.push("Additive".into());
            afx.events = vec![event(at(13.0 / 14.0), "RemoveCharacterControllerFromWorld"), event(at(13.0 / 14.0), "AddRagdollToWorld")];
            afx.audios = foley("NPC_Turret_Death_Play");
        }
        (None, "LookDirections") => afx.flags.push("Additive".into()),
        (None, flinch) if flinch.starts_with("Flinch") => (afx.flags, afx.audios) = (vec!["Additive".into()], foley("NPC_Turret_Injured_Play")),
        (Some("Unconscious"), "Idle") => (afx.flags, afx.variables) = (vec!["Is Attack Not Ready".into()], no_aim()),
        (Some("Unconscious"), "Into") => {
            afx.is_state = false;
            afx.events = vec![event(at(3.0 / 20.0), "WeaponSheathe"), event(at(11.0 / 20.0), "FXLightsOff")];
            afx.variables = no_aim();
        }
        (Some("Unconscious"), "Out") => {
            afx.is_state = false;
            afx.events = vec![event(at(5.0 / 40.0), "FXLightsOn"), event(at(26.0 / 40.0), "WeaponDraw")];
        }
        _ => {}
    }
    afx
}

/// Vanilla `LookDirections.af` length: frames 0-1 pitch up, 2-3 down, 4-5 yaw right, 6-7 left, 8-14 rest.
const LOOK_DIRECTIONS_FRAMES: u16 = 15;
const TURRET_HEADING_SLOT: usize = 29;
const TURRET_PITCH_SLOT: usize = 30;
const TURRET_DIRECT_AT_SLOT: usize = 137;
/// Vanilla's yaw extremes stop short of 180 so the two sides stay distinct quaternions.
const LOOK_YAW_DEG: f32 = 179.5;
const LOOK_PITCH_DEG: f32 = 90.0;

/// The rig indices of a turret's aim bones; the pitch bone must ride on the heading bone.
fn aim_bones(rig: &RigData, aim: Aim) -> Result<(usize, usize), ConversionError> {
    let find = |name: &str| rig.bone_names.iter().position(|b| b == name).ok_or_else(|| ConversionError::Missing(format!("turret aim bone {name}")));
    let (heading, pitch) = (find(aim.heading)?, find(aim.pitch)?);
    let mut up = pitch;
    while up != heading {
        up = usize::try_from(rig.parent_indices[up]).map_err(|_| ConversionError::InvalidData(format!("turret pitch bone {} is not under {}", aim.pitch, aim.heading)))?;
    }
    Ok((heading, pitch))
}

/// The additive aim clip `Turret.agx` blends by target angle, laid out like vanilla's: pitch bone +-90 deg about
/// model X, heading bone +-179.5 deg about model Z, each as a delta on its rest pose (key = model^-1 * turn * model).
/// shortcut: the FO4 pitch limits are not enforced, since the graph maps aim angles against vanilla's +-90 extremes;
/// clamp the keys if turrets aim through their own bases in game.
fn look_directions(rig: &RigData, heading: usize, pitch: usize) -> AfClip {
    let turn = |bone: usize, axis: [f32; 3], degrees: f32| {
        let model = rig.model_rotations_xyzw[bone];
        let world = quat_from_axis_angle(&axis, degrees.to_radians());
        quat_mul(&quat_mul(&quat_conjugate(&model), &world), &model)
    };
    let rest = [0.0, 0.0, 0.0, 1.0];
    let frames = |pose: [[f32; 4]; 4]| -> Vec<AfKey<[f32; 4]>> {
        (0..LOOK_DIRECTIONS_FRAMES).map(|frame| AfKey { frame, value: pose.get(usize::from(frame / 2)).copied().unwrap_or(rest) }).collect()
    };
    let track = |bone: usize, keys| AfTrack { target: AfTarget::Bone(bone as u16), rotations: keys, translations: Vec::new(), scalars: Vec::new(), priorities: Vec::new() };
    let x = [1.0, 0.0, 0.0];
    let z = [0.0, 0.0, 1.0];
    AfClip {
        frame_count: LOOK_DIRECTIONS_FRAMES,
        root_rotation_xyzw: rest,
        root_translation: [0.0; 3],
        header_extra: AF_HEADER_EXTRA,
        preamble: Vec::new(),
        tracks: vec![
            track(heading, frames([rest, rest, turn(heading, z, -LOOK_YAW_DEG), turn(heading, z, LOOK_YAW_DEG)])),
            track(pitch, frames([turn(pitch, x, LOOK_PITCH_DEG), turn(pitch, x, -LOOK_PITCH_DEG), rest, rest])),
        ],
    }
}

#[allow(clippy::too_many_arguments)]
fn write_clip(
    stem_path: &Path,
    clip: &AnimationClip,
    motion: &[[f32; 4]],
    skeleton: &SkeletonRecord,
    rig: &RigData,
    mirror_root: bool,
    afx: &AfxData,
    dropped: &mut BTreeSet<String>,
) -> Result<(), ConversionError> {
    let af = to_af(clip, motion, skeleton, rig, mirror_root);
    let mut afx = afx.clone();
    apply_annotations(&mut afx, &clip.events, af.frame_count, dropped);
    write_file(&stem_path.with_extension("af"), &encode_af(&af, rig))?;
    write_file(&stem_path.with_extension("afx"), write_afx(&afx).as_bytes())
}

/// The centre-of-mass bone of a FO4 creature skeleton: the first bone named COM, else a pelvis, else the root's first child.
pub fn find_com_bone(names: &[String], parents: &[i32]) -> Option<String> {
    let lower: Vec<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    let pelvis = |n: &str| n.contains("pelvis") || n.contains("pelivis");
    lower
        .iter()
        .position(|n| n == "com" || n.ends_with(" com") || n.ends_with("_com"))
        .or_else(|| lower.iter().position(|n| pelvis(n)))
        .or_else(|| parents.iter().position(|p| *p == 0))
        .map(|at| names[at].clone())
}

const NONSTRAFING_TAGS: &[&str] = &[
    "Idle", "BleedOut:Idle", "BleedOut:Start", "BleedOut:Stop", "BleedOut:TurnInPlace_Left180", "BleedOut:TurnInPlace_Left90",
    "BleedOut:TurnInPlace_Right180", "BleedOut:TurnInPlace_Right90", "BleedOut:WalkForward", "CriticalHit", "CriticalHit_Legs",
    "CriticalHit_Torso", "Death_Backward01", "Death_Backward02", "Death_Backward03", "Death_Forward01", "Death_Left01",
    "Death_Moving_Forward01", "Death_Right01", "DodgeBack", "DodgeLeft", "DodgeRight", "EvadeLeft", "EvadeRight", "FireSingle_Mouth1",
    "FireSingle_Mouth2", "FireSingle_Tail", "Flinch_Head01", "Flinch_Head02", "Flinch_Torso01", "Flinch_Torso02", "GetUp_Left",
    "GetUp_Right", "Graze:Idle", "Graze:Start", "Graze:Stop", "Hide:Idle", "Hide:Start", "Hide:Stop", "Idle_Howl01", "Idle_LookingUp01",
    "Idle_RakingGround01", "JogForward", "JumpRunForwardFall", "JumpRunForwardFallLoop", "JumpRunLand", "JumpTraversal", "Knockdown",
    "LookDirections", "MeleeAttackPower_Bite01", "MeleeAttackPower_Head01", "MeleeAttackPower_Tail01", "MeleeAttack_Left180",
    "MeleeAttack_Left90", "MeleeAttack_Right180", "MeleeAttack_Right90", "Ready:Idle", "Ready:Idle_Taunt01", "Ready:RunForward_Start",
    "Ready:TurnInPlace_Left180", "Ready:TurnInPlace_Left30", "Ready:TurnInPlace_Left90", "Ready:TurnInPlace_Right180",
    "Ready:TurnInPlace_Right30", "Ready:TurnInPlace_Right90", "Relaxed:Idle", "Relaxed:Idle_Flavor01", "Relaxed:Idle_Flavor02",
    "Relaxed:Idle_Flavor03", "Relaxed:Idle_Flavor04", "Relaxed:TurnInPlace_Left180", "Relaxed:TurnInPlace_Left30",
    "Relaxed:TurnInPlace_Left90", "Relaxed:TurnInPlace_Right180", "Relaxed:TurnInPlace_Right30", "Relaxed:TurnInPlace_Right90",
    "Relaxed:WalkForward_Start", "Relaxed:WalkForward_Stop_LeftFoot", "Relaxed:WalkForward_Stop_RightFoot", "RunDeparture_Left180",
    "RunDeparture_Right180", "RunForward", "Sprint", "StaggerBackwardLarge", "StaggerBackwardMedium", "StaggerBackwardSmall",
    "StaggerForward", "StaggerLeft", "StaggerRight", "Threat_Assess01", "Threat_Backdown01", "Threat_Curious01", "Threat_Intimidate01",
    "Threat_Listen01", "TunnelStart", "TunnelStop", "WalkBackward", "WalkForward",
];

const FLYING_TAGS: &[&str] = &[
    "CriticalHit", "CriticalHit_Torso", "Death_Backward01", "Death_Moving_Forward01", "GetUp_Back", "GetUp_Front", "Idle", "Idle_Flavor01",
    "LeanRight", "PitchDown", "PitchUp", "RunForward", "SoarForward", "StaggerBackwardLarge", "StaggerBackwardMedium",
    "StaggerBackwardSmall", "StaggerForward", "StaggerLeft", "StaggerRight", "TurnLeft", "TurnRight", "WalkBackward", "WalkForward",
    "WalkForward_Start", "WalkLeft", "WalkRight",
];

const UNROUTABLE: &[&str] =
    &["paired", "furn", "injured", "ambush", "dynamicanimation", "crippled", "sync", "swim", "additive", "_add", "onvertibird", "noodlepot", "activate", "videofinal"];

struct Candidate<'a> {
    stem: &'a str,
    /// Lowercase basename without the `<actor>_` prefix.
    name: String,
    depth: usize,
}

/// `name` split into its text and trailing number, so `attack2` sorts before `attack10`.
fn natural(name: &str) -> (String, u32) {
    let digits = name.len() - name.bytes().rev().take_while(u8::is_ascii_digit).count();
    (name[..digits].to_string(), name[digits..].parse().unwrap_or(0))
}

fn pick<'a>(list: &[&'a str], i: usize) -> Option<&'a str> {
    (!list.is_empty()).then(|| list[i % list.len()])
}

fn has(name: &str, want: &str) -> bool {
    match want.strip_prefix('=') {
        Some(exact) => name == exact,
        None => want.split('+').all(|part| name.contains(part)),
    }
}

/// Specific keyword sets (any matching = Direct), then looser ones (Reuse), for a bare tag. A set
/// is `a+b` (all substrings) or `=name`.
fn wants(tag: &str) -> (Vec<String>, Vec<String>) {
    let v = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let side = if tag.contains("Right") { "right" } else { "left" };
    let s = &side[..1];
    let degrees = tag.trim_start_matches(|c: char| !c.is_ascii_digit());
    match tag {
        "Idle" => (v(&["=idle", "=idle_mt"]), v(&["idle", "combat_idle"])),
        "Idle_Taunt01" | "Threat_Intimidate01" | "Threat_Assess01" => (v(&["taunt", "warn"]), v(&["aggro", "idlecombat", "combat_idle", "yell"])),
        "Threat_Backdown01" => (v(&["dodgeback"]), v(&["walkback", "warn"])),
        "Threat_Listen01" | "Threat_Curious01" | "LookDirections" | "Idle_LookingUp01" => (v(&["look", "sniff", "scan"]), v(&["idle_"])),
        "WalkForward" | "WalkForward_Start" => (v(&["walkforward", "=walk", "walk01"]), v(&["walk", "trot", "runforward", "forwardglide"])),
        "SoarForward" => (v(&["glide", "soar"]), v(&["runforward", "walkforward"])),
        "WalkForward_Stop_LeftFoot" | "WalkForward_Stop_RightFoot" => (v(&["walkforwardstop", "walk_to_stand"]), v(&["walkforward", "walk"])),
        "WalkBackward" => (v(&["walkback"]), v(&["runback", "walkforward"])),
        "WalkLeft" | "WalkRight" => (vec![format!("walk{side}"), format!("=combat_walk{side}")], vec![format!("run{side}"), "=left".into(), format!("=run{side}pistol")]),
        "JogForward" | "RunForward" => (v(&["runforward", "=run"]), v(&["trot", "run", "walkforward"])),
        "JogBackward" | "RunBackward" => (v(&["runback"]), v(&["walkback", "runforward"])),
        "JogLeft" | "JogRight" | "RunLeft" | "RunRight" => (vec![format!("run{side}")], vec![format!("walk{side}"), "=left".into()]),
        "Sprint" => (v(&["sprint"]), v(&["runforward", "run", "walkforward"])),
        "RunForward_Start" => (v(&["runforward_start", "stand_to_run", "runstart"]), v(&["runforward", "run"])),
        "RunDeparture_Left180" | "RunDeparture_Right180" => (
            vec!["turn180fromrun".into(), format!("run_to_run_{s}180"), format!("turn{s}180_torun"), format!("turn{side}180")],
            v(&["180", "turn"]),
        ),
        t if t.starts_with("TurnInPlace_") || t == "TurnLeft" || t == "TurnRight" => (
            vec![format!("turn{s}{degrees}"), format!("turn{side}{degrees}"), format!("turninplace{side}{degrees}")],
            vec![format!("turn{s}"), format!("turn{side}"), format!("turninplace{side}"), "turn".into()],
        ),
        t if t.starts_with("FireSingle") => (v(&["rangedattack", "firesingle", "singlefire"]), v(&["autofire", "throw", "attack"])),
        "DodgeBack" => (v(&["dodgeback", "evadeback"]), v(&["dodge", "evade"])),
        "DodgeLeft" | "DodgeRight" | "EvadeLeft" | "EvadeRight" => (vec![format!("dodge{side}"), format!("evade{side}")], v(&["dodge", "evade"])),
        t if t.starts_with("Flinch") => (v(&["recoil", "hitreaction"]), v(&["crit", "staggersmall", "stagger"])),
        "CriticalHit_Legs" => (v(&["crit+leg"]), v(&["crit", "recoil"])),
        "CriticalHit_Torso" => (v(&["crit+torso", "crit+chest"]), v(&["crit", "recoil"])),
        "CriticalHit" => (v(&["crit+head", "crit"]), v(&["recoil", "stagger"])),
        "GetUp_Left" | "GetUp_Right" => (vec![format!("getup_{side}"), format!("getup{side}")], v(&["getup", "gutup"])),
        "GetUp_Back" => (v(&["getup_back", "getupfaceup", "getup_faceup"]), v(&["getup", "gutup"])),
        "GetUp_Front" => (v(&["getup_front", "getupfacedown", "getup_facedown"]), v(&["getup", "gutup"])),
        "Knockdown" | "StaggerBackwardLarge" => (v(&["staggerlarge", "stagger_large", "stagger+large"]), v(&["stagger"])),
        "StaggerBackwardMedium" => (v(&["staggermedium", "stagger_medium", "stagger+medium"]), v(&["stagger"])),
        "StaggerBackwardSmall" => (v(&["staggersmall", "stagger_small", "stagger+small"]), v(&["stagger"])),
        "StaggerForward" => (v(&["staggerforward", "forwardstagger"]), v(&["stagger"])),
        "StaggerLeft" | "StaggerRight" => (vec![format!("stagger{side}")], v(&["stagger"])),
        "TunnelStart" => (v(&["tunnelenter", "enterground"]), v(&["enterfromstand"])),
        "TunnelStop" => (v(&["tunnelexit", "exitground"]), v(&["exittostand"])),
        "JumpInPlaceLand" | "JumpRunLand" => (v(&["jumpland", "fall_land"]), v(&["land", "fall"])),
        "JumpRunForwardFallLoop" => (v(&["jumpfallloop"]), v(&["fall"])),
        t if t.starts_with("Jump") => (v(&["jumpfall", "junpfall"]), v(&["fall", "jump"])),
        _ => (Vec::new(), Vec::new()),
    }
}

/// Routes every `tags` key (`Prefix:Tag`) plus [`ATTACK_TAGS`] onto the best FO4 clip of `stems`. Indexed
/// families cycle through the FO4 set in natural order; a right-hand tag with no right clip mirrors the
/// left one; every tag falls back to the idle.
pub fn route_clips(tags: &[(Option<&'static str>, &'static str)], stems: &[String], actor_dirs: &[&str]) -> Vec<ClipRoute> {
    let own: Vec<String> = actor_dirs.iter().map(|dir| format!("{}_", dir.rsplit('/').next().unwrap_or(dir).to_ascii_lowercase())).collect();
    let mut pool: Vec<Candidate> = stems
        .iter()
        .filter(|stem| !UNROUTABLE.iter().any(|bad| stem.to_ascii_lowercase().contains(bad)))
        .map(|stem| {
            let base = stem.rsplit('/').next().unwrap_or(stem).to_ascii_lowercase();
            let name = own.iter().find_map(|own| base.strip_prefix(own.as_str())).map(str::to_string).unwrap_or(base.clone());
            Candidate { stem, name, depth: stem.matches('/').count() }
        })
        .collect();
    pool.sort_by(|a, b| (a.depth, natural(&a.name), a.name.len()).cmp(&(b.depth, natural(&b.name), b.name.len())));
    let best = |sets: &[String]| sets.iter().find_map(|want| pool.iter().filter(|c| has(&c.name, want)).min_by_key(|c| (c.depth, c.name.len())).map(|c| c.stem));
    let family = |keep: &dyn Fn(&str) -> bool| pool.iter().filter(|c| keep(&c.name)).map(|c| c.stem).collect::<Vec<_>>();
    let attacks = family(&|n| n.contains("attack") && !["recoil", "ranged", "throw", "idle", "fire"].iter().any(|x| n.contains(x)));
    let deaths = family(&|n| n.contains("death"));
    let flavours = family(&|n| n.contains("idle") && n != "idle" && !["combat", "taunt", "dialogue", "injured", "swim"].iter().any(|x| n.contains(x)));
    let idle = best(&wants("Idle").0).or_else(|| best(&wants("Idle").1)).or_else(|| pool.first().map(|c| c.stem));
    let Some(idle) = idle else { return Vec::new() };

    let mut keys = tags.to_vec();
    keys.extend(ATTACK_TAGS.iter().map(|t| (None, *t)).filter(|t| !tags.contains(t)));
    let (mut death_n, mut flavour_n) = (0, 0);
    keys.into_iter()
        .map(|(prefix, tag)| {
            let indexed = if let Some(slot) = ATTACK_TAGS.iter().position(|t| prefix.is_none() && *t == tag) {
                pick(&attacks, slot).map(|s| (s, Fit::Direct))
            } else if tag.starts_with("MeleeAttack") {
                pick(&attacks, 0).map(|s| (s, Fit::Reuse))
            } else if tag.starts_with("Death_") {
                death_n += 1;
                let specific = match tag {
                    "Death_Forward01" => best(&["deathforward".into()]),
                    "Death_Left01" => best(&["deathleft".into()]),
                    "Death_Right01" => best(&["deathright".into()]),
                    "Death_Moving_Forward01" => best(&["deathforwardrun".into(), "deathmoving".into()]),
                    _ => None,
                };
                specific.map(|s| (s, Fit::Direct)).or_else(|| pick(&deaths, death_n - 1).map(|s| (s, Fit::Direct)))
            } else if tag.starts_with("Idle_Flavor") || matches!(tag, "Idle_Howl01" | "Idle_RakingGround01") {
                flavour_n += 1;
                pick(&flavours, flavour_n - 1).map(|s| (s, Fit::Direct))
            } else {
                None
            };
            let prefixed = match (prefix, tag) {
                (Some("Ready"), "Idle") => best(&["idlecombat".into(), "combat_idle".into(), "attackidle".into(), "=idleh2h".into()]),
                (Some("Graze"), _) => best(&["feed".into(), "graze".into(), "forag".into(), "sniff".into(), "dig".into()]),
                (Some("Hide"), _) => best(&["hide".into(), "hiding".into()]),
                (Some("BleedOut"), "Start") => best(&["injuredenter".into(), "downnotout_enter".into()]),
                (Some("BleedOut"), "Stop") => best(&["injuredexit".into(), "downnotout_exit".into()]),
                (Some("BleedOut"), "Idle") => best(&["downnotout_idle".into()]),
                _ => None,
            }
            .map(|s| (s, Fit::Reuse));
            let (primary, fallback) = wants(tag);
            let mirrored = || {
                tag.contains("Right").then(|| best(&wants(&tag.replace("Right", "Left")).0)).flatten().map(|s| (s, Fit::MirrorRoot))
            };
            let (source, fit) = indexed
                .or(prefixed)
                .or_else(|| best(&primary).map(|s| (s, Fit::Direct)))
                .or_else(mirrored)
                .or_else(|| best(&fallback).map(|s| (s, Fit::Reuse)))
                .unwrap_or((idle, Fit::Reuse));
            ClipRoute { prefix, tag, file: "", source: source.to_string(), fit }
        })
        .collect()
}

impl CreatureSpec {
    /// The spec for an admitted creature: a hand-tuned table if it has one, else its family graph's tags routed over the decodable clips.
    pub fn for_creature(creature: &Creature) -> Self {
        if creature.race.eq_ignore_ascii_case("RadRoachRace") {
            return Self::radroach();
        }
        if creature.family == Family::Turret {
            return Self::turret(creature);
        }
        let split = |key: &'static str| key.split_once(':').map_or((None, key), |(p, t)| (Some(p), t));
        let tags: Vec<(Option<&'static str>, &'static str)> = match creature.family {
            Family::Strafing => Self::radroach().routes.iter().map(|r| (r.prefix, r.tag)).collect::<BTreeSet<_>>().into_iter().collect(),
            Family::Quadruped | Family::Biped => NONSTRAFING_TAGS.iter().map(|k| split(k)).collect(),
            Family::Flyer => FLYING_TAGS.iter().map(|k| split(k)).collect(),
            Family::Turret => unreachable!("turrets take the hand-tuned table"),
        };
        Self {
            actor_folder: creature.folder,
            clips: creature.clips,
            com_bone: None,
            graph: creature.family.graph(),
            routes: Vec::new(),
            tags,
            actor_dir: creature.actor_dir,
            rig: creature.rig_stem(),
            ragdoll_template: creature.family.ragdoll_template(),
            aim: None,
        }
    }

    /// A FO4 turret clip set onto the vanilla `BallisticTurret` clips of `Turret.agx`; aim bones are the FO4 `BSDirectAtModifier` bones.
    pub fn turret(creature: &Creature) -> Self {
        use Fit::{Direct as D, Reuse as R};
        let route = |prefix, tag, source: &str, fit| ClipRoute { prefix, tag, file: "", source: source.to_string(), fit };
        let mut routes = vec![
            route(None, "Idle", "idle", D),
            route(Some("Relaxed"), "Idle", "idle", D),
            route(Some("Ready"), "Idle", "idle_weapready", D),
            route(Some("Alert"), "Idle", "idle_weapready", R),
            route(None, "ChargeUp", "attack_windup", D),
            route(None, "FireSingle", "rangedattack", D),
            route(None, "FireAuto", "rangedattack_auto", D),
            route(None, "Equip", "equip", D),
            route(None, "Death01", "idle_unconscious", R),
            route(Some("Unconscious"), "Idle", "idle_unconscious", D),
            route(Some("Unconscious"), "Into", "idle_unconscious", R),
            route(Some("Unconscious"), "Out", "equip", R),
        ];
        routes.extend(["Flinch01", "Flinch02", "Flinch03", "Flinch04"].into_iter().enumerate().map(|(i, tag)| route(None, tag, "criticalhit", if i == 0 { D } else { R })));
        let pitch = if creature.clips == "mounted" { "Lid" } else { "Gun" };
        Self {
            actor_folder: creature.folder,
            clips: creature.clips,
            com_bone: None,
            graph: creature.family.graph(),
            routes,
            tags: Vec::new(),
            actor_dir: creature.actor_dir,
            rig: creature.rig_stem(),
            ragdoll_template: creature.family.ragdoll_template(),
            aim: Some(Aim { heading: "Body", pitch }),
        }
    }

    /// FO4 radroach onto `Creature_Strafing.agx`, named like the vanilla HexapodA clips.
    pub fn radroach() -> Self {
        use Fit::{Direct as D, MirrorRoot as M, Reuse as R};
        let route = |prefix, tag, file, source: &str, fit| ClipRoute {
            prefix,
            tag,
            file,
            source: source.to_string(),
            fit,
        };
        let mut routes = vec![
            route(None, "Idle", "", "idle", D),
            route(Some("Relaxed"), "Idle", "", "idle", D),
            route(Some("Ready"), "Idle", "", "idle", R),
            route(Some("Ready"), "Idle_Taunt01", "", "aggro_warning", D),
            route(
                Some("Relaxed"),
                "Idle_Flavor01",
                "",
                "idle_cleanantennas",
                D,
            ),
            route(Some("Relaxed"), "Idle_Flavor02", "", "idle_cleanblegs", D),
            route(Some("Relaxed"), "Idle_Flavor03", "", "idle_look", D),
            route(Some("Relaxed"), "Idle_Flavor04", "", "idle_foraging", D),
            route(None, "WalkForward", "", "walkforward", D),
            route(None, "WalkBackward", "", "walkbackward", D),
            route(None, "WalkLeft", "", "left", D),
            route(None, "WalkRight", "", "left", M),
            route(None, "JogForward", "", "runforward", R),
            route(None, "JogBackward", "", "runbackward", R),
            route(None, "JogLeft", "", "left", R),
            route(None, "JogRight", "", "left", M),
            route(None, "RunForward", "", "runforward", D),
            route(None, "RunBackward", "", "runbackward", D),
            route(None, "RunLeft", "", "left", R),
            route(None, "RunRight", "", "left", M),
            route(None, "Sprint", "", "runforward", R),
            route(None, "RunDeparture_Left180", "", "turnleft180", R),
            route(None, "RunDeparture_Right180", "", "turnleft180", M),
            route(None, "MeleeAttack01", "", "attack1", D),
            route(None, "MeleeAttack02", "", "attack2", D),
            route(None, "MeleeAttackPower01", "", "aggro_warnattack", D),
            route(None, "MeleeAttack_Claw01", "", "attack1", R),
            route(None, "MeleeAttack_Claw02", "", "attack2", R),
            route(None, "MeleeAttack_Head01", "", "attack3", D),
            route(None, "MeleeAttack_Head02", "", "attack4", D),
            route(None, "MeleeAttack_Bite01", "", "attack3", R),
            route(None, "MeleeAttack_Bite02", "", "attack4", R),
            route(None, "MeleeAttack_Tail01", "", "attack1", R),
            route(None, "MeleeAttack_Tail02", "", "attack2", R),
            route(None, "MeleeAttack_Left90", "", "attack1", R),
            route(None, "MeleeAttack_Left180", "", "attack1", R),
            route(None, "MeleeAttack_Right90", "", "attack1", R),
            route(None, "MeleeAttack_Right180", "", "attack1", R),
            route(None, "FireSingle_Mouth1", "", "attack3", R),
            route(None, "FireSingle_Tail", "", "attack4", R),
            route(None, "Death_Backward01", "", "death1", D),
            route(None, "Death_Backward02", "", "death2", D),
            route(None, "Death_Backward03", "", "death3", D),
            route(None, "Death_Forward01", "", "death2", R),
            route(None, "Death_Left01", "", "death3", R),
            route(None, "Death_Right01", "", "death1", R),
            route(None, "Death_Moving_Forward01", "", "death1", R),
            route(None, "DodgeBack", "", "dodgeback", D),
            route(None, "DodgeLeft", "", "evadeleft", R),
            route(None, "DodgeRight", "", "evadeleft", M),
            route(None, "EvadeLeft", "", "evadeleft", D),
            route(None, "EvadeRight", "", "evadeleft", M),
            route(None, "Flinch_Head01", "", "recoil1", D),
            route(None, "Flinch_Head02", "", "recoil2", D),
            route(None, "Flinch_Torso01", "", "hitreaction_left", D),
            route(None, "Flinch_Torso02", "", "recoil2", R),
            route(None, "GetUp_Left", "", "getup_left", D),
            route(None, "GetUp_Right", "", "getup_left", M),
            route(None, "GetUp_Back", "", "getup_back", D),
            route(None, "GetUp_Front", "", "getup_back", R),
            route(None, "Knockdown", "Knockdown_Backward", "staggerlarge", R),
            route(None, "Knockdown", "Knockdown_Forward", "staggerforward", R),
            route(None, "StaggerBackwardLarge", "", "staggerlarge", D),
            route(None, "StaggerBackwardMedium", "", "staggermedium", D),
            route(None, "StaggerBackwardSmall", "", "staggersmall", D),
            route(None, "StaggerForward", "", "staggerforward", D),
            route(None, "StaggerLeft", "", "staggerleft", D),
            route(None, "StaggerRight", "", "staggerleft", M),
            route(None, "Threat_Assess01", "", "aggro_warning", R),
            route(None, "Threat_Backdown01", "", "dodgeback", R),
            route(None, "Threat_Intimidate01", "", "aggro_warning", R),
            route(None, "Threat_Listen01", "", "idle_turnlook", D),
            route(None, "TunnelStart", "", "ambushwall/enterfromstand", R),
            route(None, "TunnelStop", "", "ambushwall/exittostand", R),
            route(Some("Graze"), "Idle", "", "idle_feed", D),
            route(Some("Graze"), "Start", "", "idle_feed", R),
            route(Some("Graze"), "Stop", "", "idle_feed", R),
            route(Some("Hide"), "Idle", "", "ambushwall/posea_idle1", D),
            route(Some("Hide"), "Start", "", "ambushwall/enterfromstand", D),
            route(Some("Hide"), "Stop", "", "ambushwall/exittostand", D),
            route(None, "JumpInPlaceLand", "", "junpfall", R),
            route(None, "JumpRunForward", "", "junpfall", R),
            route(None, "JumpRunForwardFall", "", "junpfall", R),
            route(None, "JumpRunForwardFallLoop", "", "junpfall", R),
            route(None, "JumpRunLand", "", "junpfall", R),
            route(None, "JumpTraversal", "", "junpfall", R),
            route(Some("BleedOut"), "Idle", "", "idle", R),
            route(Some("BleedOut"), "Start", "", "staggermedium", R),
            route(Some("BleedOut"), "Stop", "", "staggersmall", R),
            route(Some("BleedOut"), "WalkForward", "", "walkforward", R),
        ];
        let turns = [
            ("TurnInPlace_Left30", "TurnInPlace_Right30", "turnleft"),
            ("TurnInPlace_Left90", "TurnInPlace_Right90", "turnleft90"),
            ("TurnInPlace_Left180", "TurnInPlace_Right180", "turnleft180"),
        ];
        for prefix in [None, Some("Ready"), Some("Relaxed"), Some("BleedOut")] {
            for (left, right, source) in turns {
                if prefix == Some("BleedOut") && source == "turnleft" {
                    continue;
                }
                let fit = if prefix.is_none() && source != "turnleft" {
                    D
                } else {
                    R
                };
                routes.push(route(prefix, left, "", source, fit));
                routes.push(route(prefix, right, "", source, M));
            }
        }
        Self {
            actor_folder: "Radroach",
            clips: "",
            com_bone: Some("Pelivis"),
            graph: CREATURE_STRAFING_GRAPH,
            routes,
            tags: Vec::new(),
            actor_dir: "radroach",
            rig: "radroach/characterassets/skeleton".into(),
            ragdoll_template: Family::Strafing.ragdoll_template(),
            aim: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use havok_native::starfield_anim::af::decode_af;
    use havok_native::starfield_anim::rig::parse_rig;

    #[test]
    fn annotations_become_afx_events_and_flags_at_30_fps() {
        let events = [
            ("startAllowRotation", 0.000_01),
            ("weaponSwing", 0.266_677),
            ("preHitFrame", 0.333_343),
            ("HitFrame", 0.500_01),
            ("SoundPlay.NPCRadRoachAttackLeft", 0.033_343),
            ("startAnimationDriven", 0.633_343),
            ("FootRight", 9.0),
            ("Ragdoll", 0.9),
        ]
        .map(|(text, time)| AnimationEvent {
            time,
            text: text.to_string(),
        });
        let mut afx = afx_for(None, "MeleeAttack01", "MeleeAttack01");
        let mut dropped = BTreeSet::new();
        apply_annotations(&mut afx, &events, 30, &mut dropped);
        let named: Vec<_> = afx
            .events
            .iter()
            .map(|e| (e.frame, e.name.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                (8, "WeaponSwing"),
                (10, "PreHitFrame"),
                (15, "HitFrame"),
                (27, "RemoveCharacterControllerFromWorld"),
                (27, "AddRagdollToWorld"),
                (29, "FootRight"),
            ]
        );
        assert_eq!(afx.flags, ["Animation Driven", "Allow Rotation"]);
        assert!(!afx.is_state);
        assert_eq!(
            dropped.into_iter().collect::<Vec<_>>(),
            ["SoundPlay.NPCRadRoachAttackLeft"]
        );
    }

    fn stems(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn turret_look_directions_turn_the_aim_bones_about_the_model_axes() {
        use havok_native::animation::parsers::BonePose;
        let pose = |t: [f32; 3], q: [f32; 4]| BonePose { t, q, s: [1.0; 3] };
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let skeleton = SkeletonRecord {
            name: "Turret".into(),
            bone_count: 4,
            bone_names: ["Root", "Body", "Gun", "Weapon"].map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 1, 2],
            reference_pose: vec![pose([0.0; 3], [0.0, 0.0, 0.0, 1.0]), pose([0.0, 0.0, 30.0], [0.0, 0.0, half, half]), pose([0.0, 5.0, 0.0], [half, 0.0, 0.0, half]), pose([0.0; 3], [0.0, 0.0, 0.0, 1.0])],
            lock_translation: vec![false; 4],
            float_count: 0,
            float_slots: Vec::new(),
            reference_floats: Vec::new(),
            partition_names: Vec::new(),
        };
        let rig = build_rig(&skeleton, "Body").unwrap();
        assert!(aim_bones(&rig, Aim { heading: "Gun", pitch: "Body" }).is_err(), "the pitch bone must ride on the heading bone");
        let (heading, pitch) = aim_bones(&rig, Aim { heading: "Body", pitch: "Gun" }).unwrap();
        let clip = look_directions(&rig, heading, pitch);
        assert_eq!(clip.frame_count, LOOK_DIRECTIONS_FRAMES);
        let key = |bone: usize, frame: usize| clip.tracks.iter().find(|t| t.target == AfTarget::Bone(bone as u16)).unwrap().rotations[frame].value;
        let turned = |bone: usize, frame: usize, axis: [f32; 3], degrees: f32| {
            let model = rig.model_rotations_xyzw[bone];
            angle_deg(quat_mul(&model, &key(bone, frame)), quat_mul(&quat_from_axis_angle(&axis, degrees.to_radians()), &model))
        };
        assert!(turned(pitch, 0, [1.0, 0.0, 0.0], 90.0) < 0.1 && turned(pitch, 3, [1.0, 0.0, 0.0], -90.0) < 0.1, "pitch up, then down");
        assert!(turned(heading, 4, [0.0, 0.0, 1.0], -179.5) < 0.1 && turned(heading, 7, [0.0, 0.0, 1.0], 179.5) < 0.1, "yaw both ways");
        assert_eq!((key(heading, 0), key(pitch, 5), key(pitch, 14)), ([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0, 1.0]));
        let bytes = encode_af(&clip, &rig);
        assert_eq!(decode_af(&bytes, &rig).unwrap().frame_count, LOOK_DIRECTIONS_FRAMES, "the .af writer round-trips it");
    }

    #[test]
    fn route_clips_picks_by_keyword_mirrors_right_and_falls_back_to_idle() {
        let clips = stems(&[
            "deathclaw_idle",
            "deathclaw_idle_sniff",
            "deathclaw_walkforward",
            "deathclaw_walkleft",
            "deathclaw_attack10",
            "deathclaw_attack2",
            "deathclaw_attack2_recoil",
            "deathclaw_death1",
            "deathclaw_staggerlarge",
            "turnl90_inplace",
            "paireddeathclawkill_lead",
            "furniture/sleep/posea_idle1",
            "injured/left/deathclaw_walkforward",
        ]);
        let keys = [(None, "Idle"), (None, "WalkForward"), (None, "WalkLeft"), (None, "WalkRight"), (Some("Ready"), "TurnInPlace_Right90"), (None, "Death_Left01"), (Some("Relaxed"), "Idle_Flavor01"), (None, "Sprint"), (None, "Knockdown")];
        let routes = route_clips(&keys, &clips, &["deathclaw"]);
        let by = |tag: &str| routes.iter().find(|r| r.tag == tag).map(|r| (r.source.as_str(), r.fit)).unwrap();
        assert_eq!(by("Idle"), ("deathclaw_idle", Fit::Direct), "the actor prefix is ignored, the shortest idle wins");
        assert_eq!(by("WalkForward"), ("deathclaw_walkforward", Fit::Direct), "injured sets are not routed");
        assert_eq!(by("WalkRight"), ("deathclaw_walkleft", Fit::MirrorRoot));
        assert_eq!(by("TurnInPlace_Right90"), ("turnl90_inplace", Fit::MirrorRoot));
        assert_eq!(by("Death_Left01"), ("deathclaw_death1", Fit::Direct));
        assert_eq!(by("Idle_Flavor01"), ("deathclaw_idle_sniff", Fit::Direct));
        assert_eq!(by("Sprint"), ("deathclaw_walkforward", Fit::Reuse));
        assert_eq!(by("Knockdown"), ("deathclaw_staggerlarge", Fit::Direct));
        assert_eq!(by("MeleeAttack01"), ("deathclaw_attack2", Fit::Direct), "attacks in natural order, recoils left out");
        assert_eq!(by("MeleeAttack02"), ("deathclaw_attack10", Fit::Direct));
        assert_eq!(by("MeleeAttackPower01"), ("deathclaw_attack2", Fit::Direct), "attack slots cycle");
        assert_eq!(routes.len(), keys.len() + ATTACK_TAGS.len());
        assert!(routes.iter().all(|r| !r.source.contains("paired") && !r.source.contains('/')));
    }

    /// Per bhk block: type, parent node name and, for a `bhkPhysicsSystem`, its blob's hknp classes and body count.
    fn physics_layout(nif: &nif_core_native::model::NifFile, com: &str) -> Vec<(String, String, Vec<String>, usize)> {
        use havok_native::hkx::types::HkxValue;
        use nif_core_native::model::NifValue;
        let name_of = |at: &NifValue| match at {
            NifValue::Ref(at) => nif.blocks[*at as usize].fields.get("Name").map(|n| format!("{n:?}")).unwrap_or_default(),
            _ => String::new(),
        };
        let mut owner = String::new();
        nif.blocks
            .iter()
            .filter(|b| b.type_name.starts_with("bhk"))
            .map(|b| {
                let (mut classes, mut bodies) = (Vec::new(), 0);
                if let Some(target) = b.fields.get("Target") {
                    owner = name_of(target).replace(com, "COM");
                }
                if b.type_name == "bhkPhysicsSystem" {
                    let blob = nif_core_native::cloth::byte_array_to_bytes(b.fields.get("Binary Data").unwrap()).unwrap();
                    let hkx = havok_native::hkx::parse_tagfile(&blob).unwrap().materialize_hkx().unwrap();
                    for object in hkx.objects() {
                        classes.push(object.class_name.clone());
                        if let Some(HkxValue::Array(cinfos)) = object.members.iter().find(|m| m.name == "bodyCinfos").map(|m| &m.value) {
                            bodies += cinfos.len();
                        }
                    }
                }
                (b.type_name.clone(), owner.clone(), classes, bodies)
            })
            .collect()
    }

    fn angle_deg(a: [f32; 4], b: [f32; 4]) -> f32 {
        let dot: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
        2.0 * dot.abs().min(1.0).acos().to_degrees()
    }

    #[test]
    #[ignore = "needs extracted fo4 + starfield and B21_SF_ANIM_OUT"]
    fn creature_corpus() {
        // One race per family by default; B21_SF_ANIM_RACES=all (or a comma list) widens it.
        let wanted = std::env::var("B21_SF_ANIM_RACES").unwrap_or_else(|_| "RadRoachRace,MoleratRace,DeathclawRace,BloatflyRace,AssaultronRace".into());
        let races: Vec<&Creature> = ADMITTED_CREATURES.iter().filter(|c| wanted == "all" || wanted.split(',').any(|w| w.eq_ignore_ascii_case(c.race))).collect();
        assert!(!races.is_empty(), "no admitted race in {wanted}");
        let mut failures = Vec::new();
        for creature in races {
            println!("== {} ({:?})", creature.race, creature.family);
            if let Err(err) = std::panic::catch_unwind(|| creature_corpus_one(creature)) {
                let message = err.downcast_ref::<String>().cloned().or_else(|| err.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                failures.push(format!("{}: {message}", creature.race));
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    fn creature_corpus_one(creature: &Creature) {
        let extracted = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted"));
        let out = PathBuf::from(std::env::var("B21_SF_ANIM_OUT").expect("B21_SF_ANIM_OUT"));
        let fo4_actors = extracted.join("fo4/meshes/actors");
        let fo4_dir = fo4_actors.join(creature.actor_dir);
        let spec = CreatureSpec::for_creature(creature);
        let ragdoll_template = extracted.join("starfield").join(spec.ragdoll_template);
        let report = convert_fo4_creature(&fo4_actors, &extracted.join("starfield").join(COLLISION_TEMPLATE), Some(&ragdoll_template), &out, &spec).unwrap();

        let rig = parse_rig(&report.rig_path).unwrap();
        assert_eq!(rig.bone_names.len(), report.bone_count);
        println!("{} bones, COM {}, clips skipped: {:?}", report.bone_count, report.com_bone, report.failed_clips.iter().map(|(c, _)| c).collect::<Vec<_>>());
        let skeleton =
            parse_skeleton_xml(&hkx_xml(&fo4_actors.join(format!("{}.hkx", spec.rig))).unwrap())
                .unwrap();
        let anim_out = out.join("meshes/actors").join(spec.actor_folder).join("Animations").join(spec.clips);
        let anim_in = fo4_dir.join("animations").join(spec.clips);
        let mut written: Vec<(PathBuf, String)> = report
            .routes
            .iter()
            .map(|route| (anim_out.join(format!("{}.af", route.file_stem())), route.source.clone()))
            .collect();
        written.extend(report.unrouted.iter().map(|source| {
            (anim_out.join("Unrouted").join(format!("{source}.af")), source.clone())
        }));
        let nif_path = report.skeleton_nif.as_ref().unwrap();
        let nif =
            nif_core_native::model::NifFile::from_bytes(&source_vfs::read(nif_path).unwrap(), None)
                .unwrap();
        let template = nif_core_native::model::NifFile::from_bytes(
            &source_vfs::read(extracted.join("starfield").join(COLLISION_TEMPLATE)).unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(physics_layout(&nif, &report.com_bone), physics_layout(&template, "COM"), "physics blocks match the vanilla template");
        check_ragdoll(&fo4_actors.join(format!("{}.nif", spec.rig)), &report, &rig);

        let com = rig.bone_map[BONE_MAP_COM_SLOT] as u16;
        let (mut worst_mm, mut worst_deg, mut rotated_bone_travel) = (0.0f32, 0.0f32, 0.0f32);
        for (path, source) in &written {
            let decoded = decode_af(&source_vfs::read(path).unwrap(), &rig).unwrap();
            let xml = hkx_xml(&anim_in.join(format!("{source}.hkx"))).unwrap();
            let clip = extract_clip(&xml, Some(&skeleton)).unwrap();
            assert_eq!(decoded.frame_count, frame_count(&clip), "{}", path.display());
            let fo4 = fo4_local_pose(&clip, &skeleton, 0.0);
            for track in &decoded.tracks {
                let AfTarget::Bone(bone) = track.target else { panic!() };
                let rest = &rig.reference_pose[usize::from(bone)];
                // Rotated rest frames are where ref + key could differ from ref + ref_rot * key; this bounds the error.
                if bone != 0 && bone != com && angle_deg(rest.rotation_xyzw, [0.0, 0.0, 0.0, 1.0]) > 1.0 {
                    for key in &track.translations {
                        rotated_bone_travel = rotated_bone_travel.max(key.value.iter().map(|v| v * v).sum::<f32>().sqrt());
                    }
                }
                let rotation = quat_mul(&rest.rotation_xyzw, &track.rotation_at(0).unwrap_or([0.0, 0.0, 0.0, 1.0]));
                let delta = track.translation_at(0).unwrap_or([0.0; 3]);
                let want = &fo4[usize::from(bone)];
                let mm = (0..3).map(|i| (rest.translation[i] + delta[i] - want.translation[i]).powi(2)).sum::<f32>().sqrt() * 1000.0;
                worst_mm = worst_mm.max(mm);
                worst_deg = worst_deg.max(angle_deg(rotation, want.rotation));
            }
        }
        println!("{} clips decoded; frame-0 worst {worst_mm:.3} mm / {worst_deg:.3} deg", written.len());
        println!("largest translation key on a rotated non-root bone: {:.2} mm", rotated_bone_travel * 1000.0);
        // The rig quantises translation at 0.25 mm.
        assert!(worst_mm < 2.0 && worst_deg < 0.5, "{worst_mm} mm / {worst_deg} deg");

        let starfield = extracted.join("starfield/meshes");
        let covered: BTreeSet<String> = report.routes.iter().map(ClipRoute::key).chain(report.look_directions.as_ref().map(|_| "LookDirections".to_string())).collect();
        let required = vanilla_common_tags(&starfield, spec.graph);
        let missing: Vec<_> = required.difference(&covered).collect();
        println!("required tags (shipped by every vanilla {} creature): {}", spec.graph, required.len());
        let graph_tags = graph_tag_names(&starfield.join("animtextdata/tables/graphs"), spec.graph).unwrap();
        let bare: BTreeSet<&str> = report.routes.iter().map(|route| route.tag).collect();
        let unserved: Vec<_> = graph_tags
            .iter()
            .filter(|tag| !bare.iter().any(|have| have.strip_prefix(tag.as_str()).is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))))
            .collect();
        println!("graph-tree tags: {}; without a clip: {unserved:?}", graph_tags.len());
        let fits = |fit: Fit| report.routes.iter().filter(|r| r.fit == fit).count();
        println!("routes: {} direct, {} reused, {} mirrored", fits(Fit::Direct), fits(Fit::Reuse), fits(Fit::MirrorRoot));
        for route in &report.routes {
            println!("  {:<34} <- {:<28} {:?}", route.key(), route.source, route.fit);
        }
        println!("unrouted FO4 clips: {}", report.unrouted.len());
        println!("dropped annotations: {:?}", report.dropped_annotations);
        assert!(missing.is_empty(), "required tags without a clip: {missing:?}");
    }

    /// The written skeleton_ref.nif ragdoll matches the FO4 one: same body, constraint and bone counts, bodies bound to rig bones.
    fn check_ragdoll(fo4_skeleton_nif: &Path, report: &Report, rig: &RigData) {
        use havok_native::hkx::types::HkxValue;
        use nif_core_native::model::NifFile;
        use nif_core_native::starfield_ragdoll::summarize_starfield_ragdoll;
        let fo4_nif = NifFile::from_bytes(&source_vfs::read(fo4_skeleton_nif).unwrap(), None).unwrap();
        let Some(fo4_blob) = ragdoll_blob(&fo4_nif) else {
            assert!(report.ragdoll.is_none() && report.skeleton_ref_nif.is_none());
            println!("no ragdoll: {}", report.ragdoll_skipped.as_deref().unwrap());
            return;
        };
        let Some(built) = report.ragdoll.as_ref() else {
            // Source data the IR rejects, or a turret with no ragdoll to copy, is a logged skip; a failure on our side is not.
            let reason = report.ragdoll_skipped.as_deref().unwrap();
            assert!(reason.starts_with("FO4 ragdoll:") || reason.ends_with("has no bhkRagdollSystem"), "ragdoll skipped: {reason}");
            println!("ragdoll skipped: {reason}");
            return;
        };
        let fo4 = HkxFile::read(&fo4_blob).unwrap();
        let root = fo4.objects().iter().find(|o| o.class_name == "hknpRagdollData").unwrap();
        let len = |name: &str| match root.members.iter().find(|m| m.name == name).map(|m| &m.value) {
            Some(HkxValue::Array(values)) => values.len(),
            other => panic!("FO4 {name}: {other:?}"),
        };
        let ref_nif = NifFile::from_bytes(&source_vfs::read(report.skeleton_ref_nif.as_ref().unwrap()).unwrap(), None).unwrap();
        let summary = summarize_starfield_ragdoll(&ragdoll_blob(&ref_nif).unwrap()).unwrap();
        assert_eq!(summary.bodies, len("bodyCinfos"), "bodies");
        assert_eq!(summary.constraints.len(), len("constraintCinfos"), "constraints");
        assert_eq!(summary.bone_to_body.len(), len("boneToBodyMap"), "ragdoll bones");
        for (a, b) in &summary.constraints {
            assert!(*a < summary.bodies && *b < summary.bodies && a != b, "constraint bodies {a}, {b} of {}", summary.bodies);
        }
        assert!(summary.bone_to_body.iter().all(|b| *b < summary.bodies as i32));
        let mut nodes = ragdoll_body_nodes(&ref_nif);
        nodes.sort();
        assert_eq!(nodes.iter().map(|(id, _)| *id).collect::<Vec<_>>(), (0..summary.bodies).collect::<Vec<_>>(), "one collision object per Body ID");
        for (id, bone) in &nodes {
            assert!(rig.bone_names.contains(bone), "body {id} bound to {bone}, not a .rig bone");
            assert_eq!(&built.body_bones[*id], bone);
        }
        println!("ragdoll: {} bodies, {} constraints, {} ragdoll bones; {:?}", summary.bodies, summary.constraints.len(), summary.bone_to_body.len(), built.notes);
    }

    /// `Prefix:Tag` keys in the top-level animation folder of every vanilla race whose subgraph table routes its weapon role through `graph`.
    fn vanilla_common_tags(starfield: &Path, graph: &str) -> BTreeSet<String> {
        let tables = starfield.join("animtextdata/generatedsubgraphdata");
        let mut common: Option<BTreeSet<String>> = None;
        for entry in std::fs::read_dir(tables).unwrap().flatten() {
            let text = source_vfs::read_to_string(entry.path()).unwrap();
            for row in text
                .lines()
                .map(|line| line.split('\t').collect::<Vec<_>>())
            {
                if row.len() < 6 || row[0] != "Weapon" || !row[4].eq_ignore_ascii_case(graph) {
                    continue;
                }
                let Some(folder) = row[5].split(", ").last() else {
                    continue;
                };
                let dir = starfield.join(folder.replace('\\', "/").to_ascii_lowercase());
                let mut tags = BTreeSet::new();
                for file in std::fs::read_dir(&dir).unwrap().flatten() {
                    if file.path().extension().is_some_and(|ext| ext == "afx") {
                        let afx = havok_native::starfield_anim::afx::parse_afx_str(
                            &source_vfs::read_to_string(file.path()).unwrap(),
                        )
                        .unwrap();
                        tags.insert(match afx.prefix {
                            Some(prefix) => format!("{prefix}:{}", afx.tag),
                            None => afx.tag,
                        });
                    }
                }
                common = Some(match common {
                    Some(previous) => previous.intersection(&tags).cloned().collect(),
                    None => tags,
                });
            }
        }
        common.unwrap_or_default()
    }
}
