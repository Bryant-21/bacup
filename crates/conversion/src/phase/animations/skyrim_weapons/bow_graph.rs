use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

use havok_native::animation::parsers::{SkeletonRecord, parse_skeleton_xml};
use havok_native::hkx::descriptors::DescriptorRegistry;

use super::StagedSkyrimActorClip;

fn actor(first_person: bool) -> &'static str {
    if first_person { "Actors/Character/_1stPerson" } else { "Actors/Character" }
}

/// The Skyrim clips the grafted bow plays (`Animations/<leaf>.hkx` under the actor root): its held idle, equip and
/// unequip in the FO4 slots, and every clip of Skyrim's standing bow attack.
pub(crate) fn graph_clips(source_meshes: &Path, first_person: bool) -> Result<BTreeSet<String>, ConversionError> {
    let source = read_xml(&source_meshes.join(actor(first_person)).join("Behaviors/1HM_Behavior.hkx"))?;
    let source_doc = roxmltree::Document::parse(&source).map_err(ConversionError::external)?;
    let source_objects = objects(&source_doc);
    let root = named(&source_objects, "Bow_AttackStandingBehavior")?;
    let mut paths = BTreeSet::from([
        "Animations/Bow_IdleHeld.hkx".to_string(),
        "Animations/Bow_Equip.hkx".to_string(),
        "Animations/Bow_Unequip.hkx".to_string(),
    ]);
    for id in closure(&source_objects, root)? {
        let node = source_objects[id.as_str()];
        if node.attribute("class") == Some("hkbClipGenerator") {
            paths.insert(
                text(node, "animationName")
                    .ok_or(ConversionError::InvalidData("source bow clip has no path".into()))?
                    .replace('\\', "/"),
            );
        }
    }
    Ok(paths)
}

/// The FO4 gun graph with Skyrim's bow attack grafted in as an upper-body layer, playing `clips` (every `graph_clips` clip, staged).
pub(crate) fn stage_profile(
    source_meshes: &Path,
    target_meshes: &Path,
    donor_graph: &[u8],
    first_person: bool,
    clips: &[StagedSkyrimActorClip],
) -> Result<Vec<u8>, ConversionError> {
    let source = read_xml(&source_meshes.join(actor(first_person)).join("Behaviors/1HM_Behavior.hkx"))?;
    let first = clips.first().ok_or(ConversionError::InvalidData("bow graph has no staged clips".into()))?;
    let target_skeleton = parse_skeleton_xml(&read_xml(
        &target_meshes.join(&first.contract.target_skeleton_path),
    )?).map_err(ConversionError::external)?;
    let source_skeleton = parse_skeleton_xml(&read_xml(
        &source_meshes.join(&first.contract.source_skeleton_path),
    )?).map_err(ConversionError::external)?;
    let character = read_xml(&source_meshes.join(if first_person {
        "Actors/Character/_1stPerson/Characters/FirstPerson.hkx"
    } else {
        "Actors/Character/Characters/DefaultMale.hkx"
    }))?;
    let weights = upper_weights(&character, &source_skeleton, &target_skeleton)?;
    let bones = bone_map(&source_skeleton, &target_skeleton)?;
    finish_profile(donor_graph, &source, clips, &weights, &bones, first_person, &SKYRIM_ATTACK)
}

/// The nodes of a source graph's bow attack: the generator the attack state plays, the modifier (Skyrim's aim)
/// wrapped around it if any, and the node names the packed graph must keep.
pub(crate) struct AttackNodes<'a> {
    pub root: &'a str,
    pub modifier: Option<&'a str>,
    pub required: &'a [&'a str],
}

const SKYRIM_ATTACK: AttackNodes<'static> = AttackNodes {
    root: "Bow_AttackStandingBehavior",
    modifier: Some("BowAttackModifierList"),
    required: &["Bow_AttackStandingBehavior", "BowDrawBehavior", "Bow_DrawingBehavior", "Bow_ReleaseType_Behavior"],
};

/// `donor_graph` (packed) with `attack` of `source` (packfile XML) grafted in as an upper-body layer weighted `upper_weights` (per target bone), its clips and the donor's
/// ready/equip/unequip slots playing `clips`; `bones` maps source bone indices the attack names to target ones. Packed, re-read and checked.
pub(crate) fn finish_profile(
    donor_graph: &[u8],
    source: &str,
    clips: &[StagedSkyrimActorClip],
    upper_weights: &[f32],
    bones: &BTreeMap<usize, usize>,
    first_person: bool,
    attack: &AttackNodes<'_>,
) -> Result<Vec<u8>, ConversionError> {
    let donor = havok_native::api::havok_hkx_to_xml(donor_graph).map_err(ConversionError::external)?;
    let xml = graft(&donor, source, clips, upper_weights, bones, first_person, attack)?;
    let xml = super::equipment_graph::retime_equipment(
        &xml,
        &[clip_path(clips, "Animations/Bow_Equip.hkx", first_person)?],
        &[clip_path(
            clips,
            "Animations/Bow_Unequip.hkx",
            first_person,
        )?],
        true,
    )?;
    crate::source_rig::validate_fo4_havok_xml_signatures(&xml).map_err(ConversionError::external)?;
    let graph_bytes = havok_native::api::havok_xml_to_hkx(&xml).map_err(ConversionError::external)?;
    let reread = havok_native::api::havok_hkx_to_xml(&graph_bytes).map_err(ConversionError::external)?;
    validate(&reread, attack.required)?;
    Ok(graph_bytes)
}

fn read(path: &Path) -> Result<Vec<u8>, ConversionError> {
    source_vfs::read(path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))
}

fn read_xml(path: &Path) -> Result<String, ConversionError> {
    havok_native::api::havok_hkx_to_xml(&read(path)?)
        .map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))
}

fn graft(
    donor: &str,
    source: &str,
    clips: &[StagedSkyrimActorClip],
    upper_weights: &[f32],
    bones: &BTreeMap<usize, usize>,
    first_person: bool,
    attack: &AttackNodes<'_>,
) -> Result<String, ConversionError> {
    let target = roxmltree::Document::parse(donor).map_err(ConversionError::external)?;
    let source = roxmltree::Document::parse(source).map_err(ConversionError::external)?;
    let target_objects = objects(&target);
    let source_objects = objects(&source);
    let attack_root = named(&source_objects, attack.root)?;
    let modifier_root = attack.modifier.map(|name| named(&source_objects, name)).transpose()?;
    let mut closure = closure(&source_objects, attack_root)?;
    if let Some(modifier_root) = modifier_root {
        closure.extend(self::closure(&source_objects, modifier_root)?);
    }
    let mut edits = Vec::new();
    let source_vars = strings(&source, "variableNames")?;
    let source_events = strings(&source, "eventNames")?;
    let variables = merge_variables(&source, &target, &closure, &source_objects, &mut edits)?;
    let events = merge_events(&source, &target, &mut edits)?;
    let mut next = target_objects
        .keys()
        .filter_map(|id| id.strip_prefix('#')?.parse::<usize>().ok())
        .max()
        .ok_or(ConversionError::InvalidData("bow donor has no object IDs".into()))?
        + 1;
    let ids: BTreeMap<_, _> = closure
        .iter()
        .map(|id| (id.clone(), take_id(&mut next)))
        .collect();
    let mut appended = String::new();
    let mut registry = DescriptorRegistry::for_contents_version("hk_2014.1.0-r1");
    // FO4 hands a BowAttack direct-at the player's look as it hands NPCs their target, so the 3P aim drops the source's NPC-only gate.
    // First person keeps it: FO4's 1P gun graph has no direct-at, the camera aims.
    let player_aim: BTreeSet<&str> = closure
        .iter()
        .map(|id| source_objects[id.as_str()])
        .filter(|node| !first_person && node.attribute("class") == Some("BSDirectAtModifier"))
        .filter_map(|node| text(node, "variableBindingSet"))
        .collect();
    let context = Context {
        ids: &ids,
        variables: &variables,
        events: &events,
        source_vars: &source_vars,
        source_events: &source_events,
        bones,
        player_aim: &player_aim,
    };
    for id in &closure {
        let node = source_objects[id.as_str()];
        let class = node
            .attribute("class")
            .ok_or(ConversionError::InvalidData("bow source object has no class".into()))?;
        let descriptor = registry
            .get(class).map_err(ConversionError::external)?
            .cloned()
            .ok_or_else(|| ConversionError::Unsupported(format!("unsupported FO4 bow node {class}")))?;
        let members = registry.get_all_members(class).map_err(ConversionError::external)?;
        let mut body = String::new();
        if class == "BSDirectAtModifier" {
            body.push_str(&direct_at(node, &context)?);
        } else {
            for child in node.children().filter(roxmltree::Node::is_element) {
                let name = child.attribute("name").unwrap_or("");
                if !members.iter().any(|member| member.name == name) {
                    return Err(ConversionError::InvalidData(format!(
                        "source bow member {class}.{name} has no target counterpart"
                    )));
                }
                if class == "hkbTwistModifier" && name == "enable" {
                    body.push_str(&field(name, if first_person { "false" } else { "true" }));
                } else if class == "hkbClipGenerator" && name == "animationName" {
                    let path = text(node, name)
                        .ok_or(ConversionError::InvalidData("bow clip path is empty".into()))?
                        .replace('\\', "/");
                    body.push_str(&field(name, &clip_path(clips, &path, first_person)?));
                } else if class == "hkbClipGenerator" && name == "animationBindingIndex" {
                    body.push_str(&field(name, "-1"));
                } else {
                    body.push_str(&import_node(child, &context)?);
                }
            }
        }
        appended.push_str(&format!(
            "<hkobject name=\"{}\" class=\"{class}\" signature=\"{}\">{body}</hkobject>",
            ids[id], descriptor.signature
        ));
    }
    replace_equipment_clips(&target_objects, clips, first_person, &mut edits)?;
    let root = target_objects
        .values()
        .find(|node| node.attribute("class") == Some("hkbBehaviorGraph"))
        .and_then(|node| param(*node, "rootGenerator"))
        .ok_or(ConversionError::InvalidData("bow donor has no root generator".into()))?;
    let donor_root = root.text().ok_or(ConversionError::InvalidData("bow donor root is empty".into()))?;
    let idle = take_id(&mut next);
    let attack = take_id(&mut next);
    let idle_transitions = take_id(&mut next);
    let attack_transitions = take_id(&mut next);
    let machine = take_id(&mut next);
    let lower_mask = take_id(&mut next);
    let upper_mask = take_id(&mut next);
    let lower = take_id(&mut next);
    let upper = take_id(&mut next);
    let blend = take_id(&mut next);
    let active_binding = take_id(&mut next);
    let active = take_id(&mut next);
    let wrapper = take_id(&mut next);
    let attack_wrapper = take_id(&mut next);
    appended.push_str(&state(
        &idle,
        "B21BowReady",
        0,
        donor_root,
        &idle_transitions,
    ));
    appended.push_str(&state(
        &attack,
        "B21BowAttack",
        1,
        if modifier_root.is_some() { &attack_wrapper } else { &ids[attack_root] },
        &attack_transitions,
    ));
    appended.push_str(&transition_array(
        &idle_transitions,
        &[transition(events["bowAttackStart"], 1)],
    ));
    let stops = [
        "attackStop",
        "weaponSheathe",
        "unEquip",
        "staggerStart",
        "recoilStart",
        "forceIdle",
    ];
    appended.push_str(&transition_array(
        &attack_transitions,
        &stops
            .iter()
            .map(|event| transition(events[*event], 0))
            .collect::<Vec<_>>(),
    ));
    if let Some(modifier_root) = modifier_root {
        appended.push_str(&modifier_generator(
            &attack_wrapper,
            "B21SourceBowAttack",
            &ids[modifier_root],
            &ids[attack_root],
        ));
    }
    appended.push_str(&state_machine(&machine, "B21SourceBowAction", &[&idle, &attack]));
    appended.push_str(&weights(&upper_mask, upper_weights));
    appended.push_str(&weights(
        &lower_mask,
        &upper_weights
            .iter()
            .map(|weight| 1.0 - weight)
            .collect::<Vec<_>>(),
    ));
    appended.push_str(&blend_child(&lower, donor_root, &lower_mask, 1));
    appended.push_str(&blend_child(&upper, &machine, &upper_mask, 0));
    appended.push_str(&format!("<hkobject name=\"{blend}\" class=\"hkbBlenderGenerator\" signature=\"0xce45c088\">{}{}{}{}{}{}{}{}{}{}<hkparam name=\"children\" numelements=\"2\">{lower} {upper}</hkparam></hkobject>", field("variableBindingSet", "null"), field("userData", "0"), field("name", "B21SourceBowLayers"), field("referencePoseWeightThreshold", "0"), field("blendParameter", "0"), field("minCyclicBlendParameter", "0"), field("maxCyclicBlendParameter", "1"), field("indexOfSyncMasterChild", "0"), field("flags", "0"), field("subtractLastChild", "false")));
    appended.push_str(&format!("<hkobject name=\"{active_binding}\" class=\"hkbVariableBindingSet\" signature=\"0xe942f339\"><hkparam name=\"bindings\" numelements=\"1\"><hkobject>{}{}{}{}</hkobject></hkparam>{}</hkobject>",field("memberPath","bIsActive0"),field("variableIndex",&variables["B21SourceBowActive"].to_string()),field("bitIndex","-1"),field("bindingType","BINDING_TYPE_VARIABLE"),field("indexOfBindingToEnable","-1")));
    appended.push_str(&format!("<hkobject name=\"{active}\" class=\"BSIsActiveModifier\" signature=\"0x5bf1f5cf\">{}{}{}{}{}{}</hkobject>",field("variableBindingSet",&active_binding),field("userData","0"),field("name","B21SourceBowActive"),field("enable","true"),field("bIsActive0","false"),field("bInvertActive0","false")));
    appended.push_str(&modifier_generator(
        &wrapper,
        "B21SourceBowProfile",
        &active,
        &blend,
    ));
    edits.push((root.range(), field("rootGenerator", &wrapper)));
    let end = donor
        .rfind("</hksection>")
        .ok_or(ConversionError::InvalidData("bow donor has no data section end".into()))?;
    edits.push((end..end, appended));
    apply_edits(donor, edits)
}

struct Context<'a> {
    ids: &'a BTreeMap<String, String>,
    variables: &'a BTreeMap<String, usize>,
    events: &'a BTreeMap<String, usize>,
    source_vars: &'a [String],
    source_events: &'a [String],
    bones: &'a BTreeMap<usize, usize>,
    /// The binding sets of the direct-at modifiers that aim the player too.
    player_aim: &'a BTreeSet<&'a str>,
}

/// A `player_aim` binding row that enables its direct-at only for NPCs (`enable` <- `IsNPC`).
fn npc_gate(row: roxmltree::Node<'_, '_>, context: &Context<'_>) -> bool {
    text(row, "memberPath") == Some("enable")
        && text(row, "bindingType") == Some("BINDING_TYPE_VARIABLE")
        && text(row, "variableIndex")
            .and_then(|index| context.source_vars.get(index.parse::<usize>().ok()?))
            .is_some_and(|name| name == "IsNPC")
        && row
            .parent()
            .and_then(|bindings| bindings.parent())
            .and_then(|set| set.attribute("name"))
            .is_some_and(|id| context.player_aim.contains(id))
}

fn import_node(node: roxmltree::Node<'_, '_>, context: &Context<'_>) -> Result<String, ConversionError> {
    if node.has_tag_name("hkobject") && npc_gate(node, context) {
        return Ok(String::new());
    }
    if node.has_tag_name("hkobject")
        && text(node, "bindingType") == Some("BINDING_TYPE_CHARACTER_PROPERTY")
    {
        if text(node, "memberPath") != Some("enable") || text(node, "variableIndex") != Some("0") {
            return Err(ConversionError::Unsupported("unsupported source bow character property".into()));
        }
        return Ok(String::new());
    }
    let mut output = format!("<{}", node.tag_name().name());
    for attr in node.attributes() {
        if attr.name() == "numelements" && node.attribute("name") == Some("bindings") {
            let count: usize = node
                .children()
                .filter(roxmltree::Node::is_element)
                .map(|row| {
                    if text(row, "bindingType") == Some("BINDING_TYPE_CHARACTER_PROPERTY") || npc_gate(row, context) {
                        0
                    } else if matches!(
                        text(row, "memberPath"),
                        Some("limitHeadingDegrees" | "limitPitchDegrees")
                    ) {
                        2
                    } else {
                        1
                    }
                })
                .sum();
            output.push_str(&format!(" numelements=\"{count}\""));
        } else {
            output.push_str(&format!(" {}=\"{}\"", attr.name(), escape(attr.value())));
        }
    }
    output.push('>');
    if node.children().any(|child| child.is_element()) {
        for child in node.children().filter(roxmltree::Node::is_element) {
            output.push_str(&import_node(child, context)?);
        }
    } else {
        let name = node.attribute("name").unwrap_or("");
        let original = node.text().unwrap_or("").trim();
        let value = if original.starts_with('#') {
            original
                .split_whitespace()
                .map(|id| {
                    context
                        .ids
                        .get(id)
                        .cloned()
                        .ok_or_else(|| ConversionError::InvalidData(format!("unresolved bow graph object {id}")))
                })
                .collect::<Result<Vec<_>, _>>()?
                .join(" ")
        } else if name == "indexOfBindingToEnable"
            && node.parent().is_some_and(|parent| {
                parent.descendants().any(|row| {
                    text(row, "bindingType") == Some("BINDING_TYPE_CHARACTER_PROPERTY") || npc_gate(row, context)
                })
            })
        {
            "-1".into()
        } else if matches!(name, "sourceBoneIndex" | "startBoneIndex" | "endBoneIndex") {
            remap_bone(original, context.bones)?
        } else if matches!(
            name,
            "variableIndex" | "syncVariableIndex" | "assignmentVariableIndex"
        ) {
            remap(original, context.source_vars, context.variables)?
        } else if name == "id"
            || name.ends_with("EventId")
            || matches!(name, "eventId" | "assignmentEventIndex")
        {
            remap(original, context.source_events, context.events)?
        } else if name == "expression" {
            original
                .replace("bowZoomStart", "BowZoomStart")
                .replace("bowZoomStop", "BowZoomStop")
        } else if name == "memberPath" {
            match original {
                "offsetHeadingDegrees" => "initialHeadingOffset",
                "offsetPitchDegrees" => "initialPitchOffset",
                _ => original,
            }
            .into()
        } else {
            original.into()
        };
        output.push_str(&escape(&value));
    }
    output.push_str(&format!("</{}>", node.tag_name().name()));
    if node.has_tag_name("hkobject") {
        if let Some(source @ ("limitHeadingDegrees" | "limitPitchDegrees")) =
            text(node, "memberPath")
        {
            let targets = if source == "limitHeadingDegrees" {
                ["limitHeadingDegreesCCW", "limitHeadingDegreesCW"]
            } else {
                ["limitPitchDegreesUp", "limitPitchDegreesDown"]
            };
            return Ok(targets
                .iter()
                .map(|target| {
                    output.replace(&field("memberPath", source), &field("memberPath", target))
                })
                .collect());
        }
    }
    Ok(output)
}

/// `Root`, bone 0 of FO4's third- and first-person character skeletons.
const ROOT_BONE: &str = "0";

fn direct_at(node: roxmltree::Node<'_, '_>, context: &Context<'_>) -> Result<String, ConversionError> {
    let mut result = String::new();
    for name in [
        "variableBindingSet",
        "userData",
        "name",
        "enable",
        "onGain",
        "offGain",
        "directAtCameraX",
        "directAtCameraY",
        "directAtCameraZ",
        "active",
        "currentHeadingOffset",
        "currentPitchOffset",
        "startBoneIndex",
        "endBoneIndex",
    ] {
        result.push_str(&import_node(
            param(node, name).ok_or_else(|| ConversionError::InvalidData(format!("source bow aim lacks {name}")))?,
            context,
        )?);
    }
    for (source, targets) in [
        ("directAtTarget", &["directAtOn"][..]),
        (
            "limitHeadingDegrees",
            &["limitHeadingDegreesCCW", "limitHeadingDegreesCW"][..],
        ),
        (
            "limitPitchDegrees",
            &["limitPitchDegreesUp", "limitPitchDegreesDown"][..],
        ),
        ("offsetHeadingDegrees", &["initialHeadingOffset"][..]),
        ("offsetPitchDegrees", &["initialPitchOffset"][..]),
    ] {
        let value = text(node, source).ok_or_else(|| ConversionError::InvalidData(format!("source bow aim lacks {source}")))?;
        for target in targets {
            result.push_str(&field(target, value));
        }
    }
    // FO4 turns the chain until the source bone's +Y meets the target (BSDirectAtModifierUtils::modifyInternal, CharacterFwd). The source's own bone, the chest,
    // faces well off the arrow in the side-on draw and twisted NPCs square to their target; FO4's rifle aims from the root (RifleReady_DirectAt) instead.
    result.push_str(&field("sourceBoneIndex", ROOT_BONE));
    result.push_str(&field("target", "AppSupplied"));
    result.push_str(&field("context", "BowAttack"));
    result.push_str(&field("offsetsCharacterRelative", "true"));
    result.push_str(&field("useCurrentSourceBonePoseEventId", "-1"));
    result.push_str(&field("snapToTargetEventId", "-1"));
    Ok(result)
}

fn remap_bone(value: &str, bones: &BTreeMap<usize, usize>) -> Result<String, ConversionError> {
    let source = value.parse::<i32>().map_err(ConversionError::external)?;
    if source < 0 {
        return Ok(value.into());
    }
    bones
        .get(&(source as usize))
        .map(usize::to_string)
        .ok_or_else(|| ConversionError::InvalidData(format!("unbound bow modifier bone {source}")))
}

fn bone_map(
    source: &SkeletonRecord,
    target: &SkeletonRecord,
) -> Result<BTreeMap<usize, usize>, ConversionError> {
    let source_pose = super::target_reference_pose(source)?;
    let target_pose = super::target_reference_pose(target)?;
    let names = super::actor_bone_map(&source_pose, &target_pose, true)?;
    Ok(source
        .bone_names
        .iter()
        .enumerate()
        .filter_map(|(index, name)| {
            let mapped = names.get(name).unwrap_or(name);
            target
                .bone_names
                .iter()
                .position(|candidate| candidate.eq_ignore_ascii_case(mapped))
                .map(|target| (index, target))
        })
        .collect())
}

fn merge_variables(
    source: &roxmltree::Document<'_>,
    target: &roxmltree::Document<'_>,
    closure: &BTreeSet<String>,
    objects: &BTreeMap<&str, roxmltree::Node<'_, '_>>,
    edits: &mut Vec<(Range<usize>, String)>,
) -> Result<BTreeMap<String, usize>, ConversionError> {
    let source_names = strings(source, "variableNames")?;
    let mut names = strings(target, "variableNames")?;
    let original = names.len();
    let infos = rows(source, "variableInfos")?;
    let target_infos = rows(target, "variableInfos")?;
    let values = rows(source, "wordVariableValues")?;
    let mut indices = BTreeSet::new();
    for id in closure {
        for node in objects[id.as_str()]
            .descendants()
            .filter(roxmltree::Node::is_element)
        {
            if node.attribute("name") == Some("expression") {
                let tokens: BTreeSet<_> = node
                    .text()
                    .unwrap_or("")
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .collect();
                indices.extend(
                    source_names.iter().enumerate().filter_map(|(index, name)| {
                        tokens.contains(name.as_str()).then_some(index)
                    }),
                );
            }
            if matches!(
                node.attribute("name"),
                Some("variableIndex" | "syncVariableIndex" | "assignmentVariableIndex")
            ) {
                if node.parent().is_some_and(|row| {
                    text(row, "bindingType") == Some("BINDING_TYPE_CHARACTER_PROPERTY")
                }) {
                    continue;
                }
                let index = node
                    .text()
                    .unwrap_or("-1")
                    .parse::<i32>().map_err(ConversionError::external)?;
                if index >= 0 {
                    indices.insert(index as usize);
                }
            }
            if node.attribute("name") == Some("bindingType")
                && node.text() == Some("BINDING_TYPE_CHARACTER_PROPERTY")
            {
                let row = node.parent().ok_or(ConversionError::InvalidData("bow property binding has no row".into()))?;
                if text(row, "memberPath") != Some("enable")
                    || text(row, "variableIndex") != Some("0")
                    || strings(source, "characterPropertyNames")?
                        .first()
                        .map(String::as_str)
                        != Some("IsThirdPerson")
                {
                    return Err(ConversionError::Unsupported("source bow requires an unsupported character property".into()));
                }
            }
        }
    }
    let (mut new_names, mut new_infos, mut new_values) =
        (String::new(), String::new(), String::new());
    for index in indices {
        let name = source_names
            .get(index)
            .ok_or(ConversionError::InvalidData("bow variable index out of range".into()))?;
        if let Some(existing) = names
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(name))
        {
            if text(
                *infos.get(index).ok_or(ConversionError::Missing("bow variable type missing".into()))?,
                "type",
            ) != text(
                *target_infos
                    .get(existing)
                    .ok_or(ConversionError::Missing("target bow variable type missing".into()))?,
                "type",
            ) {
                return Err(ConversionError::InvalidData(format!(
                    "source and target bow variable {name} have different types"
                )));
            }
            continue;
        }
        let info = *infos.get(index).ok_or(ConversionError::Missing("bow variable type missing".into()))?;
        let value = *values
            .get(index)
            .ok_or(ConversionError::Missing("bow variable initial value missing".into()))?;
        if !matches!(
            text(info, "type"),
            Some(
                "VARIABLE_TYPE_BOOL"
                    | "VARIABLE_TYPE_INT8"
                    | "VARIABLE_TYPE_INT16"
                    | "VARIABLE_TYPE_INT32"
                    | "VARIABLE_TYPE_REAL"
            )
        ) {
            return Err(ConversionError::Unsupported(format!("unsupported source bow variable {name}")));
        }
        names.push(name.clone());
        new_names.push_str(&format!("<hkcstring>{}</hkcstring>", escape(name)));
        new_infos.push_str(&source.input_text()[info.range()]);
        new_values.push_str(&source.input_text()[value.range()]);
    }
    names.push("B21SourceBowActive".into());
    new_names.push_str("<hkcstring>B21SourceBowActive</hkcstring>");
    new_infos.push_str("<hkobject><hkparam name=\"role\"><hkobject><hkparam name=\"role\">ROLE_DEFAULT</hkparam><hkparam name=\"flags\">FLAG_NONE</hkparam></hkobject></hkparam><hkparam name=\"type\">VARIABLE_TYPE_BOOL</hkparam></hkobject>");
    new_values.push_str("<hkobject><hkparam name=\"value\">0</hkparam></hkobject>");
    for (name, extra) in [
        ("variableNames", new_names),
        ("variableInfos", new_infos),
        ("wordVariableValues", new_values),
    ] {
        append_array(target, name, names.len() - original, &extra, edits)?;
    }
    let mut mapping: BTreeMap<_, _> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.clone(), i))
        .collect();
    for source in source_names {
        if let Some(i) = names
            .iter()
            .position(|name| name.eq_ignore_ascii_case(&source))
        {
            mapping.insert(source, i);
        }
    }
    Ok(mapping)
}

fn merge_events(
    source: &roxmltree::Document<'_>,
    target: &roxmltree::Document<'_>,
    edits: &mut Vec<(Range<usize>, String)>,
) -> Result<BTreeMap<String, usize>, ConversionError> {
    let mut names = strings(target, "eventNames")?;
    let original = names.len();
    let mut extra = String::new();
    let source_names = strings(source, "eventNames")?;
    let source_flags = rows(source, "eventInfos")?
        .into_iter()
        .map(event_flags)
        .collect::<Result<Vec<_>, _>>()?;
    let mut flags = rows(target, "eventInfos")?
        .into_iter()
        .map(event_flags)
        .collect::<Result<Vec<_>, _>>()?;
    if flags.len() != names.len() || source_flags.len() != source_names.len() {
        return Err(ConversionError::InvalidData("bow event flags disagree with names".into()));
    }
    for (source_name, source_flag) in source_names
        .iter()
        .map(String::as_str)
        .zip(source_flags)
        .chain(
            [
                "bowReset",
                "unEquip",
                "staggerStart",
                "recoilStart",
                "forceIdle",
            ]
            .map(|name| (name, 0)),
        )
    {
        let name = event_name(source_name);
        if let Some(index) = names
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(name))
        {
            flags[index] |= source_flag;
        } else {
            names.push(name.into());
            extra.push_str(&format!("<hkcstring>{}</hkcstring>", escape(name)));
            flags.push(source_flag);
        }
    }
    append_array(target, "eventNames", names.len() - original, &extra, edits)?;
    edits.push((
        array(target, "eventInfos")?.range(),
        format!(
            "<hkparam name=\"eventInfos\" numelements=\"{}\">{}</hkparam>",
            flags.len(),
            flags
                .iter()
                .map(|flag| format!(
                    "<hkobject><hkparam name=\"flags\">{flag}</hkparam></hkobject>"
                ))
                .collect::<String>()
        ),
    ));
    let mut mapping: BTreeMap<_, _> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.clone(), i))
        .collect();
    for name in source_names {
        if let Some(i) = names
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(event_name(&name)))
        {
            mapping.insert(name, i);
        }
    }
    for name in [
        "bowAttackStart",
        "attackStop",
        "weaponSheathe",
        "unEquip",
        "staggerStart",
        "recoilStart",
        "forceIdle",
        "bowReset",
    ] {
        let index = names
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(name))
            .ok_or_else(|| ConversionError::Missing(format!("bow event {name} missing")))?;
        mapping.insert(name.into(), index);
    }
    Ok(mapping)
}

fn event_name(name: &str) -> &str {
    match name {
        "bowDrawn" => "BowDrawn",
        "bowZoomStart" => "BowZoomStart",
        "bowZoomStop" => "BowZoomStop",
        _ => name,
    }
}

fn event_flags(node: roxmltree::Node<'_, '_>) -> Result<u32, ConversionError> {
    let value = text(node, "flags").ok_or(ConversionError::Missing("bow event flags missing".into()))?;
    if let Ok(number) = value.parse::<u32>() {
        return Ok(number);
    }
    value
        .split('|')
        .map(str::trim)
        .try_fold(0, |bits, flag| match flag {
            "FLAG_SILENT" => Ok(bits | 1),
            "FLAG_SYNC_POINT" => Ok(bits | 2),
            _ => Err(ConversionError::Unsupported(format!("unsupported bow event flag {flag}"))),
        })
}

fn replace_equipment_clips(
    objects: &BTreeMap<&str, roxmltree::Node<'_, '_>>,
    clips: &[StagedSkyrimActorClip],
    first: bool,
    edits: &mut Vec<(Range<usize>, String)>,
) -> Result<(), ConversionError> {
    let mut counts = [0, 0, 0];
    for node in objects
        .values()
        .filter(|n| n.attribute("class") == Some("hkbClipGenerator"))
    {
        let name = text(*node, "animationName")
            .unwrap_or("")
            .replace('\\', "/")
            .to_ascii_lowercase();
        let stem = name
            .rsplit('/')
            .next()
            .unwrap_or("")
            .split('.')
            .next()
            .unwrap_or("");
        let selected = if stem.starts_with("wpnidleready")
            || stem == "wpnidlesighted"
            || stem == "sneakwpnidleready"
        {
            Some((0, "Animations/Bow_IdleHeld.hkx"))
        } else if matches!(stem, "wpnequip" | "wpnequipfast") {
            Some((1, "Animations/Bow_Equip.hkx"))
        } else if stem == "wpnunequip" {
            Some((2, "Animations/Bow_Unequip.hkx"))
        } else {
            None
        };
        let Some((kind, path)) = selected else {
            continue;
        };
        counts[kind] += 1;
        let p = param(*node, "animationName").ok_or(ConversionError::InvalidData("donor bow slot has no animation path".into()))?;
        edits.push((
            p.range(),
            field("animationName", &clip_path(clips, path, first)?),
        ));
        for (name, value) in [
            ("animationBindingIndex", "-1"),
            ("cropStartAmountLocalTime", "0"),
            ("cropEndAmountLocalTime", "0"),
            ("enforcedDuration", "0"),
        ] {
            if let Some(p) = param(*node, name) {
                edits.push((p.range(), field(name, value)));
            }
        }
    }
    if counts.contains(&0) {
        return Err(ConversionError::InvalidData(format!(
            "bow donor lacks ready/equip/unequip slots: {counts:?}"
        )));
    }
    Ok(())
}

fn clip_path(clips: &[StagedSkyrimActorClip], source: &str, first: bool) -> Result<String, ConversionError> {
    let root = if first {
        "Actors/Character/_1stPerson/"
    } else {
        "Actors/Character/"
    };
    let source = format!("{root}{source}");
    let clip = clips
        .iter()
        .find(|clip| clip.contract.source_path.eq_ignore_ascii_case(&source))
        .ok_or_else(|| ConversionError::InvalidData(format!("source bow clip not staged: {source}")))?;
    Ok(clip
        .contract
        .output_path
        .strip_prefix(root)
        .ok_or(ConversionError::InvalidData("bow output clip escapes actor root".into()))?
        .replace('/', "\\"))
}

fn upper_weights(
    character: &str,
    source: &SkeletonRecord,
    target: &SkeletonRecord,
) -> Result<Vec<f32>, ConversionError> {
    let doc = roxmltree::Document::parse(character).map_err(ConversionError::external)?;
    let names = strings(&doc, "characterPropertyNames")?;
    let index = names
        .iter()
        .position(|name| name == "UpperBody")
        .ok_or(ConversionError::InvalidData("source bow character has no UpperBody mask".into()))?;
    let values = rows(&doc, "wordVariableValues")?;
    let variant = text(
        *values
            .get(index)
            .ok_or(ConversionError::Missing("source bow property value missing".into()))?,
        "value",
    )
    .ok_or(ConversionError::InvalidData("source bow property is empty".into()))?
    .parse::<usize>().map_err(ConversionError::external)?;
    let refs = array(&doc, "variantVariableValues")?
        .text()
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>();
    let id = *refs.get(variant).ok_or(ConversionError::Missing("source bow mask variant missing".into()))?;
    let obs = objects(&doc);
    let weights = param(
        *obs.get(id).ok_or(ConversionError::Missing("source bow mask object missing".into()))?,
        "boneWeights",
    )
    .ok_or(ConversionError::Missing("source bow mask values missing".into()))?
    .text()
    .unwrap_or("")
    .split_whitespace()
    .map(str::parse::<f32>)
    .collect::<Result<Vec<_>, _>>().map_err(ConversionError::external)?;
    if weights.len() > source.bone_names.len()
        || weights
            .iter()
            .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
    {
        return Err(ConversionError::InvalidData("source bow upper-body weights are invalid".into()));
    }
    let source_pose = super::target_reference_pose(source)?;
    let target_pose = super::target_reference_pose(target)?;
    let mapping = super::actor_bone_map(&source_pose, &target_pose, true)?;
    let inverse: BTreeMap<_, _> = mapping
        .into_iter()
        .filter_map(|(from, to)| {
            Some((
                target
                    .bone_names
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(&to))?,
                source
                    .bone_names
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(&from))?,
            ))
        })
        .collect();
    let mut result = vec![0.0; target.bone_names.len()];
    for (index, weight) in result.iter_mut().enumerate() {
        let mut ancestor = index as i32;
        while ancestor >= 0 {
            if let Some(source) = inverse.get(&(ancestor as usize)) {
                *weight = weights.get(*source).copied().unwrap_or(0.0);
                break;
            }
            ancestor = i32::from(target.parent_indices[ancestor as usize]);
        }
    }
    Ok(result)
}

pub(crate) fn validate(xml: &str, required: &[&str]) -> Result<(), ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(ConversionError::external)?;
    let obs = objects(&doc);
    for name in ["B21SourceBowProfile", "B21SourceBowLayers"].iter().chain(required) {
        named(&obs, name)?;
    }
    let variables = strings(&doc, "variableNames")?;
    if !variables.iter().any(|n| n == "B21SourceBowActive") {
        return Err(ConversionError::InvalidData("source bow profile has no active producer".into()));
    }
    for node in obs.values() {
        for leaf in node
            .descendants()
            .filter(|n| n.is_element() && !n.children().any(|c| c.is_element()))
        {
            for id in leaf
                .text()
                .unwrap_or("")
                .split_whitespace()
                .filter(|t| t.starts_with('#'))
            {
                if !obs.contains_key(id) {
                    return Err(ConversionError::InvalidData(format!("source bow graph has unresolved {id}")));
                }
            }
        }
    }
    Ok(())
}

fn closure(
    objects: &BTreeMap<&str, roxmltree::Node<'_, '_>>,
    root: &str,
) -> Result<BTreeSet<String>, ConversionError> {
    let mut seen = BTreeSet::new();
    let mut pending = vec![root.to_string()];
    while let Some(id) = pending.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let node = objects
            .get(id.as_str())
            .ok_or_else(|| ConversionError::Missing(format!("missing source bow object {id}")))?;
        for leaf in node
            .descendants()
            .filter(|n| n.is_element() && !n.children().any(|c| c.is_element()))
        {
            for token in leaf
                .text()
                .unwrap_or("")
                .split_whitespace()
                .filter(|v| v.starts_with('#'))
            {
                pending.push(token.into());
            }
        }
    }
    Ok(seen)
}
fn remap(
    value: &str,
    names: &[String],
    mapped: &BTreeMap<String, usize>,
) -> Result<String, ConversionError> {
    let index = value.parse::<i32>().map_err(ConversionError::external)?;
    if index < 0 {
        return Ok(value.into());
    }
    let name = names
        .get(index as usize)
        .ok_or(ConversionError::InvalidData("bow graph index out of range".into()))?;
    mapped
        .get(name)
        .map(usize::to_string)
        .ok_or_else(|| ConversionError::InvalidData(format!("bow graph index {name} was not mapped")))
}
fn objects<'a, 'i>(doc: &'a roxmltree::Document<'i>) -> BTreeMap<&'a str, roxmltree::Node<'a, 'i>> {
    doc.descendants()
        .filter(|n| n.has_tag_name("hkobject") && n.attribute("class").is_some())
        .filter_map(|n| n.attribute("name").map(|id| (id, n)))
        .collect()
}
fn named<'a>(
    objects: &BTreeMap<&'a str, roxmltree::Node<'_, '_>>,
    name: &str,
) -> Result<&'a str, ConversionError> {
    objects
        .iter()
        .find(|(_, n)| text(**n, "name") == Some(name))
        .map(|(id, _)| *id)
        .ok_or_else(|| ConversionError::InvalidData(format!("bow graph lacks {name}")))
}
fn param<'a, 'i>(node: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    node.children().find(|c| c.attribute("name") == Some(name))
}
fn text<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    param(node, name).and_then(|p| p.text()).map(str::trim)
}
fn array<'a, 'i>(
    doc: &'a roxmltree::Document<'i>,
    name: &str,
) -> Result<roxmltree::Node<'a, 'i>, ConversionError> {
    doc.descendants()
        .find(|n| n.attribute("name") == Some(name))
        .ok_or_else(|| ConversionError::InvalidData(format!("bow graph has no {name}")))
}
fn rows<'a, 'i>(
    doc: &'a roxmltree::Document<'i>,
    name: &str,
) -> Result<Vec<roxmltree::Node<'a, 'i>>, ConversionError> {
    Ok(array(doc, name)?
        .children()
        .filter(roxmltree::Node::is_element)
        .collect())
}
fn strings(doc: &roxmltree::Document<'_>, name: &str) -> Result<Vec<String>, ConversionError> {
    Ok(rows(doc, name)?
        .iter()
        .map(|n| n.text().unwrap_or("").into())
        .collect())
}
fn append_array(
    doc: &roxmltree::Document<'_>,
    name: &str,
    count: usize,
    extra: &str,
    edits: &mut Vec<(Range<usize>, String)>,
) -> Result<(), ConversionError> {
    if count == 0 {
        return Ok(());
    }
    let node = array(doc, name)?;
    let original = node
        .attribute("numelements")
        .ok_or(ConversionError::Missing("bow array count missing".into()))?
        .parse::<usize>().map_err(ConversionError::external)?;
    let old = &doc.input_text()[node.range()];
    let inside = if node.children().any(|c| c.is_element()) {
        let a = old.find('>').unwrap() + 1;
        let b = old.rfind("</hkparam>").ok_or(ConversionError::InvalidData("bow array is not closed".into()))?;
        &old[a..b]
    } else {
        node.text().unwrap_or("")
    };
    edits.push((
        node.range(),
        format!(
            "<hkparam name=\"{name}\" numelements=\"{}\">{inside}{extra}</hkparam>",
            original + count
        ),
    ));
    Ok(())
}
fn apply_edits(xml: &str, mut edits: Vec<(Range<usize>, String)>) -> Result<String, ConversionError> {
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut previous = xml.len();
    let mut output = xml.to_string();
    for (range, replacement) in edits {
        if range.end > previous {
            return Err(ConversionError::InvalidData("overlapping source bow graph edits".into()));
        }
        previous = range.start;
        output.replace_range(range, &replacement);
    }
    Ok(output)
}
fn take_id(next: &mut usize) -> String {
    let id = format!("#{:04}", *next);
    *next += 1;
    id
}
pub(crate) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
pub(crate) fn field(name: &str, value: &str) -> String {
    format!("<hkparam name=\"{name}\">{}</hkparam>", escape(value))
}
fn modifier_generator(id: &str, name: &str, modifier: &str, generator: &str) -> String {
    format!(
        "<hkobject name=\"{id}\" class=\"hkbModifierGenerator\" signature=\"0xc499fc9e\">{}{}{}{}{}</hkobject>",
        field("variableBindingSet", "null"),
        field("userData", "0"),
        field("name", name),
        field("modifier", modifier),
        field("generator", generator)
    )
}
pub(crate) fn state(id: &str, name: &str, index: i32, generator: &str, transitions: &str) -> String {
    format!(
        "<hkobject name=\"{id}\" class=\"hkbStateMachineStateInfo\" signature=\"0x39d76713\">{}<hkparam name=\"listeners\" numelements=\"0\"></hkparam>{}{}{}{}{}{}{}{}</hkobject>",
        field("variableBindingSet", "null"),
        field("enterNotifyEvents", "null"),
        field("exitNotifyEvents", "null"),
        field("transitions", transitions),
        field("generator", generator),
        field("name", name),
        field("stateId", &index.to_string()),
        field("probability", "1"),
        field("enable", "true")
    )
}
pub(crate) fn state_machine(id: &str, name: &str, states: &[&str]) -> String {
    format!(
        "<hkobject name=\"{id}\" class=\"hkbStateMachine\" signature=\"0xa5896bcf\">{}{}{}<hkparam name=\"eventToSendWhenStateOrTransitionChanges\"><hkobject>{}{}</hkobject></hkparam>{}{}{}{}{}{}{}{}{}{}{}<hkparam name=\"states\" numelements=\"{}\">{}</hkparam>{}</hkobject>",
        field("variableBindingSet", "null"),
        field("userData", "0"),
        field("name", name),
        field("id", "-1"),
        field("payload", "null"),
        field("startStateIdSelector", "null"),
        field("startStateId", "0"),
        field("returnToPreviousStateEventId", "-1"),
        field("randomTransitionEventId", "-1"),
        field("transitionToNextHigherStateEventId", "-1"),
        field("transitionToNextLowerStateEventId", "-1"),
        field("syncVariableIndex", "-1"),
        field("wrapAroundStateId", "false"),
        field("maxSimultaneousTransitions", "32"),
        field("startStateMode", "START_STATE_MODE_DEFAULT"),
        field("selfTransitionMode", "SELF_TRANSITION_MODE_NO_TRANSITION"),
        states.len(),
        states.join(" "),
        field("wildcardTransitions", "null")
    )
}
pub(crate) fn transition(event: usize, state: i32) -> String {
    let interval = format!(
        "<hkobject>{}{}{}{}</hkobject>",
        field("enterEventId", "-1"),
        field("exitEventId", "-1"),
        field("enterTime", "0"),
        field("exitTime", "0")
    );
    format!(
        "<hkobject><hkparam name=\"triggerInterval\">{interval}</hkparam><hkparam name=\"initiateInterval\">{interval}</hkparam>{}{}{}{}{}{}{}{}</hkobject>",
        field("transition", "null"),
        field("condition", "null"),
        field("eventId", &event.to_string()),
        field("toStateId", &state.to_string()),
        field("fromNestedStateId", "-1"),
        field("toNestedStateId", "-1"),
        field("priority", "0"),
        field("flags", "FLAG_DISABLE_CONDITION")
    )
}
pub(crate) fn transition_array(id: &str, transitions: &[String]) -> String {
    format!(
        "<hkobject name=\"{id}\" class=\"hkbStateMachineTransitionInfoArray\" signature=\"0x704a19af\"><hkparam name=\"transitions\" numelements=\"{}\">{}</hkparam></hkobject>",
        transitions.len(),
        transitions.join("")
    )
}
fn weights(id: &str, weights: &[f32]) -> String {
    format!(
        "<hkobject name=\"{id}\" class=\"hkbBoneWeightArray\" signature=\"0x2c9b5751\">{}<hkparam name=\"boneWeights\" numelements=\"{}\">{}</hkparam></hkobject>",
        field("variableBindingSet", "null"),
        weights.len(),
        weights
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    )
}
fn blend_child(id: &str, generator: &str, weights: &str, world: i32) -> String {
    format!(
        "<hkobject name=\"{id}\" class=\"hkbBlenderGeneratorChild\" signature=\"0xb35bbfd3\">{}{}{}{}{}</hkobject>",
        field("variableBindingSet", "null"),
        field("generator", generator),
        field("boneWeights", weights),
        field("weight", "1"),
        field("worldFromModelWeight", &world.to_string())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bow aim turns Spine1..Chest by how far the target lies off its source bone's +Y. The held draw stands side-on with the arrow along the character's facing:
    /// the aim's source faces along it, where the chest the source graphs name faces well off and turned NPC archers square to their target.
    #[test]
    #[ignore = "requires extracted Skyrim SE, Oblivion Remastered and FO4 meshes (B21_REPO)"]
    fn bow_aim_measures_from_a_bone_facing_along_the_drawn_arrow() {
        use havok_native::animation::pose::quat_rotate;
        let (source, target) = super::super::melee::tests::roots();
        let target_root = target.parent().unwrap().to_path_buf();
        let oblivion = target_root.join("../oblivionremastered/meshes");
        let skeletons = super::super::melee::load_skeletons(&source, &target, false).unwrap();
        let donor = read(&target.join(super::super::phase::ranged_core_graph(false))).unwrap();
        let events = super::super::melee::graph_event_names(&super::super::unpack(&donor).unwrap());
        let donor_paths = ["Actors/Character/Animations/Weapon/CombatShotgun".to_string()];
        let tracks = crate::phase::animations::legacy_weapons::VanillaTracks::default();
        let out = tempfile::tempdir().unwrap();
        let skyrim = super::super::ranged::stage_ranged_set(
            super::super::ranged::RangedKind::Bow, false, "Test/Bow", &source, &target_root, out.path(), &donor_paths, &events, &tracks,
        )
        .unwrap();
        let skyrim_graph = stage_profile(&source, &target, &donor, false, &skyrim.graph_clips).unwrap();
        let obl = crate::phase::animations::oblivion_weapons::stage_bow_set(
            false, "Test/OblivionBow", &oblivion, &target_root, out.path(), &donor_paths, &events, &tracks,
        )
        .unwrap();
        let obl_graph = crate::phase::animations::oblivion_weapons::stage_bow_graph(&donor, &oblivion, &target, false, &obl.graph_clips).unwrap();
        for (pair, graph, name, set) in [("Skyrim", skyrim_graph, "BSDirectAtModifier_Bow", &skyrim), ("Oblivion", obl_graph, "B21OblivionBowDirectAt", &obl)] {
            let xml = havok_native::api::havok_hkx_to_xml(&graph).unwrap();
            let doc = roxmltree::Document::parse(&xml).unwrap();
            let objects = objects(&doc);
            let aim = objects[named(&objects, name).unwrap()];
            let bone = |member: &str| skeletons.target.bone_names[text(aim, member).unwrap().parse::<usize>().unwrap()].clone();
            assert_eq!([bone("startBoneIndex"), bone("endBoneIndex")], ["Spine1", "Chest"], "{pair}: the aim turns the spine");
            let hold = set.graph_clips.iter().find(|clip| clip.contract.output_path.to_ascii_lowercase().ends_with("/bow_idledrawn.hkx")).unwrap();
            let clip = super::super::melee::decode_reference_clip(&read(&out.path().join(&hold.contract.output_path)).unwrap(), &skeletons.target_record).unwrap();
            let world = crate::phase::animations::weapon_retarget::sample_pose(&clip, &skeletons.target, clip.duration).all_model();
            let at = |name: &str| &world[skeletons.target.bone_names.iter().position(|known| known == name).unwrap()];
            let (string, grip) = (at("RArm_Hand").translation, at("LArm_Hand").translation);
            let arrow: [f32; 3] = std::array::from_fn(|axis| grip[axis] - string[axis]);
            let length = arrow.iter().map(|v| v * v).sum::<f32>().sqrt();
            let off = |name: &str| {
                let forward = quat_rotate(&at(name).rotation, &[0.0, 1.0, 0.0]);
                (0..3).map(|axis| forward[axis] * arrow[axis] / length).sum::<f32>().clamp(-1.0, 1.0).acos().to_degrees()
            };
            let source_bone = bone("sourceBoneIndex");
            eprintln!("{pair}: aim source {source_bone} {:.1} deg off the drawn arrow, Chest {:.1}", off(&source_bone), off("Chest"));
            assert!(off(&source_bone) < 15.0, "{pair}: aim source {source_bone} faces {:.1} deg off the arrow", off(&source_bone));
            assert!(off("Chest") > 60.0, "{pair}: the held draw is side-on");
        }
    }
}
