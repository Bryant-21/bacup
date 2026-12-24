use conv_core::error::ConversionError;

use std::path::Path;

// Source-owned skeleton conversion lives in conv_anims.
pub use conv_anims::skeleton::*;

pub(crate) fn convert_skyrim_source_owned_skeleton_artifact(
    source_skeleton: &Path,
    output_skeleton_path: &str,
) -> Result<SourceRigSkeletonArtifactReceipt, SourceRigSkeletonArtifactError> {
    let runtime_path = validate_output_skeleton_path(output_skeleton_path)
        .map_err(|error| SourceRigSkeletonArtifactError::InvalidOutputPath(error.to_string()))?;
    let source_bytes =
        source_vfs::read(source_skeleton).map_err(|error| SourceRigSkeletonArtifactError::Load {
            path: source_skeleton.to_path_buf(),
            message: error.to_string(),
        })?;
    let hkx_bytes =
        havok_native::api::havok_reemit_skyrim_2010_animation_asset_to_fo4(&source_bytes)
            .map_err(|error| SourceRigSkeletonArtifactError::Pack(error.to_string()))?;
    let xml = havok_native::api::havok_hkx_to_xml(&hkx_bytes)
        .map_err(|error| SourceRigSkeletonArtifactError::PackedValidation(error.to_string()))?;
    let skeleton = havok_native::animation::parse_skeleton_xml(&xml)
        .map_err(|error| SourceRigSkeletonArtifactError::PackedValidation(error.to_string()))?;
    let exact_node_indices = skeleton
        .bone_names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.clone(), index))
        .collect();
    Ok(SourceRigSkeletonArtifactReceipt {
        source_path: source_skeleton.to_path_buf(),
        runtime_path: runtime_path.clone(),
        data_relative_path: format!("Meshes/{}", runtime_path.replace('\\', "/")),
        skeleton_name: skeleton.name,
        ordered_bone_names: skeleton.bone_names,
        exact_node_indices,
        parent_indices: skeleton.parent_indices,
        float_slot_names: skeleton.float_slots,
        hkx_blake3: blake3::hash(&hkx_bytes).to_hex().to_string(),
        hkx_bytes,
    })
}

pub(crate) fn nif_reference_pose(
    nif: &nif_core_native::model::NifFile,
) -> Result<havok_native::animation::pose::PoseSkeleton, ConversionError> {
    use havok_native::animation::pose::{PoseSkeleton, QsTransform};

    let skeleton = extract_nif_skeleton(nif, "source", false)
        .map_err(|error| ConversionError::context(format!("source skeleton: {error:?}"), error))?;
    Ok(PoseSkeleton {
        bone_names: skeleton
            .bones
            .iter()
            .map(|bone| bone.name.clone())
            .collect(),
        parent_indices: skeleton
            .bones
            .iter()
            .map(|bone| bone.parent_index)
            .collect(),
        reference_local: skeleton
            .bones
            .iter()
            .map(|bone| QsTransform {
                translation: bone.translation,
                rotation: bone.rotation,
                scale: bone.scale,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_source_rig_xml(xml: &str, skeleton: &NifSkeleton) -> Vec<u8> {
        let bytes = havok_native::api::havok_xml_to_hkx(xml).unwrap();
        restore_packed_source_rig_strings(&bytes, skeleton).unwrap()
    }

    #[test]
    fn explicit_runtime_skeleton_path_is_canonical() {
        let runtime =
            validate_output_skeleton_path("Actors/B21_FNVGecko/CharacterAssets/Skeleton.hkx")
                .unwrap();
        assert_eq!(
            runtime,
            "Actors\\B21_FNVGecko\\CharacterAssets\\Skeleton.hkx"
        );
        for invalid in [
            "",
            "C:/Actors/Gecko/Skeleton.hkx",
            "Meshes/Actors/Gecko/Skeleton.hkx",
            "Actors/../Gecko/Skeleton.hkx",
            "Actors/Gecko/Skeleton.hkt",
        ] {
            assert!(
                validate_output_skeleton_path(invalid).is_err(),
                "accepted {invalid:?}"
            );
        }
    }

    #[test]
    fn explicit_float_slots_preserve_order_and_zero_references_through_pack_reread() {
        let mut skeleton = NifSkeleton {
            name: "FloatCreature".to_string(),
            bones: vec![SkeletonBone {
                name: "Root".to_string(),
                parent_index: -1,
                translation: [0.0; 3],
                rotation: IDENTITY_ROTATION,
                scale: IDENTITY_SCALE,
            }],
            float_slot_names: vec![
                "Jaw Weight".to_string(),
                "EyeBlinkLeft".to_string(),
                "IsAttacking".to_string(),
            ],
        };
        prepare_source_rig_skeleton(&mut skeleton).unwrap();
        let bytes = pack_source_rig_xml(&skeleton_to_hkx_xml(&skeleton), &skeleton);
        validate_packed_source_rig_skeleton(&bytes, &skeleton).unwrap();
        let reread_xml = havok_native::api::havok_hkx_to_xml(&bytes).unwrap();
        let reread_bytes = pack_source_rig_xml(&reread_xml, &skeleton);
        validate_packed_source_rig_skeleton(&reread_bytes, &skeleton).unwrap();

        assert!(matches!(
            validate_float_slot_names(&["Blink".to_string(), " blink ".to_string()]),
            Err(SourceRigValidationError::AmbiguousFloatSlotName {
                first: 0,
                second: 1,
                ..
            })
        ));
        assert!(matches!(
            validate_float_slot_names(&["Blink".to_string(), "Blink".to_string()]),
            Err(SourceRigValidationError::DuplicateFloatSlotName {
                first: 0,
                second: 1,
                ..
            })
        ));
    }

    #[test]
    fn preserve_source_rig_rejects_duplicate_and_ambiguous_bones() {
        let mut duplicate = NifSkeleton {
            name: "NVGecko".to_string(),
            bones: vec![
                SkeletonBone {
                    name: "Bip01".to_string(),
                    parent_index: -1,
                    translation: [0.0; 3],
                    rotation: IDENTITY_ROTATION,
                    scale: IDENTITY_SCALE,
                },
                SkeletonBone {
                    name: "Bip01".to_string(),
                    parent_index: 0,
                    translation: [0.0; 3],
                    rotation: IDENTITY_ROTATION,
                    scale: IDENTITY_SCALE,
                },
            ],
            float_slot_names: Vec::new(),
        };
        assert!(matches!(
            prepare_source_rig_skeleton(&mut duplicate),
            Err(SourceRigValidationError::DuplicateBoneName {
                first: 0,
                second: 1,
                ..
            })
        ));

        duplicate.bones[1].name = " bip01 ".to_string();
        assert!(matches!(
            prepare_source_rig_skeleton(&mut duplicate),
            Err(SourceRigValidationError::AmbiguousBoneName {
                first: 0,
                second: 1,
                ..
            })
        ));
    }

    #[test]
    fn preserve_source_rig_typed_rejects_multi_root_and_non_topological_bones() {
        let root = |name: &str| SkeletonBone {
            name: name.to_string(),
            parent_index: -1,
            translation: [0.0; 3],
            rotation: IDENTITY_ROTATION,
            scale: IDENTITY_SCALE,
        };
        let mut multiple_roots = NifSkeleton {
            name: "Creature".to_string(),
            bones: vec![root("RootA"), root("RootB")],
            float_slot_names: Vec::new(),
        };
        assert_eq!(
            prepare_source_rig_skeleton(&mut multiple_roots),
            Err(SourceRigValidationError::RootCount { roots: 2 })
        );

        let mut non_topological = NifSkeleton {
            name: "Creature".to_string(),
            bones: vec![
                SkeletonBone {
                    parent_index: 1,
                    ..root("Child")
                },
                root("Root"),
            ],
            float_slot_names: Vec::new(),
        };
        assert!(matches!(
            prepare_source_rig_skeleton(&mut non_topological),
            Err(SourceRigValidationError::NonTopologicalParent {
                index: 0,
                parent: 1,
                ..
            })
        ));
    }
}
