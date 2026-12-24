//! Injects missing attackStop annotation events into attack animations: FO4 melee attack states exit on it, and FO76-native creature
//! clips lack it, so the actor lands one attack and freezes. `attack*.hkx` with `preHitFrame` or `HitFrame` but no `attackStop` get one at
//! `duration - 0.1667`, after the last hit. Gun-bash clips (`riflemelee*`) are excluded. `records_changed` counts patched files.

use std::path::Path;

use havok_native::hkx::types::HkxValue;
use havok_native::hkx::{HkxMember, read_packfile};

use crate::hkx_post::inject_hitframe_events::{
    collect_events, walk_attack_hkx_files,
};
use crate::hkx_post::postprocess_scan::mesh_roots_for_mod_path;
use crate::fixups::{FixupError, FixupReport};

/// Far edge of vanilla's attackStop window (duration - 0.07..0.17), so recovery frames still play.
const END_OFFSET: f32 = 0.1667;
/// attackStop must land after the swing/hit family or the hit never registers before the state exits.
const MIN_GAP_AFTER_HIT: f32 = 0.05;

pub fn inject_attack_stop_events_in_mod_path(mod_path: &Path) -> Result<FixupReport, FixupError> {
    let mut paths = Vec::new();
    for meshes_root in mesh_roots_for_mod_path(mod_path) {
        walk_attack_hkx_files(&meshes_root, &mut |hkx_path| {
            paths.push(hkx_path.to_path_buf())
        });
    }
    let files_patched = super::postprocess_scan::count_par(&paths, |hkx_path| {
        matches!(process_inject_attack_stop(hkx_path), Ok(true))
    });
    Ok(FixupReport {
        records_changed: files_patched,
        ..FixupReport::empty()
    })
}

/// Returns `true` if the file was modified.
fn process_inject_attack_stop(hkx_path: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let data = source_vfs::read(hkx_path)?;
    let mut hkx = read_packfile(&data)?;

    let mut modified = false;

    for obj in hkx.objects_mut() {
        if obj.class_name != "hkaSplineCompressedAnimation"
            && obj.class_name != "hkaInterleavedUncompressedAnimation"
        {
            continue;
        }

        let duration = obj.members.iter().find_map(|m| {
            if m.name == "duration" {
                if let HkxValue::F32(d) = m.value {
                    return Some(d);
                }
            }
            None
        });
        let Some(duration) = duration else {
            continue;
        };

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
                                if inject_attack_stop_into(anns, duration) {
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

fn make_attack_stop_annotation(time: f32) -> HkxValue {
    HkxValue::Object(vec![
        HkxMember {
            name: "time".to_string(),
            value: HkxValue::F32(time),
        },
        HkxMember {
            name: "text".to_string(),
            value: HkxValue::String {
                value: "attackStop".to_string(),
                is_null: false,
            },
        },
    ])
}

/// Returns `true` if an attackStop was injected into `anns`.
fn inject_attack_stop_into(anns: &mut Vec<HkxValue>, duration: f32) -> bool {
    let events = collect_events(anns);

    let has_attack_stop = events
        .iter()
        .any(|(_, t)| t.eq_ignore_ascii_case("attackStop"));
    let is_attack_clip = events
        .iter()
        .any(|(_, t)| t.eq_ignore_ascii_case("HitFrame") || t.eq_ignore_ascii_case("preHitFrame"));

    if has_attack_stop || !is_attack_clip {
        return false;
    }

    let last_hit_event = events
        .iter()
        .filter(|(_, t)| {
            t.eq_ignore_ascii_case("HitFrame")
                || t.eq_ignore_ascii_case("preHitFrame")
                || t.eq_ignore_ascii_case("weaponSwing")
        })
        .map(|(t, _)| *t)
        .fold(0.0f32, f32::max);

    let cap = duration - 0.01;
    let stop_time = (duration - END_OFFSET)
        .max(last_hit_event + MIN_GAP_AFTER_HIT)
        .min(cap);

    let insert_idx = events.iter().filter(|(t, _)| *t <= stop_time).count();
    anns.insert(insert_idx, make_attack_stop_annotation(stop_time));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ann(time: f32, text: &str) -> HkxValue {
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
    }

    #[test]
    fn injects_before_clip_end() {
        let mut anns = vec![
            make_ann(0.77, "weaponSwing"),
            make_ann(0.90, "preHitFrame"),
            make_ann(0.97, "HitFrame"),
        ];
        assert!(inject_attack_stop_into(&mut anns, 1.6667));
        let events = collect_events(&anns);
        let stop = events.iter().find(|(_, t)| t == "attackStop").unwrap();
        assert!(
            (stop.0 - 1.5).abs() < 1e-3,
            "expected t≈1.50 (duration − 0.1667), got {}",
            stop.0
        );
        // Must stay sorted by time.
        let times: Vec<f32> = events.iter().map(|(t, _)| *t).collect();
        let mut sorted = times.clone();
        sorted.sort_by(f32::total_cmp);
        assert_eq!(times, sorted);

        for (mut anns, duration) in [
            (
                vec![make_ann(0.5, "HitFrame"), make_ann(1.2, "AttackStop")],
                1.6667,
            ),
            (
                vec![make_ann(0.2, "FootLeft"), make_ann(0.6, "FootRight")],
                1.0,
            ),
        ] {
            assert!(!inject_attack_stop_into(&mut anns, duration));
            assert_eq!(anns.len(), 2);
        }
    }

    #[test]
    fn clamps_after_late_hit_frame() {
        // HitFrame very close to clip end: stop must land after it, before end.
        let mut anns = vec![make_ann(1.55, "hitFrame")];
        assert!(inject_attack_stop_into(&mut anns, 1.6667));
        let events = collect_events(&anns);
        let stop = events.iter().find(|(_, t)| t == "attackStop").unwrap();
        assert!(
            stop.0 > 1.55 && stop.0 <= 1.6667 - 0.01 + 1e-4,
            "expected 1.55 < t ≤ 1.6567, got {}",
            stop.0
        );
    }
}
