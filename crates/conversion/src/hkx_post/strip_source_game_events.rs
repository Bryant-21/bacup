//! Strips source-game-only annotation events from converted .hkx files: in `annotationTracks[*].annotations` of the spline and interleaved
//! animation objects, events starting with `FO76_` or listed in `FO76_DROP_EVENTS` are dropped. `hkbBehaviorGraphStringData.eventNames`
//! is left alone because its entries are referenced by index. `records_changed` counts files with an annotation dropped or renamed.

use std::path::Path;

use havok_native::hkx::read_packfile;
use havok_native::hkx::types::HkxValue;

use crate::hkx_post::postprocess_scan::{
    contains_animation_class, contains_ascii_case_insensitive,
};
use crate::hkx_post::postprocess_scan::mesh_roots_for_mod_path;
use crate::fixups::{FixupError, FixupReport};

/// FO76-only annotation event names with no FO4 equivalent, dropped from converted animation tracks.
/// TODO: load the full EventMapper YAML once FixupContext has a runtime data path.
const FO76_DROP_EVENTS: &[&str] = &[
    "FO76_WeaponAttackStart",
    "FO76_WeaponAttackStop",
    "FO76_MeleeAttackStart",
    "FO76_MeleeAttackStop",
    "FO76_SprintStart",
    "FO76_SprintStop",
    "FO76_VaultStart",
    "FO76_VaultEnd",
    "FO76_CrouchSprintStart",
    "FO76_CrouchSprintStop",
];

pub fn strip_source_game_events_in_mod_path(mod_path: &Path) -> Result<FixupReport, FixupError> {
    strip_source_game_events_impl(mod_path, true)
}

#[cfg(test)]
pub(crate) fn strip_source_game_events_without_prefilter_in_mod_path(
    mod_path: &Path,
) -> Result<FixupReport, FixupError> {
    strip_source_game_events_impl(mod_path, false)
}

fn strip_source_game_events_impl(
    mod_path: &Path,
    use_prefilter: bool,
) -> Result<FixupReport, FixupError> {
    let mut paths = Vec::new();
    for meshes_root in mesh_roots_for_mod_path(mod_path) {
        walk_hkx_files(&meshes_root, &mut |hkx_path| {
            paths.push(hkx_path.to_path_buf())
        });
    }
    let files_changed = super::postprocess_scan::count_par(&paths, |hkx_path| {
        matches!(process_strip_events(hkx_path, use_prefilter), Ok(true))
    });
    Ok(FixupReport {
        records_changed: files_changed,
        ..FixupReport::empty()
    })
}

/// Returns `true` if the file was modified (had events dropped/renamed).
fn process_strip_events(
    hkx_path: &Path,
    use_prefilter: bool,
) -> Result<bool, Box<dyn std::error::Error>> {
    let data = source_vfs::read(hkx_path)?;
    if use_prefilter
        && (!contains_ascii_case_insensitive(&data, b"fo76_") || !contains_animation_class(&data))
    {
        return Ok(false);
    }
    let mut hkx = read_packfile(&data)?;

    let mut changed = false;

    for obj in hkx.objects_mut() {
        if obj.class_name != "hkaSplineCompressedAnimation"
            && obj.class_name != "hkaInterleavedUncompressedAnimation"
        {
            continue;
        }

        for member in &mut obj.members {
            if member.name != "annotationTracks" {
                continue;
            }
            if let HkxValue::Array(tracks) = &mut member.value {
                for track in tracks.iter_mut() {
                    if let HkxValue::Object(track_members) = track {
                        for tm in track_members.iter_mut() {
                            if tm.name != "annotations" {
                                continue;
                            }
                            if let HkxValue::Array(anns) = &mut tm.value {
                                let before = anns.len();
                                anns.retain(|ann| !should_drop_annotation(ann));
                                if anns.len() != before {
                                    changed = true;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if changed {
        let out = hkx.save();
        std::fs::write(hkx_path, out)?;
    }

    Ok(changed)
}

fn should_drop_annotation(ann: &HkxValue) -> bool {
    let members = match ann.as_object_members() {
        Some(m) => m,
        None => return false,
    };

    for m in members {
        if m.name != "text" {
            continue;
        }
        if let HkxValue::String { value, .. } = &m.value {
            let lower = value.to_lowercase();
            if lower.starts_with("fo76_") {
                return true;
            }
            for drop in FO76_DROP_EVENTS {
                if value.eq_ignore_ascii_case(drop) {
                    return true;
                }
            }
        }
        break;
    }

    false
}

fn walk_hkx_files(dir: &Path, f: &mut impl FnMut(&Path)) {
    walk_hkx_files_in_root(dir, f, dir);
}

fn walk_hkx_files_in_root(dir: &Path, f: &mut impl FnMut(&Path), scan_root: &Path) {
    let Ok(entries) = super::postprocess_scan::read_asset_dir(dir, scan_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if super::postprocess_scan::entry_is_dir(&entry) {
            walk_hkx_files_in_root(&path, f, scan_root);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("hkx"))
            .unwrap_or(false)
        {
            f(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_keep_hitframe_event() {
        use havok_native::hkx::types::HkxValue;
        let ann = HkxValue::Object(vec![
            havok_native::hkx::model::HkxMember {
                name: "time".to_string(),
                value: HkxValue::F32(0.5),
            },
            havok_native::hkx::model::HkxMember {
                name: "text".to_string(),
                value: HkxValue::String {
                    value: "HitFrame".to_string(),
                    is_null: false,
                },
            },
        ]);
        assert!(!should_drop_annotation(&ann));
    }
}
