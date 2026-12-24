//! Renames converted asset files whose stem ends in whitespace and rewrites the matching `*project.hkx` string references. FO4's
//! resource lookup cannot resolve the spaced name, so the actor loads no character and T-poses. `records_changed` = files renamed
//! + project files patched.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use havok_native::hkx::read_packfile;
use havok_native::hkx::types::HkxValue;

use crate::hkx_post::postprocess_scan::mesh_roots_for_mod_path;
use crate::fixups::{FixupError, FixupReport};

pub fn normalize_spaced_asset_names_in_mod_path(
    mod_path: &Path,
) -> Result<FixupReport, FixupError> {
    let mut changed = 0u32;
    for meshes_root in mesh_roots_for_mod_path(mod_path) {
        let mut spaced_files = Vec::new();
        let mut projects = BTreeSet::new();
        collect_candidates(&meshes_root, &mut spaced_files, &mut projects);
        changed += rename_spaced_files(&spaced_files, &mut projects);
        for project in projects {
            changed += u32::from(patch_one_project(&project).unwrap_or(false));
        }
    }
    Ok(FixupReport {
        records_changed: changed,
        ..FixupReport::empty()
    })
}

/// `None` when the stem carries no trailing whitespace (or trimming would empty it). Havok files only: spaced-stem NIFs are named by
/// record MODL paths with the same spaced string, so renaming them would break the record->mesh lookup.
fn trimmed_spaced_file_name(name: &str) -> Option<String> {
    let (stem, ext) = name.rsplit_once('.')?;
    if !ext.eq_ignore_ascii_case("hkx") {
        return None;
    }
    let trimmed = stem.trim_end();
    (trimmed != stem && !trimmed.is_empty()).then(|| format!("{trimmed}.{ext}"))
}

pub(crate) fn normalized_reference(value: &str) -> Option<String> {
    let split = value.rfind(['\\', '/']).map(|i| i + 1).unwrap_or(0);
    let fixed = trimmed_spaced_file_name(&value[split..])?;
    Some(format!("{}{}", &value[..split], fixed))
}

fn is_project_hkx(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with("project.hkx"))
}

fn collect_candidates(dir: &Path, spaced_files: &mut Vec<PathBuf>, projects: &mut BTreeSet<PathBuf>) {
    collect_candidates_in_root(dir, spaced_files, projects, dir);
}

fn collect_candidates_in_root(dir: &Path, spaced_files: &mut Vec<PathBuf>, projects: &mut BTreeSet<PathBuf>, scan_root: &Path) {
    let Ok(entries) = super::postprocess_scan::read_asset_dir(dir, scan_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if super::postprocess_scan::entry_is_dir(&entry) {
            collect_candidates_in_root(&path, spaced_files, projects, scan_root);
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if trimmed_spaced_file_name(name).is_some() {
            spaced_files.push(path.clone());
        }
        if is_project_hkx(&path) {
            projects.insert(path);
        }
    }
}

fn rename_spaced_files(files: &[PathBuf], projects: &mut BTreeSet<PathBuf>) -> u32 {
    let mut renamed = 0u32;
    for path in files {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(fixed) = trimmed_spaced_file_name(name) {
            let target = path.with_file_name(&fixed);
            let normalized = if source_vfs::exists(&target) {
                source_vfs::copy(&path, &target).is_ok() && std::fs::remove_file(&path).is_ok()
            } else {
                std::fs::rename(&path, &target).is_ok()
            };
            if normalized {
                renamed += 1;
                if let Some((stem, _)) = fixed.rsplit_once('.') {
                    if strip_internal_spaced_name(&target, stem).unwrap_or(false) {
                        renamed += 1;
                    }
                }
                if is_project_hkx(&target) {
                    projects.insert(target);
                }
            }
        }
    }
    renamed
}

/// The typo also lives inside the renamed file (hkbCharacterData `name`); strip any internal string that trims to its stem.
fn strip_internal_spaced_name(
    path: &Path,
    trimmed_stem: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    let data = source_vfs::read(path)?;
    let mut hkx = read_packfile(&data)?;
    let mut modified = false;
    for obj in hkx.objects_mut() {
        for member in &mut obj.members {
            if strip_spaced_stem_value(&mut member.value, trimmed_stem) {
                modified = true;
            }
        }
    }
    if modified {
        std::fs::write(path, hkx.save())?;
    }
    Ok(modified)
}

fn strip_spaced_stem_value(value: &mut HkxValue, trimmed_stem: &str) -> bool {
    match value {
        HkxValue::String { value, .. } => {
            let trimmed = value.trim_end();
            if trimmed != value && trimmed.eq_ignore_ascii_case(trimmed_stem) {
                *value = trimmed.to_string();
                true
            } else {
                false
            }
        }
        HkxValue::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= strip_spaced_stem_value(item, trimmed_stem);
            }
            changed
        }
        HkxValue::Object(members) => {
            let mut changed = false;
            for member in members {
                changed |= strip_spaced_stem_value(&mut member.value, trimmed_stem);
            }
            changed
        }
        _ => false,
    }
}

fn patch_one_project(path: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let data = source_vfs::read(path)?;
    let mut hkx = read_packfile(&data)?;
    let mut modified = false;
    for obj in hkx.objects_mut() {
        for member in &mut obj.members {
            if patch_value(&mut member.value) {
                modified = true;
            }
        }
    }
    if modified {
        std::fs::write(path, hkx.save())?;
    }
    Ok(modified)
}

fn patch_value(value: &mut HkxValue) -> bool {
    match value {
        HkxValue::String { value, .. } => {
            if let Some(fixed) = normalized_reference(value) {
                *value = fixed;
                true
            } else {
                false
            }
        }
        HkxValue::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= patch_value(item);
            }
            changed
        }
        HkxValue::Object(members) => {
            let mut changed = false;
            for member in members {
                changed |= patch_value(&mut member.value);
            }
            changed
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_spaced_file_replaces_stale_normalized_file() {
        let tmp = tempfile::tempdir().unwrap();
        let chars = tmp.path().join("data/Meshes/Actors/Floater/Characters");
        std::fs::create_dir_all(&chars).unwrap();
        std::fs::write(chars.join("floatercharacter.hkx"), b"stale").unwrap();
        std::fs::write(chars.join("floatercharacter .hkx"), b"fresh").unwrap();

        let report = normalize_spaced_asset_names_in_mod_path(tmp.path()).unwrap();
        assert_eq!(report.records_changed, 1);
        assert_eq!(
            source_vfs::read(chars.join("floatercharacter.hkx")).unwrap(),
            b"fresh"
        );
        assert!(!chars.join("floatercharacter .hkx").exists());
    }

    /// The character's internal name and the project's character reference both end in a space.
    fn floater_character() -> Vec<u8> {
        use havok_native::test_support::{file, member, object, string};
        file(11, "hk_2014.1.0-r1", vec![object("hkbCharacterStringData", 0, vec![member("name", string("FloaterCharacter "))])]).save()
    }

    fn floater_project() -> Vec<u8> {
        use havok_native::test_support::{file, member, object, string};
        let characters = HkxValue::Array(vec![string(r"Characters\FloaterCharacter .hkx")]);
        file(11, "hk_2014.1.0-r1", vec![object("hkbProjectStringData", 0, vec![member("characterFilenames", characters)])]).save()
    }

    #[test]
    fn strips_internal_character_name_when_renaming() {
        let data = floater_character();
        let tmp = tempfile::tempdir().unwrap();
        let chars = tmp.path().join("data/Meshes/Actors/Floater/Characters");
        std::fs::create_dir_all(&chars).unwrap();
        std::fs::write(chars.join("floatercharacter .hkx"), &data).unwrap();

        let report = normalize_spaced_asset_names_in_mod_path(tmp.path()).unwrap();
        assert!(report.records_changed >= 2, "rename + internal name strip");

        let renamed = chars.join("floatercharacter.hkx");
        assert!(renamed.is_file());
        let patched = read_packfile(&source_vfs::read(&renamed).unwrap()).unwrap();
        let mut strings = Vec::new();
        for obj in patched.objects() {
            collect_strings(&obj.members, &mut strings);
        }
        assert!(
            strings.iter().any(|s| s == "FloaterCharacter"),
            "expected de-spaced internal character name"
        );
        assert!(
            !strings
                .iter()
                .any(|s| s.trim_end() != s && s.trim_end().eq_ignore_ascii_case("FloaterCharacter")),
            "no spaced internal character name may remain"
        );
    }

    #[test]
    fn patches_renamed_projects_after_replacing_stale_outputs() {
        let data = floater_project();
        for root in ["data/Meshes", "meshes"] {
            for stale_exists in [false, true] {
                let tmp = tempfile::tempdir().unwrap();
                let actor = tmp.path().join(root).join("Actors/Floater");
                std::fs::create_dir_all(&actor).unwrap();
                let spaced = actor.join("floaterproject .HKX");
                let target = actor.join("floaterproject.HKX");
                std::fs::write(&spaced, &data).unwrap();
                if stale_exists {
                    std::fs::write(&target, b"stale").unwrap();
                }
                let nif = actor.join("keep .nif");
                std::fs::write(&nif, b"unchanged").unwrap();

                let report = normalize_spaced_asset_names_in_mod_path(tmp.path()).unwrap();
                assert_eq!(report.records_changed, 2);
                assert!(!spaced.exists());
                assert_eq!(source_vfs::read(&nif).unwrap(), b"unchanged");
                let patched = read_packfile(&source_vfs::read(&target).unwrap()).unwrap();
                let mut strings = Vec::new();
                for obj in patched.objects() {
                    collect_strings(&obj.members, &mut strings);
                }
                assert!(strings
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(r"Characters\FloaterCharacter.hkx")));
                assert!(!strings.iter().any(|s| s.contains(" .hkx")));
                assert_eq!(
                    normalize_spaced_asset_names_in_mod_path(tmp.path()).unwrap().records_changed,
                    0
                );
            }
        }
    }

    #[test]
    fn failed_rename_preserves_source_and_does_not_patch_it_as_a_project() {
        let tmp = tempfile::tempdir().unwrap();
        let meshes = tmp.path().join("data/Meshes");
        let target = meshes.join("floaterproject.hkx");
        std::fs::create_dir_all(&target).unwrap();
        let source = meshes.join("floaterproject .hkx");
        let data = floater_project();
        std::fs::write(&source, &data).unwrap();

        let report = normalize_spaced_asset_names_in_mod_path(tmp.path()).unwrap();
        assert_eq!(report.records_changed, 0);
        assert_eq!(source_vfs::read(&source).unwrap(), data);
        assert!(target.is_dir());
    }

    #[cfg(test)]
    fn collect_strings(members: &[havok_native::hkx::HkxMember], out: &mut Vec<String>) {
        for m in members {
            collect_value_strings(&m.value, out);
        }
    }

    fn collect_value_strings(v: &HkxValue, out: &mut Vec<String>) {
        match v {
            HkxValue::String { value, .. } => out.push(value.clone()),
            HkxValue::Array(items) => items.iter().for_each(|i| collect_value_strings(i, out)),
            HkxValue::Object(members) => collect_strings(members, out),
            _ => {}
        }
    }
}
