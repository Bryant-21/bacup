use conv_core::error::ConversionError;
use std::ops::Range;

use super::{SkyrimActorConsumer, SkyrimWeaponAction, StagedSkyrimActorClip};

pub(crate) struct StagedCrossbowActorProfile {
    pub graph_bytes: Vec<u8>,
    #[cfg(test)]
    pub replaced_fire_clips: usize,
    #[cfg(test)]
    pub replaced_reload_clips: usize,
}

pub(crate) fn stage_crossbow_actor_profile(
    donor_graph: &[u8],
    fire: &StagedSkyrimActorClip,
    reload: &StagedSkyrimActorClip,
    support: &[StagedSkyrimActorClip],
) -> Result<StagedCrossbowActorProfile, ConversionError> {
    if fire.consumer != SkyrimActorConsumer::Fo4CrossbowGun
        || reload.consumer != SkyrimActorConsumer::Fo4CrossbowGun
        || fire.contract.action != SkyrimWeaponAction::CrossbowRelease
        || reload.contract.action != SkyrimWeaponAction::CrossbowReload
        || fire.contract.first_person != reload.contract.first_person
        || fire.contract.target_skeleton_path != reload.contract.target_skeleton_path
        || fire.weapon_fire_time.is_none()
        || reload.weapon_fire_time.is_some()
    {
        return Err(ConversionError::InvalidData("crossbow graph requires matching FO4 gun fire and reload actions".into()));
    }
    if support.iter().any(|clip| {
        clip.contract.first_person != fire.contract.first_person
            || clip.contract.target_skeleton_path != fire.contract.target_skeleton_path
            || clip.consumer != SkyrimActorConsumer::SourceAnnotations
            || !matches!(
                clip.contract.action,
                SkyrimWeaponAction::CrossbowIdleHeld
                    | SkyrimWeaponAction::CrossbowIdleDrawn
                    | SkyrimWeaponAction::CrossbowEquip
                    | SkyrimWeaponAction::CrossbowUnequip
            )
    }) {
        return Err(ConversionError::InvalidData("crossbow support clips disagree with the actor profile".into()));
    }
    let actor_root = if fire.contract.first_person {
        "Actors/Character/_1stPerson/"
    } else {
        "Actors/Character/"
    };
    let fire_path = fire
        .contract
        .output_path
        .strip_prefix(actor_root)
        .ok_or(ConversionError::InvalidData("crossbow fire clip is outside its actor project".into()))?;
    let reload_path = reload
        .contract
        .output_path
        .strip_prefix(actor_root)
        .ok_or(ConversionError::InvalidData("crossbow reload clip is outside its actor project".into()))?;
    let xml =
        havok_native::api::havok_hkx_to_xml(donor_graph).map_err(ConversionError::external)?;
    let xml = declare_profile(&xml)?;
    let (xml, _replaced_fire_clips, _replaced_reload_clips) =
        connect_actions(&xml, fire_path, reload_path)?;
    let xml = connect_support(&xml, actor_root, support)?;
    let paths = |action| {
        support
            .iter()
            .filter(|clip| clip.contract.action == action)
            .map(|clip| {
                clip.contract
                    .output_path
                    .strip_prefix(actor_root)
                    .unwrap_or("")
                    .to_string()
            })
            .collect::<Vec<_>>()
    };
    let xml = super::equipment_graph::retime_equipment(
        &xml,
        &paths(SkyrimWeaponAction::CrossbowEquip),
        &paths(SkyrimWeaponAction::CrossbowUnequip),
        true,
    )?;
    crate::source_rig::validate_fo4_havok_xml_signatures(&xml).map_err(ConversionError::external)?;
    let graph_bytes =
        havok_native::api::havok_xml_to_hkx(&xml).map_err(ConversionError::external)?;
    Ok(StagedCrossbowActorProfile {
        graph_bytes,
        #[cfg(test)]
        replaced_fire_clips: _replaced_fire_clips,
        #[cfg(test)]
        replaced_reload_clips: _replaced_reload_clips,
    })
}

fn connect_support(
    xml: &str,
    actor_root: &str,
    support: &[StagedSkyrimActorClip],
) -> Result<String, ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(ConversionError::external)?;
    let mut edits = Vec::new();
    for clip in doc
        .descendants()
        .filter(|node| node.attribute("class") == Some("hkbClipGenerator"))
    {
        let animation =
            parameter(clip, "animationName").ok_or(ConversionError::InvalidData("crossbow donor clip has no animation".into()))?;
        let path = animation
            .text()
            .unwrap_or("")
            .replace('\\', "/")
            .to_ascii_lowercase();
        let stem = path
            .rsplit('/')
            .next()
            .unwrap_or("")
            .split('.')
            .next()
            .unwrap_or("");
        let action = match stem {
            "wpnidleready" | "wpnidlegundown" => SkyrimWeaponAction::CrossbowIdleHeld,
            "wpnidlesighted" | "sneakwpnidleready" => SkyrimWeaponAction::CrossbowIdleDrawn,
            "wpnequip" | "wpnequipfast" => SkyrimWeaponAction::CrossbowEquip,
            "wpnunequip" => SkyrimWeaponAction::CrossbowUnequip,
            _ => continue,
        };
        let Some(source) = support.iter().find(|source| {
            source.contract.action == action
                && source.contract.source_path.contains("sneakcrossbow")
                    == stem.starts_with("sneak")
        }) else {
            continue;
        };
        let path = source
            .contract
            .output_path
            .strip_prefix(actor_root)
            .ok_or(ConversionError::InvalidData("crossbow support clip is outside actor project".into()))?;
        edits.push((
            animation.range(),
            format!(
                "<hkparam name=\"animationName\">{}</hkparam>",
                escape(&path.replace('/', "\\"))
            ),
        ));
        if let Some(binding) = parameter(clip, "animationBindingIndex") {
            edits.push((
                binding.range(),
                "<hkparam name=\"animationBindingIndex\">-1</hkparam>".into(),
            ));
        }
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut result = xml.to_string();
    for (range, value) in edits {
        result.replace_range(range, &value);
    }
    Ok(result)
}

/// Skyrim's crossbow unequip (the equip played at speed -1) as a forward clip with that generator's triggers, staged as `crossbow_unequip.hkx` in `folder`.
pub(super) fn source_unequip(
    source_root: &std::path::Path,
    first_person: bool,
    folder: &str,
    source_skeleton: &havok_native::animation::parsers::SkeletonRecord,
) -> Result<(super::SkyrimActorClipContract, super::AnimationClip), ConversionError> {
    let actor = if first_person {
        "Actors/Character/_1stPerson"
    } else {
        "Actors/Character"
    };
    let graph_path = source_root.join(actor).join("Behaviors/0_Master.hkx");
    let graph = super::unpack(
        &source_vfs::read(&graph_path).map_err(|e| ConversionError::context(format!("{}: {e}", graph_path.display()), e))?,
    )?;
    let doc = roxmltree::Document::parse(&graph).map_err(ConversionError::external)?;
    let node = doc
        .descendants()
        .find(|node| {
            node.attribute("class") == Some("hkbClipGenerator")
                && parameter(*node, "name").and_then(|node| node.text()) == Some("CrossBow_Unequip")
        })
        .ok_or(ConversionError::InvalidData("source crossbow unequip generator is absent".into()))?;
    let scalar = |name: &str| {
        parameter(node, name)
            .and_then(|node| node.text())
            .ok_or_else(|| ConversionError::InvalidData(format!("source crossbow unequip lacks {name}")))?
            .parse::<f32>().map_err(ConversionError::external)
    };
    if scalar("playbackSpeed")? != -1.0
        || [
            "cropStartAmountLocalTime",
            "cropEndAmountLocalTime",
            "enforcedDuration",
        ]
        .into_iter()
        .any(|name| !matches!(scalar(name), Ok(0.0)))
    {
        return Err(ConversionError::Unsupported("source crossbow unequip has an unsupported playback contract".into()));
    }
    let path = parameter(node, "animationName")
        .and_then(|node| node.text())
        .ok_or(ConversionError::InvalidData("source crossbow unequip path is absent".into()))?
        .replace('\\', "/");
    let mut contract = super::actor_clip_contract(&format!("{actor}/{path}"), folder)
        .ok_or(ConversionError::InvalidData("unrecognized source crossbow unequip asset".into()))?;
    if contract.action != SkyrimWeaponAction::CrossbowEquip {
        return Err(ConversionError::InvalidData("source crossbow unequip is not the verified reversed equip".into()));
    }
    contract.action = SkyrimWeaponAction::CrossbowUnequip;
    contract.output_path = format!("{folder}/crossbow_unequip.hkx");
    let source_path = source_root.join(&contract.source_path);
    let source_xml = super::unpack(
        &source_vfs::read(&source_path).map_err(|e| ConversionError::context(format!("{}: {e}", source_path.display()), e))?,
    )?;
    let mut clip = super::decode_actor_clip(&source_xml, source_skeleton)?;
    for channel in &mut clip.channels {
        for keys in [
            &mut channel.translations,
            &mut channel.rotations,
            &mut channel.scales,
        ] {
            for key in keys.iter_mut() {
                key.time = clip.duration - key.time;
            }
            keys.reverse();
        }
    }
    let names: Vec<_> = doc
        .descendants()
        .find(|node| node.attribute("name") == Some("eventNames"))
        .ok_or(ConversionError::InvalidData("source master event names are absent".into()))?
        .children()
        .filter_map(|node| node.is_element().then(|| node.text()).flatten())
        .collect();
    let trigger_id = parameter(node, "triggers")
        .and_then(|node| node.text())
        .ok_or(ConversionError::InvalidData("source crossbow unequip triggers are absent".into()))?;
    let triggers = doc
        .descendants()
        .find(|node| node.attribute("name") == Some(trigger_id))
        .and_then(|node| parameter(node, "triggers"))
        .ok_or(ConversionError::InvalidData("source crossbow unequip trigger array is absent".into()))?;
    clip.events.clear();
    for row in triggers.children().filter(roxmltree::Node::is_element) {
        let local = parameter(row, "localTime")
            .and_then(|node| node.text())
            .ok_or(ConversionError::InvalidData("source unequip trigger has no time".into()))?
            .parse::<f64>().map_err(ConversionError::external)?;
        let relative = matches!(
            parameter(row, "relativeToEndOfClip").and_then(|node| node.text()),
            Some("1" | "true")
        );
        let time = if relative {
            -local
        } else {
            clip.duration - local
        };
        if time < -1e-5 || time > clip.duration + 1e-5 {
            return Err(ConversionError::InvalidData("source unequip trigger falls outside the reversed clip".into()));
        }
        let id = parameter(row, "event")
            .and_then(|node| node.children().find(roxmltree::Node::is_element))
            .and_then(|node| parameter(node, "id"))
            .and_then(|node| node.text())
            .ok_or(ConversionError::InvalidData("source unequip trigger has no event".into()))?
            .parse::<usize>().map_err(ConversionError::external)?;
        let text = names
            .get(id)
            .ok_or(ConversionError::InvalidData("source unequip event is out of range".into()))?
            .to_string();
        clip.events.push(super::AnimationEvent {
            time: time.clamp(0.0, clip.duration),
            source_time: local,
            text,
        });
    }
    clip.events.sort_by(|a, b| a.time.total_cmp(&b.time));
    if clip
        .events
        .iter()
        .filter(|event| event.text == "weaponSheathe")
        .count()
        != 1
    {
        return Err(ConversionError::InvalidData("source unequip has no unique weaponSheathe marker".into()));
    }
    Ok((contract, clip))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum GunSlot {
    Fire,
    Reload,
}

/// The gun slot a donor clip stem fills: every single shot and every reload (standing, sneaking, sighted, from cover), since FO4's NPC gun AI fires and reloads in all of them.
/// Layered clips and the laser musket's crank loop keep FO4's.
fn gun_slot(stem: &str) -> Option<GunSlot> {
    if stem.contains("slave") || stem.contains("additive") || stem.ends_with("add") {
        None
    } else if stem.contains("fire") && stem.contains("single") {
        Some(GunSlot::Fire)
    } else if stem.contains("reload") && !stem.contains("loop") {
        Some(GunSlot::Reload)
    } else {
        None
    }
}

fn connect_actions(
    xml: &str,
    fire_path: &str,
    reload_path: &str,
) -> Result<(String, usize, usize), ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(ConversionError::external)?;
    let objects: Vec<_> = doc
        .descendants()
        .filter(|node| node.has_tag_name("hkobject") && node.attribute("class").is_some())
        .collect();
    let names = objects
        .iter()
        .find(|node| node.attribute("class") == Some("hkbBehaviorGraphStringData"))
        .and_then(|node| parameter(*node, "eventNames"))
        .ok_or(ConversionError::InvalidData("crossbow donor has no graph event names".into()))?;
    let events: Vec<_> = names
        .children()
        .filter_map(|node| node.is_element().then(|| node.text()).flatten())
        .collect();
    let event = |name: &str| {
        events
            .iter()
            .position(|candidate| *candidate == name)
            .ok_or_else(|| ConversionError::InvalidData(format!("crossbow donor has no {name} event")))
    };
    let reload_start = event("reloadStart")?;
    let reload_end = event("reloadEnd")?;
    let initiate_start = event("initiateStart")?;
    let reload_state = event("reloadState")?;
    let next_clip = event("00NextClip").ok();
    event("weaponFire")?;
    event("reloadComplete")?;
    let has_reload_handler = objects.iter().any(|node| {
        node.attribute("class") == Some("hkbStateMachineStateInfo")
            && parameter(*node, "enterNotifyEvents")
                .and_then(|value| value.text())
                .and_then(|id| {
                    objects
                        .iter()
                        .find(|candidate| candidate.attribute("name") == Some(id))
                })
                .is_some_and(|array| {
                    array.descendants().any(|value| {
                        value.attribute("name") == Some("id")
                            && value.text().and_then(|value| value.parse::<usize>().ok())
                                == Some(reload_state)
                    })
                })
    });
    if !has_reload_handler {
        return Err(ConversionError::InvalidData("crossbow donor has no engine reload-state handler".into()));
    }
    let mut next_id = objects
        .iter()
        .filter_map(|node| node.attribute("name"))
        .filter_map(|name| name.strip_prefix('#')?.parse::<u32>().ok())
        .max()
        .ok_or(ConversionError::InvalidData("crossbow donor has no object IDs".into()))?
        + 1;
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut added_objects = String::new();
    let mut fire_count = 0;
    let mut reload_count = 0;
    for clip in objects
        .iter()
        .filter(|node| node.attribute("class") == Some("hkbClipGenerator"))
    {
        let animation =
            parameter(*clip, "animationName").ok_or(ConversionError::InvalidData("donor clip has no animation path".into()))?;
        let normalized = animation
            .text()
            .unwrap_or("")
            .replace('\\', "/")
            .to_ascii_lowercase();
        let leaf = normalized.rsplit('/').next().unwrap_or("");
        let stem = leaf.rsplit_once('.').map_or(leaf, |(stem, _)| stem);
        let Some(slot) = gun_slot(stem) else {
            continue;
        };
        let is_fire = slot == GunSlot::Fire;
        // Cover reload states leave only on the donor's 00NextClip; here it follows the whole source reload. A
        // shot leaves through its reloadStart, which every cover state machine takes to its reload.
        let reload_exit = next_clip.filter(|&next_clip| {
            !is_fire
                && parameter(*clip, "triggers")
                    .and_then(|value| value.text())
                    .and_then(|id| objects.iter().find(|node| node.attribute("name") == Some(id)))
                    .is_some_and(|array| {
                        array.descendants().any(|value| {
                            value.attribute("name") == Some("id")
                                && value.text().and_then(|value| value.parse::<usize>().ok()) == Some(next_clip)
                        })
                    })
        });
        let path = if is_fire {
            fire_count += 1;
            fire_path
        } else {
            reload_count += 1;
            reload_path
        };
        let trigger_id = format!("#{next_id:04}");
        next_id += 1;
        for (name, value) in [
            ("animationName", path.replace('/', "\\")),
            ("animationBindingIndex", "-1".into()),
            ("triggers", trigger_id.clone()),
            ("mode", "MODE_SINGLE_PLAY".into()),
            ("cropStartAmountLocalTime", "0.0".into()),
            ("cropEndAmountLocalTime", "0.0".into()),
            ("enforcedDuration", "0.0".into()),
        ] {
            let parameter =
                parameter(*clip, name).ok_or_else(|| ConversionError::InvalidData(format!("donor clip has no {name}")))?;
            edits.push((
                parameter.range(),
                format!("<hkparam name=\"{name}\">{}</hkparam>", escape(&value)),
            ));
        }
        // The short source shot cannot inherit the donor's negative-time bolt triggers; its completion opens the existing reload state.
        let mut triggers = vec![
            trigger(event(if is_fire { "BowRelease" } else { "Reload" })?, "0.0").replace("<hkparam name=\"relativeToEndOfClip\">1", "<hkparam name=\"relativeToEndOfClip\">0"),
            trigger(initiate_start, "-0.00002"),
            trigger(if is_fire { reload_start } else { reload_end }, "-0.00001"),
        ];
        if let Some(next_clip) = reload_exit {
            triggers.push(trigger(next_clip, "-0.00001"));
        }
        added_objects.push_str(&format!(
            "<hkobject name=\"{trigger_id}\" class=\"hkbClipTriggerArray\" signature=\"0xf757cd66\"><hkparam name=\"triggers\" numelements=\"{}\">{}</hkparam></hkobject>",
            triggers.len(),
            triggers.concat(),
        ));
    }
    if fire_count == 0 || reload_count == 0 {
        return Err(ConversionError::InvalidData("crossbow donor lacks both normal gun fire and reload slots".into()));
    }
    let section = doc
        .descendants()
        .find(|node| node.has_tag_name("hksection"))
        .ok_or(ConversionError::InvalidData("crossbow donor has no data section".into()))?;
    let end = section.range().end - "</hksection>".len();
    edits.push((end..end, added_objects));
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut result = xml.to_string();
    for (range, value) in edits {
        result.replace_range(range, &value);
    }
    Ok((result, fire_count, reload_count))
}

fn declare_profile(xml: &str) -> Result<String, ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(ConversionError::external)?;
    let array = |name: &str| {
        doc.descendants()
            .find(|node| node.attribute("name") == Some(name))
            .ok_or_else(|| ConversionError::InvalidData(format!("crossbow donor has no {name}")))
    };
    let mut edits = Vec::new();
    let append = |name: &str,
                  extra: &str,
                  count: usize,
                  edits: &mut Vec<(Range<usize>, String)>|
     -> Result<(), ConversionError> {
        let node = array(name)?;
        let original = node
            .attribute("numelements")
            .ok_or(ConversionError::Missing("missing donor array length".into()))?
            .parse::<usize>().map_err(ConversionError::external)?;
        let old = &xml[node.range()];
        let start = old.find('>').ok_or(ConversionError::InvalidData("invalid donor array".into()))? + 1;
        let end = old.rfind("</hkparam>").ok_or(ConversionError::InvalidData("invalid donor array end".into()))?;
        edits.push((
            node.range(),
            format!(
                "<hkparam name=\"{name}\" numelements=\"{}\">{}{extra}</hkparam>",
                original + count,
                &old[start..end]
            ),
        ));
        Ok(())
    };
    let names = array("variableNames")?;
    let active_index = names.children().filter(roxmltree::Node::is_element).count();
    if names
        .children()
        .any(|node| node.text() == Some("B21SourceCrossbowActive"))
    {
        return Err(ConversionError::InvalidData("crossbow donor already has source profile admission".into()));
    }
    append(
        "variableNames",
        "<hkcstring>B21SourceCrossbowActive</hkcstring>",
        1,
        &mut edits,
    )?;
    append(
        "variableInfos",
        "<hkobject><hkparam name=\"role\"><hkobject><hkparam name=\"role\">ROLE_DEFAULT</hkparam><hkparam name=\"flags\">FLAG_NONE</hkparam></hkobject></hkparam><hkparam name=\"type\">VARIABLE_TYPE_BOOL</hkparam></hkobject>",
        1,
        &mut edits,
    )?;
    append(
        "wordVariableValues",
        "<hkobject><hkparam name=\"value\">0</hkparam></hkobject>",
        1,
        &mut edits,
    )?;
    let events = array("eventNames")?;
    let missing: Vec<_> = ["BowRelease", "Reload"]
        .into_iter()
        .filter(|name| !events.children().any(|node| node.text() == Some(name)))
        .collect();
    if !missing.is_empty() {
        append(
            "eventNames",
            &missing
                .iter()
                .map(|name| format!("<hkcstring>{name}</hkcstring>"))
                .collect::<String>(),
            missing.len(),
            &mut edits,
        )?;
        append(
            "eventInfos",
            &"<hkobject><hkparam name=\"flags\">0</hkparam></hkobject>".repeat(missing.len()),
            missing.len(),
            &mut edits,
        )?;
    }
    let next = doc
        .descendants()
        .filter_map(|node| node.attribute("name"))
        .filter_map(|name| name.strip_prefix('#')?.parse::<u32>().ok())
        .max()
        .ok_or(ConversionError::InvalidData("crossbow donor has no object IDs".into()))?
        + 1;
    let binding = format!("#{next:04}");
    let active = format!("#{:04}", next + 1);
    let wrapper = format!("#{:04}", next + 2);
    let root = doc
        .descendants()
        .find(|node| node.attribute("class") == Some("hkbBehaviorGraph"))
        .and_then(|node| parameter(node, "rootGenerator"))
        .ok_or(ConversionError::InvalidData("crossbow donor has no root generator".into()))?;
    let generator = root.text().ok_or(ConversionError::InvalidData("crossbow donor root is empty".into()))?;
    edits.push((
        root.range(),
        format!("<hkparam name=\"rootGenerator\">{wrapper}</hkparam>"),
    ));
    let objects = format!(
        "<hkobject name=\"{binding}\" class=\"hkbVariableBindingSet\" signature=\"0xe942f339\"><hkparam name=\"bindings\" numelements=\"1\"><hkobject><hkparam name=\"memberPath\">bIsActive0</hkparam><hkparam name=\"variableIndex\">{active_index}</hkparam><hkparam name=\"bitIndex\">-1</hkparam><hkparam name=\"bindingType\">BINDING_TYPE_VARIABLE</hkparam></hkobject></hkparam><hkparam name=\"indexOfBindingToEnable\">-1</hkparam></hkobject><hkobject name=\"{active}\" class=\"BSIsActiveModifier\" signature=\"0x5bf1f5cf\"><hkparam name=\"variableBindingSet\">{binding}</hkparam><hkparam name=\"userData\">0</hkparam><hkparam name=\"name\">B21SourceCrossbowActive</hkparam><hkparam name=\"enable\">true</hkparam><hkparam name=\"bIsActive0\">false</hkparam><hkparam name=\"bInvertActive0\">false</hkparam></hkobject><hkobject name=\"{wrapper}\" class=\"hkbModifierGenerator\" signature=\"0xc499fc9e\"><hkparam name=\"variableBindingSet\">null</hkparam><hkparam name=\"userData\">0</hkparam><hkparam name=\"name\">B21SourceCrossbowProfile</hkparam><hkparam name=\"modifier\">{active}</hkparam><hkparam name=\"generator\">{generator}</hkparam></hkobject>"
    );
    let end = xml
        .rfind("</hksection>")
        .ok_or(ConversionError::InvalidData("crossbow donor has no section end".into()))?;
    edits.push((end..end, objects));
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut result = xml.to_string();
    for (range, replacement) in edits {
        result.replace_range(range, &replacement);
    }
    Ok(result)
}

fn parameter<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    node.children()
        .find(|child| child.attribute("name") == Some(name))
}

fn trigger(event: usize, time: &str) -> String {
    format!(
        "<hkobject><hkparam name=\"localTime\">{time}</hkparam><hkparam name=\"event\"><hkobject><hkparam name=\"id\">{event}</hkparam><hkparam name=\"payload\">null</hkparam></hkobject></hkparam><hkparam name=\"relativeToEndOfClip\">1</hkparam><hkparam name=\"acyclic\">1</hkparam><hkparam name=\"isAnnotation\">0</hkparam></hkobject>"
    )
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npc_cover_kneel_and_sneak_shots_and_reloads_take_the_crossbow_clips() {
        for stem in [
            "wpnfiresingleready",
            "wpnfiresinglereadya",
            "wpnfiresinglesighted",
            "sneakwpnfiresingleready",
            "sneakwpnfiresingleready_left",
            "riflecoverstandingrightfiresingleblind",
            "rifleidlereadykneelrightblindfireoversingle",
            "rifleidlereadykneelrightsightedfiresingle",
        ] {
            assert_eq!(gun_slot(stem), Some(GunSlot::Fire), "{stem}");
        }
        for stem in ["wpnreload", "riflereloadcoverstanding", "riflereloadcoverleftkneel"] {
            assert_eq!(gun_slot(stem), Some(GunSlot::Reload), "{stem}");
        }
        for stem in [
            "wpnfiresinglereadyslave",
            "wpnfiresingleadditive",
            "wpnafterjigglefiresingleadd",
            "wpnafterjigglefiresinglesightedadd",
            "wpnfireautoready",
            "wpnreloadloop",
            "riflepanicfire",
            "wpnidleready",
        ] {
            assert_eq!(gun_slot(stem), None, "{stem}");
        }
    }
}
