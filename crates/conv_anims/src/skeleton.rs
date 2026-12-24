use conv_core::error::ConversionError;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRigSkeletonArtifactReceipt {
    pub source_path: PathBuf,
    pub runtime_path: String,
    pub data_relative_path: String,
    pub skeleton_name: String,
    pub ordered_bone_names: Vec<String>,
    pub exact_node_indices: BTreeMap<String, usize>,
    pub parent_indices: Vec<i32>,
    pub float_slot_names: Vec<String>,
    pub hkx_bytes: Vec<u8>,
    pub hkx_blake3: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SourceRigSkeletonArtifactError {
    #[error("invalid output_skeleton_path: {0}")]
    InvalidOutputPath(String),
    #[error("failed to load source skeleton {path}: {message}")]
    Load { path: PathBuf, message: String },
    #[error("failed to extract source skeleton: {0}")]
    Extraction(String),
    #[error("invalid source rig: {0}")]
    Validation(String),
    #[error("failed to pack source rig: {0}")]
    Pack(String),
    #[error("failed to preserve exact source-rig strings: {0}")]
    ExactStringRestore(String),
    #[error("packed source rig failed validation: {0}")]
    PackedValidation(String),
}

/// A skeleton that carries destruction and effect nodes (BSDamageStage and BSOrderedNode subtrees, `##` emitters
/// repeated under several bones) keeps only the rig: the largest root's tree, without `##` nodes whose name repeats.
/// Those nodes stay in the visual NIF, unanimated by the Havok rig. One root and unique names is unchanged.
fn keep_primary_rig(skeleton: &mut NifSkeleton) {
    let bones = &skeleton.bones;
    let parent = |index: usize| usize::try_from(bones[index].parent_index).ok();
    let root_of = |mut index: usize| {
        while let Some(up) = parent(index) {
            index = up;
        }
        index
    };
    let roots = (0..bones.len()).map(root_of).collect::<Vec<_>>();
    let mut sizes = std::collections::BTreeMap::<usize, usize>::new();
    for root in &roots {
        *sizes.entry(*root).or_default() += 1;
    }
    let primary = sizes.iter().max_by_key(|(root, size)| (**size, std::cmp::Reverse(**root))).map(|(root, _)| *root);
    let mut counts = HashMap::<&str, usize>::new();
    for bone in bones {
        *counts.entry(bone.name.as_str()).or_default() += 1;
    }
    let repeated_effect = |index: usize| bones[index].name.starts_with("##") && counts[bones[index].name.as_str()] > 1;
    let mut keep = vec![false; bones.len()];
    for index in 0..bones.len() {
        keep[index] = Some(roots[index]) == primary
            && !repeated_effect(index)
            && parent(index).is_none_or(|up| up < index && keep[up]);
    }
    if keep.iter().all(|kept| *kept) {
        return;
    }
    let mut remap = vec![-1i32; bones.len()];
    let mut next = 0;
    for (index, kept) in keep.iter().enumerate() {
        if *kept {
            remap[index] = next;
            next += 1;
        }
    }
    let old = std::mem::take(&mut skeleton.bones);
    skeleton.bones = old.into_iter().enumerate().filter(|(index, _)| keep[*index]).map(|(_, mut bone)| {
        bone.parent_index = usize::try_from(bone.parent_index).map_or(-1, |up| remap[up]);
        bone
    }).collect();
}

pub fn convert_source_owned_skeleton_artifact(
    source_skeleton: &Path,
    output_skeleton_path: &str,
    skeleton_name: &str,
    float_slot_names: &[String],
) -> Result<SourceRigSkeletonArtifactReceipt, SourceRigSkeletonArtifactError> {
    let runtime_path = validate_output_skeleton_path(output_skeleton_path)
        .map_err(|error| SourceRigSkeletonArtifactError::InvalidOutputPath(error.to_string()))?;
    let nif = nif_core_native::model::NifFile::load(source_skeleton).map_err(|error| {
        SourceRigSkeletonArtifactError::Load {
            path: source_skeleton.to_path_buf(),
            message: error.to_string(),
        }
    })?;
    let mut skeleton = extract_nif_skeleton(&nif, skeleton_name, true)
        .map_err(|error| SourceRigSkeletonArtifactError::Extraction(error.to_string()))?;
    skeleton.float_slot_names = float_slot_names.to_vec();
    keep_primary_rig(&mut skeleton);
    prepare_source_rig_skeleton(&mut skeleton)
        .map_err(|error| SourceRigSkeletonArtifactError::Validation(error.to_string()))?;

    let xml = skeleton_to_hkx_xml(&skeleton);
    let packed = havok_native::api::havok_xml_to_hkx(&xml)
        .map_err(|error| SourceRigSkeletonArtifactError::Pack(error.to_string()))?;
    let hkx_bytes = restore_packed_source_rig_strings(&packed, &skeleton)
        .map_err(|error| SourceRigSkeletonArtifactError::ExactStringRestore(error.to_string()))?;
    validate_packed_source_rig_skeleton(&hkx_bytes, &skeleton)
        .map_err(|error| SourceRigSkeletonArtifactError::PackedValidation(error.to_string()))?;

    let ordered_bone_names = skeleton
        .bones
        .iter()
        .map(|bone| bone.name.clone())
        .collect::<Vec<_>>();
    let exact_node_indices = ordered_bone_names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.clone(), index))
        .collect();
    Ok(SourceRigSkeletonArtifactReceipt {
        source_path: source_skeleton.to_path_buf(),
        runtime_path: runtime_path.clone(),
        data_relative_path: format!("Meshes/{}", runtime_path.replace('\\', "/")),
        skeleton_name: skeleton.name.clone(),
        ordered_bone_names,
        exact_node_indices,
        parent_indices: skeleton
            .bones
            .iter()
            .map(|bone| bone.parent_index)
            .collect(),
        float_slot_names: skeleton.float_slot_names.clone(),
        hkx_blake3: blake3::hash(&hkx_bytes).to_hex().to_string(),
        hkx_bytes,
    })
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SkeletonExtractionError {
    #[error("NIF does not contain any named NiNode bones")]
    NoNamedNodes,
    #[error(
        "bone block {child_block} is referenced by multiple parents {first_parent} and {second_parent}"
    )]
    MultipleParents {
        child_block: usize,
        first_parent: usize,
        second_parent: usize,
    },
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SourceRigValidationError {
    #[error("skeleton_name must not be empty")]
    EmptySkeletonName,
    #[error("source rig has no bones")]
    NoBones,
    #[error("bone {index} has an empty name")]
    EmptyBoneName { index: usize },
    #[error("duplicate bone name {name:?} at indices {first} and {second}")]
    DuplicateBoneName {
        name: String,
        first: usize,
        second: usize,
    },
    #[error(
        "ambiguous bone names {first_name:?} at {first} and {second_name:?} at {second} normalize to {normalized:?}"
    )]
    AmbiguousBoneName {
        normalized: String,
        first_name: String,
        first: usize,
        second_name: String,
        second: usize,
    },
    #[error("bone {name} at {index} has invalid or non-topological parent {parent}")]
    NonTopologicalParent {
        name: String,
        index: usize,
        parent: i32,
    },
    #[error("bone {name} has a non-finite translation")]
    NonFiniteTranslation { name: String },
    #[error("bone {name} has an invalid scale")]
    InvalidScale { name: String },
    #[error("bone {name} has an invalid rotation")]
    InvalidRotation { name: String },
    #[error("source rig must contain exactly one root, found {roots}")]
    RootCount { roots: usize },
    #[error("float slot {index} has an empty name")]
    EmptyFloatSlotName { index: usize },
    #[error("float_slot_names must be an array")]
    FloatSlotNamesNotArray,
    #[error("float slot {index} must be a string")]
    FloatSlotNameNotString { index: usize },
    #[error("duplicate float slot name {name:?} at indices {first} and {second}")]
    DuplicateFloatSlotName {
        name: String,
        first: usize,
        second: usize,
    },
    #[error(
        "ambiguous float slot names {first_name:?} at {first} and {second_name:?} at {second} normalize to {normalized:?}"
    )]
    AmbiguousFloatSlotName {
        normalized: String,
        first_name: String,
        first: usize,
        second_name: String,
        second: usize,
    },
}

pub struct NifSkeleton {
    pub name: String,
    pub bones: Vec<SkeletonBone>,
    pub float_slot_names: Vec<String>,
}

pub struct SkeletonBone {
    pub name: String,
    pub parent_index: i32,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

pub fn extract_nif_skeleton(
    nif: &nif_core_native::model::NifFile,
    skeleton_name: &str,
    strict_parentage: bool,
) -> Result<NifSkeleton, SkeletonExtractionError> {
    use nif_core_native::model::NifValue;

    let ni_node_ids = nif
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| {
            block.type_name == "NiNode"
                && matches!(
                    block.get_field("Name"),
                    Some(NifValue::String(name)) if !name.trim().is_empty()
                )
        })
        .map(|(id, _)| id)
        .collect::<std::collections::HashSet<_>>();
    let named_nodes: Vec<(usize, &nif_core_native::model::NifBlock)> = nif
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| {
            let is_named = matches!(
                block.get_field("Name"),
                Some(NifValue::String(name)) if !name.trim().is_empty()
            );
            if !is_named {
                return false;
            }
            if block.type_name == "NiNode" {
                return true;
            }
            strict_parentage
                && block.type_name == "BSFadeNode"
                && block
                    .get_field("Children")
                    .and_then(|value| match value {
                        NifValue::Array(children) => Some(
                            children
                                .iter()
                                .filter_map(|child| match child {
                                    NifValue::Ref(id) if *id >= 0 => Some(*id as usize),
                                    NifValue::Int(id) if *id >= 0 => Some(*id as usize),
                                    _ => None,
                                })
                                .filter(|id| ni_node_ids.contains(id))
                                .count(),
                        ),
                        _ => None,
                    })
                    .is_some_and(|named_children| named_children > 1)
        })
        .collect();

    if named_nodes.is_empty() {
        return Err(SkeletonExtractionError::NoNamedNodes);
    }

    let node_index_set: std::collections::HashSet<usize> =
        named_nodes.iter().map(|(id, _)| *id).collect();

    let mut parent_by_child: HashMap<usize, usize> = HashMap::new();
    for (block_id, block) in &named_nodes {
        if let Some(NifValue::Array(children)) = block.get_field("Children") {
            for child_val in children {
                let child_id = match child_val {
                    NifValue::Ref(r) if *r >= 0 => *r as usize,
                    NifValue::Int(i) if *i >= 0 => *i as usize,
                    _ => continue,
                };
                if node_index_set.contains(&child_id) {
                    if strict_parentage {
                        if let Some(first_parent) = parent_by_child.insert(child_id, *block_id) {
                            return Err(SkeletonExtractionError::MultipleParents {
                                child_block: child_id,
                                first_parent,
                                second_parent: *block_id,
                            });
                        }
                    } else {
                        parent_by_child.insert(child_id, *block_id);
                    }
                }
            }
        }
    }

    // Topological sort: parents before children.
    let mut ordered_ids: Vec<usize> = Vec::with_capacity(named_nodes.len());
    let mut visited: std::collections::HashSet<usize> = std::collections::HashSet::new();

    fn visit(
        id: usize,
        named_nodes: &[(usize, &nif_core_native::model::NifBlock)],
        node_index_set: &std::collections::HashSet<usize>,
        ordered_ids: &mut Vec<usize>,
        visited: &mut std::collections::HashSet<usize>,
    ) {
        use nif_core_native::model::NifValue;
        if visited.contains(&id) || !node_index_set.contains(&id) {
            return;
        }
        visited.insert(id);
        ordered_ids.push(id);
        if let Some((_, block)) = named_nodes.iter().find(|(bid, _)| *bid == id) {
            if let Some(NifValue::Array(children)) = block.get_field("Children") {
                for cv in children {
                    let cid = match cv {
                        NifValue::Ref(r) if *r >= 0 => *r as usize,
                        NifValue::Int(i) if *i >= 0 => *i as usize,
                        _ => continue,
                    };
                    visit(cid, named_nodes, node_index_set, ordered_ids, visited);
                }
            }
        }
    }

    let root_ids: Vec<usize> = named_nodes
        .iter()
        .filter(|(id, _)| !parent_by_child.contains_key(id))
        .map(|(id, _)| *id)
        .collect();

    for root_id in &root_ids {
        visit(
            *root_id,
            &named_nodes,
            &node_index_set,
            &mut ordered_ids,
            &mut visited,
        );
    }
    for (id, _) in &named_nodes {
        visit(
            *id,
            &named_nodes,
            &node_index_set,
            &mut ordered_ids,
            &mut visited,
        );
    }

    let index_by_block_id: HashMap<usize, usize> = ordered_ids
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, i))
        .collect();

    let mut bones: Vec<SkeletonBone> = Vec::with_capacity(ordered_ids.len());
    for block_id in &ordered_ids {
        let (_, block) = named_nodes.iter().find(|(bid, _)| bid == block_id).unwrap();

        let name = block
            .get_field("Name")
            .and_then(|v| {
                if let NifValue::String(s) = v {
                    Some(s.clone())
                } else {
                    None
                }
            })
            .unwrap_or_default();

        let parent_index = parent_by_child
            .get(block_id)
            .and_then(|pid| index_by_block_id.get(pid))
            .map(|i| *i as i32)
            .unwrap_or(-1);

        let translation = extract_translation(block);
        let rotation = extract_rotation(block);
        let scale_v = block
            .get_field("Scale")
            .and_then(|v| match v {
                NifValue::Float(f) => Some(*f as f32),
                NifValue::Int(i) => Some(*i as f32),
                _ => None,
            })
            .unwrap_or(1.0);

        bones.push(SkeletonBone {
            name,
            parent_index,
            translation,
            rotation,
            scale: [scale_v, scale_v, scale_v],
        });
    }

    if strict_parentage {
        coalesce_exact_duplicate_leaf_bones(&mut bones);
    }

    Ok(NifSkeleton {
        name: skeleton_name.to_string(),
        bones,
        float_slot_names: Vec::new(),
    })
}

pub fn coalesce_exact_duplicate_leaf_bones(bones: &mut Vec<SkeletonBone>) {
    let parents = bones
        .iter()
        .filter_map(|bone| (bone.parent_index >= 0).then_some(bone.parent_index as usize))
        .collect::<std::collections::HashSet<_>>();
    let mut first_by_name = HashMap::<String, usize>::new();
    let mut keep = vec![true; bones.len()];
    for (index, bone) in bones.iter().enumerate() {
        let Some(&first) = first_by_name.get(&bone.name) else {
            first_by_name.insert(bone.name.clone(), index);
            continue;
        };
        let original = &bones[first];
        if !parents.contains(&first)
            && !parents.contains(&index)
            && bone.parent_index == original.parent_index
            && bone.translation == original.translation
            && bone.rotation == original.rotation
            && bone.scale == original.scale
        {
            keep[index] = false;
        }
    }
    if keep.iter().all(|keep| *keep) {
        return;
    }

    let mut old_to_new = vec![usize::MAX; bones.len()];
    let mut next = 0;
    for (index, keep) in keep.iter().enumerate() {
        if *keep {
            old_to_new[index] = next;
            next += 1;
        }
    }
    let old_bones = std::mem::take(bones);
    for (index, mut bone) in old_bones.into_iter().enumerate() {
        if !keep[index] {
            continue;
        }
        if bone.parent_index >= 0 {
            bone.parent_index = old_to_new[bone.parent_index as usize] as i32;
        }
        bones.push(bone);
    }
}

pub fn prepare_source_rig_skeleton(skeleton: &mut NifSkeleton) -> Result<(), SourceRigValidationError> {
    if skeleton.name.trim().is_empty() {
        return Err(SourceRigValidationError::EmptySkeletonName);
    }
    if skeleton.bones.is_empty() {
        return Err(SourceRigValidationError::NoBones);
    }

    let mut exact_names = std::collections::HashMap::<&str, usize>::new();
    let mut normalized_names = std::collections::HashMap::<String, (usize, &str)>::new();
    let mut roots = 0;
    for (index, bone) in skeleton.bones.iter_mut().enumerate() {
        if bone.name.trim().is_empty() {
            return Err(SourceRigValidationError::EmptyBoneName { index });
        }
        if let Some(first) = exact_names.insert(&bone.name, index) {
            return Err(SourceRigValidationError::DuplicateBoneName {
                name: bone.name.clone(),
                first,
                second: index,
            });
        }
        let normalized = normalize_source_rig_bone_name(&bone.name);
        if let Some((first, first_name)) =
            normalized_names.insert(normalized.clone(), (index, &bone.name))
        {
            return Err(SourceRigValidationError::AmbiguousBoneName {
                normalized,
                first_name: first_name.to_string(),
                first,
                second_name: bone.name.clone(),
                second: index,
            });
        }

        if bone.parent_index == -1 {
            roots += 1;
        } else if bone.parent_index < 0 || bone.parent_index as usize >= index {
            return Err(SourceRigValidationError::NonTopologicalParent {
                name: bone.name.clone(),
                index,
                parent: bone.parent_index,
            });
        }
        if !bone.translation.iter().all(|value| value.is_finite()) {
            return Err(SourceRigValidationError::NonFiniteTranslation {
                name: bone.name.clone(),
            });
        }
        if !bone
            .scale
            .iter()
            .all(|value| value.is_finite() && *value != 0.0)
        {
            return Err(SourceRigValidationError::InvalidScale {
                name: bone.name.clone(),
            });
        }
        let magnitude_squared = bone.rotation.iter().map(|value| value * value).sum::<f32>();
        if !magnitude_squared.is_finite() || magnitude_squared <= f32::EPSILON {
            return Err(SourceRigValidationError::InvalidRotation {
                name: bone.name.clone(),
            });
        }
        let magnitude = magnitude_squared.sqrt();
        for value in &mut bone.rotation {
            *value /= magnitude;
        }
    }
    if roots != 1 {
        return Err(SourceRigValidationError::RootCount { roots });
    }
    validate_float_slot_names(&skeleton.float_slot_names)
}

pub fn normalize_source_rig_bone_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

pub fn validate_float_slot_names(names: &[String]) -> Result<(), SourceRigValidationError> {
    let mut exact_names = HashMap::<&str, usize>::new();
    let mut normalized_names = HashMap::<String, (usize, &str)>::new();
    for (index, name) in names.iter().enumerate() {
        if name.trim().is_empty() {
            return Err(SourceRigValidationError::EmptyFloatSlotName { index });
        }
        if let Some(first) = exact_names.insert(name, index) {
            return Err(SourceRigValidationError::DuplicateFloatSlotName {
                name: name.clone(),
                first,
                second: index,
            });
        }
        let normalized = normalize_source_rig_bone_name(name);
        if let Some((first, first_name)) =
            normalized_names.insert(normalized.clone(), (index, name))
        {
            return Err(SourceRigValidationError::AmbiguousFloatSlotName {
                normalized,
                first_name: first_name.to_string(),
                first,
                second_name: name.clone(),
                second: index,
            });
        }
    }
    Ok(())
}

pub fn extract_translation(block: &nif_core_native::model::NifBlock) -> [f32; 3] {
    use nif_core_native::model::NifValue;
    match block.get_field("Translation") {
        Some(NifValue::Vec3(v)) => *v,
        Some(NifValue::Struct(m)) => {
            let x = m
                .get("x")
                .and_then(|v| {
                    if let NifValue::Float(f) = v {
                        Some(*f as f32)
                    } else {
                        None
                    }
                })
                .unwrap_or(0.0);
            let y = m
                .get("y")
                .and_then(|v| {
                    if let NifValue::Float(f) = v {
                        Some(*f as f32)
                    } else {
                        None
                    }
                })
                .unwrap_or(0.0);
            let z = m
                .get("z")
                .and_then(|v| {
                    if let NifValue::Float(f) = v {
                        Some(*f as f32)
                    } else {
                        None
                    }
                })
                .unwrap_or(0.0);
            [x, y, z]
        }
        _ => [0.0, 0.0, 0.0],
    }
}

pub fn extract_rotation(block: &nif_core_native::model::NifBlock) -> [f32; 4] {
    use nif_core_native::model::NifValue;

    let rot = match block.get_field("Rotation") {
        Some(NifValue::Matrix33(m)) => *m,
        Some(NifValue::Struct(fields)) => {
            let get_f = |key: &str| {
                fields
                    .get(key)
                    .and_then(|v| {
                        if let NifValue::Float(f) = v {
                            Some(*f as f32)
                        } else if let NifValue::Int(i) = v {
                            Some(*i as f32)
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0.0)
            };
            // Parsed on-disk fields are column-labelled; the math matrix is row-major.
            [
                [get_f("m11"), get_f("m21"), get_f("m31")],
                [get_f("m12"), get_f("m22"), get_f("m32")],
                [get_f("m13"), get_f("m23"), get_f("m33")],
            ]
        }
        _ => return [0.0, 0.0, 0.0, 1.0],
    };

    matrix33_to_quat(rot)
}

/// Quaternion order is (x, y, z, w).
pub fn matrix33_to_quat(m: [[f32; 3]; 3]) -> [f32; 4] {
    let m11 = m[0][0];
    let m12 = m[0][1];
    let m13 = m[0][2];
    let m21 = m[1][0];
    let m22 = m[1][1];
    let m23 = m[1][2];
    let m31 = m[2][0];
    let m32 = m[2][1];
    let m33 = m[2][2];

    let trace = m11 + m22 + m33;
    if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        return [(m32 - m23) / s, (m13 - m31) / s, (m21 - m12) / s, 0.25 * s];
    }
    if m11 > m22 && m11 > m33 {
        let s = (1.0 + m11 - m22 - m33).sqrt() * 2.0;
        return [0.25 * s, (m12 + m21) / s, (m13 + m31) / s, (m32 - m23) / s];
    }
    if m22 > m33 {
        let s = (1.0 + m22 - m11 - m33).sqrt() * 2.0;
        return [(m12 + m21) / s, 0.25 * s, (m23 + m32) / s, (m13 - m31) / s];
    }
    let s = (1.0 + m33 - m11 - m22).sqrt() * 2.0;
    [(m13 + m31) / s, (m23 + m32) / s, 0.25 * s, (m21 - m12) / s]
}

pub const IDENTITY_ROTATION: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

pub const IDENTITY_SCALE: [f32; 3] = [1.0, 1.0, 1.0];

pub fn skeleton_to_hkx_xml(skeleton: &NifSkeleton) -> String {
    let bones = &skeleton.bones;
    let mut xml = String::new();

    xml.push_str("<?xml version=\"1.0\" encoding=\"ASCII\" standalone=\"no\"?>\n");
    xml.push_str("<hkpackfile classversion=\"11\" contentsversion=\"hk_2014.1.0-r1\">\n");
    xml.push_str("    <hksection name=\"__data__\">\n");

    xml.push_str(
        "        <hkobject name=\"#0001\" class=\"hkRootLevelContainer\" signature=\"0x2772c11e\">\n",
    );
    xml.push_str("            <hkparam name=\"namedVariants\" numelements=\"2\">\n");
    xml.push_str("                <hkobject>\n");
    xml.push_str(
        "                    <hkparam name=\"name\">Merged Animation Container</hkparam>\n",
    );
    xml.push_str(
        "                    <hkparam name=\"className\">hkaAnimationContainer</hkparam>\n",
    );
    xml.push_str("                    <hkparam name=\"variant\">#0002</hkparam>\n");
    xml.push_str("                </hkobject>\n");
    xml.push_str("                <hkobject>\n");
    xml.push_str("                    <hkparam name=\"name\">Resource Data</hkparam>\n");
    xml.push_str(
        "                    <hkparam name=\"className\">hkMemoryResourceContainer</hkparam>\n",
    );
    xml.push_str("                    <hkparam name=\"variant\">#0004</hkparam>\n");
    xml.push_str("                </hkobject>\n");
    xml.push_str("            </hkparam>\n");
    xml.push_str("        </hkobject>\n");

    xml.push_str("        <hkobject name=\"#0002\" class=\"hkaAnimationContainer\" signature=\"0x8dc20333\">\n");
    xml.push_str("            <hkparam name=\"skeletons\" numelements=\"1\">#0003</hkparam>\n");
    xml.push_str("            <hkparam name=\"animations\" numelements=\"0\"></hkparam>\n");
    xml.push_str("            <hkparam name=\"bindings\" numelements=\"0\"></hkparam>\n");
    xml.push_str("            <hkparam name=\"attachments\" numelements=\"0\"></hkparam>\n");
    xml.push_str("            <hkparam name=\"skins\" numelements=\"0\"></hkparam>\n");
    xml.push_str("        </hkobject>\n");

    xml.push_str(
        "        <hkobject name=\"#0003\" class=\"hkaSkeleton\" signature=\"0x366e8220\">\n",
    );
    xml.push_str(&format!(
        "            <hkparam name=\"name\">{}</hkparam>\n",
        xml_escape(&skeleton.name)
    ));

    xml.push_str(&format!(
        "            <hkparam name=\"parentIndices\" numelements=\"{}\">\n",
        bones.len()
    ));
    xml.push_str("                ");
    for bone in bones {
        xml.push_str(&format!("{} ", bone.parent_index));
    }
    xml.push_str("\n            </hkparam>\n");

    xml.push_str(&format!(
        "            <hkparam name=\"bones\" numelements=\"{}\">\n",
        bones.len()
    ));
    for bone in bones {
        xml.push_str("                <hkobject>\n");
        xml.push_str(&format!(
            "                    <hkparam name=\"name\">{}</hkparam>\n",
            xml_escape(&bone.name)
        ));
        xml.push_str("                    <hkparam name=\"lockTranslation\">false</hkparam>\n");
        xml.push_str("                </hkobject>\n");
    }
    xml.push_str("            </hkparam>\n");

    xml.push_str(&format!(
        "            <hkparam name=\"referencePose\" numelements=\"{}\">\n",
        bones.len()
    ));
    for bone in bones {
        let t = bone.translation;
        let r = if bone.rotation == [0.0, 0.0, 0.0, 0.0] {
            IDENTITY_ROTATION
        } else {
            bone.rotation
        };
        let s = if bone.scale == [0.0, 0.0, 0.0] {
            IDENTITY_SCALE
        } else {
            bone.scale
        };
        xml.push_str(&format!(
            "                ({} {} {} 0)({} {} {} {})({} {} {} 0)\n",
            t[0], t[1], t[2], r[0], r[1], r[2], r[3], s[0], s[1], s[2]
        ));
    }
    xml.push_str("            </hkparam>\n");

    if skeleton.float_slot_names.is_empty() {
        xml.push_str(
            "            <hkparam name=\"referenceFloats\" numelements=\"0\"></hkparam>\n",
        );
        xml.push_str("            <hkparam name=\"floatSlots\" numelements=\"0\"></hkparam>\n");
    } else {
        xml.push_str(&format!(
            "            <hkparam name=\"referenceFloats\" numelements=\"{}\">",
            skeleton.float_slot_names.len()
        ));
        for _ in &skeleton.float_slot_names {
            xml.push_str("0 ");
        }
        xml.push_str("</hkparam>\n");
        xml.push_str(&format!(
            "            <hkparam name=\"floatSlots\" numelements=\"{}\">\n",
            skeleton.float_slot_names.len()
        ));
        for name in &skeleton.float_slot_names {
            xml.push_str(&format!(
                "                <hkcstring>{}</hkcstring>\n",
                xml_escape(name)
            ));
        }
        xml.push_str("            </hkparam>\n");
    }
    xml.push_str("            <hkparam name=\"localFrames\" numelements=\"0\"></hkparam>\n");
    xml.push_str("            <hkparam name=\"partitions\" numelements=\"0\"></hkparam>\n");
    xml.push_str("        </hkobject>\n");

    xml.push_str("        <hkobject name=\"#0004\" class=\"hkMemoryResourceContainer\" signature=\"0x6a5abb3f\">\n");
    xml.push_str("            <hkparam name=\"name\"></hkparam>\n");
    xml.push_str("            <hkparam name=\"resourceHandles\" numelements=\"0\"></hkparam>\n");
    xml.push_str("            <hkparam name=\"children\" numelements=\"0\"></hkparam>\n");
    xml.push_str("        </hkobject>\n");

    xml.push_str("    </hksection>\n");
    xml.push_str("</hkpackfile>\n");

    xml
}

pub fn validate_packed_source_rig_skeleton(bytes: &[u8], expected: &NifSkeleton) -> Result<(), ConversionError> {
    use havok_native::hkx::HkxFile;
    use havok_native::hkx::descriptors::DescriptorRegistry;
    use havok_native::hkx::types::HkxValue;

    if bytes.get(0x11) != Some(&1) {
        return Err(ConversionError::InvalidData("target packfile is not little-endian".to_string()));
    }
    let hkx = HkxFile::read(bytes).map_err(|error| ConversionError::context(format!("failed to reread HKX: {error}"), error))?;
    if hkx.class_version() != 11 {
        return Err(ConversionError::InvalidData(format!(
            "expected classversion 11, found {}",
            hkx.class_version()
        )));
    }
    if hkx.contents_version() != "hk_2014.1.0-r1" {
        return Err(ConversionError::InvalidData(format!(
            "expected hk_2014.1.0-r1, found {}",
            hkx.contents_version()
        )));
    }
    if hkx.packfile().header.pointer_size != 8 {
        return Err(ConversionError::InvalidData(format!(
            "expected 8-byte pointers, found {}",
            hkx.packfile().header.pointer_size
        )));
    }

    let mut registry = DescriptorRegistry::for_contents_version(hkx.contents_version());
    for object in hkx.objects() {
        let descriptor = registry
            .get(&object.class_name)
            .map_err(|error| ConversionError::context(format!(
                    "descriptor lookup failed for {}: {error}",
                    object.class_name
                ), error))?
            .ok_or_else(|| ConversionError::Missing(format!("missing target descriptor for {}", object.class_name)))?;
        let descriptor_signature =
            u32::from_str_radix(descriptor.signature.trim_start_matches("0x"), 16).map_err(
                |error| ConversionError::context(format!(
                        "invalid target descriptor signature {} for {}: {error}",
                        descriptor.signature, object.class_name
                    ), error),
            )?;
        if object.signature != descriptor_signature {
            return Err(ConversionError::InvalidData(format!(
                "{} signature 0x{:08x} does not match target descriptor 0x{descriptor_signature:08x}",
                object.class_name, object.signature
            )));
        }
    }

    let containers = hkx
        .objects()
        .iter()
        .filter(|object| object.class_name == "hkaAnimationContainer")
        .collect::<Vec<_>>();
    let skeletons = hkx
        .objects()
        .iter()
        .enumerate()
        .filter(|(_, object)| object.class_name == "hkaSkeleton")
        .collect::<Vec<_>>();
    if containers.len() != 1 || skeletons.len() != 1 {
        return Err(ConversionError::InvalidData(format!(
            "expected one hkaAnimationContainer and one hkaSkeleton, found {} and {}",
            containers.len(),
            skeletons.len()
        )));
    }
    let skeleton_refs = containers[0]
        .members
        .iter()
        .find(|member| member.name == "skeletons")
        .ok_or_else(|| ConversionError::InvalidData("packed hkaAnimationContainer has no skeletons member".to_string()))?;
    if !matches!(
        &skeleton_refs.value,
        HkxValue::Array(values)
            if matches!(values.as_slice(), [HkxValue::Pointer(Some(index))] if *index == skeletons[0].0)
    ) {
        return Err(
            ConversionError::InvalidData("packed hkaAnimationContainer.skeletons does not reference the hkaSkeleton".to_string()),
        );
    }

    let xml = havok_native::api::havok_hkx_to_xml(bytes)
        .map_err(|error| ConversionError::context(format!("failed to export packed skeleton XML: {error}"), error))?;
    validate_packed_skeleton_xml(&xml, expected)
}

pub fn restore_packed_source_rig_strings(
    bytes: &[u8],
    expected: &NifSkeleton,
) -> Result<Vec<u8>, ConversionError> {
    use havok_native::hkx::HkxFile;
    use havok_native::hkx::types::HkxValue;

    let mut hkx = HkxFile::read(bytes).map_err(|error| ConversionError::context(format!("failed to reread HKX: {error}"), error))?;
    let skeleton = hkx
        .objects_mut()
        .iter_mut()
        .find(|object| object.class_name == "hkaSkeleton")
        .ok_or_else(|| ConversionError::InvalidData("packed HKX has no hkaSkeleton".to_string()))?;

    let name = skeleton
        .members
        .iter_mut()
        .find(|member| member.name == "name")
        .ok_or_else(|| ConversionError::InvalidData("packed hkaSkeleton has no name".to_string()))?;
    set_packed_string(&mut name.value, &expected.name, "skeleton name")?;

    let bones = skeleton
        .members
        .iter_mut()
        .find(|member| member.name == "bones")
        .ok_or_else(|| ConversionError::InvalidData("packed hkaSkeleton has no bones".to_string()))?;
    let HkxValue::Array(packed_bones) = &mut bones.value else {
        return Err(ConversionError::InvalidData("packed hkaSkeleton bones is not an array".to_string()));
    };
    if packed_bones.len() != expected.bones.len() {
        return Err(ConversionError::InvalidData(format!(
            "packed hkaSkeleton has {} bones, expected {}",
            packed_bones.len(),
            expected.bones.len()
        )));
    }
    for (index, (packed, expected)) in packed_bones.iter_mut().zip(&expected.bones).enumerate() {
        let members = packed
            .as_object_members_mut()
            .ok_or_else(|| ConversionError::InvalidData(format!("packed bone {index} is not an object")))?;
        let name = members
            .iter_mut()
            .find(|member| member.name == "name")
            .ok_or_else(|| ConversionError::InvalidData(format!("packed bone {index} has no name")))?;
        set_packed_string(
            &mut name.value,
            &expected.name,
            &format!("bone {index} name"),
        )?;
    }

    let float_slots = skeleton
        .members
        .iter_mut()
        .find(|member| member.name == "floatSlots")
        .ok_or_else(|| ConversionError::InvalidData("packed hkaSkeleton has no floatSlots".to_string()))?;
    let HkxValue::Array(packed_slots) = &mut float_slots.value else {
        return Err(ConversionError::InvalidData("packed hkaSkeleton floatSlots is not an array".to_string()));
    };
    if packed_slots.len() != expected.float_slot_names.len() {
        return Err(ConversionError::InvalidData(format!(
            "packed hkaSkeleton has {} float slots, expected {}",
            packed_slots.len(),
            expected.float_slot_names.len()
        )));
    }
    for (index, (packed, expected)) in packed_slots
        .iter_mut()
        .zip(&expected.float_slot_names)
        .enumerate()
    {
        set_packed_string(packed, expected, &format!("float slot {index}"))?;
    }

    Ok(hkx.save())
}

pub fn set_packed_string(
    value: &mut havok_native::hkx::types::HkxValue,
    expected: &str,
    field: &str,
) -> Result<(), ConversionError> {
    use havok_native::hkx::types::HkxValue;

    let HkxValue::String { value, is_null } = value else {
        return Err(ConversionError::InvalidData(format!("packed {field} is not a string")));
    };
    *value = expected.to_string();
    *is_null = false;
    Ok(())
}

pub fn validate_packed_skeleton_xml(xml: &str, expected: &NifSkeleton) -> Result<(), ConversionError> {
    let document = roxmltree::Document::parse(xml)
        .map_err(|error| ConversionError::context(format!("failed to parse packed skeleton XML: {error}"), error))?;
    let skeleton = document
        .descendants()
        .find(|node| {
            node.has_tag_name("hkobject") && node.attribute("class") == Some("hkaSkeleton")
        })
        .ok_or_else(|| ConversionError::InvalidData("packed HKX has no hkaSkeleton".to_string()))?;
    let param = |name: &str| {
        skeleton
            .children()
            .find(|node| node.has_tag_name("hkparam") && node.attribute("name") == Some(name))
            .ok_or_else(|| ConversionError::Missing(format!("packed hkaSkeleton is missing {name}")))
    };

    let actual_name = param("name")?.text().unwrap_or_default();
    if actual_name != expected.name {
        return Err(ConversionError::InvalidData(format!(
            "packed skeleton name {actual_name:?} does not match {:?}",
            expected.name
        )));
    }

    let parents = parse_i32_values(param("parentIndices")?.text().unwrap_or_default())?;
    let expected_parents = expected
        .bones
        .iter()
        .map(|bone| bone.parent_index)
        .collect::<Vec<_>>();
    if parents != expected_parents {
        return Err(ConversionError::InvalidData("packed parentIndices differ from the source rig".to_string()));
    }

    let bone_names = param("bones")?
        .children()
        .filter(|node| node.has_tag_name("hkobject"))
        .map(|bone| {
            bone.children()
                .find(|node| node.has_tag_name("hkparam") && node.attribute("name") == Some("name"))
                .and_then(|node| node.text())
                .unwrap_or_default()
                .to_string()
        })
        .collect::<Vec<_>>();
    let expected_names = expected
        .bones
        .iter()
        .map(|bone| bone.name.clone())
        .collect::<Vec<_>>();
    if bone_names != expected_names {
        let mismatch = bone_names
            .iter()
            .zip(&expected_names)
            .position(|(actual, expected)| actual != expected)
            .unwrap_or_else(|| bone_names.len().min(expected_names.len()));
        return Err(ConversionError::InvalidData(format!(
            "packed bone names or order differ at {mismatch}: actual={:?}, expected={:?} ({} vs {} bones)",
            bone_names.get(mismatch),
            expected_names.get(mismatch),
            bone_names.len(),
            expected_names.len()
        )));
    }

    let pose_values = parse_f32_values(param("referencePose")?.text().unwrap_or_default())?;
    if pose_values.len() != expected.bones.len() * 12 {
        return Err(ConversionError::InvalidData(format!(
            "packed referencePose has {} values for {} bones",
            pose_values.len(),
            expected.bones.len()
        )));
    }
    for (index, bone) in expected.bones.iter().enumerate() {
        let actual = &pose_values[index * 12..index * 12 + 12];
        let expected_values = [
            bone.translation[0],
            bone.translation[1],
            bone.translation[2],
            0.0,
            bone.rotation[0],
            bone.rotation[1],
            bone.rotation[2],
            bone.rotation[3],
            bone.scale[0],
            bone.scale[1],
            bone.scale[2],
            0.0,
        ];
        if actual
            .iter()
            .zip(expected_values)
            .any(|(actual, expected)| (actual - expected).abs() > 1.0e-5)
        {
            return Err(ConversionError::InvalidData(format!(
                "packed referencePose differs for bone {} at index {index}",
                bone.name
            )));
        }
    }

    let float_slots = param("floatSlots")?
        .children()
        .filter(|node| node.has_tag_name("hkcstring"))
        .map(|node| node.text().unwrap_or_default().to_string())
        .collect::<Vec<_>>();
    if float_slots != expected.float_slot_names {
        return Err(ConversionError::InvalidData("packed floatSlots differ from the explicit source-rig contract".to_string()));
    }
    let reference_floats = parse_f32_values(param("referenceFloats")?.text().unwrap_or_default())?;
    if reference_floats.len() != expected.float_slot_names.len()
        || reference_floats.iter().any(|value| *value != 0.0)
    {
        return Err(ConversionError::InvalidData("packed referenceFloats differ from the zero reference contract".to_string()));
    }
    Ok(())
}

pub fn parse_i32_values(text: &str) -> Result<Vec<i32>, ConversionError> {
    text.split_whitespace()
        .map(|value| {
            value
                .parse::<i32>()
                .map_err(|error| ConversionError::context(format!("invalid integer {value:?}: {error}"), error))
        })
        .collect()
}

pub fn parse_f32_values(text: &str) -> Result<Vec<f32>, ConversionError> {
    text.replace(['(', ')'], " ")
        .split_whitespace()
        .map(|value| {
            value
                .parse::<f32>()
                .map_err(|error| ConversionError::context(format!("invalid float {value:?}: {error}"), error))
        })
        .collect()
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn validate_output_skeleton_path(value: &str) -> Result<String, ConversionError> {
    let normalized = value.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Err(ConversionError::InvalidData("expected a non-empty path relative to the Meshes directory".to_string()));
    }
    if normalized.starts_with('/') || normalized.contains(':') {
        return Err(ConversionError::InvalidData("expected a relative path without a drive or root prefix".to_string()));
    }
    if normalized
        .split('/')
        .any(|component| component.is_empty() || component == "." || component == "..")
    {
        return Err(
            ConversionError::InvalidData("empty, current-directory, and parent-directory components are forbidden".to_string()),
        );
    }
    if !normalized.to_ascii_lowercase().ends_with(".hkx") {
        return Err(ConversionError::InvalidData("expected an .hkx target".to_string()));
    }
    let lowercase = normalized.to_ascii_lowercase();
    if lowercase.starts_with("meshes/") || lowercase.starts_with("data/") {
        return Err(ConversionError::InvalidData("path must be relative to the Meshes directory".to_string()));
    }
    Ok(normalized.replace('/', "\\"))
}

#[cfg(test)]
mod primary_rig_tests {
    use super::*;

    fn bone(name: &str, parent_index: i32) -> SkeletonBone {
        SkeletonBone { name: name.into(), parent_index, translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] }
    }

    #[test]
    fn effect_roots_and_repeated_emitters_leave_the_rig() {
        let mut skeleton = NifSkeleton { name: "skeleton".into(), float_slot_names: vec![], bones: vec![
            bone("Bip01", -1), bone("Bip01 NonAccum", 0), bone("##SparkEmitter:0", 1), bone("pSpark", 2),
            bone("TempDaamge01", -1), bone("Bip01 Head", 1), bone("##SparkEmitter:0", 5), bone("##SparkRight", 5),
        ]};
        keep_primary_rig(&mut skeleton);
        let kept = skeleton.bones.iter().map(|bone| (bone.name.as_str(), bone.parent_index)).collect::<Vec<_>>();
        assert_eq!(kept, [("Bip01", -1), ("Bip01 NonAccum", 0), ("Bip01 Head", 1), ("##SparkRight", 2)]);
        prepare_source_rig_skeleton(&mut skeleton).unwrap();

        let mut single = NifSkeleton { name: "skeleton".into(), float_slot_names: vec![], bones: vec![bone("Bip01", -1), bone("Bip01 Head", 0)] };
        keep_primary_rig(&mut single);
        assert_eq!(single.bones.len(), 2);
    }
}
