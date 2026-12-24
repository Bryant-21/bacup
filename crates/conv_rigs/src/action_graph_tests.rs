use super::*;

#[path = "automatic_graph_tests.rs"]
mod automatic_graph_tests;
use crate::{
    BoneDecl, Capsule, ClipBinding,
    CreatureControllerDecl, ScaffoldPaths, SkeletonDecl, SourceOwnedRagdollReceipt,
    deterministic_standard_event,
};

fn fixture() -> (CreatureManifest, CapabilityGraphManifest) {
    let mut graph = CapabilityGraphManifest {
        source_channels: Vec::new(),
        template: CreatureGraphTemplate::GroundMelee,
        roles: Vec::new(),
        idle_event: "Idle".to_string(),
        explicit_events: Vec::new(),
        candidate_attack_bindings: Vec::new(),
        source_inert_attack_receipts: Vec::new(),
        overlays: Vec::new(),
    };
    for role in [
        CreatureClipRole::Idle,
        CreatureClipRole::GroundForward,
        CreatureClipRole::TurnLeft,
        CreatureClipRole::TurnRight,
        CreatureClipRole::MeleeAttack,
        CreatureClipRole::Hurt,
        CreatureClipRole::Death,
    ] {
        let name = format!("{role:?}");
        let event = deterministic_standard_event(role, "fixture", 1);
        graph.explicit_events.push(EventDecl {
            name: event.clone(),
            usage: if role == CreatureClipRole::MeleeAttack {
                EventUsage::MeleeAttack
            } else {
                EventUsage::Generic
            },
            flags: 0,
        });
        graph.roles.push(CapabilityClipRole {
            equipment_index: None,
            role,
            state_name: name.clone(),
            clip_name: name,
            generator: CapabilityRoleGenerator::Single,
            trigger_event: (role != CreatureClipRole::Idle).then_some(event),
            trigger_aliases: Vec::new(),
            motion: Default::default(),
        });
    }
    graph.explicit_events.push(EventDecl {
        name: "B21_DeathAnimationComplete".to_string(),
        usage: EventUsage::Generic,
        flags: 0,
    });
    let core = GraphDeclarations {
        events: graph.explicit_events.clone(),
        variables: vec![VariableDecl {
            name: "bGraphDriven".to_string(),
            variable_type: VariableType::Bool,
            initial_value: VariableValue::Bool(true),
        }],
        character_properties: Vec::new(),
    };
    let mut root = core.clone();
    root.events.extend(
        RAGDOLL_TRANSITION_EVENTS
            .into_iter()
            .chain(RAGDOLL_ENTER_EVENTS)
            .map(|name| EventDecl {
                name: name.to_string(),
                usage: EventUsage::Generic,
                flags: 0,
            }),
    );
    let binding = ClipBinding {
        skeleton_path: "CharacterAssets\\Skeleton.hkx".to_string(),
        original_skeleton_name: "SourceRig".to_string(),
        declared_transform_tracks: 1,
        transform_track_to_bone_indices: vec![0],
        declared_float_tracks: 0,
        float_track_to_float_slot_indices: Vec::new(),
    };
    let manifest = CreatureManifest {
        property_sequences: Vec::new(),
        creature_name: "SourceCreature".to_string(),
        visual_skeleton_nif: "CharacterAssets\\Skeleton.nif".to_string(),
        animation_skeleton: SkeletonDecl {
            path: binding.skeleton_path.clone(),
            runtime_name: binding.original_skeleton_name.clone(),
            bones: vec![BoneDecl {
                name: "Root".to_string(),
                parent_index: None,
            }],
            float_slots: Vec::new(),
        },
        controller: CreatureControllerDecl {
            collision_filter_info: 1,
            rigid_body_type: 255,
            model_up_ms: [0.0, 0.0, 1.0, 0.0],
            model_forward_ms: [0.0, 1.0, 0.0, 0.0],
            model_right_ms: [1.0, 0.0, 0.0, 0.0],
            model_scale: 1.0,
        },
        ragdoll: RagdollDisposition::SourceOwned {
            runtime_path: "CharacterAssets\\Ragdoll.hkx".to_string(),
            receipt: SourceOwnedRagdollReceipt {
                byte_len: 1,
                blake3: "a".repeat(64),
                powered_ragdoll: None,
            },
        },
        clips: graph
            .roles
            .iter()
            .map(|role| ClipDecl {
                name: role.clip_name.clone(),
                path: format!("Animations\\{}.hkx", role.clip_name),
                binding: binding.clone(),
                looping: matches!(
                    role.role,
                    CreatureClipRole::Idle
                        | CreatureClipRole::GroundForward
                        | CreatureClipRole::TurnLeft
                        | CreatureClipRole::TurnRight
                ),
            })
            .collect(),
        idle_clip: "Idle".to_string(),
        capsule: Capsule {
            height: 1.0,
            radius: 0.2,
        },
        paths: ScaffoldPaths {
            project: "SourceCreatureProject.hkx".to_string(),
            character: "Characters\\SourceCreatureCharacter.hkx".to_string(),
            root_behavior: "Behaviors\\SourceCreatureRootBehavior.hkx".to_string(),
            core_behavior: "Behaviors\\SourceCreatureCoreBehavior.hkx".to_string(),
        },
        root,
        core,
    };
    (manifest, graph)
}

#[test]
fn hurt_and_death_interrupt_actions_and_death_never_returns_to_idle() {
    let (mut manifest, graph) = fixture();
    manifest.core.events.sort_by_key(|event| event.name.clone());
    let death_event = graph
        .roles
        .iter()
        .find(|role| role.role == CreatureClipRole::Death)
        .unwrap()
        .trigger_event
        .as_ref()
        .unwrap();
    let death_event_index = manifest
        .core
        .events
        .iter()
        .position(|event| &event.name == death_event)
        .unwrap();
    manifest.core.events.swap(0, death_event_index);
    let roles = ordered_capability_roles(&graph);
    let transitions = capability_state_transitions(&graph, &roles, &manifest.core);
    let index = |role| roles.iter().position(|entry| entry.role == role).unwrap();
    let death = index(CreatureClipRole::Death);
    let hurt = index(CreatureClipRole::Hurt);
    for (state, transitions) in transitions.iter().enumerate() {
        if state == death {
            assert!(transitions.is_empty());
            continue;
        }
        assert!(
            transitions
                .iter()
                .any(|(_, target, _)| *target == death as i32)
        );
        if state != hurt {
            assert!(
                transitions
                    .iter()
                    .any(|(_, target, _)| *target == hurt as i32)
            );
        }
    }
    assert!(transitions[hurt].contains(&(0, 0, true)));
    for role in [CreatureClipRole::TurnLeft, CreatureClipRole::TurnRight] {
        assert!(
            transitions[index(role)]
                .iter()
                .any(|(_, target, completion)| *target == 0 && !completion)
        );
    }
}
