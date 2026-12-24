//! FO76's Liberator graph answers `Reload` with a state that plays the skeleton's reference pose,
//! raises `reloadComplete` and leaves at once. FO4 shows that bind pose (blades out, legs curled)
//! for the whole blend and holds it until the next shot, so the state plays the looping idle instead.

use std::path::{Path, PathBuf};

use havok_native::hkx::types::HkxValue;
use havok_native::hkx::{HkxFile, HkxObject, read_packfile};

use crate::fixups::{FixupError, FixupReport};
use crate::hkx_post::normalize_weapon_behavior_contracts::walk_behavior_dirs;
use crate::hkx_post::postprocess_scan::{contains_ascii_case_insensitive, count_par, mesh_roots_for_mod_path};

const RELOAD_EVENT: &str = "Reload";
const IDLE_CLIP: &str = "Idle";
const REFERENCE_POSE: &str = "hkbReferencePoseGenerator";

pub fn replace_reload_reference_pose_in_mod_path(mod_path: &Path) -> Result<FixupReport, FixupError> {
    let mut paths = Vec::new();
    for meshes_root in mesh_roots_for_mod_path(mod_path) {
        walk_behavior_dirs(&meshes_root, &mut |dir| paths.extend(hkx_files(dir)));
    }
    let changed = count_par(&paths, |path| replace_reload_reference_pose_file(path).unwrap_or(false));
    Ok(FixupReport {
        records_changed: changed,
        ..FixupReport::empty()
    })
}

fn replace_reload_reference_pose_file(path: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let data = source_vfs::read(path)?;
    if !contains_ascii_case_insensitive(&data, REFERENCE_POSE.as_bytes())
        || !contains_ascii_case_insensitive(&data, RELOAD_EVENT.as_bytes())
    {
        return Ok(false);
    }
    let mut behavior = read_packfile(&data)?;
    if !replace_reload_reference_pose(&mut behavior) {
        return Ok(false);
    }
    std::fs::write(path, behavior.save())?;
    Ok(true)
}

fn replace_reload_reference_pose(behavior: &mut HkxFile) -> bool {
    let objects = behavior.objects();
    let (Some(reload), Some(idle)) = (event_index(objects, RELOAD_EVENT), unique_clip(objects, IDLE_CLIP)) else {
        return false;
    };
    let states: Vec<usize> = objects
        .iter()
        .filter(|object| object.class_name == "hkbStateMachine")
        .flat_map(|machine| reload_states(objects, machine, reload))
        .filter(|&state| {
            pointer(&objects[state], "generator")
                .and_then(|generator| objects.get(generator))
                .is_some_and(|generator| generator.class_name == REFERENCE_POSE)
        })
        .collect();
    for &state in &states {
        if let Some(member) = behavior.objects_mut()[state].members.iter_mut().find(|member| member.name == "generator") {
            member.value = HkxValue::Pointer(Some(idle));
        }
    }
    !states.is_empty()
}

fn reload_states(objects: &[HkxObject], machine: &HkxObject, reload: i64) -> Vec<usize> {
    let targets: Vec<i64> = pointer(machine, "wildcardTransitions")
        .and_then(|wildcards| objects.get(wildcards))
        .and_then(|wildcards| array(wildcards, "transitions"))
        .into_iter()
        .flatten()
        .filter(|transition| inline_integer(transition, "eventId") == Some(reload))
        .filter_map(|transition| inline_integer(transition, "toStateId"))
        .collect();
    array(machine, "states")
        .into_iter()
        .flatten()
        .filter_map(|state| match state {
            HkxValue::Pointer(Some(index)) => Some(*index),
            _ => None,
        })
        .filter(|&state| {
            objects
                .get(state)
                .and_then(|info| integer_member(info, "stateId"))
                .is_some_and(|id| targets.contains(&id))
        })
        .collect()
}

fn event_index(objects: &[HkxObject], expected: &str) -> Option<i64> {
    let strings = objects.iter().find(|object| object.class_name == "hkbBehaviorGraphStringData")?;
    array(strings, "eventNames")?
        .iter()
        .position(|event| matches!(event, HkxValue::String { value, is_null: false } if value.eq_ignore_ascii_case(expected)))
        .map(|index| index as i64)
}

fn unique_clip(objects: &[HkxObject], expected: &str) -> Option<usize> {
    let mut clips = objects.iter().enumerate().filter(|(_, object)| {
        object.class_name == "hkbClipGenerator"
            && member(object, "name").is_some_and(|name| {
                matches!(name, HkxValue::String { value, is_null: false } if value.eq_ignore_ascii_case(expected))
            })
    });
    let (index, _) = clips.next()?;
    clips.next().is_none().then_some(index)
}

fn member<'a>(object: &'a HkxObject, name: &str) -> Option<&'a HkxValue> {
    object.members.iter().find(|member| member.name == name).map(|member| &member.value)
}

fn pointer(object: &HkxObject, name: &str) -> Option<usize> {
    match member(object, name)? {
        HkxValue::Pointer(index) => *index,
        _ => None,
    }
}

fn array<'a>(object: &'a HkxObject, name: &str) -> Option<&'a Vec<HkxValue>> {
    match member(object, name)? {
        HkxValue::Array(values) => Some(values),
        _ => None,
    }
}

fn integer_member(object: &HkxObject, name: &str) -> Option<i64> {
    member(object, name).and_then(integer)
}

fn inline_integer(value: &HkxValue, name: &str) -> Option<i64> {
    value
        .as_object_members()?
        .iter()
        .find(|member| member.name == name)
        .and_then(|member| integer(&member.value))
}

fn integer(value: &HkxValue) -> Option<i64> {
    match value {
        HkxValue::I8(value) => Some(i64::from(*value)),
        HkxValue::U8(value) => Some(i64::from(*value)),
        HkxValue::I16(value) => Some(i64::from(*value)),
        HkxValue::U16(value) => Some(i64::from(*value)),
        HkxValue::I32(value) => Some(i64::from(*value)),
        HkxValue::U32(value) => Some(i64::from(*value)),
        HkxValue::I64(value) => Some(*value),
        HkxValue::U64(value) => i64::try_from(*value).ok(),
        _ => None,
    }
}

fn hkx_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            source_vfs::is_file(path)
                && path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("hkx"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use havok_native::hkx::HkxMember;

    const IDLE: usize = 1;
    const RELOAD_POSE: usize = 2;
    const RELOAD_STATE: usize = 3;
    const IN_AIR_STATE: usize = 4;

    fn member(name: &str, value: HkxValue) -> HkxMember {
        HkxMember {
            name: name.to_string(),
            value,
        }
    }

    fn string(value: &str) -> HkxValue {
        HkxValue::String {
            value: value.to_string(),
            is_null: false,
        }
    }

    fn object(index: usize, class_name: &str, members: Vec<HkxMember>) -> HkxObject {
        HkxObject {
            name: Some(format!("#{:04}", index + 1)),
            offset: index,
            signature: 0,
            class_name: class_name.to_string(),
            members,
        }
    }

    fn state(index: usize, id: i32, generator: usize) -> HkxObject {
        object(
            index,
            "hkbStateMachineStateInfo",
            vec![
                member("generator", HkxValue::Pointer(Some(generator))),
                member("stateId", HkxValue::I32(id)),
            ],
        )
    }

    // A Reload wildcard into a reference-pose state, beside a reference pose that other events reach.
    fn behavior_fixture() -> HkxFile {
        let transition = |event: i32, to: i32| {
            HkxValue::Object(vec![member("eventId", HkxValue::I32(event)), member("toStateId", HkxValue::I32(to))])
        };
        HkxFile::from_tagxml(
            11,
            "hk_2014.1.0-r1",
            vec![
                object(
                    0,
                    "hkbBehaviorGraphStringData",
                    vec![member("eventNames", HkxValue::Array(vec![string("InAirStart"), string("Reload")]))],
                ),
                object(IDLE, "hkbClipGenerator", vec![member("name", string("Idle"))]),
                object(RELOAD_POSE, REFERENCE_POSE, vec![member("name", string("Reload_Pose_Generator"))]),
                state(RELOAD_STATE, 68, RELOAD_POSE),
                state(IN_AIR_STATE, 1, RELOAD_POSE),
                object(
                    5,
                    "hkbStateMachineTransitionInfoArray",
                    vec![member("transitions", HkxValue::Array(vec![transition(0, 1), transition(1, 68)]))],
                ),
                object(
                    6,
                    "hkbStateMachine",
                    vec![
                        member("wildcardTransitions", HkxValue::Pointer(Some(5))),
                        member(
                            "states",
                            HkxValue::Array(vec![
                                HkxValue::Pointer(Some(RELOAD_STATE)),
                                HkxValue::Pointer(Some(IN_AIR_STATE)),
                            ]),
                        ),
                    ],
                ),
            ],
        )
    }

    fn generator(behavior: &HkxFile, state: usize) -> Option<usize> {
        pointer(&behavior.objects()[state], "generator")
    }

    #[test]
    fn reload_state_plays_idle_and_other_reference_poses_stay() {
        let mut behavior = behavior_fixture();

        assert!(replace_reload_reference_pose(&mut behavior));
        assert_eq!(generator(&behavior, RELOAD_STATE), Some(IDLE));
        assert_eq!(generator(&behavior, IN_AIR_STATE), Some(RELOAD_POSE));
        assert!(!replace_reload_reference_pose(&mut behavior));
    }
}
