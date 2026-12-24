//! Injects missing HitFrame annotation events into attack animations: FO76 attack clips have `preHitFrame` and `weaponSwing` but no
//! `HitFrame`, which FO4 needs for damage timing. Each such `attack*.hkx` gets one at `WeaponSweepAttackStart` (the impact moment), else
//! the midpoint between `weaponSwing` and the next event, else `weaponSwing + 0.1`, else `preHitFrame + 0.1`. `records_changed` counts patched files.

use std::path::Path;

use havok_native::hkx::types::HkxValue;
use havok_native::hkx::{HkxMember, read_packfile};

use crate::hkx_post::postprocess_scan::mesh_roots_for_mod_path;
use crate::fixups::{FixupError, FixupReport};

pub fn inject_hitframe_events_in_mod_path(mod_path: &Path) -> Result<FixupReport, FixupError> {
    let mut paths = Vec::new();
    for meshes_root in mesh_roots_for_mod_path(mod_path) {
        walk_attack_hkx_files(&meshes_root, &mut |hkx_path| {
            paths.push(hkx_path.to_path_buf())
        });
    }
    let files_patched = super::postprocess_scan::count_par(&paths, |hkx_path| {
        matches!(process_inject_hitframe(hkx_path), Ok(true))
    });
    Ok(FixupReport {
        records_changed: files_patched,
        ..FixupReport::empty()
    })
}

/// Returns `true` if the file was modified.
fn process_inject_hitframe(hkx_path: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let data = source_vfs::read(hkx_path)?;
    let mut hkx = read_packfile(&data)?;

    let mut modified = false;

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
                // Events live on track 0, the root bone track.
                if let Some(track) = tracks.first_mut() {
                    if let HkxValue::Object(track_members) = track {
                        for tm in track_members.iter_mut() {
                            if tm.name != "annotations" {
                                continue;
                            }
                            if let HkxValue::Array(anns) = &mut tm.value {
                                if inject_hitframe_into(anns) {
                                    modified = true;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if modified {
        let out = hkx.save();
        std::fs::write(hkx_path, out)?;
    }

    Ok(modified)
}

pub(crate) fn collect_events(anns: &[HkxValue]) -> Vec<(f32, String)> {
    let mut events = Vec::new();
    for ann in anns {
        let members = match ann.as_object_members() {
            Some(m) => m,
            None => continue,
        };
        let mut time_val: Option<f32> = None;
        let mut text_val: Option<String> = None;
        for m in members {
            if m.name == "time" {
                if let HkxValue::F32(t) = m.value {
                    time_val = Some(t);
                }
            }
            if m.name == "text" {
                if let HkxValue::String { value, .. } = &m.value {
                    text_val = Some(value.clone());
                }
            }
        }
        if let (Some(t), Some(txt)) = (time_val, text_val) {
            events.push((t, txt));
        }
    }
    events
}

fn make_hitframe_annotation(time: f32) -> HkxValue {
    HkxValue::Object(vec![
        HkxMember {
            name: "time".to_string(),
            value: HkxValue::F32(time),
        },
        HkxMember {
            name: "text".to_string(),
            value: HkxValue::String {
                value: "HitFrame".to_string(),
                is_null: false,
            },
        },
    ])
}

/// Returns `true` if a HitFrame was injected into `anns`.
fn inject_hitframe_into(anns: &mut Vec<HkxValue>) -> bool {
    let events = collect_events(anns);

    let has_hitframe = events
        .iter()
        .any(|(_, t)| t.eq_ignore_ascii_case("HitFrame"));
    let has_prehitframe = events
        .iter()
        .any(|(_, t)| t.eq_ignore_ascii_case("preHitFrame"));

    if has_hitframe || !has_prehitframe {
        return false;
    }

    let hitframe_time: f32 = {
        let sweep: Vec<f32> = events
            .iter()
            .filter(|(_, t)| t.eq_ignore_ascii_case("weaponSweepAttackStart"))
            .map(|(t, _)| *t)
            .collect();
        if !sweep.is_empty() {
            sweep[0]
        } else {
            let ws: Vec<f32> = events
                .iter()
                .filter(|(_, t)| t.eq_ignore_ascii_case("weaponSwing"))
                .map(|(t, _)| *t)
                .collect();
            if !ws.is_empty() {
                let ws_time = ws[0];
                let later: Vec<f32> = events
                    .iter()
                    .filter(|(t, _)| *t > ws_time)
                    .map(|(t, _)| *t)
                    .collect();
                if !later.is_empty() {
                    (ws_time + later.iter().cloned().fold(f32::INFINITY, f32::min)) / 2.0
                } else {
                    ws_time + 0.1
                }
            } else {
                let phf: Vec<f32> = events
                    .iter()
                    .filter(|(_, t)| t.eq_ignore_ascii_case("preHitFrame"))
                    .map(|(t, _)| *t)
                    .collect();
                phf[0] + 0.1
            }
        }
    };

    let insert_idx = events.iter().filter(|(t, _)| *t <= hitframe_time).count();

    anns.insert(insert_idx, make_hitframe_annotation(hitframe_time));
    true
}

pub(crate) fn walk_attack_hkx_files(dir: &Path, f: &mut impl FnMut(&Path)) {
    walk_attack_hkx_files_in_root(dir, f, dir);
}

pub(crate) fn walk_attack_hkx_files_in_root(
    dir: &Path,
    f: &mut impl FnMut(&Path),
    scan_root: &Path,
) {
    let Ok(entries) = super::postprocess_scan::read_asset_dir(dir, scan_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if super::postprocess_scan::entry_is_dir(&entry) {
            walk_attack_hkx_files_in_root(&path, f, scan_root);
        } else {
            let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let lower = fname.to_lowercase();
            if lower.starts_with("attack") && lower.ends_with(".hkx") {
                f(&path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_after_prehitframe_fallback() {
        use havok_native::hkx::types::HkxValue;
        let prehit = HkxValue::Object(vec![
            HkxMember {
                name: "time".to_string(),
                value: HkxValue::F32(0.3),
            },
            HkxMember {
                name: "text".to_string(),
                value: HkxValue::String {
                    value: "preHitFrame".to_string(),
                    is_null: false,
                },
            },
        ]);
        let mut anns = vec![prehit];
        let injected = inject_hitframe_into(&mut anns);
        assert!(injected);
        assert_eq!(anns.len(), 2);
        let events = collect_events(&anns);
        let hitframe = events.iter().find(|(_, t)| t == "HitFrame");
        assert!(hitframe.is_some());
        let (t, _) = hitframe.unwrap();
        assert!((*t - 0.4).abs() < 1e-5, "expected t≈0.4, got {t}");
    }

    #[test]
    fn prefers_weapon_sweep_attack_start_time() {
        use havok_native::hkx::types::HkxValue;
        let make_ann = |time: f32, text: &str| {
            HkxValue::Object(vec![
                HkxMember {
                    name: "time".to_string(),
                    value: HkxValue::F32(time),
                },
                HkxMember {
                    name: "text".to_string(),
                    value: HkxValue::String {
                        value: text.to_string(),
                        is_null: false,
                    },
                },
            ])
        };
        let mut anns = vec![
            make_ann(0.1, "preHitFrame"),
            make_ann(0.5, "weaponSwing"),
            make_ann(0.7, "WeaponSweepAttackStart"),
        ];
        assert!(inject_hitframe_into(&mut anns));
        let events = collect_events(&anns);
        let hf = events.iter().find(|(_, t)| t == "HitFrame").unwrap();
        assert!(
            (hf.0 - 0.7).abs() < 1e-5,
            "expected t≈0.7 (sweep time), got {}",
            hf.0
        );
    }

}
