use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

use serde::{Deserialize, Serialize};

use super::corpus::SourceCreatureIdentity;

/// Source-game-neutral FO4 runtime contract. Source adapters (Skyrim HKX, FNV/FO3 KF) construct it after
/// recovering bones, clip tracks and graph declarations; emission and packing do not branch on the source game.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CreatureManifest {
    pub creature_name: String,
    pub visual_skeleton_nif: String,
    pub animation_skeleton: SkeletonDecl,
    pub controller: CreatureControllerDecl,
    pub ragdoll: RagdollDisposition,
    pub clips: Vec<ClipDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub property_sequences: Vec<CreaturePropertySequence>,
    pub idle_clip: String,
    pub capsule: Capsule,
    pub paths: ScaffoldPaths,
    pub root: GraphDeclarations,
    pub core: GraphDeclarations,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct CreatureControllerDecl {
    pub collision_filter_info: u32,
    pub rigid_body_type: i32,
    pub model_up_ms: [f32; 4],
    pub model_forward_ms: [f32; 4],
    pub model_right_ms: [f32; 4],
    pub model_scale: f32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "disposition", rename_all = "snake_case")]
pub enum RagdollDisposition {
    SourceOwned {
        runtime_path: String,
        receipt: SourceOwnedRagdollReceipt,
    },
    NoRagdoll {
        reason: NoRagdollReason,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoRagdollReason {
    SourceHasNoRagdoll,
    UnsupportedSourceRagdoll,
    Deferred,
    NotApplicable,
}

/// Hash-bound proof for bytes emitted by source-rig ragdoll reconstruction.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourceOwnedRagdollReceipt {
    pub byte_len: u64,
    pub blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub powered_ragdoll: Option<SourceOwnedPoweredRagdollConfig>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourceOwnedPoweredRagdollConfig {
    pub source: SourcePoweredRagdollEvidence,
    pub target_control_policy: PoweredRagdollTargetControlPolicy,
    pub proven_inert_source_fields: Vec<PoweredRagdollInertFieldReceipt>,
}

pub const POWERED_RAGDOLL_INERT_PROOF_SCHEMA: &str = "source-rig-powered-ragdoll-runtime-inert-v1";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct PoweredRagdollInertFieldReceipt {
    pub field: PoweredRagdollSourceField,
    pub proof_schema: String,
    pub canonical_json: String,
    pub canonical_json_blake3: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourcePoweredRagdollEvidence {
    pub dynamic_bone_count: u32,
    pub unknown_byte_2: u8,
    pub unknown_byte_3: u8,
    pub unknown_byte_4: u8,
    pub unknown_byte_5: u8,
    pub enabled_feedback: bool,
    pub enabled_foot_ik: bool,
    pub enabled_look_ik: bool,
    pub enabled_grab_ik: bool,
    pub enabled_pose_matching: bool,
    pub unknown_byte_11: u8,
    pub unknown_trailing_u8: Option<u8>,
    pub feedback: Option<SourcePoweredRagdollFeedbackEvidence>,
    pub pose_matching: Option<SourcePoweredRagdollPoseEvidence>,
    pub death_pose_animation: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourcePoweredRagdollFeedbackEvidence {
    pub dynamic_keyframe_blend_amount_bits: u32,
    pub hierarchy_gain_bits: u32,
    pub position_gain_bits: u32,
    pub velocity_gain_bits: u32,
    pub acceleration_gain_bits: u32,
    pub snap_gain_bits: u32,
    pub velocity_damping_bits: u32,
    pub snap_max_linear_velocity_bits: u32,
    pub snap_max_angular_velocity_bits: u32,
    pub snap_max_linear_distance_bits: u32,
    pub snap_max_angular_distance_bits: u32,
    pub position_max_velocity_linear_bits: u32,
    pub position_max_velocity_angular_bits: u32,
    pub position_max_velocity_projectile: i32,
    pub position_max_velocity_melee: i32,
    pub bones: Vec<u16>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourcePoweredRagdollPoseEvidence {
    pub matching_bones: [Option<u16>; 3],
    pub flags: u8,
    pub unknown: u8,
    pub motors_strength_bits: u32,
    pub pose_activation_delay_time_bits: u32,
    pub match_error_allowance_bits: u32,
    pub displacement_to_disable_bits: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoweredRagdollTargetControlPolicy {
    Fo4RuntimeDefaultsV1,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoweredRagdollSourceField {
    DataUnknownByte2,
    DataUnknownByte3,
    DataUnknownByte4,
    DataUnknownByte5,
    DataEnabledFootIk,
    DataEnabledLookIk,
    DataEnabledGrabIk,
    DataUnknownByte11,
    DataUnknownTrailingU8,
    FeedbackDynamicKeyframeBlendAmount,
    FeedbackHierarchyGain,
    FeedbackPositionGain,
    FeedbackVelocityGain,
    FeedbackAccelerationGain,
    FeedbackSnapGain,
    FeedbackVelocityDamping,
    FeedbackSnapMaxLinearVelocity,
    FeedbackSnapMaxAngularVelocity,
    FeedbackSnapMaxLinearDistance,
    FeedbackSnapMaxAngularDistance,
    FeedbackPositionMaxVelocityLinear,
    FeedbackPositionMaxVelocityAngular,
    FeedbackPositionMaxVelocityProjectile,
    FeedbackPositionMaxVelocityMelee,
    FeedbackBoneIndicesWhileDisabled,
    PoseMatchingBoneIndicesWhileDisabled,
    PoseFlags,
    PoseUnknown,
    PoseMotorsStrength,
    PoseActivationDelayTime,
    PoseMatchErrorAllowance,
    PoseDisplacementToDisable,
    DeathPoseAnimation,
}

impl RagdollDisposition {
    pub fn deferred() -> Self {
        Self::NoRagdoll {
            reason: NoRagdollReason::Deferred,
        }
    }

    pub fn runtime_path(&self) -> Option<&str> {
        match self {
            Self::SourceOwned { runtime_path, .. } => Some(runtime_path),
            Self::NoRagdoll { .. } => None,
        }
    }

    pub fn resolves_articulated_collision(&self) -> bool {
        matches!(
            self,
            Self::SourceOwned { .. }
                | Self::NoRagdoll {
                    reason: NoRagdollReason::UnsupportedSourceRagdoll
                }
        )
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SkeletonDecl {
    pub path: String,
    /// Exact `hkaSkeleton.name` persisted in the reconstructed runtime HKX.
    pub runtime_name: String,
    /// Parent-before-child order used by every clip binding.
    pub bones: Vec<BoneDecl>,
    pub float_slots: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct BoneDecl {
    pub name: String,
    pub parent_index: Option<usize>,
}

impl SkeletonDecl {
    /// The node a creature BPTD root part names. FO4 makes it `BipedAnim::pRoot` and attaches skinned addons
    /// under pRoot's parent, so naming the 3D root attaches no skinned addon. The source skeleton keeps its
    /// fade-node root only when that root holds several nodes (`conv_anims::skeleton::extract_nif_skeleton`);
    /// such a root gives way to its largest child subtree (Bip01).
    pub fn body_part_root(&self, root: &str) -> String {
        let Some(root_index) = self.bones.iter().position(|bone| bone.name == root && bone.parent_index.is_none()) else {
            return root.to_string();
        };
        let mut subtree = vec![1usize; self.bones.len()];
        for index in (0..self.bones.len()).rev() {
            if let Some(parent) = self.bones[index].parent_index {
                subtree[parent] += subtree[index];
            }
        }
        let children = self.bones.iter().enumerate().filter(|(_, bone)| bone.parent_index == Some(root_index)).collect::<Vec<_>>();
        if children.len() < 2 {
            return root.to_string();
        }
        children.into_iter().max_by_key(|(index, _)| subtree[*index]).map(|(_, bone)| bone.name.clone()).unwrap_or_else(|| root.to_string())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct ClipDecl {
    pub name: String,
    pub path: String,
    pub binding: ClipBinding,
    pub looping: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CreaturePropertySequence {
    pub clip_name: String,
    pub crop_start_bits: u32,
    pub crop_end_bits: u32,
    pub looping: bool,
    // Each name is instantiated per graph clock so active uses never share a NIF timer.
    pub sequence_names: Vec<String>,
    pub source_float_slots: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct ClipBinding {
    pub skeleton_path: String,
    /// Exact source-format `hkaAnimationBinding.originalSkeletonName`.
    pub original_skeleton_name: String,
    pub declared_transform_tracks: usize,
    pub transform_track_to_bone_indices: Vec<usize>,
    pub declared_float_tracks: usize,
    pub float_track_to_float_slot_indices: Vec<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Capsule {
    pub height: f32,
    pub radius: f32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct ScaffoldPaths {
    pub project: String,
    pub character: String,
    pub root_behavior: String,
    pub core_behavior: String,
}

/// Source-neutral role binding for the minimal FO4 creature behavior graph. The names point at
/// [`ClipDecl::name`] values; source adapters keep their own runtime filenames and only assign the five roles.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct BasicGraphManifest {
    pub idle_clip: String,
    pub walk_forward_clip: String,
    pub turn_left_90_clip: String,
    pub turn_right_90_clip: String,
    pub attack_1_clip: String,
    pub melee_event: String,
}

impl BasicGraphManifest {
    pub fn named_clips(&self) -> [(&'static str, &str); 5] {
        [
            ("idle_clip", self.idle_clip.as_str()),
            ("walk_forward_clip", self.walk_forward_clip.as_str()),
            ("turn_left_90_clip", self.turn_left_90_clip.as_str()),
            ("turn_right_90_clip", self.turn_right_90_clip.as_str()),
            ("attack_1_clip", self.attack_1_clip.as_str()),
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct ClipMotionPolicy {
    pub animation_driven: bool,
    pub extracted_planar_reference_frames: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct BasicMotionManifest {
    pub idle: ClipMotionPolicy,
    pub walk_forward: ClipMotionPolicy,
    pub turn_left_90: ClipMotionPolicy,
    pub turn_right_90: ClipMotionPolicy,
    pub attack_1: ClipMotionPolicy,
}

impl BasicMotionManifest {
    pub fn named_roles(&self) -> [(&'static str, ClipMotionPolicy); 5] {
        [
            ("idle", self.idle),
            ("walk_forward", self.walk_forward),
            ("turn_left_90", self.turn_left_90),
            ("turn_right_90", self.turn_right_90),
            ("attack_1", self.attack_1),
        ]
    }

    pub fn any_animation_driven(&self) -> bool {
        self.named_roles()
            .into_iter()
            .any(|(_, policy)| policy.animation_driven)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CreatureGraphTemplate {
    #[default]
    GroundMelee,
    PassiveGround,
    GroundRangedProjectile,
    GroundMeleeRanged,
    GroundSwim,
    GroundFly,
    Swim,
    Fly,
    StationaryTurret,
    RobotContinuousAttack,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CreatureClipRole {
    Idle,
    WeaponAim,
    GroundForward,
    TurnLeft90,
    TurnRight90,
    TurnLeft,
    TurnRight,
    Hurt,
    Death,
    GetUp,
    ScriptedAction,
    ScriptedLoop,
    MeleeAttack,
    ProjectileAttack,
    SwimIdle,
    SwimForward,
    FlyIdle,
    FlyForward,
    StationaryIdle,
    ContinuousAttackStart,
    ContinuousAttackLoop,
    ContinuousAttackStop,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityClipRole {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equipment_index: Option<u8>,
    pub role: CreatureClipRole,
    pub state_name: String,
    pub clip_name: String,
    #[serde(default)]
    pub generator: CapabilityRoleGenerator,
    pub trigger_event: Option<String>,
    #[serde(default)]
    pub trigger_aliases: Vec<String>,
    pub motion: ClipMotionPolicy,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CapabilityRoleGenerator {
    #[default]
    Single,
    SourceAim {
        bank_index: i32,
        attack_events: Vec<String>,
        aim_children: Vec<CapabilityBlenderChild>,
    },
    SourceAttack {
        contract: SourceAttackContract,
        generator: Box<CapabilityRoleGenerator>,
    },
    SourceMovement {
        clips: Vec<SourceMovementClip>,
        generator: Box<CapabilityRoleGenerator>,
    },
    SourceIdle {
        source_group: u8,
        #[serde(default)]
        overlay: Option<SourceIdleOverlay>,
        duration_bits: u32,
        loop_start_bits: u32,
        loop_end_bits: u32,
        #[serde(default)]
        has_loop_markers: bool,
        looping_min: u8,
        looping_max: u8,
        complete_event: String,
    },
    ThrownAttack,
    MountInteraction,
    MountSynchronization {
        state_index: i32,
        generator: Box<CapabilityRoleGenerator>,
        speed_sampler_source: CapabilityGeneratorSourceObject,
        speed_sampler_bindings: Vec<CapabilityGeneratorVariableBinding>,
        turn_damping: CapabilityModifierNode,
    },
    ContinuousAttackPhase {
        phase: ContinuousAttackPhase,
        start_state: Option<String>,
        loop_state: String,
        stop_state: Option<String>,
    },
    Locomotion {
        directions: Vec<CapabilityLocomotionDirection>,
    },
    ManualSelector {
        children: Vec<String>,
        selected_generator_index: i16,
        selected_index_can_change_after_activate: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_index_variable: Option<String>,
    },
    Blender {
        children: Vec<CapabilityBlenderChild>,
        reference_pose_weight_threshold_bits: u32,
        blend_parameter_bits: u32,
        min_cyclic_blend_parameter_bits: u32,
        max_cyclic_blend_parameter_bits: u32,
        index_of_sync_master_child: i16,
        flags: u16,
        subtract_last_child: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blend_parameter_variable: Option<String>,
    },
    Tree {
        root: CapabilityGeneratorNode,
    },
    SourceCasting {
        root: CapabilityGeneratorNode,
        stop_events: Vec<String>,
        #[serde(default)]
        observations: Vec<SourceCastingObservation>,
        #[serde(default)]
        enter_events: Vec<CapabilityGeneratorEventProperty>,
        #[serde(default)]
        exit_events: Vec<CapabilityGeneratorEventProperty>,
    },
    SourceRecovery {
        graph: super::recovery::SourceRecoveryGraph,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourceCastingObservation {
    pub source_behavior_path: String,
    pub source_state_object_index: u32,
    pub target_event_name: String,
    pub release_clip_name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourceIdleOverlay {
    pub source_group: u8,
    pub transform_priorities: BTreeMap<String, u8>,
    pub base_priorities: BTreeMap<String, BTreeMap<String, u8>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourceAttackContract {
    pub gate_variable: String,
    pub group: i32,
    pub opening_group: i32,
    #[serde(default)]
    pub opening_variable: Option<String>,
    pub window: Option<SourceAttackWindow>,
    #[serde(default)]
    pub aim_children: Vec<CapabilityBlenderChild>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourceAttackWindow {
    pub start_bits: u32,
    pub end_bits: u32,
    pub next_group: i32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourceMovementClip {
    pub clip_name: String,
    pub source_order: u32,
    pub keys: Vec<SourceMovementKey>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourceMovementKey {
    pub time_bits: u32,
    pub group: i32,
}

impl SourceAttackContract {
    pub fn window_events(state: &str) -> [String; 2] {
        [format!("B21_{state}_ComboOpen"), format!("B21_{state}_ComboClose")]
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuousAttackPhase {
    Start,
    Loop,
    Stop,
}

impl CapabilityRoleGenerator {
    pub fn base_generator(&self) -> &Self {
        match self {
            Self::SourceAttack { generator, .. } | Self::SourceMovement { generator, .. } => generator.base_generator(),
            _ => self,
        }
    }

    pub fn source_attack(&self) -> Option<&SourceAttackContract> {
        match self {
            Self::SourceAttack { contract, .. } => Some(contract),
            _ => None,
        }
    }

    pub fn source_movement(&self) -> &[SourceMovementClip] {
        match self {
            Self::SourceMovement { clips, .. } => clips,
            _ => &[],
        }
    }

    pub fn is_attack_entry(&self) -> bool {
        match self.base_generator() {
            Self::ContinuousAttackPhase { phase, start_state, .. } => {
                *phase == ContinuousAttackPhase::Start
                    || (*phase == ContinuousAttackPhase::Loop && start_state.is_none())
            }
            _ => true,
        }
    }

    pub fn clip_names<'a>(&'a self, anchor: &'a str) -> Vec<&'a str> {
        match self {
            Self::SourceAim { aim_children, .. } => aim_children.iter().map(|child| child.clip_name.as_str()).collect(),
            Self::SourceMovement { generator, .. } => generator.clip_names(anchor),
            Self::SourceAttack { contract, generator } => if contract.aim_children.is_empty() { generator.clip_names(anchor) } else { contract.aim_children.iter().map(|child| child.clip_name.as_str()).collect() },
            Self::MountSynchronization { generator, .. } => generator.clip_names(anchor),
            Self::Single | Self::ThrownAttack | Self::MountInteraction | Self::ContinuousAttackPhase { .. } | Self::SourceIdle { .. } => vec![anchor],
            Self::Locomotion { directions } => directions
                .iter()
                .flat_map(|direction| {
                    direction
                        .speeds
                        .iter()
                        .map(|speed| speed.clip_name.as_str())
                })
                .collect(),
            Self::ManualSelector { children, .. } => children.iter().map(String::as_str).collect(),
            Self::Blender { children, .. } => children
                .iter()
                .map(|child| child.clip_name.as_str())
                .collect(),
            Self::Tree { root } | Self::SourceCasting { root, .. } => root.clip_names(),
            Self::SourceRecovery { graph } => graph.clip_names(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityLocomotionDirection {
    pub direction_bits: u32,
    pub speeds: Vec<CapabilityBlenderChild>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorSourceObject {
    pub behavior_path: String,
    pub object_index: u32,
    pub class_name: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorAnonymousSourceObject {
    pub behavior_path: String,
    pub object_index: u32,
    pub class_name: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilitySourceVariableType {
    Bool,
    Int8,
    Int16,
    Int32,
    Real,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityVariableBindingType {
    Variable,
    CharacterProperty,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorVariableBinding {
    pub member_path: String,
    pub variable_index: i32,
    pub variable_name: String,
    pub bit_index: i32,
    pub binding_type: CapabilityVariableBindingType,
    pub source_variable_type: CapabilitySourceVariableType,
    pub initial_word_value: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorEventRef {
    pub source_id: i32,
    pub event_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorEventProperty {
    pub event: CapabilityGeneratorEventRef,
    pub payload: Option<CapabilityGeneratorSourceObject>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorInterval {
    pub enter_event: CapabilityGeneratorEventRef,
    pub exit_event: CapabilityGeneratorEventRef,
    pub enter_time_bits: u32,
    pub exit_time_bits: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorBlendingTransitionEffect {
    pub source: CapabilityGeneratorSourceObject,
    pub bindings: Vec<CapabilityGeneratorVariableBinding>,
    pub self_transition_mode: u8,
    pub event_mode: u8,
    pub duration_bits: u32,
    pub to_generator_start_fraction_bits: u32,
    pub flags: u16,
    pub end_mode: u8,
    pub blend_curve: u8,
    pub alignment_bone: i16,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorTransition {
    pub trigger_interval: CapabilityGeneratorInterval,
    pub initiate_interval: CapabilityGeneratorInterval,
    pub transition_effect: Option<CapabilityGeneratorBlendingTransitionEffect>,
    pub condition: Option<CapabilityGeneratorExpressionCondition>,
    pub event: CapabilityGeneratorEventRef,
    pub to_state_id: i32,
    pub from_nested_state_id: i32,
    pub to_nested_state_id: i32,
    pub priority: i32,
    pub flags: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorTransitionArray {
    pub source: CapabilityGeneratorAnonymousSourceObject,
    pub has_eventless_transitions: Option<bool>,
    pub has_time_bounded_transitions: Option<bool>,
    pub transitions: Vec<CapabilityGeneratorTransition>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorState {
    pub source: CapabilityGeneratorSourceObject,
    pub listeners: Vec<CapabilityGeneratorSourceObject>,
    pub enter_notify_events: Vec<CapabilityGeneratorEventProperty>,
    pub exit_notify_events: Vec<CapabilityGeneratorEventProperty>,
    pub transitions: Option<CapabilityGeneratorTransitionArray>,
    pub generator: Box<CapabilityGeneratorNode>,
    pub name: String,
    pub state_id: i32,
    pub probability_bits: u32,
    pub enable: bool,
    pub has_eventless_transitions: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorBlenderChild {
    pub generator: CapabilityGeneratorNode,
    pub bone_weights: Option<CapabilityGeneratorBoneWeights>,
    pub weight_bits: u32,
    pub world_from_model_weight_bits: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorBoneWeights {
    pub source: CapabilityGeneratorAnonymousSourceObject,
    pub bindings: Vec<CapabilityGeneratorVariableBinding>,
    pub weights_bits: Vec<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorExpressionCondition {
    pub source: CapabilityGeneratorAnonymousSourceObject,
    pub expression: String,
    pub referenced_variables: Vec<CapabilityGeneratorExpressionVariableReference>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorClipTrigger {
    pub local_time_bits: u32,
    pub event: CapabilityGeneratorEventProperty,
    pub relative_to_end_of_clip: bool,
    pub acyclic: bool,
    pub is_annotation: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorExpressionVariableReference {
    pub variable_index: i32,
    pub variable_name: String,
    pub source_variable_type: CapabilitySourceVariableType,
    pub initial_word_value: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorExpression {
    pub expression: String,
    pub referenced_variables: Vec<CapabilityGeneratorExpressionVariableReference>,
    pub assignment_variable_index: i32,
    pub assignment_event_index: i32,
    pub event_mode: u8,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityGeneratorExpressionArray {
    pub source: CapabilityGeneratorAnonymousSourceObject,
    pub expressions: Vec<CapabilityGeneratorExpression>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CapabilityModifierNode {
    IsActive {
        source: CapabilityGeneratorSourceObject,
        bindings: Vec<CapabilityGeneratorVariableBinding>,
        user_data: u64,
        enable: bool,
        active: [bool; 5],
        invert: [bool; 5],
    },
    List {
        source: CapabilityGeneratorSourceObject,
        bindings: Vec<CapabilityGeneratorVariableBinding>,
        user_data: u64,
        enable: bool,
        modifiers: Vec<CapabilityModifierNode>,
    },
    Damping {
        source: CapabilityGeneratorSourceObject,
        bindings: Vec<CapabilityGeneratorVariableBinding>,
        user_data: u64,
        enable: bool,
        k_p_bits: u32,
        k_i_bits: u32,
        k_d_bits: u32,
        enable_scalar_damping: bool,
        enable_vector_damping: bool,
        raw_value_bits: u32,
        damped_value_bits: u32,
        raw_vector_bits: [u32; 4],
        damped_vector_bits: [u32; 4],
        vector_error_sum_bits: [u32; 4],
        vector_previous_error_bits: [u32; 4],
        error_sum_bits: u32,
        previous_error_bits: u32,
    },
    EvaluateExpression {
        source: CapabilityGeneratorSourceObject,
        bindings: Vec<CapabilityGeneratorVariableBinding>,
        user_data: u64,
        enable: bool,
        expressions: CapabilityGeneratorExpressionArray,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CapabilityGeneratorNode {
    SourceClip {
        source: CapabilityGeneratorSourceObject,
        clip_name: String,
        user_data: u64,
        bindings: Vec<CapabilityGeneratorVariableBinding>,
        triggers: Vec<CapabilityGeneratorClipTrigger>,
        mode: i32,
        flags: u32,
        crop_start_bits: u32,
        crop_end_bits: u32,
        start_time_bits: u32,
        playback_speed_bits: u32,
        enforced_duration_bits: u32,
        user_controlled_time_fraction_bits: u32,
    },
    CyclicBlendTransition {
        source: CapabilityGeneratorSourceObject,
        bindings: Vec<CapabilityGeneratorVariableBinding>,
        user_data: u64,
        generator: Box<CapabilityGeneratorNode>,
        event_to_freeze_blend_value: CapabilityGeneratorEventProperty,
        event_to_cross_blend: CapabilityGeneratorEventProperty,
        transition_out_event: CapabilityGeneratorEventProperty,
        transition_in_event: CapabilityGeneratorEventProperty,
        f_blend_parameter_bits: u32,
        f_transition_duration_bits: u32,
        e_blend_curve: i32,
    },
    Clip {
        source: CapabilityGeneratorSourceObject,
        clip_name: String,
    },
    ManualSelector {
        source: CapabilityGeneratorSourceObject,
        bindings: Vec<CapabilityGeneratorVariableBinding>,
        children: Vec<CapabilityGeneratorNode>,
        selected_generator_index: i32,
        index_selector: Option<CapabilityGeneratorSourceObject>,
        selected_index_can_change_after_activate: bool,
        generator_changed_transition_effect: Option<CapabilityGeneratorSourceObject>,
    },
    Blender {
        source: CapabilityGeneratorSourceObject,
        bindings: Vec<CapabilityGeneratorVariableBinding>,
        children: Vec<CapabilityGeneratorBlenderChild>,
        reference_pose_weight_threshold_bits: u32,
        blend_parameter_bits: u32,
        min_cyclic_blend_parameter_bits: u32,
        max_cyclic_blend_parameter_bits: u32,
        index_of_sync_master_child: i32,
        flags: u16,
        subtract_last_child: bool,
    },
    StateMachine {
        source: CapabilityGeneratorSourceObject,
        bindings: Vec<CapabilityGeneratorVariableBinding>,
        event_to_send_when_state_or_transition_changes: CapabilityGeneratorEventProperty,
        start_state_id_selector: Option<CapabilityGeneratorSourceObject>,
        start_state_id: i32,
        return_to_previous_state_event: CapabilityGeneratorEventRef,
        random_transition_event: CapabilityGeneratorEventRef,
        transition_to_next_higher_state_event: CapabilityGeneratorEventRef,
        transition_to_next_lower_state_event: CapabilityGeneratorEventRef,
        sync_variable_index: i32,
        wrap_around_state_id: bool,
        max_simultaneous_transitions: i32,
        start_state_mode: i32,
        self_transition_mode: i32,
        states: Vec<CapabilityGeneratorState>,
        wildcard_transitions: Option<CapabilityGeneratorTransitionArray>,
    },
    ModifierGenerator {
        source: CapabilityGeneratorSourceObject,
        bindings: Vec<CapabilityGeneratorVariableBinding>,
        user_data: u64,
        modifier: Box<CapabilityModifierNode>,
        generator: Box<CapabilityGeneratorNode>,
    },
}

impl CapabilityGeneratorNode {
    pub fn clip_names<'a>(&'a self) -> Vec<&'a str> {
        let mut names = Vec::new();
        self.collect_clip_names(&mut names);
        names
    }

    fn collect_clip_names<'a>(&'a self, names: &mut Vec<&'a str>) {
        match self {
            Self::Clip { clip_name, .. } | Self::SourceClip { clip_name, .. } => names.push(clip_name),
            Self::ManualSelector { children, .. } => {
                for child in children {
                    child.collect_clip_names(names);
                }
            }
            Self::Blender { children, .. } => {
                for child in children {
                    child.generator.collect_clip_names(names);
                }
            }
            Self::StateMachine { states, .. } => {
                for state in states {
                    state.generator.collect_clip_names(names);
                }
            }
            Self::ModifierGenerator { generator, .. } | Self::CyclicBlendTransition { generator, .. } => {
                generator.collect_clip_names(names);
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityBlenderChild {
    pub clip_name: String,
    pub weight_bits: u32,
    pub world_from_model_weight_bits: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilityCandidateAttackBinding {
    pub source_identity: SourceCreatureIdentity,
    pub event: String,
    pub role: CreatureClipRole,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CapabilitySourceInertAttack {
    pub source_identity: SourceCreatureIdentity,
    pub event: String,
    pub inspected_behavior_paths: Vec<String>,
    pub inspected_event_name_count: usize,
    #[serde(default)]
    pub source_event_declared: bool,
    #[serde(default)]
    pub inspected_event_reference_count: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct OverlayClipRole {
    pub name: String,
    pub clip_name: String,
    pub start_event: String,
    pub stop_event: String,
    pub motion: ClipMotionPolicy,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CapabilityGraphManifest {
    #[serde(default)]
    pub source_channels: Vec<SourceAnimationClip>,
    pub template: CreatureGraphTemplate,
    pub roles: Vec<CapabilityClipRole>,
    #[serde(default)]
    pub candidate_attack_bindings: Vec<CapabilityCandidateAttackBinding>,
    #[serde(default)]
    pub source_inert_attack_receipts: Vec<CapabilitySourceInertAttack>,
    pub idle_event: String,
    pub explicit_events: Vec<EventDecl>,
    pub overlays: Vec<OverlayClipRole>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SourceAnimationClip {
    pub clip_name: String,
    pub channel: u8,
    #[serde(default)]
    pub accumulation_root: Option<String>,
    pub transform_priorities: BTreeMap<String, u8>,
}

impl CapabilityGraphManifest {
    pub fn from_basic(graph: &BasicGraphManifest, motion: &BasicMotionManifest) -> Self {
        let role =
            |role, state_name: &str, clip_name: &str, trigger_event: Option<&str>, motion| {
                CapabilityClipRole {
                    equipment_index: None,
                    role,
                    state_name: state_name.to_string(),
                    clip_name: clip_name.to_string(),
                    generator: CapabilityRoleGenerator::Single,
                    trigger_event: trigger_event.map(str::to_string),
                    trigger_aliases: Vec::new(),
                    motion,
                }
            };
        Self {
            source_channels: Vec::new(),
            template: CreatureGraphTemplate::GroundMelee,
            roles: vec![
                role(
                    CreatureClipRole::Idle,
                    "Idle",
                    &graph.idle_clip,
                    None,
                    motion.idle,
                ),
                role(
                    CreatureClipRole::GroundForward,
                    "WalkForward",
                    &graph.walk_forward_clip,
                    Some("startWalk"),
                    motion.walk_forward,
                ),
                role(
                    CreatureClipRole::TurnLeft90,
                    "TurnLeft90",
                    &graph.turn_left_90_clip,
                    Some("TurnLeft90"),
                    motion.turn_left_90,
                ),
                role(
                    CreatureClipRole::TurnRight90,
                    "TurnRight90",
                    &graph.turn_right_90_clip,
                    Some("TurnRight90"),
                    motion.turn_right_90,
                ),
                role(
                    CreatureClipRole::MeleeAttack,
                    "Attack1",
                    &graph.attack_1_clip,
                    Some(&graph.melee_event),
                    motion.attack_1,
                ),
            ],
            candidate_attack_bindings: Vec::new(),
            source_inert_attack_receipts: Vec::new(),
            idle_event: "Idle".to_string(),
            explicit_events: vec![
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
                    name: graph.melee_event.clone(),
                    usage: EventUsage::MeleeAttack,
                    flags: 0,
                },
            ],
            overlays: Vec::new(),
        }
    }

    pub fn any_animation_driven(&self) -> bool {
        self.roles.iter().any(|role| role.motion.animation_driven)
            || self
                .overlays
                .iter()
                .any(|overlay| overlay.motion.animation_driven)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct GraphDeclarations {
    pub events: Vec<EventDecl>,
    pub variables: Vec<VariableDecl>,
    pub character_properties: Vec<PropertyDecl>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct EventDecl {
    pub name: String,
    pub usage: EventUsage,
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventUsage {
    Generic,
    MeleeAttack,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct VariableDecl {
    pub name: String,
    pub variable_type: VariableType,
    pub initial_value: VariableValue,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PropertyDecl {
    pub name: String,
    pub variable_type: VariableType,
    pub initial_value: VariableValue,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VariableType {
    Bool,
    Int32,
    Real,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VariableValue {
    Bool(bool),
    Int32(i32),
    Real(f32),
}

impl VariableType {
    pub fn hk_name(self) -> &'static str {
        match self {
            Self::Bool => "VARIABLE_TYPE_BOOL",
            Self::Int32 => "VARIABLE_TYPE_INT32",
            Self::Real => "VARIABLE_TYPE_REAL",
        }
    }
}

impl VariableValue {
    pub fn word_bits(self) -> i64 {
        match self {
            Self::Bool(value) => i64::from(value),
            Self::Int32(value) => i64::from(value),
            Self::Real(value) => i64::from(value.to_bits() as i32),
        }
    }

    fn matches(self, variable_type: VariableType) -> bool {
        matches!(
            (self, variable_type),
            (Self::Bool(_), VariableType::Bool)
                | (Self::Int32(_), VariableType::Int32)
                | (Self::Real(_), VariableType::Real)
        )
    }

    fn is_finite(self) -> bool {
        !matches!(self, Self::Real(value) if !value.is_finite())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ValidationErrors(pub Vec<ValidationError>);

impl ValidationErrors {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &ValidationError> {
        self.0.iter()
    }

    pub fn push(&mut self, code: &'static str, message: impl Into<String>) {
        self.0.push(ValidationError {
            code,
            message: message.into(),
        });
    }

    pub fn finish(self) -> Result<(), Self> {
        if self.is_empty() { Ok(()) } else { Err(self) }
    }
}

impl fmt::Display for ValidationErrors {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, error) in self.0.iter().enumerate() {
            if index > 0 {
                formatter.write_str("; ")?;
            }
            write!(formatter, "{}: {}", error.code, error.message)?;
        }
        Ok(())
    }
}

impl Error for ValidationErrors {}

impl CreatureManifest {
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = ValidationErrors::default();
        super::property_sequences::validate(self, &mut errors);

        validate_identifier("creature_name", &self.creature_name, &mut errors);
        validate_path(
            "visual_skeleton_nif",
            &self.visual_skeleton_nif,
            ".nif",
            &mut errors,
        );
        validate_path(
            "animation_skeleton.path",
            &self.animation_skeleton.path,
            ".hkx",
            &mut errors,
        );
        if let RagdollDisposition::SourceOwned {
            runtime_path,
            receipt,
        } = &self.ragdoll
        {
            validate_path("ragdoll.runtime_path", runtime_path, ".hkx", &mut errors);
            if receipt.byte_len == 0 {
                errors.push(
                    "invalid_ragdoll_receipt",
                    "source-owned ragdoll receipt byte_len must be positive",
                );
            }
            if !is_blake3(&receipt.blake3) {
                errors.push(
                    "invalid_ragdoll_receipt",
                    "source-owned ragdoll receipt must contain a 64-digit BLAKE3 hash",
                );
            }
            if let Some(powered_ragdoll) = &receipt.powered_ragdoll {
                validate_powered_ragdoll_config(
                    powered_ragdoll,
                    self.animation_skeleton.bones.len(),
                    &mut errors,
                );
            }
        } else if matches!(
            self.ragdoll,
            RagdollDisposition::NoRagdoll {
                reason: NoRagdollReason::Deferred
            }
        ) {
            errors.push(
                "ragdoll_deferred",
                "deferred ragdoll evidence is not an executable no-ragdoll disposition",
            );
        }
        validate_path("paths.project", &self.paths.project, ".hkx", &mut errors);
        validate_path(
            "paths.character",
            &self.paths.character,
            ".hkx",
            &mut errors,
        );
        validate_path(
            "paths.root_behavior",
            &self.paths.root_behavior,
            ".hkx",
            &mut errors,
        );
        validate_path(
            "paths.core_behavior",
            &self.paths.core_behavior,
            ".hkx",
            &mut errors,
        );

        let mut path_owners = BTreeMap::new();
        for (label, path) in self.named_paths() {
            let key = path.to_ascii_lowercase();
            if let Some(previous) = path_owners.insert(key, label) {
                errors.push(
                    "duplicate_path",
                    format!("{label} and {previous} use the same Windows path {path:?}"),
                );
            }
        }

        validate_capsule(self.capsule, &mut errors);
        validate_controller(self.controller, &mut errors);
        validate_skeleton(&self.animation_skeleton, &mut errors);
        validate_clips(self, &mut errors);
        validate_graph("root", &self.root, &mut errors);
        validate_graph("core", &self.core, &mut errors);
        validate_root_union(self, &mut errors);
        validate_ragdoll_declarations(self, &mut errors);
        for (label, path) in [
            (
                "animation_skeleton.path",
                self.animation_skeleton.path.as_str(),
            ),
            ("paths.character", self.paths.character.as_str()),
            ("paths.root_behavior", self.paths.root_behavior.as_str()),
            ("paths.core_behavior", self.paths.core_behavior.as_str()),
        ] {
            if self.project_relative_havok_path(path).is_none() {
                errors.push(
                    "havok_path_outside_project",
                    format!(
                        "{label} path {path:?} must be below the project directory containing {:?}",
                        self.paths.project
                    ),
                );
            }
        }
        if let Some(path) = self.ragdoll.runtime_path()
            && self.project_relative_havok_path(path).is_none()
        {
            errors.push(
                "havok_path_outside_project",
                format!(
                    "ragdoll path {path:?} must be below the project directory containing {:?}",
                    self.paths.project
                ),
            );
        }
        for clip in &self.clips {
            if self.project_relative_havok_path(&clip.path).is_none() {
                errors.push(
                    "havok_path_outside_project",
                    format!(
                        "clip {:?} path {:?} must be below the project directory containing {:?}",
                        clip.name, clip.path, self.paths.project
                    ),
                );
            }
        }

        errors.finish()
    }

    pub fn validate_basic(&self, graph: &BasicGraphManifest) -> Result<(), ValidationErrors> {
        let mut errors = ValidationErrors::default();
        if let Err(manifest_errors) = self.validate() {
            errors.0.extend(manifest_errors.0);
        }

        let mut role_names = BTreeSet::new();
        for (role, clip_name) in graph.named_clips() {
            validate_identifier(&format!("basic.{role}"), clip_name, &mut errors);
            if !role_names.insert(clip_name.to_ascii_lowercase()) {
                errors.push(
                    "duplicate_clip_role",
                    format!("graph clip roles must reference distinct clips, repeated {clip_name:?}"),
                );
            }
            if !self.clips.iter().any(|clip| clip.name == clip_name) {
                errors.push(
                    "missing_basic_clip",
                    format!("graph role {role} references undeclared clip {clip_name:?}"),
                );
            }
        }

        if graph.idle_clip != self.idle_clip {
            errors.push(
                "idle_mismatch",
                format!(
                    "graph idle clip {:?} must match creature idle_clip {:?}",
                    graph.idle_clip, self.idle_clip
                ),
            );
        }

        for (role, clip_name, expected_looping) in [
            ("idle_clip", graph.idle_clip.as_str(), true),
            ("walk_forward_clip", graph.walk_forward_clip.as_str(), true),
            ("turn_left_90_clip", graph.turn_left_90_clip.as_str(), false),
            (
                "turn_right_90_clip",
                graph.turn_right_90_clip.as_str(),
                false,
            ),
            ("attack_1_clip", graph.attack_1_clip.as_str(), false),
        ] {
            if let Some(clip) = self.clips.iter().find(|clip| clip.name == clip_name)
                && clip.looping != expected_looping
            {
                errors.push(
                    "clip_mode",
                    format!(
                        "graph role {role} expects clip {clip_name:?} looping={expected_looping}"
                    ),
                );
            }
        }

        for trigger in ["Idle", "startWalk", "TurnLeft90", "TurnRight90"] {
            match self.core.events.iter().find(|event| event.name == trigger) {
                Some(event) if event.usage == EventUsage::Generic => {}
                Some(_) => errors.push(
                    "event_usage",
                    format!("graph trigger {trigger:?} must use EventUsage::Generic"),
                ),
                None => errors.push(
                    "missing_event",
                    format!("core graph must declare graph trigger {trigger:?}"),
                ),
            }
        }

        validate_identifier("basic.melee_event", &graph.melee_event, &mut errors);
        match self
            .core
            .events
            .iter()
            .find(|event| event.name == graph.melee_event)
        {
            Some(event) if event.usage == EventUsage::MeleeAttack => {}
            Some(_) => errors.push(
                "event_usage",
                format!(
                    "graph melee trigger {:?} must use EventUsage::MeleeAttack",
                    graph.melee_event
                ),
            ),
            None => errors.push(
                "missing_event",
                format!(
                    "core graph must declare graph melee trigger {:?}",
                    graph.melee_event
                ),
            ),
        }

        errors.finish()
    }

    pub fn validate_basic_motion(
        &self,
        graph: &BasicGraphManifest,
        motion: &BasicMotionManifest,
    ) -> Result<(), ValidationErrors> {
        let mut errors = ValidationErrors::default();
        if let Err(manifest_errors) = self.validate_basic(graph) {
            errors.0.extend(manifest_errors.0);
        }

        for (role, policy) in motion.named_roles() {
            if policy.animation_driven && policy.extracted_planar_reference_frames == 0 {
                errors.push(
                    "animation_driven_without_extracted_motion",
                    format!(
                        "graph role {role} cannot be animation-driven without extracted planar reference frames"
                    ),
                );
            } else if !policy.animation_driven && policy.extracted_planar_reference_frames > 0 {
                errors.push(
                    "extracted_motion_without_animation_driven",
                    format!(
                        "graph role {role} declares {} extracted planar reference frames but is not animation-driven",
                        policy.extracted_planar_reference_frames
                    ),
                );
            }
        }

        if motion.any_animation_driven() {
            for (label, declarations) in [("root", &self.root), ("core", &self.core)] {
                if let Some(event) = declarations
                    .events
                    .iter()
                    .find(|event| event.name == "startAnimationDriven")
                    && event.usage != EventUsage::Generic
                {
                    errors.push(
                        "animation_driven_event_conflict",
                        format!(
                            "{label} startAnimationDriven must use EventUsage::Generic when declared"
                        ),
                    );
                }
                if let Some(variable) = declarations
                    .variables
                    .iter()
                    .find(|variable| variable.name == "bAnimationDriven")
                    && (variable.variable_type != VariableType::Bool
                        || variable.initial_value != VariableValue::Bool(false))
                {
                    errors.push(
                        "animation_driven_variable_conflict",
                        format!(
                            "{label} bAnimationDriven must be a bool initially false when declared"
                        ),
                    );
                }
            }
        }

        errors.finish()
    }

    pub fn required_runtime_paths(&self) -> BTreeSet<String> {
        self.named_paths()
            .into_iter()
            .map(|(_, path)| path.to_string())
            .collect()
    }

    pub fn validate_file_tree<I, S>(&self, paths: I) -> Result<(), ValidationErrors>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut errors = ValidationErrors::default();
        let available: BTreeSet<String> = paths
            .into_iter()
            .map(|path| path.as_ref().to_ascii_lowercase())
            .collect();

        for required in self.required_runtime_paths() {
            if !available.contains(&required.to_ascii_lowercase()) {
                errors.push(
                    "missing_file",
                    format!("runtime tree is missing required path {required:?}"),
                );
            }
        }
        errors.finish()
    }

    fn named_paths(&self) -> Vec<(&'static str, &str)> {
        let mut paths = vec![
            ("visual_skeleton_nif", self.visual_skeleton_nif.as_str()),
            (
                "animation_skeleton.path",
                self.animation_skeleton.path.as_str(),
            ),
            ("paths.project", self.paths.project.as_str()),
            ("paths.character", self.paths.character.as_str()),
            ("paths.root_behavior", self.paths.root_behavior.as_str()),
            ("paths.core_behavior", self.paths.core_behavior.as_str()),
        ];
        if let Some(path) = self.ragdoll.runtime_path() {
            paths.push(("ragdoll.runtime_path", path));
        }
        for clip in &self.clips {
            paths.push(("clip.path", clip.path.as_str()));
        }
        paths
    }

    pub fn project_relative_havok_path<'a>(&self, runtime_path: &'a str) -> Option<&'a str> {
        let Some((project_root, _)) = self.paths.project.rsplit_once('\\') else {
            return Some(runtime_path);
        };
        let prefix_len = project_root.len();
        let runtime_prefix = runtime_path.get(..prefix_len)?;
        if runtime_path.len() <= prefix_len
            || !runtime_prefix.eq_ignore_ascii_case(project_root)
            || runtime_path.as_bytes().get(prefix_len) != Some(&b'\\')
        {
            return None;
        }
        runtime_path.get(prefix_len + 1..)
    }
}

fn validate_powered_ragdoll_config(
    config: &SourceOwnedPoweredRagdollConfig,
    skeleton_bone_count: usize,
    errors: &mut ValidationErrors,
) {
    let source = &config.source;
    let mut required_inert = BTreeSet::from([
        PoweredRagdollSourceField::DataUnknownByte2,
        PoweredRagdollSourceField::DataUnknownByte3,
        PoweredRagdollSourceField::DataUnknownByte4,
        PoweredRagdollSourceField::DataUnknownByte5,
        PoweredRagdollSourceField::DataEnabledFootIk,
        PoweredRagdollSourceField::DataEnabledLookIk,
        PoweredRagdollSourceField::DataEnabledGrabIk,
        PoweredRagdollSourceField::DataUnknownByte11,
    ]);
    if source.unknown_trailing_u8.is_some() {
        required_inert.insert(PoweredRagdollSourceField::DataUnknownTrailingU8);
    }
    match &source.feedback {
        Some(feedback) => {
            required_inert.extend([
                PoweredRagdollSourceField::FeedbackDynamicKeyframeBlendAmount,
                PoweredRagdollSourceField::FeedbackHierarchyGain,
                PoweredRagdollSourceField::FeedbackPositionGain,
                PoweredRagdollSourceField::FeedbackVelocityGain,
                PoweredRagdollSourceField::FeedbackAccelerationGain,
                PoweredRagdollSourceField::FeedbackSnapGain,
                PoweredRagdollSourceField::FeedbackVelocityDamping,
                PoweredRagdollSourceField::FeedbackSnapMaxLinearVelocity,
                PoweredRagdollSourceField::FeedbackSnapMaxAngularVelocity,
                PoweredRagdollSourceField::FeedbackSnapMaxLinearDistance,
                PoweredRagdollSourceField::FeedbackSnapMaxAngularDistance,
                PoweredRagdollSourceField::FeedbackPositionMaxVelocityLinear,
                PoweredRagdollSourceField::FeedbackPositionMaxVelocityAngular,
                PoweredRagdollSourceField::FeedbackPositionMaxVelocityProjectile,
                PoweredRagdollSourceField::FeedbackPositionMaxVelocityMelee,
            ]);
            for bits in [
                feedback.dynamic_keyframe_blend_amount_bits,
                feedback.hierarchy_gain_bits,
                feedback.position_gain_bits,
                feedback.velocity_gain_bits,
                feedback.acceleration_gain_bits,
                feedback.snap_gain_bits,
                feedback.velocity_damping_bits,
                feedback.snap_max_linear_velocity_bits,
                feedback.snap_max_angular_velocity_bits,
                feedback.snap_max_linear_distance_bits,
                feedback.snap_max_angular_distance_bits,
                feedback.position_max_velocity_linear_bits,
                feedback.position_max_velocity_angular_bits,
            ] {
                if !f32::from_bits(bits).is_finite() {
                    errors.push(
                        "invalid_powered_ragdoll_feedback",
                        "source feedback evidence contains a non-finite scalar",
                    );
                }
            }
            if source.dynamic_bone_count as usize != feedback.bones.len() {
                errors.push(
                    "powered_ragdoll_feedback_count",
                    "source dynamic_bone_count differs from the ordered feedback bone count",
                );
            }
            if feedback
                .bones
                .iter()
                .any(|bone| usize::from(*bone) >= skeleton_bone_count)
            {
                errors.push(
                    "powered_ragdoll_feedback_bone",
                    "source feedback references a bone outside the animation skeleton",
                );
            }
            if !source.enabled_feedback && !feedback.bones.is_empty() {
                required_inert.insert(PoweredRagdollSourceField::FeedbackBoneIndicesWhileDisabled);
            }
        }
        None => {
            if source.enabled_feedback || source.dynamic_bone_count != 0 {
                errors.push(
                    "missing_powered_ragdoll_feedback",
                    "enabled or nonempty source feedback has no RAFD/RAFB evidence",
                );
            }
        }
    }
    match &source.pose_matching {
        Some(pose) => {
            required_inert.extend([
                PoweredRagdollSourceField::PoseFlags,
                PoweredRagdollSourceField::PoseUnknown,
                PoweredRagdollSourceField::PoseMotorsStrength,
                PoweredRagdollSourceField::PoseActivationDelayTime,
                PoweredRagdollSourceField::PoseMatchErrorAllowance,
                PoweredRagdollSourceField::PoseDisplacementToDisable,
            ]);
            for bits in [
                pose.motors_strength_bits,
                pose.pose_activation_delay_time_bits,
                pose.match_error_allowance_bits,
                pose.displacement_to_disable_bits,
            ] {
                if !f32::from_bits(bits).is_finite() {
                    errors.push(
                        "invalid_powered_ragdoll_pose",
                        "source pose-matching evidence contains a non-finite scalar",
                    );
                }
            }
            if pose
                .matching_bones
                .iter()
                .flatten()
                .any(|bone| usize::from(*bone) >= skeleton_bone_count)
            {
                errors.push(
                    "powered_ragdoll_pose_bone",
                    "source pose matching references a bone outside the animation skeleton",
                );
            }
            if !source.enabled_pose_matching && pose.matching_bones.iter().any(Option::is_some) {
                required_inert
                    .insert(PoweredRagdollSourceField::PoseMatchingBoneIndicesWhileDisabled);
            }
        }
        None if source.enabled_pose_matching => errors.push(
            "missing_powered_ragdoll_pose",
            "enabled source pose matching has no RAPS evidence",
        ),
        None => {}
    }
    if let Some(path) = &source.death_pose_animation {
        if path.trim().is_empty() || !path.to_ascii_lowercase().ends_with(".psa") {
            errors.push(
                "invalid_powered_ragdoll_death_pose",
                "source death-pose evidence must be a nonempty .psa path",
            );
        }
        required_inert.insert(PoweredRagdollSourceField::DeathPoseAnimation);
    }
    let actual_inert = config
        .proven_inert_source_fields
        .iter()
        .map(|receipt| receipt.field)
        .collect::<BTreeSet<_>>();
    for receipt in &config.proven_inert_source_fields {
        validate_powered_ragdoll_inert_receipt(receipt, errors);
    }
    if actual_inert.len() != config.proven_inert_source_fields.len()
        || actual_inert != required_inert
    {
        errors.push(
            "powered_ragdoll_source_accounting",
            "proven-inert receipts must account exactly once for every unbound source RGDL field",
        );
    }
}

fn validate_powered_ragdoll_inert_receipt(
    receipt: &PoweredRagdollInertFieldReceipt,
    errors: &mut ValidationErrors,
) {
    let value = serde_json::from_str::<serde_json::Value>(&receipt.canonical_json).ok();
    let field = serde_json::to_value(receipt.field).expect("ragdoll field serializes");
    let valid = receipt.proof_schema == POWERED_RAGDOLL_INERT_PROOF_SCHEMA
        && blake3::hash(receipt.canonical_json.as_bytes())
            .to_hex()
            .as_str()
            == receipt.canonical_json_blake3.as_str()
        && value.as_ref().is_some_and(|value| {
            serde_json::to_string(value).ok().as_deref() == Some(receipt.canonical_json.as_str())
                && value.get("field") == Some(&field)
                && value.get("disposition").and_then(serde_json::Value::as_str)
                    == Some("runtime_inert")
                && value
                    .get("evidence_blake3")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(is_blake3)
        });
    if !valid {
        errors.push(
            "powered_ragdoll_inert_proof",
            format!(
                "source RGDL field {:?} lacks a canonical hash-bound runtime-inert proof",
                receipt.field
            ),
        );
    }
}

pub const RAGDOLL_TRANSITION_EVENTS: [&str; 4] = [
    "Ragdoll",
    "RagdollInstant",
    "g_InitializeGraph",
    "g_InitializeGraphInstant",
];
pub const RAGDOLL_ENTER_EVENTS: [&str; 2] =
    ["AddRagdollToWorld", "RemoveCharacterControllerFromWorld"];

fn validate_ragdoll_declarations(manifest: &CreatureManifest, errors: &mut ValidationErrors) {
    let RagdollDisposition::SourceOwned { .. } = &manifest.ragdoll else {
        return;
    };
    for name in RAGDOLL_TRANSITION_EVENTS
        .into_iter()
        .chain(RAGDOLL_ENTER_EVENTS)
    {
        match manifest.root.events.iter().find(|event| event.name == name) {
            Some(EventDecl {
                usage: EventUsage::Generic,
                flags: 0,
                ..
            }) => {}
            Some(_) => errors.push(
                "ragdoll_event_declaration",
                format!("root ragdoll event {name:?} must be generic with flags=0"),
            ),
            None => errors.push(
                "ragdoll_event_declaration",
                format!("root graph must explicitly declare ragdoll event {name:?}"),
            ),
        }
        if manifest.core.events.iter().any(|event| event.name == name) {
            errors.push(
                "ragdoll_event_scope",
                format!("ragdoll event {name:?} is root-owned and must not appear in core"),
            );
        }
    }
    if manifest.root.events.len() <= manifest.core.events.len() {
        errors.push(
            "ragdoll_root_not_strict_superset",
            "ragdoll-enabled root declarations must be a strict superset of core declarations",
        );
    }
}

fn is_blake3(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_controller(controller: CreatureControllerDecl, errors: &mut ValidationErrors) {
    if !(0..=255).contains(&controller.rigid_body_type) {
        errors.push(
            "controller_type",
            "controller rigid_body_type must fit the FO4 hkbRigidBodySetup enum byte",
        );
    }
    if !controller.model_scale.is_finite() || controller.model_scale <= 0.0 {
        errors.push(
            "controller_scale",
            "controller model_scale must be finite and positive",
        );
    }
    for (name, axis) in [
        ("up", controller.model_up_ms),
        ("forward", controller.model_forward_ms),
        ("right", controller.model_right_ms),
    ] {
        if !axis.iter().all(|value| value.is_finite())
            || axis[..3].iter().map(|value| value * value).sum::<f32>() <= f32::EPSILON
        {
            errors.push(
                "controller_basis",
                format!("controller {name} axis must be finite and nondegenerate"),
            );
        }
    }
}

fn validate_identifier(label: &str, value: &str, errors: &mut ValidationErrors) {
    let valid = !value.is_empty()
        && value == value.trim()
        && value
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic() || character == '_')
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_');
    if !valid {
        errors.push(
            "invalid_identifier",
            format!("{label} must be a trimmed ASCII identifier, got {value:?}"),
        );
    }
}

fn validate_name(label: &str, value: &str, errors: &mut ValidationErrors) {
    if value.is_empty() || value != value.trim() || value.chars().any(char::is_control) {
        errors.push(
            "invalid_name",
            format!("{label} must be non-empty, trimmed, and contain no controls"),
        );
    }
}

fn validate_bone_name(label: &str, value: &str, errors: &mut ValidationErrors) {
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        errors.push(
            "invalid_name",
            format!("{label} must contain a non-whitespace name and no controls"),
        );
    }
}

fn validate_path(label: &str, path: &str, extension: &str, errors: &mut ValidationErrors) {
    let valid_components = path.split('\\').all(|component| {
        !component.is_empty()
            && component != "."
            && component != ".."
            && component.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, ' ' | '_' | '-' | '.')
            })
    });
    if path.is_empty()
        || path != path.trim()
        || path.contains('/')
        || path.starts_with('\\')
        || path.contains(':')
        || !valid_components
    {
        errors.push(
            "noncanonical_path",
            format!(
                "{label} must be a root-relative canonical Windows path with safe components, got {path:?}"
            ),
        );
    }
    if !path.to_ascii_lowercase().ends_with(extension) {
        errors.push(
            "wrong_extension",
            format!("{label} must end in {extension}, got {path:?}"),
        );
    }
}

fn validate_capsule(capsule: Capsule, errors: &mut ValidationErrors) {
    if !capsule.height.is_finite() || capsule.height <= 0.0 {
        errors.push(
            "invalid_capsule",
            "capsule height must be finite and positive",
        );
    }
    if !capsule.radius.is_finite() || capsule.radius <= 0.0 {
        errors.push(
            "invalid_capsule",
            "capsule radius must be finite and positive",
        );
    }
    if capsule.height.is_finite()
        && capsule.radius.is_finite()
        && capsule.height < capsule.radius * 2.0
    {
        errors.push(
            "invalid_capsule",
            "capsule height includes both caps and cannot be less than twice its radius",
        );
    }
}

fn validate_skeleton(skeleton: &SkeletonDecl, errors: &mut ValidationErrors) {
    validate_name(
        "animation_skeleton.runtime_name",
        &skeleton.runtime_name,
        errors,
    );
    if skeleton.bones.is_empty() {
        errors.push(
            "empty_skeleton",
            "animation skeleton must declare at least one bone",
        );
        return;
    }

    let mut names = BTreeSet::new();
    let mut root_count = 0;
    for (index, bone) in skeleton.bones.iter().enumerate() {
        validate_bone_name(&format!("bone[{index}].name"), &bone.name, errors);
        if !names.insert(bone.name.to_ascii_lowercase()) {
            errors.push(
                "duplicate_bone",
                format!(
                    "animation skeleton contains duplicate bone name {:?}",
                    bone.name
                ),
            );
        }
        match bone.parent_index {
            None => root_count += 1,
            Some(parent) if parent >= index => errors.push(
                "invalid_bone_parent",
                format!(
                    "bone {:?} parent index {parent} must precede child index {index}",
                    bone.name
                ),
            ),
            Some(_) => {}
        }
    }
    if skeleton.bones[0].parent_index.is_some() || root_count == 0 {
        errors.push(
            "invalid_skeleton_root",
            "animation skeleton must have a root at bone index 0",
        );
    }

    let mut float_slots = BTreeSet::new();
    for (index, slot) in skeleton.float_slots.iter().enumerate() {
        validate_name(&format!("float_slot[{index}]"), slot, errors);
        if !float_slots.insert(slot.to_ascii_lowercase()) {
            errors.push(
                "duplicate_float_slot",
                format!("animation skeleton contains duplicate float slot {slot:?}"),
            );
        }
    }
}

fn validate_clips(manifest: &CreatureManifest, errors: &mut ValidationErrors) {
    if manifest.clips.is_empty() {
        errors.push("missing_clip", "at least one animation clip is required");
        return;
    }

    let skeleton_path = manifest.animation_skeleton.path.to_ascii_lowercase();
    let mut names = BTreeSet::new();
    let mut idle_matches = 0;
    for clip in &manifest.clips {
        validate_identifier("clip.name", &clip.name, errors);
        validate_path("clip.path", &clip.path, ".hkx", errors);
        validate_name(
            "clip.binding.original_skeleton_name",
            &clip.binding.original_skeleton_name,
            errors,
        );
        if !names.insert(clip.name.to_ascii_lowercase()) {
            errors.push(
                "duplicate_clip",
                format!("duplicate clip name {:?}", clip.name),
            );
        }
        if clip.name == manifest.idle_clip {
            idle_matches += 1;
        }
        if clip.binding.skeleton_path.to_ascii_lowercase() != skeleton_path {
            errors.push(
                "clip_rig_mismatch",
                format!(
                    "clip {:?} binds to {:?}, expected source rig {:?}",
                    clip.name, clip.binding.skeleton_path, manifest.animation_skeleton.path
                ),
            );
        }
        if clip.binding.declared_transform_tracks
            != clip.binding.transform_track_to_bone_indices.len()
        {
            errors.push(
                "clip_track_count",
                format!(
                    "clip {:?} declares {} transform tracks but maps {}",
                    clip.name,
                    clip.binding.declared_transform_tracks,
                    clip.binding.transform_track_to_bone_indices.len()
                ),
            );
        }
        if clip.binding.transform_track_to_bone_indices.is_empty() {
            errors.push(
                "empty_clip_binding",
                format!("clip {:?} has no transform-to-bone mappings", clip.name),
            );
        }
        let mut indices = BTreeSet::new();
        for &bone_index in &clip.binding.transform_track_to_bone_indices {
            if bone_index >= manifest.animation_skeleton.bones.len() {
                errors.push(
                    "clip_bone_index",
                    format!(
                        "clip {:?} maps a transform track to out-of-range bone index {bone_index}",
                        clip.name
                    ),
                );
            }
            if !indices.insert(bone_index) {
                errors.push(
                    "duplicate_clip_bone",
                    format!(
                        "clip {:?} maps more than one transform track to bone index {bone_index}",
                        clip.name
                    ),
                );
            }
        }
        if clip.binding.declared_float_tracks
            != clip.binding.float_track_to_float_slot_indices.len()
        {
            errors.push(
                "clip_float_track_count",
                format!(
                    "clip {:?} declares {} float tracks but maps {}",
                    clip.name,
                    clip.binding.declared_float_tracks,
                    clip.binding.float_track_to_float_slot_indices.len()
                ),
            );
        }
        let mut float_indices = BTreeSet::new();
        for &slot_index in &clip.binding.float_track_to_float_slot_indices {
            if slot_index >= manifest.animation_skeleton.float_slots.len() {
                errors.push(
                    "clip_float_slot_index",
                    format!(
                        "clip {:?} maps a float track to out-of-range slot index {slot_index}",
                        clip.name
                    ),
                );
            }
            if !float_indices.insert(slot_index) {
                errors.push(
                    "duplicate_clip_float_slot",
                    format!(
                        "clip {:?} maps more than one float track to slot index {slot_index}",
                        clip.name
                    ),
                );
            }
        }
    }

    if idle_matches != 1 {
        errors.push(
            "idle_clip",
            format!(
                "idle_clip {:?} must name exactly one declared clip",
                manifest.idle_clip
            ),
        );
    }
}

fn validate_graph(label: &str, graph: &GraphDeclarations, errors: &mut ValidationErrors) {
    let mut event_names = BTreeSet::new();
    for event in &graph.events {
        validate_name(&format!("{label}.event"), &event.name, errors);
        if !event_names.insert(event.name.to_ascii_lowercase()) {
            errors.push(
                "duplicate_event",
                format!("{label} graph contains duplicate event {:?}", event.name),
            );
        }
        if event.usage == EventUsage::MeleeAttack
            && (!event.name.starts_with("melee") || event.name.len() == "melee".len())
        {
            errors.push(
                "melee_event_name",
                format!(
                    "melee attack event {:?} must start with lowercase 'melee' and include a suffix",
                    event.name
                ),
            );
        }
    }

    validate_typed_names(label, "variable", &graph.variables, errors, |item| {
        (&item.name, item.variable_type, item.initial_value)
    });
    validate_typed_names(
        label,
        "character property",
        &graph.character_properties,
        errors,
        |item| (&item.name, item.variable_type, item.initial_value),
    );
}

fn validate_typed_names<T, F>(
    graph_label: &str,
    item_label: &str,
    items: &[T],
    errors: &mut ValidationErrors,
    fields: F,
) where
    F: Fn(&T) -> (&String, VariableType, VariableValue),
{
    let mut names = BTreeSet::new();
    for item in items {
        let (name, variable_type, initial_value) = fields(item);
        validate_name(&format!("{graph_label}.{item_label}"), name, errors);
        if !names.insert(name.to_ascii_lowercase()) {
            errors.push(
                "duplicate_declaration",
                format!("{graph_label} graph contains duplicate {item_label} {name:?}"),
            );
        }
        if !initial_value.matches(variable_type) {
            errors.push(
                "declaration_type",
                format!(
                    "{graph_label} {item_label} {name:?} has a default incompatible with {variable_type:?}"
                ),
            );
        }
        if !initial_value.is_finite() {
            errors.push(
                "nonfinite_default",
                format!("{graph_label} {item_label} {name:?} has a non-finite default"),
            );
        }
    }
}

fn validate_root_union(manifest: &CreatureManifest, errors: &mut ValidationErrors) {
    let root_events: BTreeMap<&str, &EventDecl> = manifest
        .root
        .events
        .iter()
        .map(|event| (event.name.as_str(), event))
        .collect();
    for event in &manifest.core.events {
        match root_events.get(event.name.as_str()) {
            Some(root_event) if *root_event == event => {}
            Some(_) => errors.push(
                "root_union_mismatch",
                format!(
                    "root event {:?} does not match the core declaration",
                    event.name
                ),
            ),
            None => errors.push(
                "root_union_missing",
                format!("root graph does not declare core event {:?}", event.name),
            ),
        }
    }

    validate_typed_union(
        "variable",
        &manifest.root.variables,
        &manifest.core.variables,
        errors,
        |item| (&item.name, item.variable_type),
    );
    validate_typed_union(
        "character property",
        &manifest.root.character_properties,
        &manifest.core.character_properties,
        errors,
        |item| (&item.name, item.variable_type),
    );
}

fn validate_typed_union<T, F>(
    label: &str,
    root: &[T],
    child: &[T],
    errors: &mut ValidationErrors,
    fields: F,
) where
    F: Fn(&T) -> (&String, VariableType),
{
    let root_types: BTreeMap<&str, VariableType> = root
        .iter()
        .map(|item| {
            let (name, variable_type) = fields(item);
            (name.as_str(), variable_type)
        })
        .collect();
    for item in child {
        let (name, variable_type) = fields(item);
        match root_types.get(name.as_str()) {
            Some(root_type) if *root_type == variable_type => {}
            Some(root_type) => errors.push(
                "root_union_mismatch",
                format!(
                    "root {label} {name:?} has type {root_type:?}, core uses {variable_type:?}"
                ),
            ),
            None => errors.push(
                "root_union_missing",
                format!("root graph does not declare core {label} {name:?}"),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skeleton(bones: &[(&str, Option<usize>)]) -> SkeletonDecl {
        SkeletonDecl {
            path: String::new(),
            runtime_name: String::new(),
            bones: bones.iter().map(|(name, parent_index)| BoneDecl { name: name.to_string(), parent_index: *parent_index }).collect(),
            float_slots: Vec::new(),
        }
    }

    #[test]
    fn a_scene_root_holding_several_nodes_gives_the_body_part_root_to_its_bone_tree() {
        // nvsecuritron/skeleton.nif: Scene Root -> Bip01 (the rig) and PCloud02Smoke-Emitter.
        let securitron = skeleton(&[
            ("Scene Root", None),
            ("Bip01", Some(0)),
            ("Bip01 NonAccum", Some(1)),
            ("Bip01 Pelvis", Some(2)),
            ("PCloud02Smoke-Emitter", Some(0)),
        ]);
        assert_eq!(securitron.body_part_root("Scene Root"), "Bip01");

        let gutsy = skeleton(&[("Bip01", None), ("Bip01 NonAccum", Some(0)), ("Bip01 Pelvis", Some(1))]);
        assert_eq!(gutsy.body_part_root("Bip01"), "Bip01");
    }
}
