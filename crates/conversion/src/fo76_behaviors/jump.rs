use super::*;

pub(super) fn event_id(transition: &HkxValue) -> Option<usize> {
    transition
        .as_object_members()?
        .iter()
        .find(|member| member.name == "eventId")
        .and_then(|member| number(&member.value))
        .filter(|id| *id >= 0.0)
        .map(|id| id as usize)
}

pub(super) fn repair(file: &mut HkxFile, source_graph: &str) -> Result<usize, ConversionError> {
    if !matches!(
        clean(source_graph).as_str(),
        "actors/character/behaviors/gunbehavior.hkx"
            | "actors/character/behaviors/meleebehavior.hkx"
    ) {
        return Ok(0);
    }
    let strings = file
        .objects()
        .iter()
        .position(|object| object.class_name == "hkbBehaviorGraphStringData")
        .ok_or(ConversionError::Missing(
            "FO76 landing: missing graph strings".into(),
        ))?;
    let data = file
        .objects()
        .iter()
        .position(|object| object.class_name == "hkbBehaviorGraphData")
        .ok_or(ConversionError::Missing(
            "FO76 landing: missing graph data".into(),
        ))?;
    let mut names = array(&file.objects()[strings], "eventNames");
    let mut infos = array(&file.objects()[data], "eventInfos");
    if names.len() != infos.len() {
        return Err(ConversionError::InvalidData(
            "FO76 landing: mismatched event tables".into(),
        ));
    }
    let mut changed = 0;
    // FO4's landing IDLE tree sends moving variants that FO76 removed from its action tree.
    for (alias, original) in [
        ("jumpLandToRun", "jumpLand"),
        ("jumpLandToWalk", "jumpLand"),
        ("jumpImpactLandToRun", "jumpImpactLand"),
    ] {
        let original = names
            .iter()
            .position(|name| text(name) == Some(original))
            .ok_or_else(|| ConversionError::Missing(format!("FO76 landing: missing {original}")))?;
        let alias = names
            .iter()
            .position(|name| text(name) == Some(alias))
            .unwrap_or_else(|| {
                let index = names.len();
                names.push(HkxValue::String {
                    value: alias.into(),
                    is_null: false,
                });
                infos.push(infos[original].clone());
                index
            });
        for object in file.objects_mut() {
            if object.class_name != "hkbStateMachineTransitionInfoArray" {
                continue;
            }
            let mut transitions = array(object, "transitions");
            if transitions
                .iter()
                .any(|transition| event_id(transition) == Some(alias))
            {
                continue;
            }
            let aliases: Vec<_> = transitions
                .iter()
                .filter(|transition| event_id(transition) == Some(original))
                .cloned()
                .map(|mut transition| {
                    let member = transition
                        .as_object_members_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|member| member.name == "eventId")
                        .unwrap();
                    member.value = HkxValue::I32(alias as i32);
                    transition
                })
                .collect();
            if !aliases.is_empty() {
                changed += aliases.len();
                transitions.extend(aliases);
                set(object, "transitions", HkxValue::Array(transitions));
            }
        }
    }
    set(
        &mut file.objects_mut()[strings],
        "eventNames",
        HkxValue::Array(names),
    );
    set(
        &mut file.objects_mut()[data],
        "eventInfos",
        HkxValue::Array(infos),
    );
    Ok(changed)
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

    fn entry(members: Vec<(&str, i32)>) -> HkxValue {
        HkxValue::Object(
            members
                .into_iter()
                .map(|(name, value)| HkxMember {
                    name: name.into(),
                    value: HkxValue::I32(value),
                })
                .collect(),
        )
    }

    #[test]
    fn moving_landings_keep_authored_transitions_and_event_indices() {
        for (graph, existing) in [("GunBehavior", true), ("MeleeBehavior", false)] {
            let mut names = vec!["jumpLand", "jumpImpactLand", "jumpEnd"];
            if existing {
                names.extend(["jumpLandToRun", "jumpLandToWalk", "jumpImpactLandToRun"]);
            }
            let infos: Vec<_> = names
                .iter()
                .enumerate()
                .map(|(i, _)| entry(vec![("flags", i as i32)]))
                .collect();
            let names: Vec<_> = names
                .into_iter()
                .map(|name| HkxValue::String {
                    value: name.into(),
                    is_null: false,
                })
                .collect();
            let transitions = vec![
                entry(vec![
                    ("eventId", 0),
                    ("toStateId", 4),
                    ("flags", 512),
                    ("priority", 2),
                ]),
                entry(vec![
                    ("eventId", 1),
                    ("toStateId", 5),
                    ("flags", 512),
                    ("priority", 1),
                ]),
                entry(vec![
                    ("eventId", 2),
                    ("toStateId", 0),
                    ("flags", 512),
                    ("priority", 0),
                ]),
            ];
            let mut file = HkxFile::from_tagxml(
                11,
                VERSION,
                vec![
                    object(
                        "hkbBehaviorGraphStringData",
                        vec![("eventNames", HkxValue::Array(names.clone()))],
                    ),
                    object(
                        "hkbBehaviorGraphData",
                        vec![("eventInfos", HkxValue::Array(infos.clone()))],
                    ),
                    object(
                        "hkbStateMachineTransitionInfoArray",
                        vec![("transitions", HkxValue::Array(transitions.clone()))],
                    ),
                    object(
                        "hkbClipTriggerArray",
                        vec![(
                            "triggers",
                            HkxValue::Array(vec![entry(vec![("eventId", 2)])]),
                        )],
                    ),
                ],
            );
            let path = format!("Actors\\Character\\Behaviors\\{graph}.hkx");
            assert_eq!(repair(&mut file, &path).unwrap(), 3);
            let updated_names = array(&file.objects()[0], "eventNames");
            let updated_infos = array(&file.objects()[1], "eventInfos");
            assert_eq!(&updated_names[..names.len()], names.as_slice());
            assert_eq!(&updated_infos[..infos.len()], infos.as_slice());
            assert_eq!(updated_names.len(), updated_infos.len());
            assert_eq!(updated_names.len(), 6);
            if !existing {
                assert_eq!(
                    &updated_infos[3..],
                    &[infos[0].clone(), infos[0].clone(), infos[1].clone()]
                );
            }
            let updated = array(&file.objects()[2], "transitions");
            assert_eq!(&updated[..3], transitions.as_slice());
            for (offset, original) in [0, 0, 1].into_iter().enumerate() {
                let mut expected = transitions[original].clone();
                expected.as_object_members_mut().unwrap()[0].value =
                    HkxValue::I32(3 + offset as i32);
                assert_eq!(updated[3 + offset], expected);
            }
            assert_eq!(
                array(&file.objects()[3], "triggers"),
                vec![entry(vec![("eventId", 2)])]
            );
            assert_eq!(repair(&mut file, &path).unwrap(), 0);
            assert_eq!(array(&file.objects()[2], "transitions"), updated);
            assert_eq!(array(&file.objects()[0], "eventNames"), updated_names);
        }
    }
}
