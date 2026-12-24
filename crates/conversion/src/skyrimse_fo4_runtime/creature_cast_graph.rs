use super::*;

pub(super) fn dragon_shouts(
    family: &SkyrimFamilyMotionSet,
    inventory: &SkyrimCreatureFamilyInventory,
    clips: &[&SkyrimCatalogClip],
    roles: &mut Vec<CapabilityClipRole>,
    events: &mut BTreeMap<String, EventDecl>,
) -> Result<(), SkyrimCreatureMotionError> {
    if family.family_id != "dragon" {
        return Ok(());
    }
    let groups = inventory
        .behavior_groups
        .iter()
        .filter_map(|group| match group {
            SkyrimBehaviorGeneratorGroupEvidence::StateMachine(group)
                if group.machine.source.name.as_deref() == Some("BHR_Shout") =>
            {
                Some(group)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let [group] = groups.as_slice() else {
        return adapter_unavailable(
            family,
            "dragon shouts",
            "missing unique source BHR_Shout state machine".into(),
        );
    };
    let mut replacements = Vec::new();
    for (entry, exit, event) in [(1, 0, "shoutStart"), (2, 3, "shoutStartFireball")] {
        let mut machine = group.machine.clone();
        machine.start_state_id = Some(entry);
        machine
            .states
            .retain(|state| matches!(state.state_id, Some(id) if id == entry || id == exit));
        let valid = machine.states.iter().any(|state| {
            state.state_id == Some(entry)
                && state.transitions.as_ref().is_some_and(|array| {
                    array.transitions.iter().any(|transition| {
                        transition.event_name.as_deref() == Some("shoutRelease")
                            && transition.to_state_id == Some(exit)
                    })
                })
        });
        if machine.states.len() != 2 || !valid {
            return adapter_unavailable(
                family,
                "dragon shouts",
                format!("source {event} has no exact inhale/release/exhale path"),
            );
        }
        let root = capability_state_machine_node(family, &group.behavior_path, &machine, clips)?;
        let generator = CapabilityRoleGenerator::Tree { root };
        let clip_names = generator.clip_names("");
        let anchor = clips
            .iter()
            .find(|clip| {
                clip_names.contains(&clip.clip_id.as_str())
                    && clip
                        .annotations
                        .iter()
                        .any(|annotation| annotation.name == "Voice_SpellFire_Event")
            })
            .ok_or_else(|| SkyrimCreatureMotionError::AdapterUnavailable {
                family_id: family.family_id.clone(),
                target: "dragon shouts",
                detail: format!("source {event} has no voice release annotation"),
            })?;
        replacements.push(CapabilityClipRole {
            equipment_index: None,
            role: CreatureClipRole::ProjectileAttack,
            state_name: format!("Source{event}"),
            clip_name: anchor.clip_id.clone(),
            generator,
            trigger_event: Some(event.into()),
            trigger_aliases: Vec::new(),
            motion: anchor.root_motion.policy(),
        });
    }
    let replaced = replacements
        .iter()
        .flat_map(|role| role.generator.clip_names(&role.clip_name))
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    roles.retain(|role| {
        !role
            .generator
            .clip_names(&role.clip_name)
            .iter()
            .any(|name| replaced.contains(*name))
    });
    for role in replacements {
        graph_selection::collect_events(&role.generator, events);
        roles.push(role);
    }
    for name in [
        "shoutStart",
        "shoutStartFireball",
        "shoutRelease",
        "shoutStop",
    ] {
        events
            .entry(name.to_ascii_lowercase())
            .or_insert(EventDecl {
                name: name.into(),
                usage: EventUsage::Generic,
                flags: 0,
            });
    }
    Ok(())
}

