//! Gives converted clips the anim-object loads FO76 sent from outside the client data. FO76's Vault 76 Pip-Boy pickup hands the console's
//! Pip-Boy to an anim object, but FO4 loads anim objects only from `AnimObjLoad.<ANIO>` / `AnimObjDraw.<ANIO>` clip annotations, so the
//! pickup showed an empty hand. Each listed clip gets the load and draw at its start and `AnimObjUnequip` as the furniture exits.

use std::path::Path;

use havok_native::hkx::types::HkxValue;
use havok_native::hkx::{HkxMember, read_packfile};

use crate::fixups::{FixupError, FixupReport};
use crate::hkx_post::inject_hitframe_events::collect_events;
use crate::hkx_post::postprocess_scan::mesh_roots_for_mod_path;

struct ClipAnimObject {
    /// Under Meshes/; the FO76 behavior port plays its retargeted copy under `FO4RIG`.
    clip: &'static str,
    anim_object: &'static str,
}

const CLIPS: &[ClipAnimObject] = &[ClipAnimObject {
    clip: "actors/character/_1stperson/animations/furniture/chargenpipboypickup/activate.hkx",
    anim_object: "AnimObjectPipboyCharGen",
}];

const FO4RIG: &str = "actors/b21_fo76/source/fo4rig";
pub(crate) const LOAD_TIME: f32 = 0.00001;
/// One frame after the load, as FO4's vault console clip draws after loading.
pub(crate) const DRAW_TIME: f32 = 0.0333;
/// Where the single-anim furniture clip trigger sends `idleChairGetUp`.
pub(crate) const UNEQUIP_BEFORE_END: f32 = 0.1667;

pub fn inject_anim_object_loads_in_mod_path(mod_path: &Path) -> Result<FixupReport, FixupError> {
    let mut files_patched = 0;
    for meshes_root in mesh_roots_for_mod_path(mod_path) {
        for entry in CLIPS {
            for path in [meshes_root.join(entry.clip), meshes_root.join(FO4RIG).join(entry.clip)] {
                if source_vfs::is_file(&path) && matches!(process(&path, entry.anim_object), Ok(true)) {
                    files_patched += 1;
                }
            }
        }
    }
    Ok(FixupReport {
        records_changed: files_patched,
        ..FixupReport::empty()
    })
}

fn process(hkx_path: &Path, anim_object: &str) -> Result<bool, Box<dyn std::error::Error>> {
    let data = source_vfs::read(hkx_path)?;
    let mut hkx = read_packfile(&data)?;
    let mut modified = false;
    for obj in hkx.objects_mut() {
        if obj.class_name != "hkaSplineCompressedAnimation" && obj.class_name != "hkaInterleavedUncompressedAnimation" {
            continue;
        }
        let Some(duration) = obj.members.iter().find_map(|m| match (m.name.as_str(), &m.value) {
            ("duration", HkxValue::F32(d)) => Some(*d),
            _ => None,
        }) else {
            continue;
        };
        let Some(HkxValue::Array(tracks)) = obj.members.iter_mut().find(|m| m.name == "annotationTracks").map(|m| &mut m.value)
        else {
            continue;
        };
        // Track 0, the root bone, carries the clip's events.
        let Some(HkxValue::Object(track)) = tracks.first_mut() else { continue };
        if let Some(HkxValue::Array(anns)) = track.iter_mut().find(|m| m.name == "annotations").map(|m| &mut m.value) {
            modified |= inject_into(anns, anim_object, duration);
        }
    }
    if modified {
        std::fs::write(hkx_path, hkx.save())?;
    }
    Ok(modified)
}

fn annotation(time: f32, text: String) -> HkxValue {
    HkxValue::Object(vec![
        HkxMember { name: "time".to_string(), value: HkxValue::F32(time) },
        HkxMember { name: "text".to_string(), value: HkxValue::String { value: text, is_null: false } },
    ])
}

fn inject_into(anns: &mut Vec<HkxValue>, anim_object: &str, duration: f32) -> bool {
    let load = format!("AnimObjLoad.{anim_object}");
    if collect_events(anns).iter().any(|(_, text)| text.eq_ignore_ascii_case(&load)) {
        return false;
    }
    let added = [
        (LOAD_TIME, load),
        (DRAW_TIME, format!("AnimObjDraw.{anim_object}")),
        ((duration - UNEQUIP_BEFORE_END).max(DRAW_TIME), "AnimObjUnequip".to_string()),
    ];
    for (time, text) in added {
        let at = collect_events(anns).iter().filter(|(t, _)| *t <= time).count();
        anns.insert(at, annotation(time, text));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_the_pickup_pip_boy_once_in_time_order() {
        let mut anns: Vec<HkxValue> = [
            (0.00001, "PathTweenerStart"),
            (0.00001, "Cullbone.AnimObjectA"),
            (0.5, "PathTweenerEnd"),
            (0.6667, "Play01"),
            (1.6333, "UnCullbone.AnimObjectA"),
        ]
        .into_iter()
        .map(|(t, text)| annotation(t, text.to_string()))
        .collect();
        assert!(inject_into(&mut anns, "AnimObjectPipboyCharGen", 12.0));
        let events = collect_events(&anns);
        let times: Vec<f32> = events.iter().map(|(t, _)| *t).collect();
        assert!(times.windows(2).all(|w| w[0] <= w[1]), "{events:?}");
        let at = |text: &str| events.iter().find(|(_, t)| t == text).map(|(t, _)| *t).unwrap();
        assert!(at("AnimObjLoad.AnimObjectPipboyCharGen") < at("AnimObjDraw.AnimObjectPipboyCharGen"));
        assert!(at("AnimObjDraw.AnimObjectPipboyCharGen") < at("UnCullbone.AnimObjectA"));
        assert!((at("AnimObjUnequip") - (12.0 - UNEQUIP_BEFORE_END)).abs() < 1e-4);

        assert!(!inject_into(&mut anns, "AnimObjectPipboyCharGen", 12.0));
        assert_eq!(anns.len(), 8);
    }
}
