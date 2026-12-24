//! Rig fixtures shared by this crate's tests and by conversion_native's creature tests
//! (enabled there through the `test-support` feature).

#![allow(dead_code, unused_imports)]

use std::fs;

use crate::manifest::{
    CapabilityClipRole, CapabilityGraphManifest, CreatureClipRole, CreatureGraphTemplate,
    OverlayClipRole, RAGDOLL_ENTER_EVENTS, RAGDOLL_TRANSITION_EVENTS,
};
use crate::race_data::*;
use crate::*;
use crate::ids::FormKey;
use crate::record::FieldValue;

pub fn controller_decl() -> CreatureControllerDecl {
    CreatureControllerDecl {
        collision_filter_info: 1,
        rigid_body_type: 255,
        model_up_ms: [0.0, 0.0, 1.0, 0.0],
        model_forward_ms: [1.0, 0.0, 0.0, 0.0],
        model_right_ms: [0.0, -1.0, 0.0, 0.0],
        model_scale: 1.0,
    }
}

pub fn wolf_basic() -> (CreatureManifest, BasicGraphManifest) {
    let skeleton_path = "Actors\\B21_SkyrimWolf\\CharacterAssets\\Skeleton.hkx";
    let clip = |name: &str, file_name: &str, looping: bool| ClipDecl {
        name: name.to_string(),
        path: format!("Actors\\B21_SkyrimWolf\\Animations\\{file_name}.hkx"),
        binding: ClipBinding {
            skeleton_path: skeleton_path.to_string(),
            original_skeleton_name: "B21_SkyrimWolfSkeleton".to_string(),
            declared_transform_tracks: 4,
            transform_track_to_bone_indices: vec![0, 1, 2, 3],
            declared_float_tracks: 0,
            float_track_to_float_slot_indices: Vec::new(),
        },
        looping,
    };
    let declarations = GraphDeclarations {
        events: vec![
            EventDecl {
                name: "Idle".to_string(),
                usage: EventUsage::Generic,
                flags: 0,
            },
            EventDecl {
                name: "startWalk".to_string(),
                usage: EventUsage::Generic,
                flags: 0,
            },
            EventDecl {
                name: "TurnLeft90".to_string(),
                usage: EventUsage::Generic,
                flags: 0,
            },
            EventDecl {
                name: "TurnRight90".to_string(),
                usage: EventUsage::Generic,
                flags: 0,
            },
            EventDecl {
                name: "meleeWolfAttack1".to_string(),
                usage: EventUsage::MeleeAttack,
                flags: 0,
            },
        ],
        variables: vec![VariableDecl {
            name: "bGraphDriven".to_string(),
            variable_type: VariableType::Bool,
            initial_value: VariableValue::Bool(true),
        }],
        character_properties: Vec::new(),
    };
    let manifest = CreatureManifest {
        property_sequences: Vec::new(),
        creature_name: "B21_SkyrimWolf".to_string(),
        visual_skeleton_nif: "Actors\\B21_SkyrimWolf\\CharacterAssets\\Skeleton.nif".to_string(),
        animation_skeleton: SkeletonDecl {
            path: skeleton_path.to_string(),
            runtime_name: "B21_SkyrimWolfSkeleton".to_string(),
            bones: vec![
                BoneDecl {
                    name: "NPC Root [Root]".to_string(),
                    parent_index: None,
                },
                BoneDecl {
                    name: "NPC COM [COM ]".to_string(),
                    parent_index: Some(0),
                },
                BoneDecl {
                    name: "NPC Spine [Spn0]".to_string(),
                    parent_index: Some(1),
                },
                BoneDecl {
                    name: "NPC Head [Head]".to_string(),
                    parent_index: Some(2),
                },
            ],
            float_slots: Vec::new(),
        },
        controller: controller_decl(),
        ragdoll: RagdollDisposition::NoRagdoll {
            reason: NoRagdollReason::SourceHasNoRagdoll,
        },
        clips: vec![
            clip("mt_idle_wolf", "mt_idle_wolf", true),
            clip("walkforward_wolf", "walkforward_wolf", true),
            clip("turncannedl90_wolf", "turncannedl90_wolf", false),
            clip("turncannedr90_wolf", "turncannedr90_wolf", false),
            clip("attack1", "attack1", false),
        ],
        idle_clip: "mt_idle_wolf".to_string(),
        capsule: Capsule {
            height: 1.7,
            radius: 0.4,
        },
        paths: ScaffoldPaths {
            project: "Actors\\B21_SkyrimWolf\\B21_SkyrimWolfProject.hkx".to_string(),
            character: "Actors\\B21_SkyrimWolf\\Characters\\B21_SkyrimWolfCharacter.hkx"
                .to_string(),
            root_behavior: "Actors\\B21_SkyrimWolf\\Behaviors\\B21_SkyrimWolfRootBehavior.hkx"
                .to_string(),
            core_behavior: "Actors\\B21_SkyrimWolf\\Behaviors\\B21_SkyrimWolfCoreBehavior.hkx"
                .to_string(),
        },
        root: declarations.clone(),
        core: declarations,
    };
    let graph = BasicGraphManifest {
        idle_clip: "mt_idle_wolf".to_string(),
        walk_forward_clip: "walkforward_wolf".to_string(),
        turn_left_90_clip: "turncannedl90_wolf".to_string(),
        turn_right_90_clip: "turncannedr90_wolf".to_string(),
        attack_1_clip: "attack1".to_string(),
        melee_event: "meleeWolfAttack1".to_string(),
    };
    (manifest, graph)
}

pub fn with_source_owned_ragdoll(mut manifest: CreatureManifest) -> CreatureManifest {
    manifest.ragdoll = RagdollDisposition::SourceOwned {
        runtime_path: "Actors\\B21_SkyrimWolf\\CharacterAssets\\Ragdoll.hkx".to_string(),
        receipt: SourceOwnedRagdollReceipt {
            byte_len: 64,
            blake3: "ab".repeat(32),
            powered_ragdoll: None,
        },
    };
    manifest.root.events.extend(
        RAGDOLL_TRANSITION_EVENTS
            .into_iter()
            .chain(RAGDOLL_ENTER_EVENTS)
            .map(generic_event),
    );
    manifest
}

pub fn passive_ground_capability() -> (CreatureManifest, CapabilityGraphManifest) {
    let (manifest, _) = wolf_basic();
    let graph = CapabilityGraphManifest {
        source_channels: Vec::new(),
        template: CreatureGraphTemplate::PassiveGround,
        roles: vec![
            capability_role(CreatureClipRole::Idle, "Rest", "mt_idle_wolf", None),
            capability_role(
                CreatureClipRole::GroundForward,
                "Advance",
                "walkforward_wolf",
                Some("startWalk"),
            ),
        ],
        candidate_attack_bindings: Vec::new(),
        source_inert_attack_receipts: Vec::new(),
        idle_event: "Idle".to_string(),
        explicit_events: ["Idle", "startWalk"].map(generic_event).to_vec(),
        overlays: Vec::new(),
    };
    (manifest, graph)
}

pub fn capability_role(
    role: CreatureClipRole,
    state_name: &str,
    clip_name: &str,
    trigger_event: Option<&str>,
) -> CapabilityClipRole {
    CapabilityClipRole {
        equipment_index: None,
        role,
        state_name: state_name.to_string(),
        clip_name: clip_name.to_string(),
        generator: CapabilityRoleGenerator::Single,
        trigger_event: trigger_event.map(str::to_string),
        trigger_aliases: Vec::new(),
        motion: ClipMotionPolicy::default(),
    }
}

pub fn generic_event(name: &str) -> EventDecl {
    EventDecl {
        name: name.to_string(),
        usage: EventUsage::Generic,
        flags: 0,
    }
}

pub fn record_manifest(
    creature_name: &str,
    target_plugin: &str,
    first_local_id: u32,
) -> CreatureRecordManifest {
    let target = |offset| TargetFormKey::new(first_local_id + offset, target_plugin);
    CreatureRecordManifest {
        target_plugin: target_plugin.to_string(),
        converted_masters: Vec::new(),
        editor_id_prefix: "B21_".to_string(),
        form_keys: CreatureRecordFormKeys {
            race: target(0),
            npc: target(1),
            skin: target(2),
            armor_addon: target(3),
            body_part_data: target(4),
            unarmed_weapon: target(5),
        },
        editor_ids: CreatureRecordEditorIds {
            race: format!("{creature_name}Race"),
            npc: format!("{creature_name}NPC"),
            skin: format!("{creature_name}Skin"),
            armor_addon: format!("{creature_name}BodyAA"),
            body_part_data: format!("{creature_name}BodyPartData"),
            unarmed_weapon: format!("{creature_name}Unarmed"),
        },
        display_name: creature_name.trim_start_matches("B21_").replace('_', " "),
        body_nif: format!("Actors\\{creature_name}\\CharacterAssets\\{creature_name}.nif"),
    }
}

pub fn source_identity(namespace: &str, plugin: &str, local_form_id: u32) -> SourceCreatureIdentity {
    SourceCreatureIdentity {
        namespace: namespace.to_string(),
        plugin: plugin.to_string(),
        local_form_id,
    }
}

pub fn semantic_proof(schema: &str, document: serde_json::Value) -> CreatureSemanticProofReceipt {
    let canonical_json = serde_json::to_string(&document).unwrap();
    CreatureSemanticProofReceipt {
        schema: schema.to_string(),
        canonical_json: canonical_json.clone(),
        canonical_json_blake3: blake3::hash(canonical_json.as_bytes()).to_hex().to_string(),
    }
}

pub fn grounded_race_data() -> Fo4RaceDataTarget {
    Fo4RaceDataTarget {
        male_height: 1.0,
        female_height: 1.0,
        male_default_weight: [0.0, 0.0, 0.0],
        female_default_weight: [0.0, 0.0, 0.0],
        flags: vec![Fo4RaceFlag::Walks, Fo4RaceFlag::AllowRagdollCollision],
        acceleration_rate: 1.0,
        deceleration_rate: 1.0,
        size: Fo4RaceSize::Medium,
        injured_health_percent: 0.2,
        body_biped_object: 3,
        aim_angle_tolerance: 30.0,
        flight_radius: 0.0,
        angular_acceleration_rate: 1.0,
        angular_tolerance: 30.0,
        flags_2: vec![Fo4RaceFlag2::UseQuadrupedController],
        xp_value: 0,
        orientation_limit_pitch: 0.0,
        orientation_limit_roll: 0.0,
    }
}

pub fn executable_recipe_fixture(
    namespace: &str,
    plugin: &str,
    source_game: &str,
) -> SourceRigExecutableRecipe {
    let (rig, basic) = wolf_basic();
    let graph = CapabilityGraphManifest::from_basic(&basic, &BasicMotionManifest::default());
    let base = record_manifest(&rig.creature_name, "B21_CreatureRecipe.esp", 0xD00);
    let source = source_identity(namespace, plugin, 0x12_3456);
    let projection = CreatureRecordProjectionManifest { race_runtime: Default::default(),
        race_keywords: Vec::new(),
        templates: None,
        equipment_slots: Vec::new(),
        base: base.clone(),
        source_primary_identity: source.clone(),
        race_data: grounded_race_data(),
        body_parts: CreatureBodyPartProjection::root_only_32("NPC Root [Root]"),
        body_nif_parts: Vec::new(),
        variants: vec![CreatureNpcRecordVariant {
            actor_data: None,
            source_identity: source.clone(),
            form_key: base.form_keys.npc.clone(),
            editor_id: base.editor_ids.npc.clone(),
            display_name: "Recipe Creature".to_string(),
            primary: true,
            level: 7,
            health: 120,
            action_points: 80,
            npc_inventory: None,
            npc_equipment: None,
            npc_spells: None,
            npc_perks: Vec::new(),
            npc_death_item: None,
        }],
        npc_inventory: Vec::new(),
        npc_equipment: Vec::new(),
        npc_spells: Vec::new(),
        npc_death_item: None,
        attacks: vec![CreatureAttackRecordVariant {
            id: "bite".to_string(),
            event: basic.melee_event,
            primary: true,
            projection: CreatureAttackRecordProjection::MeleeUnarmed {
                weapon_form_key: base.form_keys.unarmed_weapon.clone(),
                weapon_editor_id: base.editor_ids.unarmed_weapon.clone(),
                damage: 18,
                reach: 0.75,
                attack_seconds: 0.9,
            },
            damage_multiplier: 1.1,
            chance: 0.8,
            strike_angle: 32.0,
            action_point_cost: 22.0,
            target_data: CreatureAttackTargetData::default(),
        }],
    };
    let key_plan = CreatureRecordKeyPlan {
        planned_source_identity: source.clone(),
        base: base.form_keys.clone(),
        armor_addons: vec![base.form_keys.armor_addon.clone()],
        npc_variants: vec![CreatureNpcRecordKeyPlan {
            source_identity: source.clone(),
            form_key: base.form_keys.npc.clone(),
            primary: true,
        }],
        melee_attacks: vec![CreatureMeleeRecordKeyPlan {
            attack_id: "bite".to_string(),
            form_key: base.form_keys.unarmed_weapon.clone(),
            primary: true,
        }],
    };
    let batch_intent = SourceRigRecordBatchIntent {
        family_id: "recipe-family".to_string(),
        primary_mapping: CreaturePrimaryRecordMapping {
            source,
            target: base.form_keys.npc.clone(),
        },
        required_target_records: Vec::new(),
    };
    let receipts = SourceRigExecutableRecipe::required_field_receipts_from_source_for_intent(
        &rig,
        &graph,
        &projection,
        &key_plan,
        &batch_intent,
        None,
        source_game,
    );
    SourceRigExecutableRecipe::new(rig, graph, projection, key_plan, batch_intent, receipts)
        .unwrap()
}

pub fn execution_xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn execution_fixture_skeleton(recipe: &SourceRigExecutableRecipe) -> Vec<u8> {
    let skeleton = &recipe.rig.animation_skeleton;
    let parents = skeleton
        .bones
        .iter()
        .map(|bone| {
            bone.parent_index
                .map_or_else(|| "-1".to_string(), |parent| parent.to_string())
        })
        .collect::<Vec<_>>()
        .join(" ");
    let bones = skeleton
        .bones
        .iter()
        .map(|bone| {
            format!(
                "<hkobject><hkparam name=\"name\">{}</hkparam><hkparam name=\"lockTranslation\">false</hkparam></hkobject>",
                execution_xml_escape(&bone.name)
            )
        })
        .collect::<String>();
    let pose = std::iter::repeat_n("(0 0 0 0)(0 0 0 1)(1 1 1 0)", skeleton.bones.len())
        .collect::<Vec<_>>()
        .join(" ");
    let float_slots = skeleton
        .float_slots
        .iter()
        .map(|slot| format!("<hkcstring>{}</hkcstring>", execution_xml_escape(slot)))
        .collect::<String>();
    let reference_floats = std::iter::repeat_n("0", skeleton.float_slots.len())
        .collect::<Vec<_>>()
        .join(" ");
    let xml = format!(
        r##"<?xml version="1.0" encoding="ASCII" standalone="no"?>
<hkpackfile classversion="11" contentsversion="hk_2014.1.0-r1">
<hksection name="__data__">
<hkobject name="#0001" class="hkRootLevelContainer" signature="0x2772c11e"><hkparam name="namedVariants" numelements="1"><hkobject><hkparam name="name">Merged Animation Container</hkparam><hkparam name="className">hkaAnimationContainer</hkparam><hkparam name="variant">#0002</hkparam></hkobject></hkparam></hkobject>
<hkobject name="#0002" class="hkaAnimationContainer" signature="0x8dc20333"><hkparam name="skeletons" numelements="1">#0003</hkparam><hkparam name="animations" numelements="0"></hkparam><hkparam name="bindings" numelements="0"></hkparam><hkparam name="attachments" numelements="0"></hkparam><hkparam name="skins" numelements="0"></hkparam></hkobject>
<hkobject name="#0003" class="hkaSkeleton" signature="0x366e8220"><hkparam name="name">{runtime_name}</hkparam><hkparam name="parentIndices" numelements="{bone_count}">{parents}</hkparam><hkparam name="bones" numelements="{bone_count}">{bones}</hkparam><hkparam name="referencePose" numelements="{bone_count}">{pose}</hkparam><hkparam name="referenceFloats" numelements="{float_count}">{reference_floats}</hkparam><hkparam name="floatSlots" numelements="{float_count}">{float_slots}</hkparam><hkparam name="localFrames" numelements="0"></hkparam><hkparam name="partitions" numelements="0"></hkparam></hkobject>
</hksection></hkpackfile>"##,
        runtime_name = execution_xml_escape(&skeleton.runtime_name),
        bone_count = skeleton.bones.len(),
        float_count = skeleton.float_slots.len(),
    );
    havok_native::hkx::tagxml::read_tagxml_string(&xml)
        .unwrap()
        .save()
}

pub fn execution_clip_motion(recipe: &SourceRigExecutableRecipe, clip_name: &str) -> ClipMotionPolicy {
    recipe
        .graph
        .roles
        .iter()
        .find(|role| role.clip_name == clip_name)
        .map(|role| role.motion)
        .or_else(|| {
            recipe
                .graph
                .overlays
                .iter()
                .find(|overlay| overlay.clip_name == clip_name)
                .map(|overlay| overlay.motion)
        })
        .unwrap()
}

pub fn execution_fixture_clip(recipe: &SourceRigExecutableRecipe, clip: &ClipDecl) -> Vec<u8> {
    let transform = "(0 0 0 0)(0 0 0 1)(1 1 1 0)";
    let transforms = std::iter::repeat_n(transform, clip.binding.declared_transform_tracks)
        .collect::<Vec<_>>()
        .join(" ");
    let transform_map = clip
        .binding
        .transform_track_to_bone_indices
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let floats = std::iter::repeat_n("0", clip.binding.declared_float_tracks)
        .collect::<Vec<_>>()
        .join(" ");
    let float_map = clip
        .binding
        .float_track_to_float_slot_indices
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let motion = execution_clip_motion(recipe, &clip.name);
    let (extracted_motion, reference_frame) = if motion.extracted_planar_reference_frames == 0 {
        ("#null".to_string(), String::new())
    } else {
        let samples = std::iter::repeat_n("(0 0 0 0)", motion.extracted_planar_reference_frames)
            .collect::<Vec<_>>()
            .join(" ");
        (
            "#0005".to_string(),
            format!(
                "<hkobject name=\"#0005\" class=\"hkaDefaultAnimatedReferenceFrame\" signature=\"0x60f8e0b8\"><hkparam name=\"up\">(0 0 1 0)</hkparam><hkparam name=\"forward\">(0 1 0 0)</hkparam><hkparam name=\"duration\">1</hkparam><hkparam name=\"referenceFrameSamples\" numelements=\"{}\">{samples}</hkparam></hkobject>",
                motion.extracted_planar_reference_frames
            ),
        )
    };
    let xml = format!(
        r##"<?xml version="1.0" encoding="ASCII" standalone="no"?>
<hkpackfile classversion="11" contentsversion="hk_2014.1.0-r1">
<hksection name="__data__">
<hkobject name="#0001" class="hkRootLevelContainer" signature="0x2772c11e"><hkparam name="namedVariants" numelements="1"><hkobject><hkparam name="name">Merged Animation Container</hkparam><hkparam name="className">hkaAnimationContainer</hkparam><hkparam name="variant">#0002</hkparam></hkobject></hkparam></hkobject>
<hkobject name="#0002" class="hkaAnimationContainer" signature="0x8dc20333"><hkparam name="skeletons" numelements="0"></hkparam><hkparam name="animations" numelements="1">#0003</hkparam><hkparam name="bindings" numelements="1">#0004</hkparam><hkparam name="attachments" numelements="0"></hkparam><hkparam name="skins" numelements="0"></hkparam></hkobject>
<hkobject name="#0003" class="hkaInterleavedUncompressedAnimation" signature="0xa5eff3f2"><hkparam name="type">HK_INTERLEAVED_ANIMATION</hkparam><hkparam name="duration">1</hkparam><hkparam name="numberOfTransformTracks">{transform_count}</hkparam><hkparam name="numberOfFloatTracks">{float_count}</hkparam><hkparam name="extractedMotion">{extracted_motion}</hkparam><hkparam name="annotationTracks" numelements="0"></hkparam><hkparam name="transforms" numelements="{transform_count}">{transforms}</hkparam><hkparam name="floats" numelements="{float_count}">{floats}</hkparam></hkobject>
<hkobject name="#0004" class="hkaAnimationBinding" signature="0x0faf9150"><hkparam name="originalSkeletonName">{original_name}</hkparam><hkparam name="animation">#0003</hkparam><hkparam name="transformTrackToBoneIndices" numelements="{transform_count}">{transform_map}</hkparam><hkparam name="floatTrackToFloatSlotIndices" numelements="{float_count}">{float_map}</hkparam><hkparam name="partitionIndices" numelements="0"></hkparam><hkparam name="blendHint">NORMAL</hkparam></hkobject>
{reference_frame}
</hksection></hkpackfile>"##,
        transform_count = clip.binding.declared_transform_tracks,
        float_count = clip.binding.declared_float_tracks,
        original_name = execution_xml_escape(&clip.binding.original_skeleton_name),
    );
    havok_native::hkx::tagxml::read_tagxml_string(&xml)
        .unwrap()
        .save()
}

pub fn bridged_recipe_input(
    source_games: &[&str],
    registry_schema: &str,
    temp_root: &std::path::Path,
) -> (
    SourceRigRecipeBridgeInput,
    Vec<SourceRigArtifactInput>,
    SourceRigCreatureClosureInput,
) {
    use nif_core_native::creature_closure::{
        CreatureArtifactKind, CreatureClosureRequest, CreatureNifInput, CreatureNifRole,
        stage_creature_nif_closure,
    };
    use nif_core_native::model::NifFile;

    let source_game = source_games[0];
    let source_data = temp_root.join("source-data");
    let source_nif = source_data.join("meshes/B21_SkyrimWolf/Recipe/skeleton.nif");
    fs::create_dir_all(source_nif.parent().unwrap()).unwrap();
    let mut nif = NifFile::new(source_game);
    nif.rebuild_header();
    nif.save(Some(source_nif)).unwrap();
    let source_body = source_data.join("meshes/B21_SkyrimWolf/Recipe/body.nif");
    let mut body_nif = NifFile::new(source_game);
    body_nif.rebuild_header();
    body_nif.save(Some(source_body)).unwrap();
    let closure_stage = temp_root.join("closure-stage");
    let creature_closure = stage_creature_nif_closure(&CreatureClosureRequest {
        source_game: source_game.to_string(),
        source_data_root: source_data,
        mod_data_roots: Vec::new(),
        private_staging_root: closure_stage.clone(),
        target_namespace: "Actors".to_string(),
        texture_fallbacks: std::collections::BTreeMap::new(),
        inputs: vec![
            CreatureNifInput {
                role: CreatureNifRole::Skeleton,
                source_data_relative_path: "meshes/B21_SkyrimWolf/Recipe/skeleton.nif".to_string(),
                source_owner: "synthetic-registry".to_string(),
                body_variant: None,
            },
            CreatureNifInput {
                role: CreatureNifRole::Body,
                source_data_relative_path: "meshes/B21_SkyrimWolf/Recipe/body.nif".to_string(),
                source_owner: "synthetic-registry".to_string(),
                body_variant: Some("default".to_string()),
            },
        ],
    })
    .unwrap();
    let closure_visual = creature_closure
        .artifacts
        .iter()
        .find(|artifact| {
            artifact.kind == CreatureArtifactKind::Nif
                && artifact
                    .target_data_relative_path
                    .ends_with("/skeleton.nif")
        })
        .unwrap();
    let visual_runtime_path = closure_visual
        .target_data_relative_path
        .replace('/', "\\")
        .strip_prefix("meshes\\")
        .unwrap()
        .to_string();
    let closure_body = creature_closure
        .artifacts
        .iter()
        .find(|artifact| {
            artifact.kind == CreatureArtifactKind::Nif
                && artifact.target_data_relative_path.ends_with("/body.nif")
        })
        .unwrap();
    let body_runtime_path = closure_body
        .target_data_relative_path
        .replace('/', "\\")
        .strip_prefix("meshes\\")
        .unwrap()
        .to_string();
    let mut base = executable_recipe_fixture("bridge", "Synthetic.esm", source_game);
    base.rig.visual_skeleton_nif = visual_runtime_path;
    base.projection.base.body_nif = body_runtime_path.clone();
    base.projection.body_nif_parts[0].body_nif = body_runtime_path;
    let bridge_skeleton_hkx = execution_fixture_skeleton(&base);
    let mut converted = vec![(
        SourceRigArtifactReceipt {
            role: SourceRigArtifactRole::AnimationSkeleton,
            provenance: SourceRigArtifactProvenance::ReconstructedSourceSkeleton,
            runtime_path: base.rig.animation_skeleton.path.clone(),
            byte_len: bridge_skeleton_hkx.len() as u64,
            blake3: blake3::hash(&bridge_skeleton_hkx).to_hex().to_string(),
        },
        bridge_skeleton_hkx,
    )];
    let clip_names = base
        .graph
        .roles
        .iter()
        .map(|role| role.clip_name.as_str())
        .chain(
            base.graph
                .overlays
                .iter()
                .map(|role| role.clip_name.as_str()),
        )
        .collect::<std::collections::BTreeSet<_>>();
    for clip_name in clip_names {
        let clip = base
            .rig
            .clips
            .iter()
            .find(|clip| clip.name == clip_name)
            .unwrap();
        let bridge_clip_hkx = execution_fixture_clip(&base, clip);
        converted.push((
            SourceRigArtifactReceipt {
                role: SourceRigArtifactRole::AnimationClip {
                    clip_name: clip.name.clone(),
                },
                provenance: SourceRigArtifactProvenance::ConvertedSourceClip,
                runtime_path: clip.path.clone(),
                byte_len: bridge_clip_hkx.len() as u64,
                blake3: blake3::hash(&bridge_clip_hkx).to_hex().to_string(),
            },
            bridge_clip_hkx,
        ));
    }

    let artifact_receipts = converted
        .iter()
        .map(|(receipt, _)| receipt.clone())
        .collect::<Vec<_>>();
    let artifact_requests = artifact_receipts
        .iter()
        .enumerate()
        .map(
            |(index, receipt)| SourceRigConvertedArtifactRequestReceipt {
                role: receipt.role.clone(),
                runtime_path: receipt.runtime_path.clone(),
                source_game: source_games[index % source_games.len()].to_string(),
                source_evidence_blake3: blake3::hash(format!("evidence-{index}").as_bytes())
                    .to_hex()
                    .to_string(),
                conversion_request_blake3: blake3::hash(format!("request-{index}").as_bytes())
                    .to_hex()
                    .to_string(),
            },
        )
        .collect::<Vec<_>>();
    let registry_json = serde_json::to_string(&serde_json::json!({
        "schema": registry_schema,
        "source_games": source_games,
        "family_id": base.batch_intent.family_id,
        "source_identity": base.projection.source_primary_identity,
    }))
    .unwrap();
    let selected_family = SourceRigSelectedFamilyEvidence {
        source_games: source_games
            .iter()
            .map(|game| (*game).to_string())
            .collect(),
        actual_root_bone: base.rig.animation_skeleton.bones[0].name.clone(),
        visual_skeleton_nif: base.rig.visual_skeleton_nif.clone(),
        visual_creature_closure_target_path: closure_visual.target_data_relative_path.clone(),
        animation_skeleton: base.rig.animation_skeleton.clone(),
        controller: base.rig.controller,
        graph: base.graph.clone(),
        clips: base.rig.clips.clone(),
        ragdoll: base.rig.ragdoll.clone(),
        race_data: base.projection.race_data.clone(),
    };
    let actor_action_records =
        required_actor_action_records(&base.graph, &base.rig.paths.root_behavior)
            .into_iter()
            .enumerate()
            .map(|(index, requirement)| CreatureActorActionRecordPlan {
                requirement,
                form_key: TargetFormKey::new(
                    0xDA0 + u32::try_from(index).unwrap(),
                    base.projection.base.target_plugin.clone(),
                ),
                editor_id: format!("B21_BridgeActorAction{index:02}"),
                weapon_condition: None,
                weapon_exclusions: Vec::new(),
                graph_condition: None,
            })
            .collect::<Vec<_>>();
    let batch_intent = base
        .batch_intent
        .clone()
        .with_actor_action_dependencies(&actor_action_records);
    let mut input = SourceRigRecipeBridgeInput {
        pair_registry: SourceRigPairRegistryEvidence {
            source_root_identity: None,
            schema: registry_schema.to_string(),
            canonical_json: registry_json.clone(),
            registry_blake3: blake3::hash(format!("strict-{registry_schema}").as_bytes())
                .to_hex()
                .to_string(),
            canonical_json_blake3: blake3::hash(registry_json.as_bytes()).to_hex().to_string(),
            source_identity: base.projection.source_primary_identity.clone(),
            family_id: base.batch_intent.family_id.clone(),
        },
        selected_family,
        creature_closure_request_blake3: creature_closure.request_blake3.clone(),
        creature_closure,
        artifact_requests,
        artifact_receipts,
        rig: base.rig,
        graph: base.graph,
        projection: base.projection,
        key_plan: base.key_plan,
        actor_action_records,
        batch_intent,
        field_receipts: Vec::new(),
    };
    input.field_receipts = input.required_field_receipts_from_policy("bridge_policy_v1");

    let inputs = converted
        .into_iter()
        .enumerate()
        .map(|(index, (receipt, bytes))| {
            let path = temp_root
                .join("converted-inputs")
                .join(format!("{index}.bin"));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            SourceRigArtifactInput { path, receipt }
        })
        .collect();
    let closure_input = SourceRigCreatureClosureInput {
        receipt_json: input.creature_closure.canonical_json().unwrap(),
        staged_data_root: closure_stage.join("data"),
    };
    (input, inputs, closure_input)
}

pub fn evidence_bound_execution_fixture(
    temp_root: &std::path::Path,
) -> (
    SourceRigExecutableRecipe,
    Vec<SourceRigArtifactInput>,
    SourceRigCreatureClosureInput,
) {
    let (input, artifacts, closure) =
        bridged_recipe_input(&["fnv", "fo3"], "fnvfo3_creature_recipe_v1", temp_root);
    (
        build_source_rig_executable_recipe(input).unwrap(),
        artifacts,
        closure,
    )
}

// conv_rigs' unit tests build a second copy of this crate, whose `CreatureRecordTarget` is not the
// one conversion_native implements for `PluginSession`; forward to that implementation.
#[cfg(test)]
mod session_target {
    use conversion_native::session::{PluginSession, SessionError};
    use conversion_native::source_rig::CreatureRecordTarget as RunTarget;
    use rustc_hash::FxHashMap;

    use crate::ids::{FormKey, SigCode};
    use crate::record::Record;
    use crate::schema::AuthoringSchema;
    use crate::sym::StringInterner;
    use crate::{CreatureRecordTarget, PrepareRecordBatchFailure};

    impl<'a> CreatureRecordTarget for PluginSession<'a> {
        type PreparedBatch = <PluginSession<'a> as RunTarget>::PreparedBatch;
        type Error = SessionError;

        fn target_masters(&self) -> &[String] {
            RunTarget::target_masters(self)
        }
        fn target_plugin_name(&self) -> &str {
            RunTarget::target_plugin_name(self)
        }
        fn own_record_signatures(&mut self) -> Result<FxHashMap<u32, SigCode>, SessionError> {
            RunTarget::own_record_signatures(self)
        }
        fn decode_own_record(
            &mut self,
            form_key: &FormKey,
            schema: &AuthoringSchema,
            interner: &StringInterner,
        ) -> Result<Record, SessionError> {
            RunTarget::decode_own_record(self, form_key, schema, interner)
        }
        fn prepare_record_batch(
            &self,
            records: Vec<Record>,
            schema: &AuthoringSchema,
            interner: &StringInterner,
        ) -> Result<Self::PreparedBatch, PrepareRecordBatchFailure> {
            RunTarget::prepare_record_batch(self, records, schema, interner).map_err(|error| {
                PrepareRecordBatchFailure { record_index: error.record_index, message: error.message }
            })
        }
        fn prepared_record_count(batch: &Self::PreparedBatch) -> usize {
            <PluginSession<'a> as RunTarget>::prepared_record_count(batch)
        }
        fn commit_prepared_record_batch(&mut self, batch: Self::PreparedBatch) -> usize {
            RunTarget::commit_prepared_record_batch(self, batch)
        }
    }
}
