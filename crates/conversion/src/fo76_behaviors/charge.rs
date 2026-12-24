use super::*;
use super::jump::event_id;

const FIRST_PERSON_GUNS: [&str; 2] = [
    "actors/character/_1stperson/behaviors/gunbehavior.hkx",
    "actors/powerarmor/_1stperson/behaviors/gunbehavior.hkx",
];

fn to_state_id(transition: &HkxValue) -> Option<i32> {
    transition
        .as_object_members()?
        .iter()
        .find(|member| member.name == "toStateId")
        .and_then(|member| number(&member.value))
        .map(|id| id as i32)
}

fn set_i32(transition: &mut HkxValue, name: &str, value: i32) {
    if let Some(member) = transition
        .as_object_members_mut()
        .and_then(|members| members.iter_mut().find(|member| member.name == name))
    {
        member.value = HkxValue::I32(value);
    }
}

/// FO4's IDLE tree re-presses a charging-hold gun with `attackStartChargingHold`; FO76's first-person fire states only take
/// `attckStartPreChargingHold`, so a press during the fire clip is dropped and its release returns to idle without a shot. Fire states
/// get FO4's arc back: the pre-charge arc's initiate interval, routed where the machine's idle state sends the press.
pub(super) fn repair(file: &mut HkxFile, source_graph: &str) -> usize {
    if !FIRST_PERSON_GUNS.contains(&clean(source_graph).as_str()) {
        return 0;
    }
    let Some(names) = file
        .objects()
        .iter()
        .find(|object| object.class_name == "hkbBehaviorGraphStringData")
        .map(|object| array(object, "eventNames"))
    else {
        return 0;
    };
    let position = |event| names.iter().position(|name| text(name) == Some(event));
    let (Some(pre), Some(hold)) = (
        position("attckStartPreChargingHold"),
        position("attackStartChargingHold"),
    ) else {
        return 0;
    };
    let machines: Vec<Vec<usize>> = file
        .objects()
        .iter()
        .filter(|object| object.class_name == "hkbStateMachine")
        .map(|machine| {
            pointers(machine, "states")
                .into_iter()
                .filter_map(|state| pointer(&file.objects()[state], "transitions"))
                .collect()
        })
        .collect();
    let mut changed = 0;
    for arrays in machines {
        let Some(target) = arrays
            .iter()
            .flat_map(|&index| array(&file.objects()[index], "transitions"))
            .find(|transition| event_id(transition) == Some(hold))
            .and_then(|transition| to_state_id(&transition))
        else {
            continue;
        };
        for index in arrays {
            let mut transitions = array(&file.objects()[index], "transitions");
            if transitions.iter().any(|transition| event_id(transition) == Some(hold)) {
                continue;
            }
            let restored: Vec<_> = transitions
                .iter()
                .filter(|transition| event_id(transition) == Some(pre))
                .cloned()
                .map(|mut transition| {
                    set_i32(&mut transition, "eventId", hold as i32);
                    set_i32(&mut transition, "toStateId", target);
                    transition
                })
                .collect();
            if restored.is_empty() {
                continue;
            }
            changed += restored.len();
            transitions.extend(restored);
            set(
                &mut file.objects_mut()[index],
                "transitions",
                HkxValue::Array(transitions),
            );
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(class: &str, members: Vec<(&str, HkxValue)>) -> HkxObject {
        HkxObject {
            name: None,
            offset: 0,
            signature: 0,
            class_name: class.into(),
            members: members
                .into_iter()
                .map(|(name, value)| HkxMember {
                    name: name.into(),
                    value,
                })
                .collect(),
        }
    }

    fn arc(event: i32, to: i32, flags: i32) -> HkxValue {
        HkxValue::Object(
            [("eventId", event), ("toStateId", to), ("flags", flags)]
                .into_iter()
                .map(|(name, value)| HkxMember {
                    name: name.into(),
                    value: HkxValue::I32(value),
                })
                .collect(),
        )
    }

    fn arcs(transitions: Vec<HkxValue>) -> HkxObject {
        object(
            "hkbStateMachineTransitionInfoArray",
            vec![("transitions", HkxValue::Array(transitions))],
        )
    }

    fn state(transitions: usize) -> HkxObject {
        object(
            "hkbStateMachineStateInfo",
            vec![("transitions", HkxValue::Pointer(Some(transitions)))],
        )
    }

    // Events: 0 attckStartPreChargingHold, 1 attackStartChargingHold. Idle state 0 sends the press to
    // ChargingHold (29), the fire state only has the pre-charge arc with its initiate interval (flags 2).
    fn graph() -> HkxFile {
        let names = ["attckStartPreChargingHold", "attackStartChargingHold"]
            .into_iter()
            .map(|name| HkxValue::String {
                value: name.into(),
                is_null: false,
            })
            .collect();
        HkxFile::from_tagxml(
            11,
            VERSION,
            vec![
                object(
                    "hkbBehaviorGraphStringData",
                    vec![("eventNames", HkxValue::Array(names))],
                ),
                object(
                    "hkbStateMachine",
                    vec![(
                        "states",
                        HkxValue::Array(vec![
                            HkxValue::Pointer(Some(2)),
                            HkxValue::Pointer(Some(3)),
                        ]),
                    )],
                ),
                state(4),
                state(5),
                arcs(vec![arc(1, 29, 0), arc(0, 37, 0)]),
                arcs(vec![arc(0, 37, 2)]),
            ],
        )
    }

    #[test]
    fn fire_state_takes_fo4_charging_hold_press() {
        let mut file = graph();
        assert_eq!(
            repair(&mut file, "Actors\\Character\\_1stPerson\\Behaviors\\GunBehavior.hkx"),
            1
        );
        assert_eq!(
            array(&file.objects()[4], "transitions"),
            vec![arc(1, 29, 0), arc(0, 37, 0)]
        );
        assert_eq!(
            array(&file.objects()[5], "transitions"),
            vec![arc(0, 37, 2), arc(1, 29, 2)]
        );
        assert_eq!(
            repair(&mut file, "actors/character/_1stperson/behaviors/gunbehavior.hkx"),
            0
        );
    }
}
