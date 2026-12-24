use super::*;

pub(super) fn horse_locomotion(
    family: &SkyrimFamilyMotionSet,
    inventory: &SkyrimCreatureFamilyInventory,
    clips: &[&SkyrimCatalogClip],
    roles: &mut [CapabilityClipRole],
    events: &mut BTreeMap<String, EventDecl>,
) -> Result<(), SkyrimCreatureMotionError> {
    if family.family_id != "horse" {
        return Ok(());
    }
    let groups = inventory
        .behavior_groups
        .iter()
        .filter_map(|group| match group {
            SkyrimBehaviorGeneratorGroupEvidence::StateMachine(group)
                if group.machine.source.name.as_deref()
                    == Some("ForwardLocomotionAndSprintBehavior") =>
            {
                Some(group)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let [group] = groups.as_slice() else {
        return adapter_unavailable(
            family,
            "horse locomotion",
            "missing unique source forward/sprint state machine".into(),
        );
    };
    let root = capability_state_machine_node(family, &group.behavior_path, &group.machine, clips)?;
    let role = roles
        .iter_mut()
        .find(|role| role.role == CreatureClipRole::GroundForward)
        .ok_or_else(|| SkyrimCreatureMotionError::AdapterUnavailable {
            family_id: family.family_id.clone(),
            target: "horse locomotion",
            detail: "no ground forward role".into(),
        })?;
    role.generator = CapabilityRoleGenerator::Tree { root };
    role.clip_name = role.generator.clip_names(&role.clip_name)[0].to_string();
    let mut policies = role
        .generator
        .clip_names(&role.clip_name)
        .into_iter()
        .map(|name| {
            clips
                .iter()
                .find(|clip| clip.clip_id == name)
                .expect("lowered source clip exists")
                .root_motion
                .policy()
        });
    let motion = policies.next().expect("source locomotion tree has clips");
    if policies.any(|policy| policy.animation_driven != motion.animation_driven) {
        return adapter_unavailable(
            family,
            "horse locomotion",
            "source locomotion tree mixes incompatible root-motion policies".into(),
        );
    }
    role.motion = motion;
    role.trigger_event = Some("moveStart".into());
    role.trigger_aliases.clear();
    events.insert(
        "movestart".into(),
        EventDecl {
            name: "moveStart".into(),
            usage: EventUsage::Generic,
            flags: 0,
        },
    );
    collect_events(&role.generator, events);
    Ok(())
}

pub(super) fn collect_events(
    generator: &CapabilityRoleGenerator,
    events: &mut BTreeMap<String, EventDecl>,
) {
    let value = serde_json::to_value(generator).expect("generator serializes");
    fn visit(value: &serde_json::Value, events: &mut BTreeMap<String, EventDecl>) {
        match value {
            serde_json::Value::Object(fields) => {
                if let Some(name) = fields.get("event_name").and_then(serde_json::Value::as_str) {
                    events
                        .entry(name.to_ascii_lowercase())
                        .or_insert(EventDecl {
                            name: name.to_string(),
                            usage: EventUsage::Generic,
                            flags: 0,
                        });
                }
                for value in fields.values() {
                    visit(value, events);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    visit(value, events);
                }
            }
            _ => {}
        }
    }
    visit(&value, events);
}

pub(super) fn horse_synchronization(
    family: &SkyrimFamilyMotionSet,
    inventory: &SkyrimCreatureFamilyInventory,
    clips: &[&SkyrimCatalogClip],
    roles: &mut [CapabilityClipRole],
    variables: &mut Vec<VariableDecl>,
) -> Result<(), SkyrimCreatureMotionError> {
    if family.family_id != "horse" {
        return Ok(());
    }
    let mut modifiers = Vec::new();
    for group in &inventory.behavior_groups {
        if let SkyrimBehaviorGeneratorGroupEvidence::StateMachine(group) = group {
            for state in &group.machine.states {
                if let Some(node) = &state.generator {
                    collect_modifiers(node, &group.behavior_path, &mut modifiers);
                }
            }
        }
    }
    let (path, sampler) = modifiers.iter().find(|(_, modifier)| matches!(modifier,
        SkyrimBehaviorModifierNodeEvidence::Unsupported { source, .. } if source.class_name == "BSSpeedSamplerModifier"))
        .ok_or_else(|| SkyrimCreatureMotionError::AdapterUnavailable {
            family_id: family.family_id.clone(), target: "horse synchronization", detail: "source speed sampler absent".into(),
        })?;
    let SkyrimBehaviorModifierNodeEvidence::Unsupported {
        source,
        variable_bindings,
        ..
    } = sampler
    else {
        unreachable!()
    };
    let source = capability_generator_source(family, path, source)?;
    let bindings = capability_generator_bindings(family, variable_bindings)?;
    let (path, damping) = modifiers.iter().find(|(_, modifier)| matches!(modifier,
        SkyrimBehaviorModifierNodeEvidence::Damping { source, .. } if source.name.as_deref() == Some("TurnDeltaDampingModifier")))
        .ok_or_else(|| SkyrimCreatureMotionError::AdapterUnavailable {
            family_id: family.family_id.clone(), target: "horse synchronization", detail: "source turn damping absent".into(),
        })?;
    let damping = capability_modifier_node(family, path, damping)?;
    for binding in &bindings {
        if !variables.iter().any(|v| v.name == binding.variable_name) {
            let evidence = inventory
                .behavior_variables
                .iter()
                .find(|v| {
                    v.variable_name.as_deref() == Some(&binding.variable_name)
                        && path_key(&v.behavior_path) == path_key(&source.behavior_path)
                })
                .ok_or_else(|| SkyrimCreatureMotionError::AdapterUnavailable {
                    family_id: family.family_id.clone(),
                    target: "horse synchronization",
                    detail: format!("missing sampler variable {}", binding.variable_name),
                })?;
            variables.push(capability_variable_declaration(family, evidence)?);
        }
    }
    variables.push(VariableDecl {
        name: "SyncLocomotionState".into(),
        variable_type: VariableType::Int32,
        initial_value: VariableValue::Int32(0),
    });
    variables.push(VariableDecl {
        name: "B21MountRequiresDismount".into(),
        variable_type: VariableType::Bool,
        initial_value: VariableValue::Bool(false),
    });
    for (index, role) in roles.iter_mut().enumerate() {
        let source_rider_has_counterparts =
            role.generator
                .clip_names(&role.clip_name)
                .iter()
                .all(|name| {
                    let Some(clip) = clips.iter().find(|clip| clip.clip_id.as_str() == *name)
                    else {
                        return false;
                    };
                    let source_leaf = clip.clip_path.rsplit(['/', '\\']).next().unwrap();
                    inventory.mounted_rider_clip_paths.iter().any(|path| {
                        path.rsplit(['/', '\\'])
                            .next()
                            .is_some_and(|leaf| leaf.eq_ignore_ascii_case(source_leaf))
                    })
                });
        role.generator = CapabilityRoleGenerator::MountSynchronization {
            state_index: if source_rider_has_counterparts {
                index as i32 * 2
            } else {
                -1
            },
            generator: Box::new(role.generator.clone()),
            speed_sampler_source: source.clone(),
            speed_sampler_bindings: bindings.clone(),
            turn_damping: damping.clone(),
        };
    }
    Ok(())
}

fn collect_modifiers<'a>(
    node: &'a SkyrimBehaviorGeneratorNodeEvidence,
    path: &'a str,
    output: &mut Vec<(&'a str, &'a SkyrimBehaviorModifierNodeEvidence)>,
) {
    match node {
        SkyrimBehaviorGeneratorNodeEvidence::ModifierGenerator {
            modifier,
            generator,
            ..
        } => {
            fn add<'a>(
                modifier: &'a SkyrimBehaviorModifierNodeEvidence,
                path: &'a str,
                output: &mut Vec<(&'a str, &'a SkyrimBehaviorModifierNodeEvidence)>,
            ) {
                output.push((path, modifier));
                if let SkyrimBehaviorModifierNodeEvidence::ModifierList { modifiers, .. } = modifier
                {
                    for modifier in modifiers {
                        add(modifier, path, output);
                    }
                }
            }
            if let Some(modifier) = modifier {
                add(modifier, path, output);
            }
            if let Some(generator) = generator {
                collect_modifiers(generator, path, output);
            }
        }
        SkyrimBehaviorGeneratorNodeEvidence::StateMachine(machine) => {
            for state in &machine.states {
                if let Some(generator) = &state.generator {
                    collect_modifiers(generator, path, output);
                }
            }
        }
        SkyrimBehaviorGeneratorNodeEvidence::CyclicBlendTransition(node) => {
            if let Some(generator) = &node.generator {
                collect_modifiers(generator, path, output);
            }
        }
        SkyrimBehaviorGeneratorNodeEvidence::Blender { children, .. } => {
            for child in children {
                collect_modifiers(&child.generator, path, output);
            }
        }
        SkyrimBehaviorGeneratorNodeEvidence::ManualSelector { children, .. } => {
            for child in children {
                collect_modifiers(child, path, output);
            }
        }
        SkyrimBehaviorGeneratorNodeEvidence::Unsupported { child_members, .. } => {
            for child in child_members.iter().flat_map(|member| &member.children) {
                collect_modifiers(child, path, output);
            }
        }
        _ => {}
    }
}

pub(super) fn horse_interactions(
    family: &SkyrimFamilyMotionSet,
    clips: &[&SkyrimCatalogClip],
    roles: &mut Vec<CapabilityClipRole>,
    events: &mut BTreeMap<String, EventDecl>,
) -> Result<(), SkyrimCreatureMotionError> {
    if family.family_id != "horse" {
        return Ok(());
    }
    for (leaf, state_name, trigger, aliases) in [
        (
            "paired_mount.hkx",
            "HorseMountEnter",
            "sitStartFromStand",
            vec!["pa_HorseEnter", "pa_HorseEnterSwim"],
        ),
        (
            "paired_dismount.hkx",
            "HorseMountExit",
            "standStart",
            vec!["QuickExitToStand", "pa_HorseExit", "pa_HorseExitSwim"],
        ),
    ] {
        let matching = clips
            .iter()
            .filter(|clip| {
                clip.original_skeleton_name.as_deref() == Some("PairedRoot")
                    && clip
                        .clip_path
                        .rsplit(['/', '\\'])
                        .next()
                        .is_some_and(|name| name.eq_ignore_ascii_case(leaf))
            })
            .collect::<Vec<_>>();
        let [clip] = matching.as_slice() else {
            return adapter_unavailable(
                family,
                "horse interaction",
                format!("source paired clip {leaf} has {} bindings", matching.len()),
            );
        };
        for event in std::iter::once(trigger).chain(aliases.iter().copied()) {
            events.insert(
                event.to_ascii_lowercase(),
                EventDecl {
                    name: event.into(),
                    usage: EventUsage::Generic,
                    flags: 0,
                },
            );
        }
        roles.push(CapabilityClipRole {
            equipment_index: None,
            role: CreatureClipRole::ScriptedAction,
            state_name: state_name.into(),
            clip_name: clip.clip_id.clone(),
            generator: CapabilityRoleGenerator::MountInteraction,
            trigger_event: Some(trigger.into()),
            trigger_aliases: aliases.into_iter().map(str::to_string).collect(),
            motion: ClipMotionPolicy::default(),
        });
    }
    Ok(())
}

pub(super) fn horse_rider_generators(
    catalog: &SkyrimCreatureMotionCatalog,
    graph: &CapabilityGraphManifest,
) -> Result<Vec<(i32, CapabilityGeneratorNode)>, SkyrimCreatureMotionError> {
    let family = catalog
        .family("horse")
        .expect("horse graph requires its source family");
    let inventory = catalog
        .inventory("horse")
        .expect("horse graph requires its source inventory");
    let clips = catalog
        .clips
        .iter()
        .filter(|clip| clip.family_ids.iter().any(|family| family == "horse"))
        .collect::<Vec<_>>();
    let mut result = Vec::new();
    for role in &graph.roles {
        let CapabilityRoleGenerator::MountSynchronization {
            state_index,
            generator,
            ..
        } = &role.generator
        else {
            continue;
        };
        if *state_index < 0 {
            continue;
        }
        if let CapabilityRoleGenerator::Tree {
            root: CapabilityGeneratorNode::StateMachine { states, .. },
        } = generator.as_ref()
            && role.role == CreatureClipRole::GroundForward
        {
            for state in states {
                result.push((*state_index + state.state_id, (*state.generator).clone()));
            }
            continue;
        }
        let clip = clips
            .iter()
            .find(|clip| clip.clip_id == role.clip_name)
            .expect("graph clip is in the source catalog");
        let mut found = None;
        for group in &inventory.behavior_groups {
            let (path, nodes) = match group {
                SkyrimBehaviorGeneratorGroupEvidence::StateMachine(group) => (
                    &group.behavior_path,
                    group
                        .machine
                        .states
                        .iter()
                        .filter_map(|state| state.generator.as_ref())
                        .collect::<Vec<_>>(),
                ),
                SkyrimBehaviorGeneratorGroupEvidence::Blender(group) => (
                    &group.behavior_path,
                    group
                        .children
                        .iter()
                        .map(|child| &child.generator_tree)
                        .collect(),
                ),
                SkyrimBehaviorGeneratorGroupEvidence::ManualSelector(group) => (
                    &group.behavior_path,
                    group
                        .children
                        .iter()
                        .map(|child| &child.generator_tree)
                        .collect(),
                ),
            };
            if let Some(node) = nodes
                .into_iter()
                .find_map(|node| find_clip(node, &clip.clip_path))
            {
                found = Some(capability_generator_node(family, path, node, &clips)?);
                break;
            }
        }
        let node = found.ok_or_else(|| SkyrimCreatureMotionError::AdapterUnavailable {
            family_id: family.family_id.clone(),
            target: "horse rider",
            detail: format!("no source clip generator for {}", clip.clip_path),
        })?;
        result.push((*state_index, node));
    }
    result.sort_by_key(|(id, _)| *id);
    Ok(result)
}

fn find_clip<'a>(
    node: &'a SkyrimBehaviorGeneratorNodeEvidence,
    path: &str,
) -> Option<&'a SkyrimBehaviorGeneratorNodeEvidence> {
    match node {
        SkyrimBehaviorGeneratorNodeEvidence::Clip {
            resolved_clip_path: Some(source),
            ..
        } if path_key(source) == path_key(path) => Some(node),
        SkyrimBehaviorGeneratorNodeEvidence::Blender { children, .. } => children
            .iter()
            .find_map(|child| find_clip(&child.generator, path)),
        SkyrimBehaviorGeneratorNodeEvidence::ManualSelector { children, .. } => {
            children.iter().find_map(|child| find_clip(child, path))
        }
        SkyrimBehaviorGeneratorNodeEvidence::StateMachine(machine) => machine
            .states
            .iter()
            .filter_map(|state| state.generator.as_ref())
            .find_map(|child| find_clip(child, path)),
        SkyrimBehaviorGeneratorNodeEvidence::ModifierGenerator {
            generator: Some(child),
            ..
        } => find_clip(child, path),
        SkyrimBehaviorGeneratorNodeEvidence::CyclicBlendTransition(node) => node
            .generator
            .as_ref()
            .and_then(|child| find_clip(child, path)),
        SkyrimBehaviorGeneratorNodeEvidence::Unsupported { child_members, .. } => child_members
            .iter()
            .flat_map(|member| &member.children)
            .find_map(|child| find_clip(child, path)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injury_entry_is_not_a_default_idle() {
        assert_eq!(role_from_text("GetUpFromRagdoll"), None);
        assert_eq!(role_from_text("ReanimateL"), None);
        assert_eq!(
            role_from_text("CLIP_Ground_BleedoutEnter"),
            Some(SkyrimCreatureMotionRole::Hurt)
        );
        assert_eq!(
            role_from_text("ST_Ground_Idle_Injure"),
            Some(SkyrimCreatureMotionRole::Hurt)
        );
        assert_eq!(
            candidate_attack_role(
                &SkyrimRaceAttackEvidence {
                    event: "attackStartTail".into(),
                    has_attack_spell: false,
                    attack_spell_delivery: None,
                },
                &[]
            ),
            CreatureClipRole::MeleeAttack
        );
        assert!(!transition_event_matches_node(
            "attackStartTailLeft",
            "CLIP_Ground_Combat_Attack_Tail_Right"
        ));
        assert!(transition_event_matches_node(
            "attackStartTailLeft",
            "CLIP_Ground_Combat_Attack_Tail_Left"
        ));
    }
}
