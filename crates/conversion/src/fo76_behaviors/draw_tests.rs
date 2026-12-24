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
