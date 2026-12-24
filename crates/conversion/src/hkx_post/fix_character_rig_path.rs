//! Rewrites FO76-style skeleton paths in converted character HKX files. FO76 keeps `SingleBoneSkeleton.hkt` under `UniqueBehaviors\`, so a
//! `character.hkx` `rigName` of `"..\zSingleBoneSkeleton\..."` must become `"..\..\GenericBehaviors\zSingleBoneSkeleton\SingleBoneSkeleton.hkt"`:
//! otherwise weapon FX characters cannot find the skeleton. `records_changed` counts rewritten `character.hkx` files.

use std::path::Path;

use havok_native::hkx::read_packfile;
use havok_native::hkx::types::HkxValue;

use crate::hkx_post::postprocess_scan::mesh_roots_for_mod_path;
use crate::fixups::{FixupError, FixupReport};

/// Lower-cased, backslash-normalised prefix that identifies FO76-style rig paths.
const FO76_RIG_PREFIX_LC: &str = "..\\zsingleboneskeleton\\";
const SINGLE_BONE_SKELETON_FILE: &str = "SingleBoneSkeleton.hkt";

pub fn fix_character_rig_path_in_mod_path(mod_path: &Path) -> Result<FixupReport, FixupError> {
    let mut rewritten = 0u32;
    for meshes_root in mesh_roots_for_mod_path(mod_path) {
        walk_character_hkx_files(&meshes_root, &mut |hkx_path| match fix_rig_path(hkx_path) {
            Ok(true) => rewritten += 1,
            Ok(false) | Err(_) => {}
        });
    }
    Ok(FixupReport {
        records_changed: rewritten,
        ..FixupReport::empty()
    })
}

/// Returns `true` if the file's `rigName` was rewritten.
fn fix_rig_path(hkx_path: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let data = source_vfs::read(hkx_path)?;
    let mut hkx = read_packfile(&data)?;

    let mut changed = false;
    let fallback_rig = generic_single_bone_rig_path(hkx_path, SINGLE_BONE_SKELETON_FILE);

    'outer: for obj in hkx.objects_mut() {
        if obj.class_name != "hkbCharacterStringData" {
            continue;
        }
        for m in &mut obj.members {
            if m.name != "rigName" {
                continue;
            }
            if let HkxValue::String { value, .. } = &mut m.value {
                let low = value.to_lowercase().replace('/', "\\");
                if low.trim().is_empty() {
                    *value = fallback_rig;
                    changed = true;
                } else if low.starts_with(FO76_RIG_PREFIX_LC) {
                    let normalised = value.replace('/', "\\");
                    let remainder = normalised
                        .splitn(3, '\\')
                        .nth(2)
                        .unwrap_or("SingleBoneSkeleton.hkt");
                    *value = generic_single_bone_rig_path(hkx_path, remainder);
                    changed = true;
                }
            }
            break 'outer;
        }
    }

    if changed {
        let out = hkx.save();
        std::fs::write(hkx_path, out)?;
    }

    Ok(changed)
}

fn generic_single_bone_rig_path(hkx_path: &Path, filename: &str) -> String {
    let project_rel_components = project_rel_components_from_meshes(hkx_path);
    if project_rel_components
        .first()
        .is_some_and(|part| part.eq_ignore_ascii_case("GenericBehaviors"))
    {
        let up_count = project_rel_components.len().saturating_sub(1).max(1);
        let mut parts = vec!["..".to_string(); up_count];
        parts.push("zSingleBoneSkeleton".to_string());
        parts.push(filename.to_string());
        return parts.join("\\");
    }

    let up_count = project_rel_components.len().max(2);
    let mut parts = vec!["..".to_string(); up_count];
    parts.push("GenericBehaviors".to_string());
    parts.push("zSingleBoneSkeleton".to_string());
    parts.push(filename.to_string());
    parts.join("\\")
}

fn project_rel_components_from_meshes(hkx_path: &Path) -> Vec<String> {
    let Some(characters_dir) = hkx_path.parent() else {
        return Vec::new();
    };
    let Some(project_dir) = characters_dir.parent() else {
        return Vec::new();
    };

    let components: Vec<String> = project_dir
        .components()
        .filter_map(|component| component.as_os_str().to_str().map(str::to_string))
        .collect();
    let Some(meshes_index) = components
        .iter()
        .rposition(|component| component.eq_ignore_ascii_case("meshes"))
    else {
        return Vec::new();
    };
    components[meshes_index + 1..].to_vec()
}

fn walk_character_hkx_files(dir: &Path, f: &mut impl FnMut(&Path)) {
    walk_character_hkx_files_in_root(dir, f, dir);
}

fn walk_character_hkx_files_in_root(dir: &Path, f: &mut impl FnMut(&Path), scan_root: &Path) {
    let Ok(entries) = super::postprocess_scan::read_asset_dir(dir, scan_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if super::postprocess_scan::entry_is_dir(&entry) {
            walk_character_hkx_files_in_root(&path, f, scan_root);
        } else {
            let fname = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            if fname == "character.hkx" {
                f(&path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use havok_native::hkx::descriptors::DescriptorRegistry;
    use havok_native::hkx::{HkxFile, HkxMember, HkxObject, write_hkx};

    fn write_character_hkx(path: &Path, rig_name: &str) {
        let hkx = HkxFile::from_tagxml(
            11,
            "hk_2014.1.0-r1",
            vec![HkxObject {
                name: Some("#0001".to_string()),
                offset: 0,
                signature: 0,
                class_name: "hkbCharacterStringData".to_string(),
                members: vec![HkxMember {
                    name: "rigName".to_string(),
                    value: HkxValue::String {
                        value: rig_name.to_string(),
                        is_null: false,
                    },
                }],
            }],
        );
        let mut registry = DescriptorRegistry::for_contents_version("hk_2014.1.0-r1");
        let data = write_hkx(&hkx, &mut registry);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    fn read_rig_name(path: &Path) -> String {
        let data = source_vfs::read(path).unwrap();
        let hkx = read_packfile(&data).unwrap();
        for obj in hkx.objects() {
            if obj.class_name != "hkbCharacterStringData" {
                continue;
            }
            for member in &obj.members {
                if member.name == "rigName"
                    && let HkxValue::String { value, .. } = &member.value
                {
                    return value.clone();
                }
            }
        }
        panic!("rigName not found")
    }

    #[test]
    fn empty_rig_name_under_furniture_uses_relative_generic_single_bone_skeleton() {
        let tmp = tempfile::tempdir().unwrap();
        let character = tmp
            .path()
            .join("data/Meshes/Furniture/Instruments/InstrumentBehavior/Characters/character.hkx");
        write_character_hkx(&character, "");

        assert!(fix_rig_path(&character).unwrap());

        assert_eq!(
            read_rig_name(&character),
            "..\\..\\..\\GenericBehaviors\\zSingleBoneSkeleton\\SingleBoneSkeleton.hkt"
        );
    }

    #[test]
    fn fo76_sibling_rig_path_under_unique_behaviors_still_maps_to_fo4_generic() {
        let tmp = tempfile::tempdir().unwrap();
        let character = tmp
            .path()
            .join("data/Meshes/UniqueBehaviors/MeltdownFX/Characters/character.hkx");
        write_character_hkx(
            &character,
            "..\\zSingleBoneSkeleton\\SingleBoneSkeleton.hkt",
        );

        assert!(fix_rig_path(&character).unwrap());

        assert_eq!(
            read_rig_name(&character),
            "..\\..\\GenericBehaviors\\zSingleBoneSkeleton\\SingleBoneSkeleton.hkt"
        );
    }
}
