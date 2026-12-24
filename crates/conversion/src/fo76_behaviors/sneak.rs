use conv_core::error::ConversionError;
use super::*;

const FO76_SYNC: &str = "iSyncReadyRelaxSneak";
const FO4_SNEAK: &str = "iIsInSneak";
const SNEAK_STATE: &str = "SneakState";
const START_STATE_MODE_DEFAULT: i32 = 0;
const START_STATE_MODE_SYNC: i32 = 1;
const FO76_SNEAK_ID: usize = 2;
const FO4_SNEAK_ID: i32 = 1;

fn renumbered(value: &HkxValue, n: i32) -> HkxValue {
    match value {
        HkxValue::I8(_) => HkxValue::I8(n as i8),
        HkxValue::U8(_) => HkxValue::U8(n as u8),
        HkxValue::I16(_) => HkxValue::I16(n as i16),
        HkxValue::U16(_) => HkxValue::U16(n as u16),
        HkxValue::U32(_) => HkxValue::U32(n as u32),
        _ => HkxValue::I32(n),
    }
}

fn int(object: &HkxObject, name: &str) -> Option<i32> {
    value(object, name).and_then(number).map(|n| n as i32)
}

fn swap_id(value: &mut HkxValue, a: i32, b: i32) {
    match number(value).map(|n| n as i32) {
        Some(id) if id == a => *value = renumbered(value, b),
        Some(id) if id == b => *value = renumbered(value, a),
        _ => {}
    }
}

fn swap_member(object: &mut HkxObject, name: &str, a: i32, b: i32) {
    if let Some(member) = object.members.iter_mut().find(|m| m.name == name) {
        swap_id(&mut member.value, a, b);
    }
}

/// FO76's engine writes `iSyncReadyRelaxSneak`; FO4's never does. A state machine that starts in SYNC mode on it restores the state it last
/// wrote, so a first-person stance change brings the 3P graph back crouched or standing. FO4's graphs bind `startStateId` to `iIsInSneak` (stand 0,
/// sneak 1), so the sneak state is renumbered to 1 and `nohandikrelaxedgunwrappingbehavior`, which reads the variable, swaps its Relaxed and Sneak branches.
pub(super) fn repair(file: &mut HkxFile) -> Result<usize, ConversionError> {
    let Some(strings) = file
        .objects()
        .iter()
        .find(|o| o.class_name == "hkbBehaviorGraphStringData")
    else {
        return Ok(0);
    };
    let variables = array(strings, "variableNames");
    let position = |name| variables.iter().position(|v| text(v) == Some(name));
    let Some(sync) = position(FO76_SYNC) else {
        return Ok(0);
    };
    let readers = swap_sync_readers(file, sync);
    let machines: Vec<_> = file
        .objects()
        .iter()
        .enumerate()
        .filter(|(_, o)| {
            o.class_name == "hkbStateMachine"
                && int(o, "syncVariableIndex") == Some(sync as i32)
                && int(o, "startStateMode") == Some(START_STATE_MODE_SYNC)
        })
        .map(|(i, _)| i)
        .collect();
    if machines.is_empty() {
        return Ok(readers);
    }
    let sneak_variable =
        position(FO4_SNEAK).ok_or(ConversionError::InvalidData("FO76 sneak sync: graph does not declare iIsInSneak".into()))?;
    let template = file
        .objects()
        .iter()
        .find(|o| o.class_name == "hkbVariableBindingSet" && !array(o, "bindings").is_empty())
        .cloned()
        .ok_or(ConversionError::InvalidData("FO76 sneak sync: no binding set to template from".into()))?;

    for &machine in &machines {
        let states = pointers(&file.objects()[machine], "states");
        let sneak_state = states
            .iter()
            .copied()
            .find(|&i| string(&file.objects()[i], "name") == SNEAK_STATE)
            .ok_or(ConversionError::InvalidData("FO76 sneak sync: machine has no SneakState".into()))?;
        let old_id =
            int(&file.objects()[sneak_state], "stateId").ok_or(ConversionError::InvalidData("FO76 sneak sync: bad stateId".into()))?;
        let new_id = FO4_SNEAK_ID;

        let mut transition_arrays: Vec<_> = states
            .iter()
            .filter_map(|&i| pointer(&file.objects()[i], "transitions"))
            .collect();
        transition_arrays.extend(pointer(&file.objects()[machine], "wildcardTransitions"));
        for &state in &states {
            swap_member(&mut file.objects_mut()[state], "stateId", old_id, new_id);
        }
        for index in transition_arrays {
            let object = &mut file.objects_mut()[index];
            let mut transitions = array(object, "transitions");
            for transition in &mut transitions {
                if let Some(to) = transition
                    .as_object_members_mut()
                    .and_then(|m| m.iter_mut().find(|m| m.name == "toStateId"))
                {
                    swap_id(&mut to.value, old_id, new_id);
                }
            }
            set(object, "transitions", HkxValue::Array(transitions));
        }

        let object = &mut file.objects_mut()[machine];
        swap_member(object, "startStateId", old_id, new_id);
        swap_member(object, "wrapAroundStateId", old_id, new_id);
        let mode = value(object, "startStateMode")
            .cloned()
            .unwrap_or(HkxValue::I8(0));
        set(
            object,
            "startStateMode",
            renumbered(&mode, START_STATE_MODE_DEFAULT),
        );

        let mut binding = array(&template, "bindings").swap_remove(0);
        let fields = binding
            .as_object_members_mut()
            .ok_or(ConversionError::InvalidData("FO76 sneak sync: bad binding template".into()))?;
        for field in fields.iter_mut() {
            match field.name.as_str() {
                "memberPath" => {
                    field.value = HkxValue::String {
                        value: "startStateId".into(),
                        is_null: false,
                    }
                }
                "variableIndex" => field.value = renumbered(&field.value, sneak_variable as i32),
                "bitIndex" => field.value = renumbered(&field.value, -1),
                "bindingType" => field.value = renumbered(&field.value, 0),
                _ => {}
            }
        }
        match pointer(&file.objects()[machine], "variableBindingSet") {
            Some(existing) => {
                let set_object = &mut file.objects_mut()[existing];
                let mut bindings = array(set_object, "bindings");
                bindings.push(binding);
                set(set_object, "bindings", HkxValue::Array(bindings));
            }
            None => {
                let mut set_object = template.clone();
                set(&mut set_object, "bindings", HkxValue::Array(vec![binding]));
                let no_enable = renumbered(
                    value(&set_object, "indexOfBindingToEnable").unwrap_or(&HkxValue::I32(0)),
                    -1,
                );
                set(&mut set_object, "indexOfBindingToEnable", no_enable);
                let index = add(file, set_object);
                set(
                    &mut file.objects_mut()[machine],
                    "variableBindingSet",
                    HkxValue::Pointer(Some(index)),
                );
            }
        }
    }
    Ok(readers + machines.len())
}

fn swap_sync_readers(file: &mut HkxFile, sync: usize) -> usize {
    let selects_by_sync = |set: &HkxObject| {
        array(set, "bindings").iter().any(|binding| {
            binding.as_object_members().is_some_and(|fields| {
                let field = |name: &str| fields.iter().find(|m| m.name == name).map(|m| &m.value);
                field("memberPath").and_then(text) == Some("selectedGeneratorIndex")
                    && field("bindingType").and_then(number) == Some(0.0)
                    && field("variableIndex").and_then(number) == Some(sync as f32)
            })
        })
    };
    let readers: Vec<_> = file
        .objects()
        .iter()
        .enumerate()
        .filter(|(_, o)| {
            o.class_name == "hkbManualSelectorGenerator"
                && array(o, "generators").len() > FO76_SNEAK_ID
                && pointer(o, "variableBindingSet").is_some_and(|set| selects_by_sync(&file.objects()[set]))
        })
        .map(|(i, _)| i)
        .collect();
    for &reader in &readers {
        let object = &mut file.objects_mut()[reader];
        let mut generators = array(object, "generators");
        generators.swap(FO76_SNEAK_ID, FO4_SNEAK_ID as usize);
        set(object, "generators", HkxValue::Array(generators));
    }
    readers.len()
}

#[cfg(test)]
#[path = "sneak_tests.rs"]
mod tests;
