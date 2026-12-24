//! Remove ragdoll contact-list indices that cannot resolve in the target skeleton.

use std::path::{Path, PathBuf};

use havok_native::hkx::types::HkxValue;
use havok_native::hkx::{HkxFile, HkxObject, read_packfile};

use crate::hkx_post::postprocess_scan::mesh_roots_for_mod_path;
use crate::fixups::{FixupError, FixupReport};

pub fn sanitize_ragdoll_contact_bones_in_mod_path(
    mod_path: &Path,
) -> Result<FixupReport, FixupError> {
    let mut skeletons = Vec::new();
    for meshes_root in mesh_roots_for_mod_path(mod_path) {
        walk_skeleton_files(&meshes_root, &mut |skeleton_path| {
            skeletons.push(skeleton_path.to_path_buf())
        });
    }
    use rayon::prelude::*;
    let files_changed = skeletons
        .par_iter()
        .map(|skeleton_path| {
            let Ok(Some(bone_count)) = ragdoll_bone_count_from_file(skeleton_path) else {
                return 0;
            };
            let Some(actor_root) = skeleton_path.parent().and_then(Path::parent) else {
                return 0;
            };
            let Some(behaviors_dir) = find_child_dir(actor_root, "behaviors") else {
                return 0;
            };
            let mut behaviors = Vec::new();
            walk_hkx_files(&behaviors_dir, &mut |behavior_path| {
                behaviors.push(behavior_path.to_path_buf())
            });
            super::postprocess_scan::count_par(&behaviors, |behavior_path| {
                sanitize_behavior_file(behavior_path, bone_count).is_ok_and(|removed| removed > 0)
            })
        })
        .sum();

    Ok(FixupReport {
        records_changed: files_changed,
        ..FixupReport::empty()
    })
}

fn sanitize_behavior_file(
    behavior_path: &Path,
    ragdoll_bone_count: usize,
) -> Result<usize, Box<dyn std::error::Error>> {
    let data = source_vfs::read(behavior_path)?;
    let mut hkx = read_packfile(&data)?;
    let removed = sanitize_contact_bone_arrays(&mut hkx, ragdoll_bone_count);
    if removed > 0 {
        std::fs::write(behavior_path, hkx.save())?;
    }
    Ok(removed)
}

fn ragdoll_bone_count_from_file(
    skeleton_path: &Path,
) -> Result<Option<usize>, Box<dyn std::error::Error>> {
    let data = source_vfs::read(skeleton_path)?;
    let hkx = read_packfile(&data)?;
    Ok(ragdoll_bone_count(&hkx))
}

fn ragdoll_bone_count(hkx: &HkxFile) -> Option<usize> {
    hkx.objects()
        .iter()
        .filter(|object| object.class_name == "hknpRagdollData")
        .filter_map(|object| {
            array_member_len(object, "boneToBodyMap")
                .or_else(|| array_member_len(object, "bodyCinfos"))
        })
        .filter(|count| *count > 0)
        .min()
}

fn array_member_len(object: &HkxObject, name: &str) -> Option<usize> {
    object
        .members
        .iter()
        .find(|member| member.name == name)
        .and_then(|member| match &member.value {
            HkxValue::Array(values) => Some(values.len()),
            _ => None,
        })
}

fn sanitize_contact_bone_arrays(hkx: &mut HkxFile, ragdoll_bone_count: usize) -> usize {
    let mut bone_array_indices: Vec<usize> = hkx
        .objects()
        .iter()
        .filter(|object| object.class_name == "BSRagdollContactListenerModifier")
        .filter_map(|object| {
            object
                .members
                .iter()
                .find(|member| member.name == "bones")
                .and_then(|member| match &member.value {
                    HkxValue::Pointer(Some(index)) => Some(*index),
                    _ => None,
                })
        })
        .collect();
    bone_array_indices.sort_unstable();
    bone_array_indices.dedup();

    let mut removed = 0usize;
    for object_index in bone_array_indices {
        let Some(object) = hkx.objects_mut().get_mut(object_index) else {
            continue;
        };
        if object.class_name != "hkbBoneIndexArray" {
            continue;
        }
        let Some(member) = object
            .members
            .iter_mut()
            .find(|member| member.name == "boneIndices")
        else {
            continue;
        };
        let HkxValue::Array(values) = &mut member.value else {
            continue;
        };

        let before = values.len();
        values.retain(|value| bone_index_is_valid(value, ragdoll_bone_count));
        removed += before - values.len();
    }
    removed
}

fn bone_index_is_valid(value: &HkxValue, ragdoll_bone_count: usize) -> bool {
    let index = match value {
        HkxValue::I8(value) => i64::from(*value),
        HkxValue::U8(value) => i64::from(*value),
        HkxValue::I16(value) => i64::from(*value),
        HkxValue::U16(value) => i64::from(*value),
        HkxValue::I32(value) => i64::from(*value),
        HkxValue::U32(value) => i64::from(*value),
        HkxValue::I64(value) => *value,
        HkxValue::U64(value) => return *value < ragdoll_bone_count as u64,
        _ => return true,
    };
    index >= 0 && (index as usize) < ragdoll_bone_count
}

fn walk_skeleton_files(dir: &Path, visit: &mut impl FnMut(&Path)) {
    walk_skeleton_files_in_root(dir, visit, dir);
}

fn walk_skeleton_files_in_root(dir: &Path, visit: &mut impl FnMut(&Path), scan_root: &Path) {
    let Ok(entries) = super::postprocess_scan::read_asset_dir(dir, scan_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if super::postprocess_scan::entry_is_dir(&entry) {
            walk_skeleton_files_in_root(&path, visit, scan_root);
        } else if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("skeleton.hkx"))
            && path
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("characterassets"))
        {
            visit(&path);
        }
    }
}

fn walk_hkx_files(dir: &Path, visit: &mut impl FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if super::postprocess_scan::entry_is_dir(&entry) {
            walk_hkx_files(&path, visit);
        } else if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("hkx"))
        {
            visit(&path);
        }
    }
}

fn find_child_dir(parent: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(parent).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        (source_vfs::is_dir(&path)
            && path
                .file_name()
                .and_then(|value| value.to_str())
                .is_some_and(|value| value.eq_ignore_ascii_case(name)))
        .then_some(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use havok_native::hkx::{HkxMember, HkxObject};

    fn object(class_name: &str, members: Vec<HkxMember>) -> HkxObject {
        HkxObject {
            name: None,
            offset: 0,
            signature: 0,
            class_name: class_name.to_string(),
            members,
        }
    }

    fn member(name: &str, value: HkxValue) -> HkxMember {
        HkxMember {
            name: name.to_string(),
            value,
        }
    }

    fn behavior_with_contact_bones(indices: &[i16]) -> HkxFile {
        HkxFile::from_tagxml(
            11,
            "hk_2014.1.0-r1",
            vec![
                object(
                    "BSRagdollContactListenerModifier",
                    vec![member("bones", HkxValue::Pointer(Some(1)))],
                ),
                object(
                    "hkbBoneIndexArray",
                    vec![member(
                        "boneIndices",
                        HkxValue::Array(indices.iter().copied().map(HkxValue::I16).collect()),
                    )],
                ),
            ],
        )
    }

    fn contact_bones(hkx: &HkxFile) -> Vec<i16> {
        let member = hkx.objects()[1]
            .members
            .iter()
            .find(|member| member.name == "boneIndices")
            .unwrap();
        let HkxValue::Array(values) = &member.value else {
            panic!("boneIndices is not an array");
        };
        values
            .iter()
            .map(|value| match value {
                HkxValue::I16(value) => *value,
                _ => panic!("bone index is not i16"),
            })
            .collect()
    }

    #[test]
    fn frog_contact_index_outside_seventeen_bone_ragdoll_is_removed() {
        let mut behavior = behavior_with_contact_bones(&[0, 1, 2, 3, 9, 10, 18, 12, 13, 6, 14]);

        assert_eq!(sanitize_contact_bone_arrays(&mut behavior, 17), 1);
        assert_eq!(
            contact_bones(&behavior),
            vec![0, 1, 2, 3, 9, 10, 12, 13, 6, 14]
        );
    }

    #[test]
    fn wendigo_contact_indices_within_nineteen_bone_ragdoll_are_unchanged() {
        let mut behavior = behavior_with_contact_bones(&[0, 1, 2, 5, 8, 12, 15]);

        assert_eq!(sanitize_contact_bone_arrays(&mut behavior, 19), 0);
        assert_eq!(contact_bones(&behavior), vec![0, 1, 2, 5, 8, 12, 15]);
    }

    #[test]
    fn mod_tree_sanitizer_rewrites_the_frog_behavior() {
        let temp = tempfile::tempdir().unwrap();
        let actor_root = temp
            .path()
            .join("data")
            .join("Meshes")
            .join("Actors")
            .join("Frog");
        let character_assets = actor_root.join("CharacterAssets");
        let behaviors = actor_root.join("Behaviors");
        std::fs::create_dir_all(&character_assets).unwrap();
        std::fs::create_dir_all(&behaviors).unwrap();

        let skeleton = HkxFile::from_tagxml(
            11,
            "hk_2014.1.0-r1",
            vec![object(
                "hknpRagdollData",
                vec![member(
                    "boneToBodyMap",
                    HkxValue::Array((0..17).map(HkxValue::I32).collect()),
                )],
            )],
        );
        std::fs::write(character_assets.join("skeleton.hkx"), skeleton.save()).unwrap();

        let behavior_path = behaviors.join("FrogRootBehavior.hkx");
        let behavior = behavior_with_contact_bones(&[0, 1, 2, 3, 9, 10, 18, 12, 13, 6, 14]);
        std::fs::write(&behavior_path, behavior.save()).unwrap();

        let report = sanitize_ragdoll_contact_bones_in_mod_path(temp.path()).unwrap();
        let rewritten = read_packfile(&source_vfs::read(behavior_path).unwrap()).unwrap();

        assert_eq!(report.records_changed, 1);
        assert_eq!(
            contact_bones(&rewritten),
            vec![0, 1, 2, 3, 9, 10, 12, 13, 6, 14]
        );
    }
}
