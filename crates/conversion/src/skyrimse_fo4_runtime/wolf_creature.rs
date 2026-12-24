use crate::source_rig::{
    BoneDecl, Capsule, ClipBinding, ClipDecl, CreatureManifest, EventDecl, EventUsage,
    GraphDeclarations, BasicGraphManifest, BasicMotionManifest, ScaffoldPaths, SkeletonDecl,
    VariableDecl, VariableType, VariableValue,
};

pub(crate) fn canonical_skyrim_wolf_runtime_contract()
-> (CreatureManifest, BasicGraphManifest, BasicMotionManifest) {
    const BONES: [(&str, Option<usize>); 50] = [
        ("NPC Root [Root]", None),
        ("Canine_COM", Some(0)),
        ("Canine_Pelvis", Some(1)),
        ("Canine_Spine1", Some(1)),
        ("Canine_Spine2", Some(3)),
        ("Canine_Spine3", Some(4)),
        ("Canine_Ribcage", Some(5)),
        ("Canine_Neck1", Some(6)),
        ("Canine_Neck2", Some(7)),
        ("Canine_Head", Some(8)),
        ("Canine_LFrontLegShoulderblade", Some(6)),
        ("Canine_RFrontLegShoulderblade", Some(6)),
        ("Canine_LFrontLeg1", Some(10)),
        ("Canine_RFrontLeg1", Some(11)),
        ("Canine_LBackLeg1", Some(2)),
        ("Canine_RBackLeg1", Some(2)),
        ("Canine_LFrontLeg2", Some(12)),
        ("Canine_RFrontLeg2", Some(13)),
        ("Canine_LBackLeg2", Some(14)),
        ("Canine_RBackLeg2", Some(15)),
        ("Canine_LFrontLegPalm", Some(16)),
        ("Canine_RFrontLegPalm", Some(17)),
        ("Canine_LBackLegPalm", Some(18)),
        ("Canine_RBackLegPalm", Some(19)),
        ("Canine_Tail1", Some(2)),
        ("Canine_Tail2", Some(24)),
        ("Canine_Tail3", Some(25)),
        ("Canine_LFrontLegToe", Some(20)),
        ("Canine_RFrontLegToe", Some(21)),
        ("Canine_LBackLegToe", Some(22)),
        ("Canine_RBackLegToe", Some(23)),
        ("Canine_JawBone", Some(9)),
        ("Canine_LEar_Wolf", Some(9)),
        ("Canine_REar_Wolf", Some(9)),
        ("Canine_LEar01", Some(9)),
        ("Canine_LEar02", Some(34)),
        ("Canine_REar01", Some(9)),
        ("Canine_REar02", Some(36)),
        ("Canine_Dog_LEyelid", Some(9)),
        ("Canine_Dog_REyelid", Some(9)),
        ("Canine_LEye", Some(9)),
        ("Canine_REye", Some(9)),
        ("Canine_FrontLip", Some(9)),
        ("Canine_Tongue01", Some(31)),
        ("Canine_Tongue02", Some(43)),
        ("Canine_Tongue03", Some(44)),
        ("Canine_LUpperLip", Some(9)),
        ("Canine_RUpperLip", Some(9)),
        ("Canine_Dog_LBrow", Some(9)),
        ("Canine_Dog_RBrow", Some(9)),
    ];
    let runtime_root = "Actors\\B21_SkyrimWolf";
    let skeleton_path = format!("{runtime_root}\\CharacterAssets\\Skeleton.hkx");
    let clip = |name: &str, looping: bool| ClipDecl {
        name: name.to_string(),
        path: format!("{runtime_root}\\Animations\\{name}.hkx"),
        binding: ClipBinding {
            skeleton_path: skeleton_path.clone(),
            original_skeleton_name: "B21_SkyrimWolfSkeleton".to_string(),
            declared_transform_tracks: BONES.len(),
            transform_track_to_bone_indices: (0..BONES.len()).collect(),
            declared_float_tracks: 0,
            float_track_to_float_slot_indices: Vec::new(),
        },
        looping,
    };
    let declarations = GraphDeclarations {
        events: [
            ("Idle", EventUsage::Generic),
            ("startWalk", EventUsage::Generic),
            ("TurnLeft90", EventUsage::Generic),
            ("TurnRight90", EventUsage::Generic),
            ("meleeWolfAttack1", EventUsage::MeleeAttack),
            ("HitFrame", EventUsage::Generic),
        ]
        .into_iter()
        .map(|(name, usage)| EventDecl {
            name: name.to_string(),
            usage,
            flags: 0,
        })
        .collect(),
        variables: vec![VariableDecl {
            name: "bGraphDriven".to_string(),
            variable_type: VariableType::Bool,
            initial_value: VariableValue::Bool(true),
        }],
        character_properties: Vec::new(),
    };
    let rig = CreatureManifest {
        property_sequences: Vec::new(),
        creature_name: "B21_SkyrimWolf".to_string(),
        visual_skeleton_nif: format!("{runtime_root}\\CharacterAssets\\Skeleton.nif"),
        animation_skeleton: SkeletonDecl {
            path: skeleton_path.clone(),
            runtime_name: "B21_SkyrimWolfSkeleton".to_string(),
            bones: BONES
                .into_iter()
                .map(|(name, parent_index)| BoneDecl {
                    name: name.to_string(),
                    parent_index,
                })
                .collect(),
            float_slots: Vec::new(),
        },
        controller: crate::source_rig::CreatureControllerDecl {
            collision_filter_info: 1,
            rigid_body_type: 255,
            model_up_ms: [0.0, 0.0, 1.0, 0.0],
            model_forward_ms: [1.0, 0.0, 0.0, 0.0],
            model_right_ms: [0.0, -1.0, 0.0, 0.0],
            model_scale: 1.0,
        },
        ragdoll: crate::source_rig::RagdollDisposition::deferred(),
        clips: vec![
            clip("Idle", true),
            clip("WalkForward", true),
            clip("TurnLeft90", false),
            clip("TurnRight90", false),
            clip("Attack1", false),
        ],
        idle_clip: "Idle".to_string(),
        capsule: Capsule {
            height: 1.7,
            radius: 0.4,
        },
        paths: ScaffoldPaths {
            project: format!("{runtime_root}\\B21_SkyrimWolfProject.hkx"),
            character: format!("{runtime_root}\\Characters\\B21_SkyrimWolfCharacter.hkx"),
            root_behavior: format!("{runtime_root}\\Behaviors\\B21_SkyrimWolfRootBehavior.hkx"),
            core_behavior: format!("{runtime_root}\\Behaviors\\B21_SkyrimWolfCoreBehavior.hkx"),
        },
        root: declarations.clone(),
        core: declarations,
    };
    let graph = BasicGraphManifest {
        idle_clip: "Idle".to_string(),
        walk_forward_clip: "WalkForward".to_string(),
        turn_left_90_clip: "TurnLeft90".to_string(),
        turn_right_90_clip: "TurnRight90".to_string(),
        attack_1_clip: "Attack1".to_string(),
        melee_event: "meleeWolfAttack1".to_string(),
    };
    (rig, graph, BasicMotionManifest::default())
}
