//! Gives a converted root behavior graph the run half of FO4's gait thresholds. FO4 buckets `Speed` into a gait against the root
//! graph's `fSpeedWalk` and `fSpeedRun`; the recompiled root gets `fSpeedWalk` from merged child graphs, but `fSpeedRun` exists only
//! in the sibling `raiderrootbehavior.hkx`. Root graphs only. This does not make an actor run whose `Speed` never passes `fSpeedWalk`.

use conv_core::error::ConversionError;
use std::path::Path;

use havok_native::hkx::HkxFile;
use havok_native::hkx::read_packfile;

use crate::hkx_post::normalize_weapon_behavior_contracts::{
    member_array, pointer_member, push_array, push_string, set_word_value,
    string_array, walk_behavior_dirs,
};
use crate::hkx_post::postprocess_scan::mesh_roots_for_mod_path;
use crate::fixups::{FixupError, FixupReport};

const SPEED_WALK: &str = "fSpeedWalk";
const SPEED_RUN: &str = "fSpeedRun";
/// Root behavior graphs are the only ones vanilla gives the full pair to.
const ROOT_SUFFIX: &str = "rootbehavior.hkx";
/// Measured on the live FO4 player root, paired with the `fSpeedWalk` of 85 the converted graphs carry.
const RUN_THRESHOLD: f32 = 300.0;

pub fn declare_run_threshold_in_mod_path(mod_path: &Path) -> Result<FixupReport, FixupError> {
    let mut changed = 0u32;
    for meshes_root in mesh_roots_for_mod_path(mod_path) {
        walk_behavior_dirs(&meshes_root, &mut |behavior_dir| {
            let Ok(entries) = std::fs::read_dir(behavior_dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !source_vfs::is_file(&path) {
                    continue;
                }
                let is_root = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.to_ascii_lowercase().ends_with(ROOT_SUFFIX));
                if is_root && declare_in_file(&path).unwrap_or(false) {
                    changed += 1;
                }
            }
        });
    }
    Ok(FixupReport {
        records_changed: changed,
        ..FixupReport::empty()
    })
}

fn declare_in_file(path: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let mut hkx = read_packfile(&source_vfs::read(path)?)?;
    if !declare_run_threshold(&mut hkx).map_err(std::io::Error::other)? {
        return Ok(false);
    }
    std::fs::write(path, hkx.save())?;
    Ok(true)
}

/// Appends `fSpeedRun` to a root graph that declares `fSpeedWalk` without it, at the tail so variable indices stay valid, cloning
/// info and initial word from `fSpeedWalk`. A graph that declares neither is left alone: it is not threshold-driven.
fn declare_run_threshold(hkx: &mut HkxFile) -> Result<bool, ConversionError> {
    let data = hkx
        .objects()
        .iter()
        .position(|object| object.class_name == "hkbBehaviorGraphData")
        .ok_or_else(|| ConversionError::Missing("missing hkbBehaviorGraphData".to_string()))?;
    let strings = pointer_member(&hkx.objects()[data], "stringData")
        .ok_or_else(|| ConversionError::Missing("missing behavior stringData".to_string()))?;
    let initial_values = pointer_member(&hkx.objects()[data], "variableInitialValues")
        .ok_or_else(|| ConversionError::Missing("missing behavior variableInitialValues".to_string()))?;
    if strings >= hkx.objects().len() || initial_values >= hkx.objects().len() {
        return Err(ConversionError::InvalidData("behavior contract pointer is out of range".to_string()));
    }

    let names = string_array(&hkx.objects()[strings], "variableNames")?;
    let infos = member_array(&hkx.objects()[data], "variableInfos")?;
    let words = member_array(&hkx.objects()[initial_values], "wordVariableValues")?;
    if names.len() != infos.len() || names.len() != words.len() {
        return Err(ConversionError::InvalidData("behavior variable arrays are not aligned".to_string()));
    }

    if names
        .iter()
        .any(|name| name.eq_ignore_ascii_case(SPEED_RUN))
    {
        return Ok(false);
    }
    let Some(template) = names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(SPEED_WALK))
    else {
        return Ok(false);
    };

    let info = infos[template].clone();
    let mut word = words[template].clone();
    // A real variable stores its initial value as the float's bit pattern in the
    // word slot, so the threshold has to be bit-cast rather than rounded.
    set_word_value(&mut word, RUN_THRESHOLD.to_bits() as usize)?;

    let objects = hkx.objects_mut();
    push_string(
        &mut objects[strings],
        "variableNames",
        SPEED_RUN.to_string(),
    )?;
    push_array(&mut objects[data], "variableInfos", info)?;
    push_array(&mut objects[initial_values], "wordVariableValues", word)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkx_post::normalize_weapon_behavior_contracts::word_value;
    use havok_native::hkx::types::HkxValue;
    use havok_native::hkx::{HkxMember, HkxObject};

    /// `hkbVariableInfo::VariableType::VARIABLE_TYPE_REAL`.
    const VARIABLE_TYPE_REAL: i32 = 4;

    fn member(name: &str, value: HkxValue) -> HkxMember {
        HkxMember {
            name: name.to_string(),
            value,
        }
    }

    fn object(index: usize, class_name: &str, members: Vec<HkxMember>) -> HkxObject {
        HkxObject {
            name: Some(format!("#{index:04}")),
            offset: 0,
            signature: 0,
            class_name: class_name.to_string(),
            members,
        }
    }

    fn graph(names: &[&str]) -> HkxFile {
        let data = object(
            1,
            "hkbBehaviorGraphData",
            vec![
                member(
                    "variableInfos",
                    HkxValue::Array(
                        names
                            .iter()
                            .map(|_| {
                                HkxValue::Object(vec![member(
                                    "type",
                                    HkxValue::I32(VARIABLE_TYPE_REAL),
                                )])
                            })
                            .collect(),
                    ),
                ),
                member("stringData", HkxValue::Pointer(Some(1))),
                member("variableInitialValues", HkxValue::Pointer(Some(2))),
            ],
        );
        let string_data = object(
            2,
            "hkbBehaviorGraphStringData",
            vec![member(
                "variableNames",
                HkxValue::Array(
                    names
                        .iter()
                        .map(|name| HkxValue::String {
                            value: (*name).to_string(),
                            is_null: false,
                        })
                        .collect(),
                ),
            )],
        );
        let initial_values = object(
            3,
            "hkbVariableValueSet",
            vec![member(
                "wordVariableValues",
                HkxValue::Array(
                    names
                        .iter()
                        .map(|_| {
                            HkxValue::Object(vec![member(
                                "value",
                                HkxValue::I32(85.0f32.to_bits() as i32),
                            )])
                        })
                        .collect(),
                ),
            )],
        );
        HkxFile::from_tagxml(
            11,
            "hk_2014.1.0-r1",
            vec![data, string_data, initial_values],
        )
    }

    fn names_of(hkx: &HkxFile) -> Vec<String> {
        string_array(&hkx.objects()[1], "variableNames").unwrap()
    }

    #[test]
    fn walk_only_graph_gains_the_run_threshold_at_the_tail() {
        let mut hkx = graph(&["bIsSynced", SPEED_WALK, "Direction"]);
        assert!(declare_run_threshold(&mut hkx).unwrap());

        let names = names_of(&hkx);
        assert_eq!(names.len(), 4);
        assert_eq!(names[3], SPEED_RUN);
        assert_eq!(&names[..3], &["bIsSynced", SPEED_WALK, "Direction"]);

        let words = member_array(&hkx.objects()[2], "wordVariableValues").unwrap();
        let bits = word_value(&words[3]).unwrap() as u32;
        assert_eq!(f32::from_bits(bits), RUN_THRESHOLD);
    }
}
