use super::*;

#[test]
fn leaving_unequip_cannot_hide_the_incoming_weapon() {
    let object = |class: &str, members: Vec<(&str, HkxValue)>| HkxObject {
        name: None,
        offset: 0,
        signature: 0,
        class_name: class.into(),
        members: members
            .into_iter()
            .map(|(name, value)| HkxMember { name: name.into(), value })
            .collect(),
    };
    let event = |id| HkxValue::Object(vec![HkxMember {
        name: "id".into(), value: HkxValue::I32(id),
    }]);
    let text = |name: &str| HkxValue::String { value: name.into(), is_null: false };
    let names: Vec<_> = ["weaponSheathe", "ReevaluateGraphState"].into_iter().map(text).collect();
    let mut file = HkxFile::from_tagxml(11, VERSION, vec![
        object("hkbStateMachineStateInfo", vec![
            ("exitNotifyEvents", HkxValue::Pointer(Some(1))),
            ("name", text("Unequip")),
            ("stateId", HkxValue::I32(26)),
        ]),
        object("hkbStateMachineEventPropertyArray", vec![
            ("events", HkxValue::Array(vec![event(0), event(1)])),
        ]),
        object("hkbClipTriggerArray", vec![
            ("triggers", HkxValue::Array(vec![event(0)])),
        ]),
        object("hkbBehaviorGraphStringData", vec![
            ("eventNames", HkxValue::Array(names.clone())),
            ("variableNames", HkxValue::Array(vec![text("iState")])),
        ]),
        object("hkbStateMachine", vec![
            ("name", text("INCLUDE_IN_QUERY_ActionStateMachine")),
            ("states", HkxValue::Array(vec![HkxValue::Pointer(Some(0)), HkxValue::Pointer(Some(5))])),
            ("variableBindingSet", HkxValue::Pointer(Some(6))),
            ("wildcardTransitions", HkxValue::Pointer(Some(7))),
        ]),
        object("hkbStateMachineStateInfo", vec![
            ("name", text("Equip")),
            ("stateId", HkxValue::I32(8)),
            ("transitions", HkxValue::Pointer(Some(8))),
        ]),
        object("hkbVariableBindingSet", vec![
            ("bindings", HkxValue::Array(vec![HkxValue::Object(vec![
                HkxMember { name: "memberPath".into(), value: text("currentStateId") },
                HkxMember { name: "bindingType".into(), value: HkxValue::I8(0) },
                HkxMember { name: "variableIndex".into(), value: HkxValue::I32(0) },
            ])])),
        ]),
        object("hkbStateMachineTransitionInfoArray", vec![("transitions", HkxValue::Array(vec![]))]),
        object("hkbStateMachineTransitionInfoArray", vec![("transitions", HkxValue::Array(vec![]))]),
        object("hkbExpressionCondition", vec![("expression", text("true"))]),
    ]);
    let timed_holster = array(&file.objects()[2], "triggers");

    assert_eq!(repair(&mut file, FIRST_PERSON).unwrap(), 0);
    assert_eq!(array(&file.objects()[1], "events"), vec![event(0), event(1)]);
    for graph in [THIRD_PERSON, THIRD_PERSON_MELEE] {
        let mut converted = file.clone();
        assert_eq!(repair(&mut converted, graph).unwrap(), 1);
        assert_eq!(array(&converted.objects()[1], "events"), vec![event(1)]);
        assert_eq!(array(&converted.objects()[2], "triggers"), timed_holster);
        assert_eq!(repair(&mut converted, graph).unwrap(), 0);

        set(&mut converted.objects_mut()[1], "events", HkxValue::Array(vec![event(0)]));
        assert_eq!(repair(&mut converted, graph).unwrap(), 1);
        assert!(array(&converted.objects()[1], "events").is_empty());
    }

    set(&mut file.objects_mut()[0], "exitNotifyEvents", HkxValue::Pointer(None));
    assert_eq!(remove_exit_sheathe(&mut file, 0, &names), 0);
}

#[test]
fn a_weapon_graph_reports_ready_for_the_next_weapon() {
    let members = |fields: Vec<(&str, HkxValue)>| -> Vec<HkxMember> {
        fields.into_iter().map(|(name, value)| HkxMember { name: name.into(), value }).collect()
    };
    let object = |class: &str, fields| HkxObject {
        name: None,
        offset: 0,
        signature: 0,
        class_name: class.into(),
        members: members(fields),
    };
    let text = |name: &str| HkxValue::String { value: name.into(), is_null: false };
    let list = |items| HkxValue::Array(items);
    let info = |kind| HkxValue::Object(members(vec![("type", HkxValue::I8(kind))]));
    let word = |n| HkxValue::Object(members(vec![("value", HkxValue::I32(n))]));
    let bind = |path: &str, variable, bit| {
        HkxValue::Object(members(vec![
            ("memberPath", text(path)),
            ("variableIndex", HkxValue::I32(variable)),
            ("bitIndex", HkxValue::I8(bit)),
            ("bindingType", HkxValue::I8(if bit < 0 { 0 } else { 1 })),
        ]))
    };
    let mut file = HkxFile::from_tagxml(11, VERSION, vec![
        object("hkbBehaviorGraph", vec![("rootGenerator", HkxValue::Pointer(Some(4))), ("data", HkxValue::Pointer(Some(1)))]),
        object("hkbBehaviorGraphData", vec![
            ("variableInfos", list(vec![info(3), info(0)])),
            ("variableInitialValues", HkxValue::Pointer(Some(3))),
            ("stringData", HkxValue::Pointer(Some(2))),
        ]),
        object("hkbBehaviorGraphStringData", vec![("variableNames", list(vec![text("iState"), text("IsNPC")]))]),
        object("hkbVariableValueSet", vec![("wordVariableValues", list(vec![word(4), word(1)]))]),
        object("hkbStateMachine", vec![("name", text("RootState"))]),
        object("hkbVariableBindingSet", vec![
            ("bindings", list(vec![bind("bInvertActive1", 0, 2), bind("enable", 1, -1)])),
            ("indexOfBindingToEnable", HkxValue::I32(1)),
        ]),
        object("BSIsActiveModifier", vec![
            ("variableBindingSet", HkxValue::Pointer(Some(5))),
            ("enable", HkxValue::Bool(false)),
            ("bIsActive0", HkxValue::Bool(false)),
            ("bInvertActive0", HkxValue::Bool(true)),
        ]),
        object("hkbModifierGenerator", vec![
            ("variableBindingSet", HkxValue::Pointer(Some(5))),
            ("modifier", HkxValue::Pointer(Some(6))),
            ("generator", HkxValue::Pointer(None)),
        ]),
    ]);

    assert!(!report_equip_ready(&mut file, FIRST_PERSON).unwrap());
    for graph in [THIRD_PERSON, THIRD_PERSON_MELEE] {
        let mut converted = file.clone();
        assert!(report_equip_ready(&mut converted, graph).unwrap());
        let objects = converted.objects();
        assert_eq!(array(&objects[2], "variableNames"), [text("iState"), text("IsNPC"), text("bEquipOk")]);
        assert_eq!(array(&objects[1], "variableInfos"), [info(3), info(0), info(0)]);
        assert_eq!(array(&objects[3], "wordVariableValues"), [word(4), word(1), word(0)]);
        let wrapper = &objects[pointer(&objects[0], "rootGenerator").unwrap()];
        assert_eq!(pointer(wrapper, "generator"), Some(4));
        assert_eq!(pointer(wrapper, "variableBindingSet"), None);
        let active = &objects[pointer(wrapper, "modifier").unwrap()];
        assert_eq!(value(active, "enable"), Some(&HkxValue::Bool(true)));
        assert_eq!(value(active, "bInvertActive0"), Some(&HkxValue::Bool(false)));
        let bindings = &objects[pointer(active, "variableBindingSet").unwrap()];
        assert_eq!(array(bindings, "bindings"), [bind("bIsActive0", 2, -1)]);
        assert_eq!(value(bindings, "indexOfBindingToEnable"), Some(&HkxValue::I32(-1)));
        assert!(!report_equip_ready(&mut converted, graph).unwrap());
    }
}

fn object(class: &str, members: Vec<(&str, HkxValue)>) -> HkxObject {
    HkxObject { name: None, offset: 0, signature: 0, class_name: class.into(), members: fields(members) }
}

fn fields(members: Vec<(&str, HkxValue)>) -> Vec<HkxMember> {
    members.into_iter().map(|(name, value)| HkxMember { name: name.into(), value }).collect()
}

fn words(names: &[&str]) -> HkxValue {
    HkxValue::Array(names.iter().map(|n| HkxValue::String { value: (*n).into(), is_null: false }).collect())
}

fn word(name: &str) -> HkxValue {
    HkxValue::String { value: name.into(), is_null: false }
}

#[test]
fn coming_back_to_the_ready_weapon_shows_it_again() {
    let event = |id| HkxValue::Object(fields(vec![("id", HkxValue::I32(id)), ("payload", HkxValue::Pointer(None))]));
    let mut file = HkxFile::from_tagxml(11, VERSION, vec![
        object("hkbBehaviorGraphStringData", vec![("eventNames", words(&["DefaultStateEnter", "weaponDraw"]))]),
        object("hkbStateMachine", vec![
            ("name", word("INCLUDE_IN_QUERY_ActionStateMachine")),
            ("states", HkxValue::Array(vec![HkxValue::Pointer(Some(2))])),
        ]),
        object("hkbStateMachineStateInfo", vec![("name", word("Idle")), ("enterNotifyEvents", HkxValue::Pointer(Some(3)))]),
        object("hkbStateMachineEventPropertyArray", vec![("events", HkxValue::Array(vec![event(0)]))]),
    ]);
    assert!(!draw_on_ready(&mut file, FIRST_PERSON).unwrap());
    assert!(draw_on_ready(&mut file, THIRD_PERSON).unwrap());
    assert_eq!(array(&file.objects()[3], "events"), [event(0), event(1)]);
    assert!(!draw_on_ready(&mut file, THIRD_PERSON).unwrap());
}

#[test]
fn only_a_stagger_cuts_a_holster_short() {
    let events = ["idleStopInstant", "blockStart", "meleeAttackGun", "attackStart", "staggerBackSmall", "Unequip"];
    let transition = |id: usize| HkxValue::Object(fields(vec![
        ("eventId", HkxValue::I32(id as i32)),
        ("condition", HkxValue::Pointer((id == 2).then_some(7))),
    ]));
    let state = |name: &str, id| object("hkbStateMachineStateInfo", vec![
        ("name", word(name)), ("stateId", HkxValue::I32(id)), ("transitions", HkxValue::Pointer(Some(5))),
    ]);
    let mut file = HkxFile::from_tagxml(11, VERSION, vec![
        object("hkbBehaviorGraphStringData", vec![("eventNames", words(&events)), ("variableNames", words(&["iActionState"]))]),
        object("hkbStateMachine", vec![
            ("name", word("INCLUDE_IN_QUERY_ActionStateMachine")),
            ("states", HkxValue::Array(vec![HkxValue::Pointer(Some(2)), HkxValue::Pointer(Some(3))])),
            ("variableBindingSet", HkxValue::Pointer(Some(4))),
            ("wildcardTransitions", HkxValue::Pointer(Some(6))),
        ]),
        state("Equip", 8),
        state("Unequip", 26),
        object("hkbVariableBindingSet", vec![("bindings", HkxValue::Array(vec![HkxValue::Object(fields(vec![
            ("memberPath", word("currentStateId")), ("bindingType", HkxValue::I8(0)), ("variableIndex", HkxValue::I32(0)),
        ]))]))]),
        object("hkbStateMachineTransitionInfoArray", vec![("transitions", HkxValue::Array(vec![]))]),
        object("hkbStateMachineTransitionInfoArray", vec![("transitions", HkxValue::Array((0..events.len()).map(transition).collect()))]),
        object("hkbExpressionCondition", vec![("expression", word("armed == 0"))]),
    ]);

    assert_eq!(repair(&mut file, THIRD_PERSON).unwrap(), 4);
    let conditions: Vec<_> = array(&file.objects()[6], "transitions")
        .iter()
        .map(|t| match member(t, "condition") {
            Some(HkxValue::Pointer(Some(index))) => string(&file.objects()[*index], "expression"),
            _ => String::new(),
        })
        .collect();
    assert_eq!(conditions, [
        "(iActionState != 26)",
        "(iActionState != 26)",
        "(armed == 0) && (iActionState != 26)",
        "(iActionState != 8) && (iActionState != 26)",
        "",
        "",
    ]);
    assert_eq!(repair(&mut file, THIRD_PERSON).unwrap(), 0);
}
