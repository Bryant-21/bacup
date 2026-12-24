use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use conv_anims::{
    FnvExtractedMotionPolicy, FnvKfBindingCompatibility, FnvKfCycle, FnvKfRootMotionEvidence,
    FnvKfStageRequest, KfParseError, parse_fnv_creature_kf,
};
use conv_anims::skeleton::SourceRigSkeletonArtifactReceipt;

pub use conv_anims::FnvKfSkeletonContract as CreatureKfSkeletonContract;

use super::catalog::{LegacyCreatureGame, RigFamilyKey, StableFormKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreatureMotionTrait {
    Walks,
    Swims,
    Flies,
    Robot,
    Stationary,
    Turret,
    Continuous,
    HumanoidWeaponOverlay,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatureTraitEvidence {
    pub motion_trait: CreatureMotionTrait,
    pub source_creature: StableFormKey,
    pub field: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleConditionEvidence {
    pub signature: String,
    pub raw_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleAncestryNode {
    pub form_key: StableFormKey,
    pub editor_id: Option<String>,
    pub model_path: Option<String>,
    pub parent: Option<StableFormKey>,
    pub previous: Option<StableFormKey>,
    pub conditions: Vec<IdleConditionEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleClaimEvidence {
    pub source_idle: StableFormKey,
    #[serde(default = "whole_body_idle_group")]
    pub source_group: u8,
    #[serde(default)]
    pub looping_min: u8,
    #[serde(default)]
    pub looping_max: u8,
    /// Empty for a direct MODL binding; when indexed, leaf first followed by
    /// the exact parent chain. Previous remains a separate edge.
    pub ancestry: Vec<IdleAncestryNode>,
}

fn whole_body_idle_group() -> u8 { 20 }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SequenceCycle {
    Loop,
    Reverse,
    Clamp,
}

impl SequenceCycle {
    pub fn loops(self) -> bool {
        matches!(self, Self::Loop | Self::Reverse)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextKeyEvidence {
    pub time: f64,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingCompatibility {
    Verified,
    Unverified,
    Incompatible,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingEvidence {
    pub source_skeleton_path: String,
    pub transform_track_count: usize,
    pub float_track_count: usize,
    pub controller_types: Vec<String>,
    pub interpolator_types: Vec<String>,
    pub target_names: Vec<String>,
    #[serde(default)]
    pub transform_priorities: BTreeMap<String, u8>,
    #[serde(default)]
    pub transform_components: BTreeMap<String, u8>,
    pub required_float_slots: Vec<String>,
    pub compatibility: BindingCompatibility,
    pub compatibility_detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RootMotionEvidence {
    Unknown,
    None,
    Stationary {
        accum_root: Option<String>,
    },
    Planar {
        accum_root: String,
        distance: f64,
        yaw_radians: f64,
    },
    Unsupported {
        accum_root: Option<String>,
        detail: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NiControllerSequenceEvidence {
    pub sequence_index: usize,
    pub name: String,
    pub cycle: SequenceCycle,
    pub start_time: f64,
    pub stop_time: f64,
    pub frequency: f64,
    pub text_keys: Vec<TextKeyEvidence>,
    pub binding: BindingEvidence,
    pub root_motion: RootMotionEvidence,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum KfParseEvidence {
    Parsed(NiControllerSequenceEvidence),
    MissingAsset,
    ParseFailed(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreatureKfEvidence {
    pub source_game: LegacyCreatureGame,
    pub source_kf: String,
    pub sequence: KfParseEvidence,
    pub idle_claims: Vec<IdleClaimEvidence>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreatureMotionFamilyEvidence {
    pub rig: RigFamilyKey,
    /// Complete KF set claimed by the family. Evidence is a separate collection so absent and failed files cannot disappear.
    pub referenced_kfs: Vec<String>,
    pub kf_evidence: Vec<CreatureKfEvidence>,
    pub creature_traits: Vec<CreatureTraitEvidence>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weapon_attacks: Vec<super::weapon_attacks::CreatureWeaponAttackEvidence>,
    /// Why the family's weapons cannot be prepared (more equipment slots than FO4's five, a weapon record the family
    /// cannot use): the family is blocked, not the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_blocker: Option<String>,
    /// Weapons folded into their mirrored copy to fit FO4's five slots, `(kept, folded)`: the folded one never fires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded_weapons: Vec<(StableFormKey, StableFormKey)>,
}

pub fn parse_creature_kf_evidence(
    kf_bytes: &[u8],
    source_kf: &str,
    source_game: LegacyCreatureGame,
    selected_sequence_index: Option<usize>,
    skeleton_contract: Option<CreatureKfSkeletonContract<'_>>,
) -> Result<CreatureKfEvidence, KfParseError> {
    let parsed = parse_fnv_creature_kf(
        kf_bytes,
        source_kf,
        selected_sequence_index,
        skeleton_contract,
    )?;
    parsed_creature_kf_evidence(parsed, source_game)
}

pub(super) fn parsed_creature_kf_evidence(
    parsed: conv_anims::ParsedFnvCreatureKf,
    source_game: LegacyCreatureGame,
) -> Result<CreatureKfEvidence, KfParseError> {
    let source_kf = &parsed.source_kf;
    if parsed.sequence_name.trim().is_empty() || !parsed.start_time.is_finite()
        || !parsed.stop_time.is_finite() || !parsed.frequency.is_finite()
        || parsed.stop_time < parsed.start_time || parsed.frequency <= 0.0
    {
        return Err(KfParseError::Message(format!("Invalid sequence identity or timing in {source_kf}")));
    }
    let compatibility = match parsed.binding.compatibility {
        FnvKfBindingCompatibility::Verified => (BindingCompatibility::Verified, None),
        FnvKfBindingCompatibility::Unverified { detail } => {
            (BindingCompatibility::Unverified, Some(detail))
        }
        FnvKfBindingCompatibility::Incompatible { detail } => {
            (BindingCompatibility::Incompatible, Some(detail))
        }
    };
    let root_motion = match parsed.root_motion {
        FnvKfRootMotionEvidence::None => RootMotionEvidence::None,
        FnvKfRootMotionEvidence::Stationary { accum_root } => {
            RootMotionEvidence::Stationary { accum_root }
        }
        FnvKfRootMotionEvidence::Planar {
            accum_root,
            distance,
            yaw_radians,
        } => RootMotionEvidence::Planar {
            accum_root,
            distance,
            yaw_radians,
        },
        FnvKfRootMotionEvidence::Unsupported { accum_root, detail } => {
            RootMotionEvidence::Unsupported { accum_root, detail }
        }
    };
    Ok(CreatureKfEvidence {
        source_game,
        source_kf: parsed.source_kf,
        sequence: KfParseEvidence::Parsed(NiControllerSequenceEvidence {
            sequence_index: parsed.sequence_index,
            name: parsed.sequence_name,
            cycle: match parsed.cycle {
                FnvKfCycle::Loop => SequenceCycle::Loop,
                FnvKfCycle::Reverse => SequenceCycle::Reverse,
                FnvKfCycle::Clamp => SequenceCycle::Clamp,
            },
            start_time: parsed.start_time,
            stop_time: parsed.stop_time,
            frequency: parsed.frequency,
            text_keys: parsed
                .text_keys
                .into_iter()
                .map(|event| TextKeyEvidence {
                    time: event.time,
                    text: event.text,
                })
                .collect(),
            binding: BindingEvidence {
                source_skeleton_path: parsed.binding.skeleton_path.unwrap_or_default(),
                transform_track_count: parsed.binding.transform_track_count,
                float_track_count: parsed.binding.float_track_count,
                controller_types: parsed.binding.controller_types,
                interpolator_types: parsed.binding.interpolator_types,
                target_names: parsed.binding.target_names,
                transform_priorities: parsed.binding.transform_priorities,
                transform_components: parsed.binding.transform_components,
                required_float_slots: parsed.binding.required_float_slots,
                compatibility: compatibility.0,
                compatibility_detail: compatibility.1,
            },
            root_motion,
        }),
        idle_claims: Vec::new(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionRole {
    Idle,
    GroundLocomotion,
    Swim,
    Fly,
    Turn,
    MeleeAttack,
    RangedAttack,
    Fire,
    Projectile,
    StationaryOrTurret,
    ContinuousOrRobot,
    Overlay,
    Hurt,
    Death,
    ScriptedIdle,
}

const ALL_MOTION_ROLES: [MotionRole; 15] = [
    MotionRole::Idle,
    MotionRole::GroundLocomotion,
    MotionRole::Swim,
    MotionRole::Fly,
    MotionRole::Turn,
    MotionRole::MeleeAttack,
    MotionRole::RangedAttack,
    MotionRole::Fire,
    MotionRole::Projectile,
    MotionRole::StationaryOrTurret,
    MotionRole::ContinuousOrRobot,
    MotionRole::Overlay,
    MotionRole::Hurt,
    MotionRole::Death,
    MotionRole::ScriptedIdle,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateConfidence {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleSignalSource {
    SequenceName,
    TextKey,
    IdleAncestry,
    BindingTarget,
    RootMotion,
    CreatureField,
    Filename,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoleSignalProvenance {
    pub source: RoleSignalSource,
    pub detail: String,
    pub event_time: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionEventKind {
    Begin,
    End,
    Hit,
    ProjectileRelease,
    Sound,
    Movement,
    Attachment,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MotionEventProvenance {
    pub time: f64,
    pub raw_text: String,
    pub kind: MotionEventKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingSummary {
    pub source_skeleton_path: String,
    pub transform_track_count: usize,
    #[serde(default)]
    pub ordered_transform_targets: Vec<String>,
    pub float_track_count: usize,
    pub controller_types: Vec<String>,
    pub interpolator_types: Vec<String>,
    pub overlay_targets: Vec<String>,
    pub required_float_slots: Vec<String>,
    pub compatibility: BindingCompatibility,
    pub compatibility_detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MotionCandidate {
    pub source_game: LegacyCreatureGame,
    pub source_kf: String,
    pub sequence_index: usize,
    pub sequence_name: String,
    pub cycle: SequenceCycle,
    pub looping: bool,
    pub events: Vec<MotionEventProvenance>,
    pub idle_claims: Vec<IdleClaimEvidence>,
    pub binding: BindingSummary,
    pub root_motion: RootMotionEvidence,
    pub confidence: CandidateConfidence,
    pub evidence: Vec<RoleSignalProvenance>,
    pub ambiguous_with: Vec<MotionRole>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CreatureKfStageRequestError {
    #[error("motion candidate binding is not verified: {detail}")]
    BindingNotVerified { detail: String },
    #[error(
        "motion candidate skeleton path {candidate_path:?} does not match staged skeleton receipt {receipt_path:?}"
    )]
    SkeletonPathMismatch {
        candidate_path: String,
        receipt_path: String,
    },
    #[error("staged skeleton receipt is missing required float slot {slot:?}")]
    MissingFloatSlot { slot: String },
    #[error("motion candidate has no supported extracted-motion policy: {detail}")]
    UnsupportedMotion { detail: String },
}

pub fn stage_request_from_motion_candidate<'a>(
    candidate: &'a MotionCandidate,
    source_skeleton_path: &str,
    skeleton: &'a SourceRigSkeletonArtifactReceipt,
    output_clip_path: &'a str,
    event_map: &'a HashMap<String, String>,
    target_sample_rate_hz: Option<f64>,
) -> Result<FnvKfStageRequest<'a>, CreatureKfStageRequestError> {
    let omit_unbound_overlay_tracks = binds_without_unbound_overlays(&candidate.binding, &skeleton.ordered_bone_names)
        || binds_body_part_nodes(&candidate.binding, &skeleton.ordered_bone_names);
    if candidate.binding.compatibility != BindingCompatibility::Verified && !omit_unbound_overlay_tracks {
        return Err(CreatureKfStageRequestError::BindingNotVerified {
            detail: candidate
                .binding
                .compatibility_detail
                .clone()
                .unwrap_or_else(|| format!("{:?}", candidate.binding.compatibility)),
        });
    }
    if mk_core::asset_path::to_forward_lower(&candidate.binding.source_skeleton_path)
        != mk_core::asset_path::to_forward_lower(source_skeleton_path)
    {
        return Err(CreatureKfStageRequestError::SkeletonPathMismatch {
            candidate_path: candidate.binding.source_skeleton_path.clone(),
            receipt_path: source_skeleton_path.to_string(),
        });
    }
    for required in candidate.binding.required_float_slots.iter().filter(|_| !skeleton.float_slot_names.is_empty()) {
        if !skeleton
            .float_slot_names
            .iter()
            .any(|slot| slot == required)
        {
            return Err(CreatureKfStageRequestError::MissingFloatSlot {
                slot: required.clone(),
            });
        }
    }
    let extracted_motion_policy = match &candidate.root_motion {
        RootMotionEvidence::None | RootMotionEvidence::Stationary { .. } | RootMotionEvidence::Planar { .. }
            if candidate.source_game == LegacyCreatureGame::Oblivion => FnvExtractedMotionPolicy::ExtractPlanarActorMotion,
        RootMotionEvidence::None | RootMotionEvidence::Stationary { .. } => {
            FnvExtractedMotionPolicy::RejectNonzero
        }
        RootMotionEvidence::Planar { .. } => FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame,
        RootMotionEvidence::Unknown => {
            return Err(CreatureKfStageRequestError::UnsupportedMotion {
                detail: "root motion is unknown".to_string(),
            });
        }
        RootMotionEvidence::Unsupported { detail, .. } => {
            return Err(CreatureKfStageRequestError::UnsupportedMotion {
                detail: detail.clone(),
            });
        }
    };
    Ok(FnvKfStageRequest {
        source_kf: &candidate.source_kf,
        output_clip_path,
        sequence_index: Some(candidate.sequence_index),
        skeleton: CreatureKfSkeletonContract {
            skeleton_path: &skeleton.runtime_path,
            ordered_bone_names: &skeleton.ordered_bone_names,
            ordered_float_slot_names: &skeleton.float_slot_names,
        },
        reference_skeleton_hkx: &skeleton.hkx_bytes,
        original_skeleton_name: &skeleton.skeleton_name,
        event_map,
        target_sample_rate_hz,
        extracted_motion_policy,
        attack_kind: None,
        automatic_attack: None,
        attack_playback_speed: None,
        equipment_index: None,
        omit_unbound_overlay_tracks,
    })
}

/// The only binding failures are `##` overlay tracks (VoiceBox, gas-bomb, trigger nodes) the source skeleton lacks;
/// the bridge plays FO4 clips, so those NIF-node overlays drop out and staging re-binds the rest exactly.
pub fn binds_without_unbound_overlays(binding: &BindingSummary, ordered_bone_names: &[String]) -> bool {
    let bones = ordered_bone_names.iter().map(|name| conv_anims::normalize_fnv_bone_name(name)).collect::<std::collections::HashSet<_>>();
    let (overlays, rest): (Vec<_>, Vec<_>) = binding.ordered_transform_targets.iter()
        .partition(|target| target.trim_start().starts_with("##") && !bones.contains(&conv_anims::normalize_fnv_bone_name(target)));
    binding.compatibility == BindingCompatibility::Incompatible
        && !overlays.is_empty()
        // staging also drops an unbound Weapon attachment track (omit_missing_weapon_attachment_track)
        && rest.iter().map(|target| conv_anims::normalize_fnv_bone_name(target)).all(|target| bones.contains(&target) || target == "weapon")
        && binding.compatibility_detail.as_deref().is_none_or(|detail| !detail.contains("float binding"))
}

/// A verified binding whose targets reach past the skeleton names NIFZ body-part nodes (live_builder binds those).
/// The bridge poses them from the source KF; a staged HKX can only carry the skeleton tracks, so staging drops the rest.
pub fn binds_body_part_nodes(binding: &BindingSummary, ordered_bone_names: &[String]) -> bool {
    let bones = ordered_bone_names.iter().map(|name| conv_anims::normalize_fnv_bone_name(name)).collect::<std::collections::HashSet<_>>();
    binding.compatibility == BindingCompatibility::Verified
        && binding.ordered_transform_targets.iter().any(|target| !bones.contains(&conv_anims::normalize_fnv_bone_name(target)))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleReadiness {
    Missing,
    Ready,
    Ambiguous(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MotionRoleCandidates {
    pub role: MotionRole,
    pub candidates: Vec<MotionCandidate>,
    pub readiness: RoleReadiness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreMotionRequirement {
    Idle,
    MobilityOrStationary,
    Combat,
    Death,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FamilyMotionReadiness {
    Ready,
    Incomplete {
        missing: Vec<CoreMotionRequirement>,
    },
    Ambiguous {
        roles: Vec<MotionRole>,
        kfs: Vec<String>,
    },
    Unclassified {
        kfs: Vec<String>,
    },
    EvidenceIncomplete {
        kfs: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum KfAccountingDisposition {
    Classified(Vec<MotionRole>),
    Ambiguous(Vec<MotionRole>),
    Unclassified,
    MissingEvidence,
    MissingAsset,
    ParseFailed(String),
    BindingUnverified(Vec<MotionRole>),
    BindingIncompatible(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KfAccountingEntry {
    pub source_kf: String,
    pub disposition: KfAccountingDisposition,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MotionAccounting {
    pub families: usize,
    pub referenced_kfs: usize,
    pub classified_kfs: usize,
    pub ambiguous_kfs: usize,
    pub unclassified_kfs: usize,
    pub unavailable_kfs: usize,
    pub role_assignments: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreatureFamilyMotionSet {
    pub rig: RigFamilyKey,
    pub roles: Vec<MotionRoleCandidates>,
    pub readiness: FamilyMotionReadiness,
    pub kf_accounting: Vec<KfAccountingEntry>,
}

impl CreatureFamilyMotionSet {
    pub fn role(&self, role: MotionRole) -> Option<&MotionRoleCandidates> {
        self.roles.iter().find(|entry| entry.role == role)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreatureMotionCatalog {
    pub families: Vec<CreatureFamilyMotionSet>,
    pub accounting: MotionAccounting,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CreatureMotionCatalogError {
    #[error("duplicate motion family {rig:?}")]
    DuplicateFamily { rig: RigFamilyKey },
    #[error("family {rig:?} references KF path more than once: {path}")]
    DuplicateReferencedKf { rig: RigFamilyKey, path: String },
    #[error("family {rig:?} has duplicate evidence for KF path: {path}")]
    DuplicateKfEvidence { rig: RigFamilyKey, path: String },
    #[error("family {rig:?} has evidence for unreferenced KF path: {path}")]
    UnreferencedKfEvidence { rig: RigFamilyKey, path: String },
    #[error("family {rig:?} has a non-KF asset in its motion set: {path}")]
    InvalidKfPath { rig: RigFamilyKey, path: String },
    #[error("motion accounting drifted: {detail}")]
    AccountingDrift { detail: String },
}

pub fn build_creature_motion_catalog(
    families: &[CreatureMotionFamilyEvidence],
) -> Result<CreatureMotionCatalog, CreatureMotionCatalogError> {
    let mut ordered = families.iter().collect::<Vec<_>>();
    ordered.sort_by(|left, right| left.rig.cmp(&right.rig));
    for pair in ordered.windows(2) {
        if pair[0].rig == pair[1].rig {
            return Err(CreatureMotionCatalogError::DuplicateFamily {
                rig: pair[0].rig.clone(),
            });
        }
    }

    let mut catalog_families = Vec::with_capacity(ordered.len());
    let mut accounting = MotionAccounting {
        families: ordered.len(),
        ..MotionAccounting::default()
    };
    for family in ordered {
        let motion_set = build_family_motion_set(family)?;
        accumulate_accounting(&mut accounting, &motion_set);
        catalog_families.push(motion_set);
    }
    validate_accounting(&accounting, &catalog_families)?;
    Ok(CreatureMotionCatalog {
        families: catalog_families,
        accounting,
    })
}

fn build_family_motion_set(
    family: &CreatureMotionFamilyEvidence,
) -> Result<CreatureFamilyMotionSet, CreatureMotionCatalogError> {
    let referenced = indexed_paths(&family.rig, &family.referenced_kfs, true)?;
    let evidence_paths = family
        .kf_evidence
        .iter()
        .map(|evidence| evidence.source_kf.clone())
        .collect::<Vec<_>>();
    let evidence_index = indexed_paths(&family.rig, &evidence_paths, false)?;
    for (key, path) in &evidence_index {
        if !referenced.contains_key(key) {
            return Err(CreatureMotionCatalogError::UnreferencedKfEvidence {
                rig: family.rig.clone(),
                path: path.clone(),
            });
        }
    }
    let evidence_by_key = family
        .kf_evidence
        .iter()
        .map(|evidence| (mk_core::asset_path::to_forward_lower(&evidence.source_kf), evidence))
        .collect::<BTreeMap<_, _>>();
    let traits = family
        .creature_traits
        .iter()
        .map(|evidence| evidence.motion_trait)
        .collect::<BTreeSet<_>>();

    let mut role_candidates = ALL_MOTION_ROLES
        .into_iter()
        .map(|role| (role, Vec::new()))
        .collect::<BTreeMap<_, Vec<MotionCandidate>>>();
    let mut kf_accounting = Vec::with_capacity(referenced.len());
    for (key, source_kf) in referenced {
        let Some(evidence) = evidence_by_key.get(&key) else {
            kf_accounting.push(KfAccountingEntry {
                source_kf,
                disposition: KfAccountingDisposition::MissingEvidence,
            });
            continue;
        };
        match &evidence.sequence {
            KfParseEvidence::MissingAsset => kf_accounting.push(KfAccountingEntry {
                source_kf,
                disposition: KfAccountingDisposition::MissingAsset,
            }),
            KfParseEvidence::ParseFailed(detail) => kf_accounting.push(KfAccountingEntry {
                source_kf,
                disposition: KfAccountingDisposition::ParseFailed(detail.clone()),
            }),
            KfParseEvidence::Parsed(sequence) => {
                let classified = classify_sequence(family, evidence, sequence, &source_kf, &traits);
                let roles = classified.keys().copied().collect::<Vec<_>>();
                let ambiguous_roles = semantic_ambiguity(&roles);
                let disposition = match sequence.binding.compatibility {
                    BindingCompatibility::Incompatible => {
                        KfAccountingDisposition::BindingIncompatible(
                            sequence
                                .binding
                                .compatibility_detail
                                .clone()
                                .unwrap_or_else(|| "binding marked incompatible".to_string()),
                        )
                    }
                    BindingCompatibility::Unverified => {
                        KfAccountingDisposition::BindingUnverified(roles.clone())
                    }
                    BindingCompatibility::Verified if roles.is_empty() => {
                        KfAccountingDisposition::Unclassified
                    }
                    BindingCompatibility::Verified if !ambiguous_roles.is_empty() => {
                        KfAccountingDisposition::Ambiguous(roles.clone())
                    }
                    BindingCompatibility::Verified => {
                        KfAccountingDisposition::Classified(roles.clone())
                    }
                };
                if sequence.binding.compatibility == BindingCompatibility::Verified {
                    for (role, mut candidate) in classified {
                        candidate.ambiguous_with = ambiguous_roles
                            .iter()
                            .copied()
                            .filter(|other| *other != role)
                            .collect();
                        if motion_candidate_is_stageable(&candidate) {
                            role_candidates
                                .get_mut(&role)
                                .expect("all roles have buckets")
                                .push(candidate);
                        }
                    }
                }
                kf_accounting.push(KfAccountingEntry {
                    source_kf,
                    disposition,
                });
            }
        }
    }

    let roles = ALL_MOTION_ROLES
        .into_iter()
        .map(|role| {
            let mut candidates = role_candidates.remove(&role).unwrap_or_default();
            candidates.sort_by(candidate_order);
            let readiness = role_readiness(role, &candidates);
            MotionRoleCandidates {
                role,
                candidates,
                readiness,
            }
        })
        .collect::<Vec<_>>();
    let readiness = family_readiness(&roles, &kf_accounting);
    Ok(CreatureFamilyMotionSet {
        rig: family.rig.clone(),
        roles,
        readiness,
        kf_accounting,
    })
}

fn indexed_paths(
    rig: &RigFamilyKey,
    paths: &[String],
    referenced: bool,
) -> Result<BTreeMap<String, String>, CreatureMotionCatalogError> {
    let mut indexed = BTreeMap::new();
    for path in paths {
        if !mk_core::asset_path::to_forward_lower(path).ends_with(".kf") {
            return Err(CreatureMotionCatalogError::InvalidKfPath {
                rig: rig.clone(),
                path: path.clone(),
            });
        }
        let key = mk_core::asset_path::to_forward_lower(path);
        if indexed.insert(key, path.clone()).is_some() {
            return Err(if referenced {
                CreatureMotionCatalogError::DuplicateReferencedKf {
                    rig: rig.clone(),
                    path: path.clone(),
                }
            } else {
                CreatureMotionCatalogError::DuplicateKfEvidence {
                    rig: rig.clone(),
                    path: path.clone(),
                }
            });
        }
    }
    Ok(indexed)
}

fn classify_sequence(
    family: &CreatureMotionFamilyEvidence,
    evidence: &CreatureKfEvidence,
    sequence: &NiControllerSequenceEvidence,
    source_kf: &str,
    traits: &BTreeSet<CreatureMotionTrait>,
) -> BTreeMap<MotionRole, MotionCandidate> {
    let mut signals =
        BTreeMap::<MotionRole, Vec<(CandidateConfidence, RoleSignalProvenance)>>::new();
    let name = normalized_words(&sequence.name);
    let path = normalized_words(source_kf);
    let events = event_provenance(&sequence.text_keys);
    if !evidence.idle_claims.is_empty() {
        add_signal(&mut signals, MotionRole::ScriptedIdle, CandidateConfidence::High,
            RoleSignalSource::IdleAncestry, "source IDLE MODL binds this exact KF", None);
    }
    let event_text = sequence
        .text_keys
        .iter()
        .map(|event| normalized_words(&event.text))
        .collect::<Vec<_>>();
    let ancestry_text = evidence
        .idle_claims
        .iter()
        .flat_map(|claim| &claim.ancestry)
        .flat_map(|node| {
            node.editor_id
                .iter()
                .chain(node.model_path.iter())
                .map(|value| normalized_words(value))
        })
        .collect::<Vec<_>>();

    let sequence_signal = |role: MotionRole, detail: &str, signals: &mut BTreeMap<_, _>| {
        add_signal(
            signals,
            role,
            CandidateConfidence::High,
            RoleSignalSource::SequenceName,
            detail,
            None,
        );
    };
    let has_name = |tokens: &[&str]| tokens.iter().any(|token| name.contains(token));
    let has_event = |tokens: &[&str]| {
        event_text
            .iter()
            .any(|text| tokens.iter().any(|token| text.contains(token)))
    };
    let has_ancestry = |tokens: &[&str]| {
        ancestry_text
            .iter()
            .any(|text| tokens.iter().any(|token| text.contains(token)))
    };

    let death_name = has_name(&["die", "dead", "unconscious"])
        || (name.contains("death") && !name.contains("deathclaw"));
    let death_ancestry = has_ancestry(&["dead", "unconscious"])
        || ancestry_text.iter().any(|name| name.contains("death") && !name.contains("deathclaw"));
    let death = death_name || death_ancestry;
    let hurt_name = has_name(&["hurt", "recoil", "hitreaction", "criticalhit"]);
    let hurt_ancestry = has_ancestry(&["hitreaction", "criticalhit", "hurt"]);
    let hurt = hurt_name || hurt_ancestry;
    // Liberty Prime's punches (hookpunch, runpunch, punchwall) are its melee; they ship as idleanims.
    let attack_name = has_name(&["attack", "strike", "bite", "claw", "punch"]);
    let attack_ancestry = has_ancestry(&["attack"]);
    let attack = attack_name || attack_ancestry;
    let turn = has_name(&["turnleft", "turnright", "turn left", "turn right"]);
    let movement = has_name(&[
        "forward",
        "backward",
        "fastforward",
        "fastbackward",
        "strafe",
        "walk",
        "run",
    ]) || matches!(name.split_whitespace().next(), Some("left" | "right" | "fastleft" | "fastright"));
    let filename = normalized_words(source_kf.rsplit(['/', '\\']).next().unwrap_or(source_kf));
    let explicit_swim = has_name(&["swim"]) || filename.contains("swim");
    let explicit_fly = has_name(&["fly", "hover", "land", "takeoff"])
        || has_ancestry(&["fly", "hover", "land", "takeoff"]);
    let projectile = has_name(&["throw", "projectile", "spit", "dart", "missile"])
        || has_event(&["release", "eject", "projectile", "dart", "missile"]);
    let fire = has_name(&["fire", "shoot", "burst", "attackauto"])
        || has_event(&["fire", "gun", "laser", "plasma", "eject"]);

    if death {
        if death_name {
            sequence_signal(MotionRole::Death, &sequence.name, &mut signals);
        }
        if death_ancestry {
            add_ancestry_signals(
                &mut signals,
                MotionRole::Death,
                evidence,
                &["death", "dead", "unconscious"],
            );
        }
    } else if hurt {
        if hurt_name {
            sequence_signal(MotionRole::Hurt, &sequence.name, &mut signals);
        }
        if hurt_ancestry {
            add_ancestry_signals(
                &mut signals,
                MotionRole::Hurt,
                evidence,
                &["hitreaction", "criticalhit", "hurt"],
            );
        }
    } else if !attack && (has_name(&["idle"]) || has_ancestry(&["idle"])) {
        if has_name(&["idle"]) {
            sequence_signal(MotionRole::Idle, &sequence.name, &mut signals);
        }
        if has_ancestry(&["idle"]) {
            add_ancestry_signals(&mut signals, MotionRole::Idle, evidence, &["idle"]);
        }
    } else if !attack
        && sequence.cycle.loops()
        && has_name(&["aim"])
        && matches!(
            sequence.root_motion,
            RootMotionEvidence::None | RootMotionEvidence::Stationary { .. }
        )
        && !traits.contains(&CreatureMotionTrait::HumanoidWeaponOverlay)
        && !traits.contains(&CreatureMotionTrait::Robot)
        && !traits.contains(&CreatureMotionTrait::Continuous)
    {
        sequence_signal(MotionRole::Idle, &sequence.name, &mut signals);
    }
    if turn {
        sequence_signal(MotionRole::Turn, &sequence.name, &mut signals);
    }

    if !attack && (movement || (explicit_swim && has_name(&["idle"]))) {
        classify_mobility(
            family,
            source_kf,
            explicit_swim,
            explicit_fly,
            traits,
            &mut signals,
        );
    }

    if attack {
        if attack_ancestry {
            add_ancestry_signals(
                &mut signals,
                if projectile || fire {
                    MotionRole::RangedAttack
                } else {
                    MotionRole::MeleeAttack
                },
                evidence,
                &["attack"],
            );
        }
        if projectile || fire {
            if attack_name {
                sequence_signal(MotionRole::RangedAttack, &sequence.name, &mut signals);
            }
            if projectile {
                add_signal(
                    &mut signals,
                    MotionRole::Projectile,
                    CandidateConfidence::High,
                    if has_name(&["throw", "projectile", "spit", "dart", "missile"]) {
                        RoleSignalSource::SequenceName
                    } else {
                        RoleSignalSource::TextKey
                    },
                    "projectile release evidence",
                    first_event_time(
                        &sequence.text_keys,
                        &["release", "eject", "projectile", "dart", "missile"],
                    ),
                );
            }
            if fire {
                add_signal(
                    &mut signals,
                    MotionRole::Fire,
                    CandidateConfidence::High,
                    if has_name(&["fire", "shoot", "burst", "attackauto"]) {
                        RoleSignalSource::SequenceName
                    } else {
                        RoleSignalSource::TextKey
                    },
                    "fire evidence",
                    first_event_time(
                        &sequence.text_keys,
                        &["fire", "gun", "laser", "plasma", "eject"],
                    ),
                );
            }
        } else {
            if attack_name {
                sequence_signal(MotionRole::MeleeAttack, &sequence.name, &mut signals);
            }
        }
    }

    if let RootMotionEvidence::Planar {
        distance,
        yaw_radians,
        ..
    } = sequence.root_motion
    {
        if turn && yaw_radians.abs() > 1.0e-4 {
            add_signal(
                &mut signals,
                MotionRole::Turn,
                CandidateConfidence::High,
                RoleSignalSource::RootMotion,
                &format!("planar yaw {yaw_radians}"),
                None,
            );
        }
        if movement && distance.abs() > 1.0e-4 {
            for role in [
                MotionRole::GroundLocomotion,
                MotionRole::Swim,
                MotionRole::Fly,
            ] {
                if signals.contains_key(&role) {
                    add_signal(
                        &mut signals,
                        role,
                        CandidateConfidence::High,
                        RoleSignalSource::RootMotion,
                        &format!("planar distance {distance}"),
                        None,
                    );
                }
            }
        }
    }

    let overlay_targets = sequence
        .binding
        .target_names
        .iter()
        .filter(|target| target.starts_with("##"))
        .cloned()
        .collect::<Vec<_>>();
    for target in &overlay_targets {
        add_signal(
            &mut signals,
            MotionRole::Overlay,
            CandidateConfidence::High,
            RoleSignalSource::BindingTarget,
            target,
            None,
        );
    }

    if traits.contains(&CreatureMotionTrait::Stationary)
        || traits.contains(&CreatureMotionTrait::Turret)
    {
        if sequence.cycle.loops() || attack || fire {
            add_trait_signal(
                &mut signals,
                MotionRole::StationaryOrTurret,
                family,
                &[CreatureMotionTrait::Stationary, CreatureMotionTrait::Turret],
            );
        }
    }
    if traits.contains(&CreatureMotionTrait::Robot)
        || traits.contains(&CreatureMotionTrait::Continuous)
    {
        if sequence.cycle.loops() || has_name(&["auto", "loop", "continuous", "aim"]) {
            add_trait_signal(
                &mut signals,
                MotionRole::ContinuousOrRobot,
                family,
                &[CreatureMotionTrait::Robot, CreatureMotionTrait::Continuous],
            );
        }
    }
    if traits.contains(&CreatureMotionTrait::HumanoidWeaponOverlay) && !overlay_targets.is_empty() {
        add_trait_signal(
            &mut signals,
            MotionRole::Overlay,
            family,
            &[CreatureMotionTrait::HumanoidWeaponOverlay],
        );
    }

    add_secondary_filename_signal(source_kf, &path, &mut signals);

    let source_weapons = family.weapon_attacks.iter().filter(|weapon| {
        weapon.matches_clip(source_kf, &sequence.name)
    }).collect::<Vec<_>>();
    let weapon_stem = source_kf.rsplit(['/', '\\']).next().unwrap_or(source_kf).to_ascii_lowercase();
    let equipped_weapon_clip = ["1hm", "2hm", "1hp", "2hr", "2ha", "2hh", "2hl", "1gt", "1lm", "1md"]
        .iter().any(|prefix| weapon_stem.starts_with(prefix));
    if equipped_weapon_clip || !source_weapons.is_empty() {
        signals.remove(&MotionRole::MeleeAttack);
        signals.remove(&MotionRole::RangedAttack);
        signals.remove(&MotionRole::Fire);
        signals.remove(&MotionRole::Projectile);
        // A family that owns no WEAP strikes with its body: a weapon-prefixed attack carrying a Hit key is unarmed melee.
        if family.weapon_attacks.is_empty() && attack_name && event_text.iter().any(|text| text == "hit") {
            add_signal(&mut signals, MotionRole::MeleeAttack, CandidateConfidence::High, RoleSignalSource::TextKey,
                "Hit text key on a weapon-prefixed attack of a family with no WEAP", first_event_time(&sequence.text_keys, &["hit"]));
        }
        for weapon in source_weapons {
            add_signal(
                &mut signals,
                if weapon.is_ranged() { MotionRole::RangedAttack } else { MotionRole::MeleeAttack },
                CandidateConfidence::High,
                RoleSignalSource::CreatureField,
                &format!("WEAP {} DNAM animation_type={} attack_animation={}", weapon.source, weapon.animation.animation_type, weapon.animation.attack_animation),
                first_event_time(&sequence.text_keys, &["hit", "fire", "release"]),
            );
        }
    }

    let binding = binding_summary(&sequence.binding);
    let mut events = events;
    events.sort_by(|left, right| {
        left.time
            .total_cmp(&right.time)
            .then_with(|| left.raw_text.cmp(&right.raw_text))
    });
    signals
        .into_iter()
        .map(|(role, mut role_signals)| {
            role_signals.sort_by(|left, right| {
                right
                    .0
                    .cmp(&left.0)
                    .then_with(|| left.1.source.cmp(&right.1.source))
                    .then_with(|| left.1.detail.cmp(&right.1.detail))
            });
            let confidence = role_signals
                .iter()
                .map(|(confidence, _)| *confidence)
                .max()
                .unwrap_or(CandidateConfidence::Low);
            let provenance = role_signals
                .into_iter()
                .map(|(_, provenance)| provenance)
                .collect();
            (
                role,
                MotionCandidate {
                    source_game: evidence.source_game,
                    source_kf: source_kf.to_string(),
                    sequence_index: sequence.sequence_index,
                    sequence_name: sequence.name.clone(),
                    cycle: sequence.cycle,
                    looping: sequence.cycle.loops(),
                    events: events.clone(),
                    idle_claims: sorted_idle_claims(&evidence.idle_claims),
                    binding: binding.clone(),
                    root_motion: sequence.root_motion.clone(),
                    confidence,
                    evidence: provenance,
                    ambiguous_with: Vec::new(),
                },
            )
        })
        .collect()
}

fn classify_mobility(
    family: &CreatureMotionFamilyEvidence,
    source_kf: &str,
    explicit_swim: bool,
    explicit_fly: bool,
    traits: &BTreeSet<CreatureMotionTrait>,
    signals: &mut BTreeMap<MotionRole, Vec<(CandidateConfidence, RoleSignalProvenance)>>,
) {
    let path = mk_core::asset_path::to_forward_lower(source_kf);
    let path_swim = path.contains("swim");
    let path_fly = path.contains("fly") || path.contains("hover");
    if explicit_swim || path_swim {
        add_trait_signal(
            signals,
            MotionRole::Swim,
            family,
            &[CreatureMotionTrait::Swims],
        );
        add_signal(
            signals,
            MotionRole::Swim,
            CandidateConfidence::High,
            RoleSignalSource::SequenceName,
            "source swim animation",
            None,
        );
        if path_swim && !explicit_swim {
            add_signal(
                signals,
                MotionRole::Swim,
                CandidateConfidence::Low,
                RoleSignalSource::Filename,
                source_kf,
                None,
            );
        }
        return;
    }
    if explicit_fly || path_fly || traits.contains(&CreatureMotionTrait::Flies) {
        add_trait_signal(
            signals,
            MotionRole::Fly,
            family,
            &[CreatureMotionTrait::Flies],
        );
        if path_fly && !explicit_fly {
            add_signal(
                signals,
                MotionRole::Fly,
                CandidateConfidence::Low,
                RoleSignalSource::Filename,
                source_kf,
                None,
            );
        }
        return;
    }
    if traits.contains(&CreatureMotionTrait::Walks) {
        add_trait_signal(
            signals,
            MotionRole::GroundLocomotion,
            family,
            &[CreatureMotionTrait::Walks],
        );
    } else {
        add_signal(
            signals,
            MotionRole::GroundLocomotion,
            CandidateConfidence::Medium,
            RoleSignalSource::SequenceName,
            "generic locomotion sequence",
            None,
        );
    }
}

fn add_ancestry_signals(
    signals: &mut BTreeMap<MotionRole, Vec<(CandidateConfidence, RoleSignalProvenance)>>,
    role: MotionRole,
    evidence: &CreatureKfEvidence,
    tokens: &[&str],
) {
    for claim in &evidence.idle_claims {
        for node in &claim.ancestry {
            let matches = node
                .editor_id
                .iter()
                .chain(node.model_path.iter())
                .map(|value| normalized_words(value))
                .any(|value| tokens.iter().any(|token| value.contains(token)));
            if matches {
                add_signal(
                    signals,
                    role,
                    CandidateConfidence::High,
                    RoleSignalSource::IdleAncestry,
                    &format!(
                        "{} editor={:?} model={:?} parent={:?} previous={:?} conditions={}",
                        node.form_key,
                        node.editor_id,
                        node.model_path,
                        node.parent,
                        node.previous,
                        node.conditions.len()
                    ),
                    None,
                );
            }
        }
    }
}

fn add_trait_signal(
    signals: &mut BTreeMap<MotionRole, Vec<(CandidateConfidence, RoleSignalProvenance)>>,
    role: MotionRole,
    family: &CreatureMotionFamilyEvidence,
    accepted: &[CreatureMotionTrait],
) {
    for evidence in family
        .creature_traits
        .iter()
        .filter(|evidence| accepted.contains(&evidence.motion_trait))
    {
        add_signal(
            signals,
            role,
            CandidateConfidence::High,
            RoleSignalSource::CreatureField,
            &format!(
                "{} {}={}",
                evidence.source_creature, evidence.field, evidence.value
            ),
            None,
        );
    }
}

fn add_secondary_filename_signal(
    source_kf: &str,
    _normalized_path: &str,
    signals: &mut BTreeMap<MotionRole, Vec<(CandidateConfidence, RoleSignalProvenance)>>,
) {
    let filename = normalized_words(source_kf.rsplit(['/', '\\']).next().unwrap_or(source_kf));
    let role = if filename.contains("death") {
        Some(MotionRole::Death)
    } else if filename.contains("hurt") || filename.contains("recoil") {
        Some(MotionRole::Hurt)
    } else if filename.contains("idle") {
        Some(MotionRole::Idle)
    } else {
        None
    };
    if let Some(role) = role {
        add_signal(
            signals,
            role,
            CandidateConfidence::Low,
            RoleSignalSource::Filename,
            source_kf,
            None,
        );
    }
}

fn add_signal(
    signals: &mut BTreeMap<MotionRole, Vec<(CandidateConfidence, RoleSignalProvenance)>>,
    role: MotionRole,
    confidence: CandidateConfidence,
    source: RoleSignalSource,
    detail: &str,
    event_time: Option<f64>,
) {
    signals.entry(role).or_default().push((
        confidence,
        RoleSignalProvenance {
            source,
            detail: detail.to_string(),
            event_time,
        },
    ));
}

pub fn event_provenance(events: &[TextKeyEvidence]) -> Vec<MotionEventProvenance> {
    events
        .iter()
        .map(|event| {
            let text = normalized_words(&event.text);
            let kind = if text == "start" {
                MotionEventKind::Begin
            } else if text == "end" {
                MotionEventKind::End
            } else if text == "hit" || text.starts_with("hit ") {
                MotionEventKind::Hit
            } else if ["release", "eject", "projectile", "missile"]
                .iter()
                .any(|token| text.contains(token))
            {
                MotionEventKind::ProjectileRelease
            } else if text.starts_with("sound") {
                MotionEventKind::Sound
            } else if text.starts_with("enum") || text.starts_with("m ") || text.starts_with("a ") {
                MotionEventKind::Movement
            } else if ["attach", "detach", "prn"]
                .iter()
                .any(|token| text.starts_with(token))
            {
                MotionEventKind::Attachment
            } else {
                MotionEventKind::Other
            };
            MotionEventProvenance {
                time: event.time,
                raw_text: event.text.clone(),
                kind,
            }
        })
        .collect()
}

fn first_event_time(events: &[TextKeyEvidence], tokens: &[&str]) -> Option<f64> {
    events.iter().find_map(|event| {
        let text = normalized_words(&event.text);
        tokens
            .iter()
            .any(|token| text.contains(token))
            .then_some(event.time)
    })
}

pub fn binding_summary(binding: &BindingEvidence) -> BindingSummary {
    let mut controller_types = binding.controller_types.clone();
    sort_case_insensitive(&mut controller_types);
    controller_types.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    let mut interpolator_types = binding.interpolator_types.clone();
    sort_case_insensitive(&mut interpolator_types);
    interpolator_types.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    let mut overlay_targets = binding
        .target_names
        .iter()
        .filter(|target| target.starts_with("##"))
        .cloned()
        .collect::<Vec<_>>();
    sort_case_insensitive(&mut overlay_targets);
    overlay_targets.dedup();
    BindingSummary {
        source_skeleton_path: binding.source_skeleton_path.clone(),
        transform_track_count: binding.transform_track_count,
        ordered_transform_targets: binding.target_names.iter()
            .take(binding.transform_track_count).cloned().collect(),
        float_track_count: binding.float_track_count,
        controller_types,
        interpolator_types,
        overlay_targets,
        required_float_slots: binding.required_float_slots.clone(),
        compatibility: binding.compatibility,
        compatibility_detail: binding.compatibility_detail.clone(),
    }
}

fn sorted_idle_claims(claims: &[IdleClaimEvidence]) -> Vec<IdleClaimEvidence> {
    let mut claims = claims.to_vec();
    claims.sort_by(|left, right| left.source_idle.cmp(&right.source_idle));
    claims
}

fn semantic_ambiguity(roles: &[MotionRole]) -> Vec<MotionRole> {
    let base_roles = roles
        .iter()
        .copied()
        .filter(|role| {
            matches!(
                role,
                MotionRole::Idle
                    | MotionRole::GroundLocomotion
                    | MotionRole::Swim
                    | MotionRole::Fly
                    | MotionRole::MeleeAttack
                    | MotionRole::RangedAttack
                    | MotionRole::Hurt
                    | MotionRole::Death
            )
        })
        .collect::<Vec<_>>();
    let categories = base_roles
        .iter()
        .map(|role| match role {
            MotionRole::Idle | MotionRole::Hurt | MotionRole::Death => 0,
            MotionRole::GroundLocomotion | MotionRole::Swim | MotionRole::Fly => 1,
            MotionRole::MeleeAttack | MotionRole::RangedAttack => 2,
            _ => unreachable!("filtered base roles"),
        })
        .collect::<BTreeSet<_>>();
    if categories.len() > 1
        || [
            MotionRole::GroundLocomotion,
            MotionRole::Swim,
            MotionRole::Fly,
        ]
        .iter()
        .filter(|role| base_roles.contains(role))
        .count()
            > 1
        || (base_roles.contains(&MotionRole::MeleeAttack)
            && base_roles.contains(&MotionRole::RangedAttack))
    {
        base_roles
    } else {
        Vec::new()
    }
}

fn role_readiness(role: MotionRole, candidates: &[MotionCandidate]) -> RoleReadiness {
    if candidates.is_empty() {
        return RoleReadiness::Missing;
    }
    if candidates
        .iter()
        .any(|candidate| !candidate.ambiguous_with.is_empty())
    {
        return RoleReadiness::Ambiguous(
            candidates
                .iter()
                .filter(|candidate| !candidate.ambiguous_with.is_empty())
                .map(|candidate| candidate.source_kf.clone())
                .collect(),
        );
    }
    if role == MotionRole::Idle {
        let best = candidates
            .iter()
            .map(|candidate| candidate.confidence)
            .max()
            .expect("non-empty candidates");
        let best_paths = candidates
            .iter()
            .filter(|candidate| candidate.confidence == best)
            .map(|candidate| candidate.source_kf.clone())
            .collect::<Vec<_>>();
        if best_paths.len() > 1 {
            return RoleReadiness::Ambiguous(best_paths);
        }
    }
    RoleReadiness::Ready
}

fn family_readiness(
    roles: &[MotionRoleCandidates],
    _accounting: &[KfAccountingEntry],
) -> FamilyMotionReadiness {
    let has = |role: MotionRole| {
        roles
            .iter()
            .find(|candidates| candidates.role == role)
            .is_some_and(|candidates| !candidates.candidates.is_empty())
    };
    let mut missing = Vec::new();
    if !has(MotionRole::Idle) {
        missing.push(CoreMotionRequirement::Idle);
    }
    if ![
        MotionRole::GroundLocomotion,
        MotionRole::Swim,
        MotionRole::Fly,
        MotionRole::StationaryOrTurret,
    ]
    .iter()
    .copied()
    .any(has)
    {
        missing.push(CoreMotionRequirement::MobilityOrStationary);
    }
    if ![
        MotionRole::MeleeAttack,
        MotionRole::RangedAttack,
        MotionRole::Fire,
        MotionRole::Projectile,
    ]
    .iter()
    .copied()
    .any(has)
    {
        missing.push(CoreMotionRequirement::Combat);
    }
    if missing.is_empty() {
        FamilyMotionReadiness::Ready
    } else {
        FamilyMotionReadiness::Incomplete { missing }
    }
}

fn candidate_order(left: &MotionCandidate, right: &MotionCandidate) -> std::cmp::Ordering {
    right
        .confidence
        .cmp(&left.confidence)
        .then_with(|| mk_core::asset_path::to_forward_lower(&left.source_kf).cmp(&mk_core::asset_path::to_forward_lower(&right.source_kf)))
        .then_with(|| left.source_kf.cmp(&right.source_kf))
}

fn motion_candidate_is_stageable(candidate: &MotionCandidate) -> bool {
    candidate.binding.compatibility == BindingCompatibility::Verified
        && !candidate.binding.source_skeleton_path.trim().is_empty()
        && (candidate.binding.float_track_count == 0
            || !candidate.binding.required_float_slots.is_empty())
        && match &candidate.root_motion {
            RootMotionEvidence::None | RootMotionEvidence::Stationary { .. } => true,
            RootMotionEvidence::Planar {
                accum_root,
                distance,
                yaw_radians,
            } => !accum_root.trim().is_empty() && distance.is_finite() && yaw_radians.is_finite(),
            RootMotionEvidence::Unknown | RootMotionEvidence::Unsupported { .. } => false,
        }
}

fn accumulate_accounting(accounting: &mut MotionAccounting, family: &CreatureFamilyMotionSet) {
    accounting.referenced_kfs += family.kf_accounting.len();
    accounting.role_assignments += family
        .roles
        .iter()
        .map(|role| role.candidates.len())
        .sum::<usize>();
    for entry in &family.kf_accounting {
        match &entry.disposition {
            KfAccountingDisposition::Classified(_) => accounting.classified_kfs += 1,
            KfAccountingDisposition::Ambiguous(_) => accounting.ambiguous_kfs += 1,
            KfAccountingDisposition::Unclassified => accounting.unclassified_kfs += 1,
            KfAccountingDisposition::BindingUnverified(_) => accounting.ambiguous_kfs += 1,
            KfAccountingDisposition::MissingEvidence
            | KfAccountingDisposition::MissingAsset
            | KfAccountingDisposition::ParseFailed(_)
            | KfAccountingDisposition::BindingIncompatible(_) => accounting.unavailable_kfs += 1,
        }
    }
}

fn validate_accounting(
    accounting: &MotionAccounting,
    families: &[CreatureFamilyMotionSet],
) -> Result<(), CreatureMotionCatalogError> {
    let dispositions = accounting.classified_kfs
        + accounting.ambiguous_kfs
        + accounting.unclassified_kfs
        + accounting.unavailable_kfs;
    if dispositions != accounting.referenced_kfs {
        return Err(CreatureMotionCatalogError::AccountingDrift {
            detail: format!(
                "{dispositions} KF dispositions for {} references",
                accounting.referenced_kfs
            ),
        });
    }
    if families.len() != accounting.families {
        return Err(CreatureMotionCatalogError::AccountingDrift {
            detail: format!(
                "{} emitted families for {} inputs",
                families.len(),
                accounting.families
            ),
        });
    }
    Ok(())
}

fn normalized_words(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn sort_case_insensitive(values: &mut [String]) {
    values.sort_by(|left, right| {
        left.to_ascii_lowercase()
            .cmp(&right.to_ascii_lowercase())
            .then_with(|| left.cmp(right))
    });
}
