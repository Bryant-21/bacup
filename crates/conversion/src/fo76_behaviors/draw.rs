use conv_core::error::ConversionError;
use super::*;

const THIRD_PERSON: &str = "actors/character/behaviors/gunbehavior.hkx";
const THIRD_PERSON_MELEE: &str = "actors/character/behaviors/meleebehavior.hkx";
const FIRST_PERSON: &str = "actors/character/_1stperson/behaviors/gunbehavior.hkx";

fn member<'a>(object: &'a HkxValue, name: &str) -> Option<&'a HkxValue> {
    object
        .as_object_members()?
        .iter()
        .find(|m| m.name == name)
        .map(|m| &m.value)
}

fn event_name<'a>(id: Option<&HkxValue>, names: &'a [HkxValue]) -> Option<&'a str> {
    let index = number(id?)?;
    (index >= 0.0)
        .then(|| names.get(index as usize).and_then(text))
        .flatten()
}

fn attack(transition: &HkxValue, names: &[HkxValue]) -> bool {
    matches!(
        event_name(member(transition, "eventId"), names),
        Some(
            "attackStart"
                | "attackStartAuto"
                | "attackStartAutoCharge"
                | "attackStartChargingHold"
                | "attackStartPreChageHold"
        )
    )
}

/// FO4's weapon graph ignores these while a weapon is put away.
fn ignored_by_a_holster(transition: &HkxValue, names: &[HkxValue]) -> bool {
    matches!(
        event_name(member(transition, "eventId"), names),
        Some("idleStopInstant" | "blockStart" | "meleeAttackGun" | "meleeAttackBayonet" | "sneakVault")
    )
}

fn named(file: &HkxFile, class: &str, name: &str) -> Result<usize, ConversionError> {
    file.objects()
        .iter()
        .position(|o| o.class_name == class && string(o, "name") == name)
        .ok_or_else(|| ConversionError::Missing(format!("FO76 gun draw: missing {class} {name}")))
}

fn remove_exit_sheathe(file: &mut HkxFile, state: usize, events: &[HkxValue]) -> usize {
    let Some(index) = pointer(&file.objects()[state], "exitNotifyEvents") else {
        return 0;
    };
    let mut notifications = array(&file.objects()[index], "events");
    let before = notifications.len();
    // The timed holster trigger already hides the old weapon; an exit event can hide its replacement.
    notifications.retain(|event| event_name(member(event, "id"), events) != Some("weaponSheathe"));
    let removed = before - notifications.len();
    if removed != 0 {
        set(&mut file.objects_mut()[index], "events", HkxValue::Array(notifications));
    }
    removed
}

/// FO4 finishes a weapon swap only once the running graph reports `bEquipOk`. Its own weapon graphs do, FO76's third-person
/// ones do not: the next weapon was held and assembled as the converted one before it. Only for FO4's roots: FO76's start
/// at ready, and a report would clear that as its graph ends.
pub(super) fn report_equip_ready(file: &mut HkxFile, source_graph: &str) -> Result<bool, ConversionError> {
    let path = clean(source_graph);
    if path != THIRD_PERSON && path != THIRD_PERSON_MELEE {
        return Ok(false);
    }
    let missing = |what: &str| ConversionError::Missing(format!("equip ready: missing {what}"));
    let first = |class: &str| file.objects().iter().find(|o| o.class_name == class).ok_or_else(|| missing(class));
    if array(first("hkbBehaviorGraphStringData")?, "variableNames").iter().any(|n| text(n) == Some("bEquipOk")) {
        return Ok(false);
    }
    let root = pointer(first("hkbBehaviorGraph")?, "rootGenerator").ok_or_else(|| missing("root"))?;
    let bool_type = array(first("hkbBehaviorGraphData")?, "variableInfos")
        .iter()
        .position(|info| member(info, "type").and_then(number) == Some(0.0))
        .ok_or_else(|| missing("bool variable"))?;
    let mut modifier = first("BSIsActiveModifier")?.clone();
    let mut wrapper = first("hkbModifierGenerator")?.clone();
    let mut bindings = first("hkbVariableBindingSet")?.clone();
    let mut binding = array(&bindings, "bindings").into_iter().next().ok_or_else(|| missing("binding"))?;

    let ready = add_variable(file, "bEquipOk", bool_type, 0)?;
    for field in binding.as_object_members_mut().ok_or_else(|| missing("binding fields"))? {
        match field.name.as_str() {
            "memberPath" => field.value = HkxValue::String { value: "bIsActive0".into(), is_null: false },
            "variableIndex" => field.value = HkxValue::I32(ready as i32),
            "bitIndex" => field.value = HkxValue::I8(-1),
            "bindingType" => field.value = HkxValue::I8(0),
            _ => {}
        }
    }
    set(&mut bindings, "bindings", HkxValue::Array(vec![binding]));
    set(&mut bindings, "indexOfBindingToEnable", HkxValue::I32(-1));
    let bindings = add(file, bindings);
    for field in &mut modifier.members {
        if let HkxValue::Bool(on) = &mut field.value {
            *on = field.name == "enable";
        }
    }
    set_string(&mut modifier, "name", "B21_EquipReady");
    set(&mut modifier, "variableBindingSet", HkxValue::Pointer(Some(bindings)));
    let modifier = add(file, modifier);
    set_string(&mut wrapper, "name", "B21_EquipReadyRoot");
    set(&mut wrapper, "variableBindingSet", HkxValue::Pointer(None));
    set(&mut wrapper, "modifier", HkxValue::Pointer(Some(modifier)));
    set(&mut wrapper, "generator", HkxValue::Pointer(Some(root)));
    let wrapper = add(file, wrapper);
    for object in file.objects_mut() {
        if object.class_name == "hkbBehaviorGraph" {
            set(object, "rootGenerator", HkxValue::Pointer(Some(wrapper)));
        }
    }
    Ok(true)
}

/// FO4's own weapon graphs raise `weaponDraw` each time they come back to the drawn weapon. Without it, an actor whose draw
/// or holster was cut short stays in that change for good: no other weapon, no way out of power armor.
pub(super) fn draw_on_ready(file: &mut HkxFile, source_graph: &str) -> Result<bool, ConversionError> {
    if clean(source_graph) != THIRD_PERSON {
        return Ok(false);
    }
    let missing = |what: &str| ConversionError::Missing(format!("draw on ready: missing {what}"));
    let strings = file.objects().iter().find(|o| o.class_name == "hkbBehaviorGraphStringData");
    let events = array(strings.ok_or_else(|| missing("graph strings"))?, "eventNames");
    let draw = events.iter().position(|e| text(e) == Some("weaponDraw")).ok_or_else(|| missing("weaponDraw"))?;
    let machine = named(file, "hkbStateMachine", "INCLUDE_IN_QUERY_ActionStateMachine")?;
    let state = pointers(&file.objects()[machine], "states")
        .into_iter()
        .find(|i| string(&file.objects()[*i], "name") == "Idle")
        .ok_or_else(|| missing("Idle"))?;
    let entered = pointer(&file.objects()[state], "enterNotifyEvents").ok_or_else(|| missing("ready events"))?;
    let mut notifications = array(&file.objects()[entered], "events");
    if notifications.iter().any(|e| event_name(member(e, "id"), &events) == Some("weaponDraw")) {
        return Ok(false);
    }
    let mut event = notifications.first().cloned().ok_or_else(|| missing("ready event"))?;
    for field in event.as_object_members_mut().ok_or_else(|| missing("event fields"))? {
        match field.name.as_str() {
            "id" => field.value = HkxValue::I32(draw as i32),
            "payload" => field.value = HkxValue::Pointer(None),
            _ => {}
        }
    }
    notifications.push(event);
    set(&mut file.objects_mut()[entered], "events", HkxValue::Array(notifications));
    Ok(true)
}

pub(super) fn repair(file: &mut HkxFile, source_graph: &str) -> Result<usize, ConversionError> {
    let path = clean(source_graph);
    if path != FIRST_PERSON && path != THIRD_PERSON && path != THIRD_PERSON_MELEE {
        return Ok(0);
    }
    let strings = file
        .objects()
        .iter()
        .find(|o| o.class_name == "hkbBehaviorGraphStringData")
        .ok_or(ConversionError::Missing("FO76 gun draw: missing graph strings".into()))?;
    let events = array(strings, "eventNames");
    let variables = array(strings, "variableNames");
    let mut changed = 0;
    if path == THIRD_PERSON_MELEE {
        let unequip = named(file, "hkbStateMachineStateInfo", "Unequip")?;
        return Ok(remove_exit_sheathe(file, unequip, &events));
    }
    if path == FIRST_PERSON {
        // FO4 queues an attack after drawing; FO76's global draw interrupts consume it as a shot.
        for object in file.objects_mut() {
            if object.class_name != "hkbStateMachineTransitionInfoArray" {
                continue;
            }
            let mut transitions = array(object, "transitions");
            let before = transitions.len();
            transitions.retain(|t| {
                let enter = member(t, "initiateInterval").and_then(|i| member(i, "enterEventId"));
                !(attack(t, &events) && event_name(enter, &events) == Some("initiateDrawStart"))
            });
            if before != transitions.len() {
                changed += before - transitions.len();
                set(object, "transitions", HkxValue::Array(transitions));
            }
        }
        return Ok(changed);
    }

    let machine = named(
        file,
        "hkbStateMachine",
        "INCLUDE_IN_QUERY_ActionStateMachine",
    )?;
    let states = pointers(&file.objects()[machine], "states");
    let state = |name| {
        states
            .iter()
            .copied()
            .find(|i| string(&file.objects()[*i], "name") == name)
            .ok_or_else(|| ConversionError::Missing(format!("FO76 gun draw: missing {name} state")))
    };
    let equip = state("Equip")?;
    let unequip = state("Unequip")?;
    changed += remove_exit_sheathe(file, unequip, &events);
    let state_id = |index| {
        value(&file.objects()[index], "stateId")
            .and_then(number)
            .map(|id| id as i32)
            .ok_or(ConversionError::Missing("FO76 gun draw: missing state ID".into()))
    };
    let binding = pointer(&file.objects()[machine], "variableBindingSet")
        .ok_or(ConversionError::Missing("FO76 gun draw: missing action state binding".into()))?;
    let variable = array(&file.objects()[binding], "bindings")
        .iter()
        .find(|b| {
            member(b, "memberPath").and_then(text) == Some("currentStateId")
                && member(b, "bindingType").and_then(number) == Some(0.0)
        })
        .and_then(|b| event_name(member(b, "variableIndex"), &variables))
        .ok_or(ConversionError::Missing("FO76 gun draw: missing currentStateId variable".into()))?;
    let holster_gate = format!("({variable} != {})", state_id(unequip)?);
    let attack_gate = format!("({variable} != {}) && {holster_gate}", state_id(equip)?);
    let local = pointer(&file.objects()[equip], "transitions")
        .ok_or(ConversionError::Missing("FO76 gun draw: missing Equip transitions".into()))?;
    let mut transitions = array(&file.objects()[local], "transitions");
    let before = transitions.len();
    transitions.retain(|t| !attack(t, &events));
    changed += before - transitions.len();
    if changed != 0 {
        set(
            &mut file.objects_mut()[local],
            "transitions",
            HkxValue::Array(transitions),
        );
    }

    let wildcard = pointer(&file.objects()[machine], "wildcardTransitions")
        .ok_or(ConversionError::Missing("FO76 gun draw: missing action wildcards".into()))?;
    let mut transitions = array(&file.objects()[wildcard], "transitions");
    let template = file
        .objects()
        .iter()
        .find(|o| o.class_name == "hkbExpressionCondition")
        .cloned()
        .ok_or(ConversionError::Missing("FO76 gun draw: missing expression template".into()))?;
    let mut conditions = BTreeMap::new();
    let mut guarded = 0;
    for transition in &mut transitions {
        let gate = if attack(transition, &events) {
            &attack_gate
        } else if ignored_by_a_holster(transition, &events) {
            &holster_gate
        } else {
            continue;
        };
        let condition = transition
            .as_object_members_mut()
            .and_then(|fields| fields.iter_mut().find(|m| m.name == "condition"))
            .ok_or(ConversionError::Missing("FO76 gun draw: missing wildcard condition".into()))?;
        let HkxValue::Pointer(original) = condition.value else {
            return Err(ConversionError::InvalidData("FO76 gun draw: invalid wildcard condition".into()));
        };
        let expression = if let Some(index) = original {
            let object = &file.objects()[index];
            if object.class_name != "hkbExpressionCondition" {
                return Err(ConversionError::InvalidData("FO76 gun draw: unexpected wildcard condition class".into()));
            }
            string(object, "expression")
        } else {
            String::new()
        };
        if expression.ends_with(gate.as_str()) {
            continue;
        }
        let replacement = *conditions.entry((original, gate)).or_insert_with(|| {
            let mut object = template.clone();
            let expression = if original.is_some() {
                format!("({expression}) && {gate}")
            } else {
                gate.clone()
            };
            set_string(&mut object, "expression", &expression);
            add(file, object)
        });
        condition.value = HkxValue::Pointer(Some(replacement));
        guarded += 1;
    }
    if guarded != 0 {
        set(
            &mut file.objects_mut()[wildcard],
            "transitions",
            HkxValue::Array(transitions),
        );
    }
    Ok(changed + guarded)
}

#[cfg(test)]
#[path = "draw_tests.rs"]
mod tests;
