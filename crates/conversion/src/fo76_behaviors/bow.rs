use super::*;
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;

fn compound_route(route: &Route) -> bool {
    matches!(
        clean(&route.project).as_str(),
        "actors/character"
            | "actors/character/_1stperson"
            | "actors/powerarmor"
            | "actors/powerarmor/_1stperson"
    ) && route.animations.values().any(|path| {
        let path = clean(path);
        path.ends_with("/wpnidleready.hkx")
            && (path.starts_with("actors/character/animations/weapon/compoundbow/")
                || path.starts_with("actors/character/_1stperson/animations/compoundbow/"))
    })
}

pub(super) fn power_armor_route(route: &Route) -> bool {
    clean(&route.project).starts_with("actors/powerarmor") && compound_route(route)
}

pub(super) fn animation_namespace(project: &Project, route: &Route) -> &'static str {
    if project.vanilla && power_armor_route(route) {
        "fo4rig_pa_bow"
    } else if project.vanilla {
        "fo4rig"
    } else {
        "source_rig"
    }
}

pub(super) fn suppress_power_armor_first_person_fidgets(
    file: &mut HkxFile,
    route: &Route,
) -> usize {
    if !power_armor_route(route) || clean(&route.project) != "actors/powerarmor/_1stperson" {
        return 0;
    }
    let Some(event) = file
        .objects()
        .iter()
        .find(|o| o.class_name == "hkbBehaviorGraphStringData")
        .and_then(|o| {
            array(o, "eventNames")
                .iter()
                .position(|e| text(e) == Some("fidgetStart"))
        })
    else {
        return 0;
    };
    let mut changed = 0;
    for object in file.objects_mut() {
        if object.class_name != "hkbStateMachineTransitionInfoArray" {
            continue;
        }
        let mut transitions = array(object, "transitions");
        let before = transitions.len();
        transitions.retain(|transition| {
            !transition.as_object_members().is_some_and(|fields| {
                fields
                    .iter()
                    .any(|m| m.name == "eventId" && number(&m.value) == Some(event as f32))
            })
        });
        if transitions.len() != before {
            changed += before - transitions.len();
            set(object, "transitions", HkxValue::Array(transitions));
        }
    }
    changed
}

pub(super) fn repair_player_locomotion(file: &mut HkxFile, route: &Route) -> usize {
    if !compound_route(route) || clean(&route.project).contains("_1stperson") {
        return 0;
    }
    let Some(strings) = file
        .objects()
        .iter()
        .find(|o| o.class_name == "hkbBehaviorGraphStringData")
    else {
        return 0;
    };
    let names = array(strings, "variableNames");
    let (Some(human), Some(player)) = (
        names.iter().position(|v| text(v) == Some("IsHuman")),
        names.iter().position(|v| text(v) == Some("iIsPlayer")),
    ) else {
        return 0;
    };
    // Ready, Sneak and Relaxed locomotion each pick their human eight-way set by IsHuman.
    let sets: std::collections::BTreeSet<usize> = file
        .objects()
        .iter()
        .filter(|o| o.class_name == "hkbManualSelectorGenerator")
        .filter_map(|o| pointer(o, "variableBindingSet"))
        .collect();
    let mut changed = 0;
    for set_index in sets {
        let mut bindings = array(&file.objects()[set_index], "bindings");
        let before = changed;
        for binding in &mut bindings {
            let Some(fields) = binding.as_object_members_mut() else {
                continue;
            };
            if !fields
                .iter()
                .any(|m| m.name == "memberPath" && text(&m.value) == Some("selectedGeneratorIndex"))
                || !fields
                    .iter()
                    .any(|m| m.name == "bindingType" && number(&m.value) == Some(0.0))
            {
                continue;
            }
            if let Some(index) = fields
                .iter_mut()
                .find(|m| m.name == "variableIndex" && number(&m.value) == Some(human as f32))
            {
                // FO4 leaves IsHuman at zero; iIsPlayer selects the source human bow poses for the player.
                index.value = HkxValue::I32(player as i32);
                changed += 1;
            }
        }
        if changed != before {
            set(
                &mut file.objects_mut()[set_index],
                "bindings",
                HkxValue::Array(bindings),
            );
        }
    }
    changed
}

pub(super) fn repair_ready_locomotion_hand_ik(file: &mut HkxFile, route: &Route) -> bool {
    if clean(&route.project) != "actors/character" || !compound_route(route) {
        return false;
    }
    let find = |class: &str, name: &str| {
        file.objects()
            .iter()
            .position(|o| o.class_name == class && string(o, "name") == name)
    };
    let (Some(locomotion), Some(disable), Some(template)) = (
        find("hkbModifierGenerator", "Ready_Locomotion_MG_EightWay"),
        find("BSIsActiveModifier", "DisableHandIK_IfPistol_Mod"),
        find("hkbModifierList", "GunMelee_ML"),
    ) else {
        return false;
    };
    let Some(original) = pointer(&file.objects()[locomotion], "modifier") else {
        return false;
    };
    if string(&file.objects()[original], "name") == "BowReadyLocomotion_ML" {
        return false;
    }
    // The idle assembly grip pulls the walking bow's drawing hand behind the actor.
    let mut disable = file.objects()[disable].clone();
    set_string(&mut disable, "name", "BowReadyLocomotion_DisableHandIK");
    let disable = add(file, disable);
    let mut list = file.objects()[template].clone();
    set_string(&mut list, "name", "BowReadyLocomotion_ML");
    set(
        &mut list,
        "modifiers",
        HkxValue::Array(vec![
            HkxValue::Pointer(Some(original)),
            HkxValue::Pointer(Some(disable)),
        ]),
    );
    let list = add(file, list);
    set(
        &mut file.objects_mut()[locomotion],
        "modifier",
        HkxValue::Pointer(Some(list)),
    );
    true
}

/// The arrow is an OMOD part on WeaponBolt that only clip annotations cull; Pip-Boy and camera switches draw through InstantEquip and the
/// sneak draw clip has no cull, so an un-nocked bow shows a loose arrow. Reuses PreChargeHold's own cull event.
pub(super) fn cull_bolt_on_equip(file: &mut HkxFile, route: &Route) -> usize {
    if !compound_route(route) || clean(&route.project).contains("_1stperson") {
        return 0;
    }
    let Some(cull_id) = file
        .objects()
        .iter()
        .find(|o| o.class_name == "hkbBehaviorGraphStringData")
        .and_then(|o| array(o, "eventNames").iter().position(|e| text(e) == Some("CullBone")))
    else {
        return 0;
    };
    let field = |event: &HkxValue, name: &str| {
        event
            .as_object_members()
            .and_then(|m| m.iter().find(|m| m.name == name).map(|m| m.value.clone()))
    };
    let Some(cull) = file
        .objects()
        .iter()
        .filter(|o| o.class_name == "hkbStateMachineEventPropertyArray")
        .flat_map(|o| array(o, "events"))
        .find(|event| {
            field(event, "id").as_ref().and_then(number) == Some(cull_id as f32)
                && matches!(field(event, "payload"), Some(HkxValue::Pointer(Some(p)))
                    if string(&file.objects()[p], "data") == "WeaponBolt")
        })
    else {
        return 0;
    };
    let states: Vec<_> = file
        .objects()
        .iter()
        .enumerate()
        .filter(|(_, o)| {
            o.class_name == "hkbStateMachineStateInfo"
                && matches!(string(o, "name").as_str(), "Equip" | "InstantEquip")
        })
        .map(|(i, _)| i)
        .collect();
    let mut changed = 0;
    for state in states {
        let Some(list) = pointer(&file.objects()[state], "enterNotifyEvents") else {
            continue;
        };
        let mut events = array(&file.objects()[list], "events");
        if events.contains(&cull) {
            continue;
        }
        events.push(cull.clone());
        set(&mut file.objects_mut()[list], "events", HkxValue::Array(events));
        changed += 1;
    }
    changed
}

pub(super) fn repair_release_condition(
    record: &mut Record,
    route: &Route,
    interner: &StringInterner,
) {
    if !compound_route(route) || clean(&route.project).contains("_1stperson")
        || !record.fields.iter().any(|f| f.sig.as_str() == "ENAM"
            && matches!(&f.value, FieldValue::String(s) if interner.resolve(*s) == Some("attackReleaseChargingHoldForceFire"))) {
        return;
    }
    // The FO76 charge-time OR alternative is unavailable; the separate bow adapter gates readiness.
    record.fields.retain(|field| {
        !matches!(&field.value, FieldValue::Bytes(bytes)
        if field.sig.as_str() == "CTDA" && bytes.as_slice() == [
            0x61, 0, 0, 0, 0, 0, 0x10, 0x41, 0xE2, 2, 0x14, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
        ])
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
    use conv_legacy_model::record::FieldEntry;

    fn route(project: &str, weapon: &str) -> Route {
        Route {
            project: project.into(),
            source: String::new(),
            destination: String::new(),
            dependencies: BTreeMap::new(),
            draw_event: None,
            paths: Vec::new(),
            animations: BTreeMap::from([(
                "idle".into(),
                format!("actors/character/animations/weapon/{weapon}/player/wpnidleready.hkx"),
            )]),
        }
    }

    #[test]
    fn ready_locomotion_preserves_authored_modifiers_and_other_bow_states() {
        let objects = [
            ("hkbModifierGenerator", "Ready_Locomotion_MG_EightWay"),
            (
                "BSAssignVariablesModifier",
                "Locomotion_AssignVariablesModifier",
            ),
            ("BSIsActiveModifier", "DisableHandIK_IfPistol_Mod"),
            ("hkbModifierList", "GunMelee_ML"),
            ("hkbClipGenerator", "ReadyWalkForward"),
            ("hkbModifierGenerator", "Sneak_Locomotion_MG_EightWay"),
        ]
        .into_iter()
        .map(|(class, name)| {
            let mut object = HkxObject {
                name: None,
                offset: 0,
                signature: 0,
                class_name: class.into(),
                members: vec![],
            };
            set_string(&mut object, "name", name);
            object
        })
        .collect();
        let mut file = HkxFile::from_tagxml(11, VERSION, objects);
        for index in [0, 5] {
            set(
                &mut file.objects_mut()[index],
                "modifier",
                HkxValue::Pointer(Some(1)),
            );
            set(
                &mut file.objects_mut()[index],
                "generator",
                HkxValue::Pointer(Some(4)),
            );
        }
        set(&mut file.objects_mut()[1], "floatValue1", HkxValue::F32(30.0));
        set(
            &mut file.objects_mut()[2],
            "bInvertActive0",
            HkxValue::Bool(false),
        );
        let before = file.objects().to_vec();
        for project in [
            "actors/character/_1stperson",
            "actors/powerarmor",
            "actors/powerarmor/_1stperson",
        ] {
            assert!(!repair_ready_locomotion_hand_ik(
                &mut file,
                &route(project, "compoundbow"),
            ));
            assert_eq!(file.objects(), before);
        }
        assert!(!repair_ready_locomotion_hand_ik(
            &mut file,
            &route("actors/character", "rifle"),
        ));
        assert_eq!(file.objects(), before);
        let bow = route("actors/character", "compoundbow");
        assert!(repair_ready_locomotion_hand_ik(&mut file, &bow));
        assert_eq!(&file.objects()[1..before.len()], &before[1..]);
        assert_eq!(pointer(&file.objects()[0], "generator"), Some(4));
        let list = pointer(&file.objects()[0], "modifier").unwrap();
        let modifiers = pointers(&file.objects()[list], "modifiers");
        assert_eq!(modifiers.len(), 2);
        assert_eq!(modifiers[0], 1);
        let mut disable = file.objects()[modifiers[1]].clone();
        set_string(&mut disable, "name", "DisableHandIK_IfPistol_Mod");
        assert_eq!(disable.members, before[2].members);
        let once = file.objects().to_vec();
        assert!(!repair_ready_locomotion_hand_ik(&mut file, &bow));
        assert_eq!(file.objects(), once);
    }

    #[test]
    fn equip_states_cull_the_arrow_only_on_third_person_compound_bows() {
        let event = |id: i32, payload: Option<usize>| {
            HkxValue::Object(vec![
                HkxMember { name: "id".into(), value: HkxValue::I32(id) },
                HkxMember { name: "payload".into(), value: HkxValue::Pointer(payload) },
            ])
        };
        let objects = vec![
            ("hkbBehaviorGraphStringData", vec![("eventNames", HkxValue::Array(vec![
                HkxValue::String { value: "x".into(), is_null: false },
                HkxValue::String { value: "CullBone".into(), is_null: false },
            ]))]),
            ("hkbStringEventPayload", vec![("data", HkxValue::String { value: "WeaponBolt".into(), is_null: false })]),
            ("hkbStateMachineEventPropertyArray", vec![("events", HkxValue::Array(vec![event(1, Some(1))]))]),
            ("hkbStateMachineStateInfo", vec![("enterNotifyEvents", HkxValue::Pointer(Some(4)))]),
            ("hkbStateMachineEventPropertyArray", vec![("events", HkxValue::Array(vec![event(0, None)]))]),
            ("hkbStateMachineStateInfo", vec![("enterNotifyEvents", HkxValue::Pointer(Some(6)))]),
            ("hkbStateMachineEventPropertyArray", vec![("events", HkxValue::Array(vec![]))]),
        ]
        .into_iter()
        .map(|(class, members)| {
            let mut object = HkxObject { name: None, offset: 0, signature: 0, class_name: class.into(), members: vec![] };
            for (name, value) in members {
                set(&mut object, name, value);
            }
            object
        })
        .collect();
        let mut file = HkxFile::from_tagxml(11, VERSION, objects);
        set_string(&mut file.objects_mut()[3], "name", "InstantEquip");
        set_string(&mut file.objects_mut()[5], "name", "Idle");
        let before = file.objects().to_vec();
        assert_eq!(cull_bolt_on_equip(&mut file, &route("actors/character", "assaultrifle")), 0);
        assert_eq!(cull_bolt_on_equip(&mut file, &route("actors/character/_1stperson", "compoundbow")), 0);
        assert_eq!(file.objects(), before);

        let bow = route("actors/character", "compoundbow");
        assert_eq!(cull_bolt_on_equip(&mut file, &bow), 1);
        assert_eq!(array(&file.objects()[4], "events"), vec![event(0, None), event(1, Some(1))]);
        assert_eq!(file.objects()[6], before[6]);
        assert_eq!(cull_bolt_on_equip(&mut file, &bow), 0);
    }

    #[test]
    fn compound_bow_release_preserves_unrelated_conditions_and_routes() {
        let interner = StringInterner::new();
        let bytes = hex::decode("6100000000001041E202140000000000000000000000000000000000FFFFFFFF")
            .unwrap();
        let mut record = Record::new(
            SigCode::from_str("IDLE").unwrap(),
            FormKey {
                local: 0x800,
                plugin: interner.intern("B21_Test.esp"),
            },
        );
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("ENAM").unwrap(),
            value: FieldValue::String(interner.intern("attackReleaseChargingHoldForceFire")),
        });
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("CTDA").unwrap(),
            value: FieldValue::Bytes(bytes.clone().into()),
        });
        let mut other = bytes;
        other[6..8].copy_from_slice(&[0, 0x40]);
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("CTDA").unwrap(),
            value: FieldValue::Bytes(other.into()),
        });
        for (project, weapon, count) in [
            ("actors/character", "compoundbow", 2),
            ("actors/character/_1stperson", "compoundbow", 3),
            ("actors/powerarmor", "compoundbow", 2),
            ("actors/powerarmor/_1stperson", "compoundbow", 3),
            ("actors/character", "regularbow", 3),
            ("actors/scorched", "compoundbow", 3),
        ] {
            let mut candidate = record.clone();
            repair_release_condition(&mut candidate, &route(project, weapon), &interner);
            assert_eq!(candidate.fields.len(), count);
            let once = candidate.fields.clone();
            repair_release_condition(&mut candidate, &route(project, weapon), &interner);
            assert_eq!(candidate.fields, once);
        }
        let mut rifle = route("actors/character", "assaultrifle");
        rifle.animations.insert(
            "charge".into(),
            "actors/character/animations/weapon/compoundbow/player/wpnchargeholdreadyadd.hkx"
                .into(),
        );
        assert!(!compound_route(&rifle));
    }
}
