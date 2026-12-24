//! Animation clip core: NIF/KF parsing, the clip model, FNV creature KF staging and binding, compact-spline decoding
//! and FO4 Havok clip XML.

use conv_core::error::ConversionError;
use std::collections::HashMap;
use std::path::PathBuf;

use nif_core_native::model::{NifFile, NifValue};

use conv_rigs::{ClipBinding, ClipDecl};
use havok_native::hkx::types::HkxValue;

// Modules here refer to these as `crate::record` and `crate::sym`.
pub(crate) use conv_legacy_model::{record, sym};
#[cfg(test)]
pub(crate) use conv_legacy_model::ids;

pub mod fnv_actor_accumulator;
pub mod bridge_kf;
pub mod fnv_creature_automatic;
pub mod fnv_creature_events;
pub mod legacy_clip_ops;
pub mod skeleton;
pub mod unreal;
pub mod weapon_events;
pub mod weapon_parts;

pub const DEFAULT_TARGET_SAMPLE_RATE_HZ: f64 = 30.0;

#[derive(Debug, thiserror::Error)]
pub enum FnvKfConversionError {
    #[error("invalid output_clip_path {path:?}: {reason}")]
    InvalidOutputClipPath { path: String, reason: String },
    #[error("missing ordered_source_bone_names for KF animation")]
    MissingOrderedSourceBoneNames,
    #[error(
        "KF animation supplied both ordered_source_bone_names and source_skeleton_path; choose one canonical skeleton source"
    )]
    AmbiguousSourceSkeleton,
    #[error("source_skeleton_path for KF animation is empty")]
    EmptySourceSkeletonPath,
    #[error("failed to read source skeleton {path}: {source}")]
    ReadSourceSkeleton {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse source skeleton {path}: {message}")]
    ParseSourceSkeleton { path: PathBuf, message: String },
    #[error("source skeleton {path} contains no named NiNode bones")]
    SourceSkeletonHasNoNamedNodes { path: PathBuf },
    #[error("missing runtime_skeleton_path for KF animation")]
    MissingRuntimeSkeletonPath,
    #[error("runtime_skeleton_path for KF animation is empty")]
    EmptyRuntimeSkeletonPath,
    #[error("missing original_skeleton_name for KF animation")]
    MissingOriginalSkeletonName,
    #[error("original_skeleton_name for KF animation is empty")]
    EmptyOriginalSkeletonName,
    #[error("invalid target_sample_rate_hz {0}; expected a finite positive value")]
    InvalidTargetSampleRate(f64),
    #[error(transparent)]
    FloatBinding(#[from] FnvKfFloatBindingError),
    #[error(transparent)]
    Binding(#[from] FnvKfBindingError),
    #[error("failed to read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse {path}: {message}")]
    Parse { path: String, message: String },
    #[error(
        "KF {source_path} contains {count} NiControllerSequence blocks; select one explicitly: {names:?}"
    )]
    MultipleSequences {
        source_path: String,
        count: usize,
        names: Vec<String>,
    },
    #[error("KF {source_path} sequence index {index} is out of range (sequence count {count})")]
    SequenceIndexOutOfRange {
        source_path: String,
        index: usize,
        count: usize,
    },
    #[error("failed to decode compact spline track {bone_name:?} in {path}: {source}")]
    CompactSplineDecode {
        path: String,
        bone_name: String,
        #[source]
        source: CompactSplineError,
    },
    #[error("failed to decode {interpolator_type} channel {target_name:?} in {path}: {source}")]
    ChannelDecode {
        path: String,
        target_name: String,
        interpolator_type: String,
        #[source]
        source: ChannelDecodeError,
    },
    #[error(
        "KF binding declares {declared} transform tracks with {mapped} mappings for {channels} parsed channels"
    )]
    InvalidBindingTrackCount {
        declared: usize,
        mapped: usize,
        channels: usize,
    },
    #[error("KF binding maps {mapped} float tracks for {channels} parsed float channels")]
    InvalidFloatBindingTrackCount { mapped: usize, channels: usize },
    #[error("KF float track {track} sample at frame {frame} is absent or non-finite")]
    InvalidFloatSample { track: usize, frame: usize },
    #[error("KF accumulation root {name:?} has no bound transform track")]
    MissingAccumRootTrack { name: String },
    #[error(
        "KF accumulation root track {track} ({name:?}) has animated vertical displacement {max_delta}; vertical extracted motion is unsupported"
    )]
    UnsupportedVerticalRootMotion {
        track: usize,
        name: String,
        max_delta: f64,
    },
    #[error("failed to load hk2014 descriptor {class}: {message}")]
    DescriptorLookup { class: String, message: String },
    #[error("bundled hk2014 classxml has no descriptor for {class}")]
    MissingDescriptor { class: String },
    #[error("bundled hk2014 descriptor {class} is missing required member {member}")]
    MissingDescriptorMember { class: String, member: String },
    #[error(
        "KF clip contains nonzero bound planar translation/yaw root motion but extracted_motion_policy is not extract_planar_reference_frame"
    )]
    ExtractPlanarReferenceFramePolicyRequired,
    #[error("failed to create output directory {path}: {source}")]
    CreateOutputDirectory {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to pack FO4 HKX: {0}")]
    Pack(#[source] havok_native::error::HavokError),
    #[error("failed to reread staged FO4 HKX: {0}")]
    ValidatePacked(#[source] havok_native::error::HavokError),
    #[error("staged FO4 HKX has an invalid target header: {detail}")]
    InvalidPackedTargetHeader { detail: String },
    #[error("failed to write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum FnvClipMotion {
    InPlace,
    ExtractedPlanar {
        root_track_index: usize,
        root_bone_index: usize,
        sample_count: usize,
        end_displacement: [f64; 2],
    },
    ExtractedPlanarYaw {
        root_track_index: usize,
        root_bone_index: usize,
        sample_count: usize,
        end_displacement: [f64; 2],
        end_yaw_radians: f64,
    },
}

impl FnvClipMotion {
    pub fn phase_report(&self) -> String {
        match self {
            Self::InPlace => "in_place; extractedMotion=#null".to_string(),
            Self::ExtractedPlanar {
                root_track_index,
                root_bone_index,
                sample_count,
                end_displacement,
            } => format!(
                "extracted_planar; policy=extract_planar_reference_frame; root_track={root_track_index}; root_bone={root_bone_index}; samples={sample_count}; end=({:.6},{:.6})",
                end_displacement[0], end_displacement[1]
            ),
            Self::ExtractedPlanarYaw {
                root_track_index,
                root_bone_index,
                sample_count,
                end_displacement,
                end_yaw_radians,
            } => format!(
                "extracted_planar_yaw; policy=extract_planar_reference_frame; root_track={root_track_index}; root_bone={root_bone_index}; samples={sample_count}; end=({:.6},{:.6}); end_yaw={end_yaw_radians:.6}",
                end_displacement[0], end_displacement[1]
            ),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FnvKfStageRequest<'a> {
    pub source_kf: &'a str,
    pub output_clip_path: &'a str,
    pub sequence_index: Option<usize>,
    pub skeleton: FnvKfSkeletonContract<'a>,
    pub reference_skeleton_hkx: &'a [u8],
    pub original_skeleton_name: &'a str,
    pub event_map: &'a HashMap<String, String>,
    pub target_sample_rate_hz: Option<f64>,
    pub extracted_motion_policy: FnvExtractedMotionPolicy,
    pub attack_kind: Option<fnv_creature_events::FnvCreatureAttackKind>,
    pub automatic_attack: Option<fnv_creature_automatic::AutomaticAttackSegment>,
    pub attack_playback_speed: Option<f64>,
    pub equipment_index: Option<u8>,
    /// Drop `##` overlay tracks the source skeleton does not bind (Animation Bridge families only).
    pub omit_unbound_overlay_tracks: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnvKfArtifactReceipt {
    pub source_kf: String,
    pub sequence_index: usize,
    pub sequence_name: String,
    pub output_clip_path: String,
    pub runtime_skeleton_path: String,
    pub original_skeleton_name: String,
    pub transform_track_count: usize,
    pub float_track_count: usize,
    pub sample_count: usize,
    pub event_count: usize,
    pub events: Vec<FnvKfTextKeyEvidence>,
    pub warnings: Vec<String>,
    pub motion: FnvClipMotion,
    pub binding: ClipBinding,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StagedFnvKfArtifact {
    pub hkx_bytes: Vec<u8>,
    pub receipt: FnvKfArtifactReceipt,
}

pub fn stage_fnv_creature_kf(
    kf_bytes: &[u8],
    request: FnvKfStageRequest<'_>,
) -> Result<StagedFnvKfArtifact, FnvKfConversionError> {
    stage_fnv_kf_bytes_with_channels(
        kf_bytes,
        request.event_map,
        request.source_kf,
        request.output_clip_path,
        request.skeleton.ordered_bone_names,
        Some(request.skeleton.ordered_float_slot_names),
        request.skeleton.skeleton_path,
        request.original_skeleton_name,
        request.target_sample_rate_hz,
        request.extracted_motion_policy,
        request.sequence_index,
        Some(request.reference_skeleton_hkx),
        request.attack_kind,
        request.automatic_attack,
        request.attack_playback_speed,
        request.equipment_index,
        request.omit_unbound_overlay_tracks,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn stage_fnv_kf_bytes_with_channels(
    kf_bytes: &[u8],
    event_map: &HashMap<String, String>,
    source_rel: &str,
    output_clip_path: &str,
    ordered_source_bone_names: &[String],
    ordered_source_float_slot_names: Option<&[String]>,
    runtime_skeleton_path: &str,
    original_skeleton_name: &str,
    target_sample_rate_hz: Option<f64>,
    extracted_motion_policy: FnvExtractedMotionPolicy,
    sequence_index: Option<usize>,
    actor_reference_skeleton_hkx: Option<&[u8]>,
    attack_kind: Option<fnv_creature_events::FnvCreatureAttackKind>,
    automatic_attack: Option<fnv_creature_automatic::AutomaticAttackSegment>,
    attack_playback_speed: Option<f64>,
    equipment_index: Option<u8>,
    omit_unbound_overlay_tracks: bool,
) -> Result<StagedFnvKfArtifact, FnvKfConversionError> {
    let runtime_clip_path = validate_output_clip_path(output_clip_path).map_err(|reason| {
        FnvKfConversionError::InvalidOutputClipPath {
            path: output_clip_path.to_string(),
            reason: reason.to_string(),
        }
    })?;
    if runtime_skeleton_path.trim().is_empty() {
        return Err(FnvKfConversionError::EmptyRuntimeSkeletonPath);
    }
    if original_skeleton_name.trim().is_empty() {
        return Err(FnvKfConversionError::EmptyOriginalSkeletonName);
    }
    let target_sample_rate_hz = target_sample_rate_hz.unwrap_or(DEFAULT_TARGET_SAMPLE_RATE_HZ);
    if !target_sample_rate_hz.is_finite() || target_sample_rate_hz <= 0.0 {
        return Err(FnvKfConversionError::InvalidTargetSampleRate(
            target_sample_rate_hz,
        ));
    }

    let parsed = match sequence_index {
        Some(index) => parse_kf_sequence_bytes(&kf_bytes, source_rel, index),
        None => parse_kf_bytes(&kf_bytes, source_rel),
    };
    let mut clip = match parsed {
        Ok(clip) => clip,
        Err(KfParseError::CompactSpline { bone_name, source }) => {
            return Err(FnvKfConversionError::CompactSplineDecode {
                path: source_rel.to_string(),
                bone_name,
                source,
            });
        }
        Err(KfParseError::Channel {
            target_name,
            interpolator_type,
            source,
        }) => {
            return Err(FnvKfConversionError::ChannelDecode {
                path: source_rel.to_string(),
                target_name,
                interpolator_type,
                source,
            });
        }
        Err(KfParseError::MultipleSequences {
            source_path,
            count,
            names,
        }) => {
            return Err(FnvKfConversionError::MultipleSequences {
                source_path,
                count,
                names,
            });
        }
        Err(KfParseError::SequenceIndexOutOfRange {
            source_path,
            index,
            count,
        }) => {
            return Err(FnvKfConversionError::SequenceIndexOutOfRange {
                source_path,
                index,
                count,
            });
        }
        Err(error) => {
            return Err(FnvKfConversionError::Parse {
                path: source_rel.to_string(),
                message: error.to_string(),
            });
        }
    };

    omit_missing_weapon_attachment_track(&mut clip, ordered_source_bone_names);
    omit_unbound_stationary_scene_tracks(&mut clip, ordered_source_bone_names, source_rel);
    omit_tracks_for_absent_bones(&mut clip, ordered_source_bone_names);
    if omit_unbound_overlay_tracks {
        omit_unbound_overlay_channels(&mut clip, ordered_source_bone_names);
    }
    if let Some(skeleton_hkx) = actor_reference_skeleton_hkx {
        // Actor property controllers are driven by paired NIF sequences; their
        // synthetic scalar identities are not FO4 hkaSkeleton float-slot names.
        clip.float_channels.clear();
        fnv_actor_accumulator::prepare(&mut clip, ordered_source_bone_names, skeleton_hkx)
            .map_err(|message| FnvKfConversionError::Parse {
                path: source_rel.to_string(),
                message: message.to_string(),
            })?;
    }

    clip.events = clip
        .events
        .into_iter()
        .filter_map(|ev| {
            match event_map.get(&ev.text) {
                Some(mapped) if mapped.is_empty() => None,
                Some(mapped) => Some(AnimationEvent {
                    time: ev.time,
                    source_time: ev.source_time,
                    text: mapped.clone(),
                }),
                None => Some(ev),
            }
        })
        .collect();

    if let Some(kind) = attack_kind {
        fnv_creature_events::lower(&mut clip, kind);
    }
    if let Some(segment) = automatic_attack {
        fnv_creature_automatic::apply(&mut clip, segment)
            .map_err(|message| FnvKfConversionError::Parse { path: source_rel.to_string(), message: message.to_string() })?;
    } else if let Some(speed) = attack_playback_speed {
        fnv_creature_automatic::scale_playback(&mut clip, speed)
            .map_err(|message| FnvKfConversionError::Parse { path: source_rel.to_string(), message: message.to_string() })?;
    }
    if let Some(index) = equipment_index {
        if index > 4 {
            return Err(FnvKfConversionError::Parse { path: source_rel.to_string(), message: format!("invalid creature equipment index {index}") });
        }
        fnv_creature_events::set_equipment_index(&mut clip, index);
    }
    let parse_warnings = std::mem::take(&mut clip.warnings);
    let sequence_name = clip.name.clone();
    let transform_track_count = clip.channels.len();
    let float_track_count = clip.float_channels.len();
    let event_count = clip.events.len();
    let events = clip
        .events
        .iter()
        .map(|event| FnvKfTextKeyEvidence {
            time: event.time,
            text: event.text.clone(),
        })
        .collect();
    let sample_count = target_sample_count(clip.duration, target_sample_rate_hz);

    let float_track_to_float_slot_indices =
        bind_fnv_kf_float_tracks(ordered_source_float_slot_names, &clip.float_channels)?;
    let declaration = bind_fnv_kf_clip(
        ordered_source_bone_names,
        &clip,
        runtime_skeleton_path,
        &runtime_clip_path,
        original_skeleton_name,
        &float_track_to_float_slot_indices,
    )?;
    let (xml, samples, motion) = clip_to_havok_xml_and_samples(
        &clip,
        &declaration,
        &float_track_to_float_slot_indices,
        original_skeleton_name,
        target_sample_rate_hz,
        extracted_motion_policy,
    )?;
    if matches!(
        motion,
        FnvClipMotion::ExtractedPlanar { .. } | FnvClipMotion::ExtractedPlanarYaw { .. }
    ) && extracted_motion_policy == FnvExtractedMotionPolicy::RejectNonzero
    {
        return Err(FnvKfConversionError::ExtractPlanarReferenceFramePolicyRequired);
    }

    let hkx_bytes = pack_clip_xml(&xml, samples)?;
    validate_staged_fo4_animation(&hkx_bytes)?;

    Ok(StagedFnvKfArtifact {
        hkx_bytes,
        receipt: FnvKfArtifactReceipt {
            source_kf: source_rel.to_string(),
            sequence_index: sequence_index.unwrap_or(0),
            sequence_name,
            output_clip_path: runtime_clip_path,
            runtime_skeleton_path: runtime_skeleton_path.to_string(),
            original_skeleton_name: original_skeleton_name.to_string(),
            transform_track_count,
            float_track_count,
            sample_count,
            event_count,
            events,
            warnings: parse_warnings,
            motion,
            binding: declaration.binding,
        },
    })
}

pub fn validate_staged_fo4_animation(hkx_bytes: &[u8]) -> Result<(), FnvKfConversionError> {
    // Reading the file back is the check. Writing it out as XML to read two attributes cost more
    // than packing the clip.
    let file = havok_native::hkx::HkxFile::read(hkx_bytes).map_err(FnvKfConversionError::ValidatePacked)?;
    let class_version = file.class_version();
    let contents_version = file.contents_version();
    if class_version != 11 || contents_version != "hk_2014.1.0-r1" {
        return Err(FnvKfConversionError::InvalidPackedTargetHeader {
            detail: format!(
                "expected classversion 11 / hk_2014.1.0-r1, got {class_version:?} / {contents_version:?}"
            ),
        });
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct AnimationEvent {
    pub time: f64,
    pub source_time: f64,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct AnimationKeyframe {
    pub time: f64,
    /// Quaternion (x,y,z,w) for rotation; (x,y,z) for translation; (s,) for scale.
    pub value: Vec<f64>,
    pub interpolation: Interpolation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interpolation {
    Linear,
    Quadratic,
    Tbc,
    Constant,
}

#[allow(dead_code)]
impl Interpolation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "LINEAR_KEY",
            Self::Quadratic => "QUADRATIC_KEY",
            Self::Tbc => "TBC_KEY",
            Self::Constant => "CONST_KEY",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BoneChannel {
    pub bone_name: String,
    pub rotations: Vec<AnimationKeyframe>,
    pub translations: Vec<AnimationKeyframe>,
    pub scales: Vec<AnimationKeyframe>,
}

#[derive(Debug, Clone)]
pub struct FloatChannel {
    pub slot_name: String,
    pub target_name: String,
    pub keyframes: Vec<AnimationKeyframe>,
}

#[derive(Debug, Default, Clone)]
pub struct AnimationClip {
    pub name: String,
    pub source_start_time: f64,
    pub source_stop_time: f64,
    pub duration: f64,
    pub cycle_type: String,
    pub frequency: f64,
    #[allow(dead_code)]
    pub accum_root: String,
    pub channels: Vec<BoneChannel>,
    #[allow(dead_code)]
    pub float_channels: Vec<FloatChannel>,
    pub controller_types: Vec<String>,
    pub interpolator_types: Vec<String>,
    pub events: Vec<AnimationEvent>,
    pub warnings: Vec<String>,
    pub actor_accumulator_track: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FnvKfCycle {
    Loop,
    Reverse,
    Clamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnvKfTextKeyEvidence {
    pub time: f64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FnvKfBindingCompatibility {
    Verified,
    Unverified { detail: String },
    Incompatible { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnvKfBindingEvidence {
    pub skeleton_path: Option<String>,
    pub transform_track_count: usize,
    pub float_track_count: usize,
    pub controller_types: Vec<String>,
    pub interpolator_types: Vec<String>,
    pub target_names: Vec<String>,
    pub transform_priorities: std::collections::BTreeMap<String, u8>,
    pub transform_components: std::collections::BTreeMap<String, u8>,
    pub required_float_slots: Vec<String>,
    pub compatibility: FnvKfBindingCompatibility,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FnvKfRootMotionEvidence {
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

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedFnvCreatureKf {
    pub source_kf: String,
    pub sequence_index: usize,
    pub sequence_name: String,
    pub cycle: FnvKfCycle,
    pub start_time: f64,
    pub stop_time: f64,
    pub frequency: f64,
    pub text_keys: Vec<FnvKfTextKeyEvidence>,
    pub binding: FnvKfBindingEvidence,
    pub root_motion: FnvKfRootMotionEvidence,
}

#[derive(Debug, Clone, Copy)]
pub struct FnvKfSkeletonContract<'a> {
    pub skeleton_path: &'a str,
    pub ordered_bone_names: &'a [String],
    pub ordered_float_slot_names: &'a [String],
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FnvKfFloatBindingError {
    #[error(
        "KF contains {track_count} float tracks but ordered_source_float_slot_names is missing"
    )]
    MissingFloatSlots { track_count: usize },
    #[error("source animation float slot {index} has an empty name")]
    EmptyFloatSlotName { index: usize },
    #[error("duplicate source animation float slot {name:?} at indices {first} and {second}")]
    DuplicateFloatSlot {
        name: String,
        first: usize,
        second: usize,
    },
    #[error("duplicate KF float target {name:?} at tracks {first} and {second}")]
    DuplicateFloatTrack {
        name: String,
        first: usize,
        second: usize,
    },
    #[error(
        "KF float track {track} target {name:?} is absent from the source animation float slots"
    )]
    MissingFloatTrackTarget { track: usize, name: String },
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FnvKfBindingError {
    #[error("source animation skeleton has no bones")]
    EmptySkeleton,
    #[error("source animation skeleton bone {index} has an empty name")]
    EmptySkeletonBoneName { index: usize },
    #[error("KF transform track {index} has an empty target name")]
    EmptyTrackName { index: usize },
    #[error(
        "duplicate source animation skeleton bone name {name:?} at indices {first} and {second}"
    )]
    DuplicateSkeletonBone {
        name: String,
        first: usize,
        second: usize,
    },
    #[error(
        "ambiguous normalized source animation skeleton bone name {normalized:?}: {first_name:?} at {first} and {second_name:?} at {second}"
    )]
    AmbiguousSkeletonBone {
        normalized: String,
        first_name: String,
        first: usize,
        second_name: String,
        second: usize,
    },
    #[error("duplicate KF transform target {name:?} at tracks {first} and {second}")]
    DuplicateTrackTarget {
        name: String,
        first: usize,
        second: usize,
    },
    #[error(
        "KF transform track {track} target {name:?} is absent from the source animation skeleton"
    )]
    MissingTrackTarget { track: usize, name: String },
    #[error(
        "KF overlay track {track} target {name:?} has no declared source-rig animation-node/property binding"
    )]
    UnsupportedOverlayChannel { track: usize, name: String },
    #[error(
        "KF transform track {track} maps to out-of-range source bone {bone_index} (bone count {bone_count})"
    )]
    OutOfRangeMapping {
        track: usize,
        bone_index: usize,
        bone_count: usize,
    },
    #[error(
        "KF transform tracks {first_track} and {second_track} both map to source bone {bone_index}"
    )]
    DuplicateBoneMapping {
        bone_index: usize,
        first_track: usize,
        second_track: usize,
    },
}

/// `ordered_source_bone_names` must be the canonical order used to emit the source rig's Skeleton.hkx; body-mesh or
/// NIF node order is not inferred. KF targets such as `##BatonHandle` are weapon/scene-node overlays, not implicit bones.
pub fn bind_fnv_kf_clip(
    ordered_source_bone_names: &[String],
    parsed_clip: &AnimationClip,
    runtime_skeleton_path: &str,
    runtime_clip_path: &str,
    original_skeleton_name: &str,
    float_track_to_float_slot_indices: &[usize],
) -> Result<ClipDecl, FnvKfBindingError> {
    let mapping = bind_fnv_kf_transform_tracks(ordered_source_bone_names, parsed_clip)?;

    Ok(ClipDecl {
        name: parsed_clip.name.clone(),
        path: runtime_clip_path.to_string(),
        binding: ClipBinding {
            skeleton_path: runtime_skeleton_path.to_string(),
            original_skeleton_name: original_skeleton_name.to_string(),
            declared_transform_tracks: mapping.len(),
            transform_track_to_bone_indices: mapping,
            declared_float_tracks: float_track_to_float_slot_indices.len(),
            float_track_to_float_slot_indices: float_track_to_float_slot_indices.to_vec(),
        },
        looping: parsed_clip.cycle_type == "loop",
    })
}

pub fn bind_fnv_kf_transform_tracks(
    ordered_source_bone_names: &[String],
    parsed_clip: &AnimationClip,
) -> Result<Vec<usize>, FnvKfBindingError> {
    if ordered_source_bone_names.is_empty() {
        return Err(FnvKfBindingError::EmptySkeleton);
    }

    let mut exact_bones: HashMap<&str, usize> =
        HashMap::with_capacity(ordered_source_bone_names.len());
    let mut normalized_bones: HashMap<String, (usize, &str)> =
        HashMap::with_capacity(ordered_source_bone_names.len());
    for (index, name) in ordered_source_bone_names.iter().enumerate() {
        if name.trim().is_empty() {
            return Err(FnvKfBindingError::EmptySkeletonBoneName { index });
        }
        if let Some(first) = exact_bones.insert(name.as_str(), index) {
            return Err(FnvKfBindingError::DuplicateSkeletonBone {
                name: name.clone(),
                first,
                second: index,
            });
        }

        let normalized = normalize_fnv_bone_name(name);
        if let Some(&(first, first_name)) = normalized_bones.get(&normalized) {
            return Err(FnvKfBindingError::AmbiguousSkeletonBone {
                normalized,
                first_name: first_name.to_string(),
                first,
                second_name: name.clone(),
                second: index,
            });
        }
        normalized_bones.insert(normalized, (index, name.as_str()));
    }

    let mut seen_tracks = HashMap::with_capacity(parsed_clip.channels.len());
    let mut mapping = Vec::with_capacity(parsed_clip.channels.len());
    for (track, channel) in parsed_clip.channels.iter().enumerate() {
        if channel.bone_name.trim().is_empty() {
            return Err(FnvKfBindingError::EmptyTrackName { index: track });
        }
        let normalized = normalize_fnv_bone_name(&channel.bone_name);
        if let Some(first) = seen_tracks.insert(normalized.clone(), track) {
            return Err(FnvKfBindingError::DuplicateTrackTarget {
                name: channel.bone_name.clone(),
                first,
                second: track,
            });
        }

        let bone_index = exact_bones
            .get(channel.bone_name.as_str())
            .copied()
            .or_else(|| normalized_bones.get(&normalized).map(|(index, _)| *index));
        let bone_index = match bone_index {
            Some(index) => index,
            None if channel.bone_name.trim_start().starts_with("##") => {
                return Err(FnvKfBindingError::UnsupportedOverlayChannel {
                    track,
                    name: channel.bone_name.clone(),
                });
            }
            None => {
                return Err(FnvKfBindingError::MissingTrackTarget {
                    track,
                    name: channel.bone_name.clone(),
                });
            }
        };
        mapping.push(bone_index);
    }
    validate_fnv_kf_mapping(&mapping, ordered_source_bone_names.len())?;

    Ok(mapping)
}

pub fn normalize_fnv_bone_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

pub fn omit_missing_weapon_attachment_track(
    clip: &mut AnimationClip,
    ordered_source_bone_names: &[String],
) {
    if ordered_source_bone_names.is_empty()
        || ordered_source_bone_names
            .iter()
            .any(|name| normalize_fnv_bone_name(name) == "weapon")
    {
        return;
    }
    let before = clip.channels.len();
    clip.channels
        .retain(|channel| normalize_fnv_bone_name(&channel.bone_name) != "weapon");
    if clip.channels.len() != before {
        clip.warnings
            .push("ignored KF Weapon attachment track absent from source skeleton".to_string());
    }
}

/// A transform track whose node the skeleton lacks is skipped, as the legacy controller manager does (a missile turret
/// plays the human 1hpaimdown.kf, which also keys `Bip01 Head`). A clip that binds no bone at all stays unbound, so a KF
/// of another rig still fails its binding.
pub fn omit_tracks_for_absent_bones(clip: &mut AnimationClip, ordered_source_bone_names: &[String]) {
    let bones = ordered_source_bone_names.iter().map(|name| normalize_fnv_bone_name(name)).collect::<std::collections::HashSet<_>>();
    let binds = |channel: &BoneChannel| bones.contains(&normalize_fnv_bone_name(&channel.bone_name));
    if !clip.channels.iter().any(binds) {
        return;
    }
    let mut omitted = Vec::new();
    clip.channels.retain(|channel| {
        let keep = binds(channel) || channel.bone_name.trim_start().starts_with("##");
        if !keep { omitted.push(channel.bone_name.clone()); }
        keep
    });
    if !omitted.is_empty() {
        clip.warnings.push(format!("ignored KF track(s) for bones absent from the source skeleton {omitted:?}"));
    }
}

pub fn omit_unbound_overlay_channels(clip: &mut AnimationClip, ordered_source_bone_names: &[String]) {
    let bones = ordered_source_bone_names.iter().map(|name| normalize_fnv_bone_name(name)).collect::<std::collections::HashSet<_>>();
    let mut omitted = Vec::new();
    clip.channels.retain(|channel| {
        // Callers verified every other target either binds or is a body-part node the bridge poses from the source KF.
        let keep = bones.contains(&normalize_fnv_bone_name(&channel.bone_name));
        if !keep { omitted.push(channel.bone_name.clone()); }
        keep
    });
    if !omitted.is_empty() {
        clip.warnings.push(format!("ignored unbound KF overlay track(s) {omitted:?}"));
    }
}

pub fn omit_unbound_stationary_scene_tracks(
    clip: &mut AnimationClip,
    ordered_source_bone_names: &[String],
    source_kf: &str,
) {
    if ordered_source_bone_names.is_empty() {
        return;
    }
    let normalized_path = source_kf.replace('\\', "/").to_ascii_lowercase();
    if normalized_path.contains("creatures/horse/") && clip.accum_root == "Bip02"
        && ordered_source_bone_names.iter().any(|name| name == "Bip02")
        && !ordered_source_bone_names.iter().any(|name| name == "Bip01")
    {
        let before = clip.channels.len();
        clip.channels.retain(|channel| ordered_source_bone_names.contains(&channel.bone_name)
            || (channel.bone_name != "Bip01" && !channel.bone_name.starts_with("Bip01 ") && !matches!(channel.bone_name.as_str(), "Torch" | "Weapon" | "SideWeapon" | "Camera01")));
        if before != clip.channels.len() {
            clip.warnings.push(format!("Separated {} human rider tracks from the horse skeleton binding", before - clip.channels.len()));
        }
        return;
    }
    if ![
        "creatures/nvmrhouse/",
        "creatures/nvpenthouemaincomputer/",
        "nvdlc03/creatures/braintank/",
    ]
    .iter()
    .any(|family| normalized_path.contains(family))
    {
        return;
    }
    let bones = ordered_source_bone_names
        .iter()
        .map(|name| normalize_fnv_bone_name(name))
        .collect::<std::collections::HashSet<_>>();
    let before = clip.channels.len();
    clip.channels
        .retain(|channel| bones.contains(&normalize_fnv_bone_name(&channel.bone_name)));
    let omitted = before - clip.channels.len();
    if omitted > 0 {
        clip.warnings.push(format!(
            "ignored {omitted} non-skeletal stationary scene-controller transform track(s)"
        ));
    }
}

pub fn bind_fnv_kf_float_tracks(
    ordered_source_float_slot_names: Option<&[String]>,
    channels: &[FloatChannel],
) -> Result<Vec<usize>, FnvKfFloatBindingError> {
    if channels.is_empty() {
        return Ok(Vec::new());
    }
    let slots =
        ordered_source_float_slot_names.ok_or(FnvKfFloatBindingError::MissingFloatSlots {
            track_count: channels.len(),
        })?;
    let mut exact_slots: HashMap<&str, usize> = HashMap::with_capacity(slots.len());
    for (index, name) in slots.iter().enumerate() {
        if name.trim().is_empty() {
            return Err(FnvKfFloatBindingError::EmptyFloatSlotName { index });
        }
        if let Some(first) = exact_slots.insert(name, index) {
            return Err(FnvKfFloatBindingError::DuplicateFloatSlot {
                name: name.clone(),
                first,
                second: index,
            });
        }
    }

    let mut seen_tracks = HashMap::with_capacity(channels.len());
    let mut mapping = Vec::with_capacity(channels.len());
    for (track, channel) in channels.iter().enumerate() {
        if let Some(first) = seen_tracks.insert(channel.slot_name.as_str(), track) {
            return Err(FnvKfFloatBindingError::DuplicateFloatTrack {
                name: channel.slot_name.clone(),
                first,
                second: track,
            });
        }
        let slot_index = exact_slots
            .get(channel.slot_name.as_str())
            .copied()
            .ok_or_else(|| FnvKfFloatBindingError::MissingFloatTrackTarget {
                track,
                name: channel.slot_name.clone(),
            })?;
        mapping.push(slot_index);
    }
    Ok(mapping)
}

pub fn validate_fnv_kf_mapping(mapping: &[usize], bone_count: usize) -> Result<(), FnvKfBindingError> {
    let mut first_track_by_bone = HashMap::with_capacity(mapping.len());
    for (track, &bone_index) in mapping.iter().enumerate() {
        if bone_index >= bone_count {
            return Err(FnvKfBindingError::OutOfRangeMapping {
                track,
                bone_index,
                bone_count,
            });
        }
        if let Some(first_track) = first_track_by_bone.insert(bone_index, track) {
            return Err(FnvKfBindingError::DuplicateBoneMapping {
                bone_index,
                first_track,
                second_track: track,
            });
        }
    }
    Ok(())
}

pub trait NifBlockExt {
    fn string_field(&self, name: &str) -> Option<String>;
    fn f64_field(&self, name: &str) -> Option<f64>;
    fn u32_field(&self, name: &str) -> Option<u32>;
    fn block_ref_field(&self, name: &str) -> Option<usize>;
    fn array_of_structs(&self, name: &str) -> Vec<KfEntry>;
    fn struct_field(&self, name: &str) -> Option<KfEntry>;
}

impl NifBlockExt for nif_core_native::model::NifBlock {
    fn string_field(&self, name: &str) -> Option<String> {
        match self.get_field(name)? {
            NifValue::String(s) => Some(s.clone()),
            NifValue::Char(s) => Some(s.clone()),
            _ => None,
        }
    }

    fn f64_field(&self, name: &str) -> Option<f64> {
        match self.get_field(name)? {
            NifValue::Float(f) => Some(*f),
            NifValue::Int(i) => Some(*i as f64),
            NifValue::UInt(u) => Some(*u as f64),
            _ => None,
        }
    }

    fn u32_field(&self, name: &str) -> Option<u32> {
        match self.get_field(name)? {
            NifValue::UInt(u) => Some(*u as u32),
            NifValue::Int(i) if *i >= 0 => Some(*i as u32),
            NifValue::Float(f) => Some(*f as u32),
            _ => None,
        }
    }

    fn block_ref_field(&self, name: &str) -> Option<usize> {
        match self.get_field(name)? {
            NifValue::Ref(r) if *r >= 0 => Some(*r as usize),
            NifValue::Int(i) if *i >= 0 => Some(*i as usize),
            _ => None,
        }
    }

    fn array_of_structs(&self, name: &str) -> Vec<KfEntry> {
        match self.get_field(name) {
            Some(NifValue::Array(arr)) => arr.iter().map(|v| KfEntry(v.clone())).collect(),
            _ => Vec::new(),
        }
    }

    fn struct_field(&self, name: &str) -> Option<KfEntry> {
        self.get_field(name).map(|v| KfEntry(v.clone()))
    }
}

pub struct KfEntry(NifValue);

impl KfEntry {
    fn f64_or(&self, name: &str, default: f64) -> f64 {
        match &self.0 {
            NifValue::Struct(m) => match m.get(name) {
                Some(NifValue::Float(f)) => *f,
                Some(NifValue::Int(i)) => *i as f64,
                Some(NifValue::UInt(u)) => *u as f64,
                _ => default,
            },
            _ => default,
        }
    }

    fn f64_opt(&self, name: &str) -> Option<f64> {
        match &self.0 {
            NifValue::Struct(m) => match m.get(name) {
                Some(NifValue::Float(f)) => Some(*f),
                Some(NifValue::Int(i)) => Some(*i as f64),
                Some(NifValue::UInt(u)) => Some(*u as f64),
                _ => None,
            },
            _ => None,
        }
    }

    fn string_or(&self, name: &str, default: &str) -> String {
        match &self.0 {
            NifValue::Struct(m) => match m.get(name) {
                Some(NifValue::String(s)) => s.clone(),
                Some(NifValue::Char(s)) => s.clone(),
                _ => default.to_string(),
            },
            _ => default.to_string(),
        }
    }

    fn u32_or(&self, name: &str, default: u32) -> u32 {
        match &self.0 {
            NifValue::Struct(m) => match m.get(name) {
                Some(NifValue::UInt(u)) => *u as u32,
                Some(NifValue::Int(i)) if *i >= 0 => *i as u32,
                _ => default,
            },
            _ => default,
        }
    }

    fn block_ref_or(&self, name: &str, default: i64) -> i64 {
        match &self.0 {
            NifValue::Struct(m) => match m.get(name) {
                Some(NifValue::Ref(r)) => *r as i64,
                Some(NifValue::Int(i)) => *i,
                _ => default,
            },
            _ => default,
        }
    }

    fn array_of_structs(&self, name: &str) -> Vec<KfEntry> {
        match &self.0 {
            NifValue::Struct(m) => match m.get(name) {
                Some(NifValue::Array(arr)) => arr.iter().map(|v| KfEntry(v.clone())).collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn struct_field(&self, name: &str) -> Option<KfEntry> {
        match &self.0 {
            NifValue::Struct(m) => m.get(name).map(|v| KfEntry(v.clone())),
            _ => None,
        }
    }

    fn has_field(&self, name: &str) -> bool {
        match &self.0 {
            NifValue::Struct(m) => m.contains_key(name),
            _ => false,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ChannelDecodeError {
    #[error("missing {0}")]
    MissingField(&'static str),
    #[error("invalid {name} block reference {index}")]
    InvalidReference { name: &'static str, index: usize },
    #[error("{name} block {index} is {actual}, expected {expected}")]
    WrongBlockType {
        name: &'static str,
        index: usize,
        actual: String,
        expected: &'static str,
    },
    #[error("float control-point array is missing or contains a non-finite value")]
    InvalidFloatControlPointArray,
    #[error("{channel} base value is absent or invalid")]
    InvalidBaseValue { channel: &'static str },
    #[error("{channel} key data is malformed")]
    InvalidKeyData { channel: &'static str },
    #[error("{channel} produced a non-scalar value")]
    NonScalarValue { channel: &'static str },
    #[error(transparent)]
    Spline(#[from] CompactSplineError),
}

#[derive(Debug, thiserror::Error)]
pub enum KfParseError {
    #[error("{0}")]
    Message(String),
    #[error(
        "KF {source_path} contains {count} NiControllerSequence blocks; select one explicitly: {names:?}"
    )]
    MultipleSequences {
        source_path: String,
        count: usize,
        names: Vec<String>,
    },
    #[error("KF {source_path} sequence index {index} is out of range (sequence count {count})")]
    SequenceIndexOutOfRange {
        source_path: String,
        index: usize,
        count: usize,
    },
    #[error("compact spline for {bone_name:?}: {source}")]
    CompactSpline {
        bone_name: String,
        #[source]
        source: CompactSplineError,
    },
    #[error("{interpolator_type} channel {target_name:?}: {source}")]
    Channel {
        target_name: String,
        interpolator_type: String,
        #[source]
        source: ChannelDecodeError,
    },
}

fn controlled_string(nif: &NifFile, block: &KfEntry, name: &str) -> Result<String, KfParseError> {
    let direct = block.string_or(name, "");
    let offset = block.u32_or(&format!("{name} Offset"), u32::MAX);
    if !direct.is_empty() || offset == u32::MAX { return Ok(direct); }
    let fail = || KfParseError::Message(format!("Invalid KF string palette reference for {name} at {offset}"));
    let palette = usize::try_from(block.block_ref_or("String Palette", -1)).ok().and_then(|id| nif.blocks.get(id))
        .filter(|block| block.type_name == "NiStringPalette").and_then(|block| block.struct_field("Palette"))
        .ok_or_else(fail)?.string_or("Palette", "");
    let tail = palette.as_bytes().get(offset as usize..).ok_or_else(fail)?;
    if offset != 0 && palette.as_bytes().get(offset as usize - 1) != Some(&0) { return Err(fail()); }
    let end = tail.iter().position(|byte| *byte == 0).ok_or_else(fail)?;
    String::from_utf8(tail[..end].to_vec()).map_err(|_| fail())
}

pub fn parse_kf_bytes(bytes: &[u8], source_path: &str) -> Result<AnimationClip, KfParseError> {
    let nif = NifFile::from_bytes(bytes, None)
        .map_err(|e| KfParseError::Message(format!("NIF parse failed ({source_path}): {e}")))?;
    let catalog = catalog_fnv_kf_sequences_from_nif(&nif);
    match catalog.as_slice() {
        [] => Err(KfParseError::Message(format!(
            "No NiControllerSequence in {source_path}"
        ))),
        [entry] => parse_kf_sequence(&nif, entry.block_index, source_path),
        entries => Err(KfParseError::MultipleSequences {
            source_path: source_path.to_string(),
            count: entries.len(),
            names: entries.iter().map(|entry| entry.name.clone()).collect(),
        }),
    }
}

pub fn parse_kf_sequence_bytes(
    bytes: &[u8],
    source_path: &str,
    sequence_index: usize,
) -> Result<AnimationClip, KfParseError> {
    let nif = NifFile::from_bytes(bytes, None)
        .map_err(|e| KfParseError::Message(format!("NIF parse failed ({source_path}): {e}")))?;
    let catalog = catalog_fnv_kf_sequences_from_nif(&nif);
    let entry =
        catalog
            .get(sequence_index)
            .ok_or_else(|| KfParseError::SequenceIndexOutOfRange {
                source_path: source_path.to_string(),
                index: sequence_index,
                count: catalog.len(),
            })?;
    parse_kf_sequence(&nif, entry.block_index, source_path)
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnvKfSequenceCatalogEntry {
    pub index: usize,
    pub name: String,
    pub start_time: f64,
    pub stop_time: f64,
    pub block_index: usize,
}

pub fn catalog_fnv_kf_sequences_from_nif(nif: &NifFile) -> Vec<FnvKfSequenceCatalogEntry> {
    nif.blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| block.type_name == "NiControllerSequence")
        .enumerate()
        .map(|(index, (block_index, block))| FnvKfSequenceCatalogEntry {
            index,
            name: block.string_field("Name").unwrap_or_default(),
            start_time: block.f64_field("Start Time").unwrap_or(0.0),
            stop_time: block.f64_field("Stop Time").unwrap_or(0.0),
            block_index,
        })
        .collect()
}

pub struct DecodedFnvCreatureKf {
    clip: AnimationClip,
    source_kf: String,
    sequence_index: usize,
    priorities: std::collections::BTreeMap<String, u8>,
    motion_policy: FnvExtractedMotionPolicy,
}

impl DecodedFnvCreatureKf {
    pub fn required_float_slots(&self) -> impl Iterator<Item = &str> {
        self.clip.float_channels.iter()
            .filter(|_| !self.clip.name.trim().is_empty() && self.clip.source_start_time.is_finite()
                && self.clip.source_stop_time.is_finite() && self.clip.frequency.is_finite()
                && self.clip.source_stop_time >= self.clip.source_start_time && self.clip.frequency > 0.0)
            .map(|channel| channel.slot_name.as_str())
    }

    pub fn retained_bytes(&self) -> usize {
        fn keys(keys: &Vec<AnimationKeyframe>) -> usize {
            keys.capacity() * std::mem::size_of::<AnimationKeyframe>()
                + keys.iter().map(|key| key.value.capacity() * 8).sum::<usize>()
        }
        let clip = &self.clip;
        std::mem::size_of::<Self>() + self.source_kf.capacity()
            + clip.name.capacity() + clip.cycle_type.capacity() + clip.accum_root.capacity()
            + clip.channels.capacity() * std::mem::size_of::<BoneChannel>()
            + clip.channels.iter().map(|channel| channel.bone_name.capacity()
                + keys(&channel.rotations) + keys(&channel.translations) + keys(&channel.scales)).sum::<usize>()
            + clip.float_channels.capacity() * std::mem::size_of::<FloatChannel>()
            + clip.float_channels.iter().map(|channel| channel.slot_name.capacity()
                + channel.target_name.capacity() + keys(&channel.keyframes)).sum::<usize>()
            + [&clip.controller_types, &clip.interpolator_types, &clip.warnings].into_iter()
                .map(|strings| strings.capacity() * std::mem::size_of::<String>()
                    + strings.iter().map(String::capacity).sum::<usize>()).sum::<usize>()
            + clip.events.capacity() * std::mem::size_of::<AnimationEvent>()
            + clip.events.iter().map(|event| event.text.capacity()).sum::<usize>()
            + self.priorities.iter().map(|(name, _)| name.capacity() + 128).sum::<usize>()
    }
}

pub fn parse_fnv_creature_kf(
    bytes: &[u8],
    source_kf: &str,
    sequence_index: Option<usize>,
    skeleton_contract: Option<FnvKfSkeletonContract<'_>>,
) -> Result<ParsedFnvCreatureKf, KfParseError> {
    bind_fnv_creature_kf(decode_fnv_creature_kf(bytes, source_kf, sequence_index)?, skeleton_contract)
}

pub fn decode_fnv_creature_kf(
    bytes: &[u8],
    source_kf: &str,
    sequence_index: Option<usize>,
) -> Result<DecodedFnvCreatureKf, KfParseError> {
    let nif = NifFile::from_bytes(bytes, None).map_err(|error| {
        KfParseError::Message(format!("NIF parse failed ({source_kf}): {error}"))
    })?;
    let catalog = catalog_fnv_kf_sequences_from_nif(&nif);
    let entry = match sequence_index {
        Some(index) => catalog
            .get(index)
            .ok_or_else(|| KfParseError::SequenceIndexOutOfRange {
                source_path: source_kf.to_string(),
                index,
                count: catalog.len(),
            })?,
        None => match catalog.as_slice() {
            [] => {
                return Err(KfParseError::Message(format!(
                    "No NiControllerSequence in {source_kf}"
                )));
            }
            [entry] => entry,
            entries => {
                return Err(KfParseError::MultipleSequences {
                    source_path: source_kf.to_string(),
                    count: entries.len(),
                    names: entries.iter().map(|entry| entry.name.clone()).collect(),
                });
            }
        },
    };
    let clip = parse_kf_sequence(&nif, entry.block_index, source_kf)?;
    let priorities = nif.blocks[entry.block_index]
        .array_of_structs("Controlled Blocks")
        .into_iter()
        .map(|block| {
            let name = controlled_string(&nif, &block, "Node Name")?;
            Ok((controlled_string(&nif, &block, "Controller Type")? == "NiTransformController")
                .then(|| (name, block.u32_or("Priority", 0) as u8)))
        })
        .collect::<Result<Vec<_>, KfParseError>>()?.into_iter().flatten().collect();
    Ok(DecodedFnvCreatureKf {
        clip,
        source_kf: source_kf.to_string(),
        sequence_index: entry.index,
        priorities,
        motion_policy: if nif.header.version <= (20, 0, 0, 5) {
            FnvExtractedMotionPolicy::ExtractPlanarActorMotion
        } else { FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame },
    })
}

pub fn bind_fnv_creature_kf(
    decoded: DecodedFnvCreatureKf,
    skeleton_contract: Option<FnvKfSkeletonContract<'_>>,
) -> Result<ParsedFnvCreatureKf, KfParseError> {
    let DecodedFnvCreatureKf { mut clip, source_kf, sequence_index, priorities, motion_policy } = decoded;
    let source_kf = source_kf.as_str();
    if let Some(contract) = skeleton_contract {
        omit_missing_weapon_attachment_track(&mut clip, contract.ordered_bone_names);
        omit_unbound_stationary_scene_tracks(&mut clip, contract.ordered_bone_names, source_kf);
        omit_tracks_for_absent_bones(&mut clip, contract.ordered_bone_names);
    }
    let cycle = match clip.cycle_type.as_str() {
        "loop" => FnvKfCycle::Loop,
        "reverse" => FnvKfCycle::Reverse,
        "clamp" => FnvKfCycle::Clamp,
        _ => unreachable!("parse_kf_sequence validates cycle type"),
    };
    let transform_targets = clip
        .channels
        .iter()
        .map(|channel| channel.bone_name.clone())
        .collect::<Vec<_>>();
    let required_float_slots = clip
        .float_channels
        .iter()
        .map(|channel| channel.slot_name.clone())
        .collect::<Vec<_>>();
    let mut target_names = transform_targets.clone();
    target_names.extend(
        clip.float_channels
            .iter()
            .map(|channel| channel.target_name.clone()),
    );
    let (skeleton_path, compatibility) = match skeleton_contract {
        None => (
            None,
            FnvKfBindingCompatibility::Unverified {
                detail: format!(
                    "missing preserve-source-rig skeleton contract: require emitted skeleton path, ordered bone names covering transform targets {transform_targets:?}, and exact ordered float slots {required_float_slots:?}"
                ),
            },
        ),
        Some(contract) => {
            let skeleton_path = Some(contract.skeleton_path.to_string());
            if contract.skeleton_path.trim().is_empty() {
                (
                    skeleton_path,
                    FnvKfBindingCompatibility::Incompatible {
                        detail: "preserve-source-rig skeleton path is empty".to_string(),
                    },
                )
            } else {
                let transform_binding =
                    bind_fnv_kf_transform_tracks(contract.ordered_bone_names, &clip);
                let float_binding = bind_fnv_kf_float_tracks(
                    Some(contract.ordered_float_slot_names),
                    &clip.float_channels,
                );
                let compatibility = match (transform_binding, float_binding) {
                    (Ok(_), Ok(_)) => FnvKfBindingCompatibility::Verified,
                    (transform, float) => {
                        let mut failures = Vec::new();
                        if let Err(error) = transform {
                            failures.push(format!("transform binding: {error}"));
                        }
                        if let Err(error) = float {
                            failures.push(format!("float binding: {error}"));
                        }
                        FnvKfBindingCompatibility::Incompatible {
                            detail: failures.join("; "),
                        }
                    }
                };
                (skeleton_path, compatibility)
            }
        }
    };
    let root_motion = creature_kf_root_motion_evidence_with_policy(&clip,
        motion_policy);
    let transform_components = clip.channels.iter().map(|channel| {
        let mask = u8::from(!channel.translations.is_empty())
            | (u8::from(!channel.rotations.is_empty()) << 1)
            | (u8::from(!channel.scales.is_empty()) << 2);
        (channel.bone_name.clone(), mask)
    }).collect();
    let transform_priorities = priorities.into_iter()
        .filter(|(name, _)| transform_targets.contains(name)).collect();
    Ok(ParsedFnvCreatureKf {
        source_kf: source_kf.to_string(),
        sequence_index,
        sequence_name: clip.name,
        cycle,
        start_time: clip.source_start_time,
        stop_time: clip.source_stop_time,
        frequency: clip.frequency,
        text_keys: clip
            .events
            .into_iter()
            .map(|event| FnvKfTextKeyEvidence {
                time: event.source_time,
                text: event.text,
            })
            .collect(),
        binding: FnvKfBindingEvidence {
            skeleton_path,
            transform_track_count: clip.channels.len(),
            float_track_count: clip.float_channels.len(),
            controller_types: clip.controller_types,
            interpolator_types: clip.interpolator_types,
            target_names,
            transform_priorities,
            transform_components,
            required_float_slots,
            compatibility,
        },
        root_motion,
    })
}

pub fn creature_kf_root_motion_evidence(clip: &AnimationClip) -> FnvKfRootMotionEvidence {
    creature_kf_root_motion_evidence_with_policy(clip, FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame)
}

fn creature_kf_root_motion_evidence_with_policy(clip: &AnimationClip, policy: FnvExtractedMotionPolicy) -> FnvKfRootMotionEvidence {
    if clip.accum_root.trim().is_empty() {
        return FnvKfRootMotionEvidence::None;
    }
    let transform_track_to_bone_indices = (0..clip.channels.len()).collect::<Vec<_>>();
    let sample_count = target_sample_count(clip.duration, DEFAULT_TARGET_SAMPLE_RATE_HZ);
    match extract_planar_root_motion_from_mapping(
        clip,
        &transform_track_to_bone_indices,
        sample_count,
        policy,
    ) {
        Ok(Some(motion)) => {
            let end = motion.samples.last().copied().unwrap_or([0.0; 4]);
            FnvKfRootMotionEvidence::Planar {
                accum_root: clip.accum_root.clone(),
                distance: end[0].hypot(end[1]),
                yaw_radians: end[3],
            }
        }
        Ok(None) | Err(FnvKfConversionError::MissingAccumRootTrack { .. }) => {
            FnvKfRootMotionEvidence::Stationary {
                accum_root: Some(clip.accum_root.clone()),
            }
        }
        Err(error) => FnvKfRootMotionEvidence::Unsupported {
            accum_root: Some(clip.accum_root.clone()),
            detail: error.to_string(),
        },
    }
}

pub fn parse_kf_sequence(
    nif: &NifFile,
    sequence_block_index: usize,
    source_path: &str,
) -> Result<AnimationClip, KfParseError> {
    let seq = &nif.blocks[sequence_block_index];

    let name = seq.string_field("Name").unwrap_or_default();
    let frequency = seq.f64_field("Frequency").unwrap_or(1.0);
    if !frequency.is_finite() || frequency <= 0.0 {
        return Err(KfParseError::Message(format!(
            "Invalid NiControllerSequence Frequency {frequency} in {source_path}"
        )));
    }
    let start_time = seq.f64_field("Start Time").unwrap_or(0.0);
    let stop_time = seq.f64_field("Stop Time").unwrap_or(0.0);
    if !start_time.is_finite() || !stop_time.is_finite() || stop_time < start_time {
        return Err(KfParseError::Message(format!(
            "Invalid NiControllerSequence time range {start_time}..{stop_time} in {source_path}"
        )));
    }
    let duration = (stop_time - start_time) / frequency;
    let cycle_raw = seq.u32_field("Cycle Type").unwrap_or(2);
    let cycle_type = fnv_cycle_type(cycle_raw)
        .ok_or_else(|| {
            KfParseError::Message(format!(
                "Invalid NiControllerSequence Cycle Type {cycle_raw}"
            ))
        })?
        .to_string();
    let accum_root = seq.string_field("Accum Root Name").unwrap_or_default();

    let mut events: Vec<AnimationEvent> = Vec::new();
    if let Some(tk_ref) = seq.block_ref_field("Text Keys") {
        if let Some(tk) = nif.blocks.get(tk_ref) {
            if tk.type_name == "NiTextKeyExtraData" {
                for entry in tk.array_of_structs("Text Keys") {
                    let time = entry.f64_or("Time", 0.0);
                    let text = entry.string_or("Value", "");
                    events.push(AnimationEvent {
                        time,
                        source_time: time,
                        text,
                    });
                }
            }
        }
    }

    let mut bone_channels: Vec<BoneChannel> = Vec::new();
    let mut float_channels: Vec<FloatChannel> = Vec::new();
    let mut controller_types = Vec::new();
    let mut interpolator_types = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    for cb in seq
        .array_of_structs("Controlled Blocks")
        .into_iter()
    {
        let interp_ref = cb.block_ref_or("Interpolator", -1);
        let node_name = controlled_string(nif, &cb, "Node Name")?;
        let ctrl_type = controlled_string(nif, &cb, "Controller Type")?;
        let ctrl_id = controlled_string(nif, &cb, "Controller ID")?;
        let interpolator_id = controlled_string(nif, &cb, "Interpolator ID")?;
        let prop_type = controlled_string(nif, &cb, "Property Type")?;

        if interp_ref < 0 {
            return Err(KfParseError::Channel {
                target_name: node_name,
                interpolator_type: "<missing>".to_string(),
                source: ChannelDecodeError::InvalidReference {
                    name: "Interpolator",
                    index: usize::MAX,
                },
            });
        }

        let interp = match nif.blocks.get(interp_ref as usize) {
            Some(b) => b,
            None => {
                return Err(KfParseError::Channel {
                    target_name: node_name,
                    interpolator_type: "<invalid-reference>".to_string(),
                    source: ChannelDecodeError::InvalidReference {
                        name: "Interpolator",
                        index: interp_ref as usize,
                    },
                });
            }
        };
        controller_types.push(ctrl_type.clone());
        interpolator_types.push(interp.type_name.clone());

        match interp.type_name.as_str() {
            "NiTransformInterpolator" | "BSRotAccumTransfInterpolator" => {
                if interp.type_name == "BSRotAccumTransfInterpolator"
                    && interp.block_ref_field("Data").is_none()
                    && compact_base_rotation(interp).is_none()
                    && compact_base_translation(interp).is_none()
                    && compact_base_scale(interp).is_none()
                {
                    warnings.push(format!(
                        "ignored empty BSRotAccumTransfInterpolator for {node_name}"
                    ));
                    continue;
                }
                let ch = read_transform_channel(nif, interp, &node_name, &mut warnings).map_err(
                    |source| KfParseError::Channel {
                        target_name: node_name.clone(),
                        interpolator_type: interp.type_name.clone(),
                        source,
                    },
                )?;
                bone_channels.push(ch);
            }
            "NiBSplineTransformInterpolator" => {
                let ch =
                    read_spline_transform_channel(nif, interp, &node_name).map_err(|source| {
                        KfParseError::Channel {
                            target_name: node_name.clone(),
                            interpolator_type: interp.type_name.clone(),
                            source,
                        }
                    })?;
                bone_channels.push(ch);
            }
            "NiBSplineCompTransformInterpolator" => {
                let ch = read_compact_spline_transform_channel(nif, interp, &node_name).map_err(
                    |source| KfParseError::CompactSpline {
                        bone_name: node_name.clone(),
                        source,
                    },
                )?;
                bone_channels.push(ch);
            }
            "BSTreadTransfInterpolator" => {
                let channels = read_tread_transform_channels(nif, interp).map_err(|source| {
                    KfParseError::Channel {
                        target_name: node_name.clone(),
                        interpolator_type: interp.type_name.clone(),
                        source,
                    }
                })?;
                bone_channels.extend(channels);
            }
            "NiFloatInterpolator" | "NiBoolInterpolator" | "NiBoolTimelineInterpolator" => {
                let mut fc =
                    read_float_channel(nif, interp, &node_name, &ctrl_type, &prop_type, &ctrl_id)
                        .map_err(|source| KfParseError::Channel {
                        target_name: node_name.clone(),
                        interpolator_type: interp.type_name.clone(),
                        source,
                    })?;
                qualify_float_slot(&mut fc, &interpolator_id);
                float_channels.push(fc);
            }
            "NiBSplineCompFloatInterpolator" => {
                let mut fc = read_compact_spline_float_channel(
                    nif, interp, &node_name, &ctrl_type, &prop_type, &ctrl_id,
                )
                .map_err(|source| KfParseError::Channel {
                    target_name: node_name.clone(),
                    interpolator_type: interp.type_name.clone(),
                    source,
                })?;
                qualify_float_slot(&mut fc, &interpolator_id);
                float_channels.push(fc);
            }
            "NiBSplineCompPoint3Interpolator" => {
                let mut channels = read_compact_spline_point3_channels(
                    nif, interp, &node_name, &ctrl_type, &prop_type, &ctrl_id,
                )
                .map_err(|source| KfParseError::Channel {
                    target_name: node_name.clone(),
                    interpolator_type: interp.type_name.clone(),
                    source,
                })?;
                for channel in &mut channels {
                    qualify_float_slot(channel, &interpolator_id);
                }
                float_channels.extend(channels);
            }
            "NiPoint3Interpolator" => {
                let mut channels =
                    read_point3_channels(nif, interp, &node_name, &ctrl_type, &prop_type, &ctrl_id)
                        .map_err(|source| KfParseError::Channel {
                            target_name: node_name.clone(),
                            interpolator_type: interp.type_name.clone(),
                            source,
                        })?;
                for channel in &mut channels {
                    qualify_float_slot(channel, &interpolator_id);
                }
                float_channels.extend(channels);
            }
            other => {
                return Err(KfParseError::Channel {
                    target_name: node_name,
                    interpolator_type: other.to_string(),
                    source: ChannelDecodeError::InvalidKeyData {
                        channel: "unsupported interpolator",
                    },
                });
            }
        }
    }

    for channel in &mut bone_channels {
        normalize_kf_keyframe_times(&mut channel.rotations, start_time, frequency);
        normalize_kf_keyframe_times(&mut channel.translations, start_time, frequency);
        normalize_kf_keyframe_times(&mut channel.scales, start_time, frequency);
    }
    for channel in &mut float_channels {
        normalize_kf_keyframe_times(&mut channel.keyframes, start_time, frequency);
    }
    for event in &mut events {
        event.time = (event.time - start_time) / frequency;
    }

    Ok(AnimationClip {
        name,
        source_start_time: start_time,
        source_stop_time: stop_time,
        duration,
        cycle_type,
        frequency,
        accum_root,
        channels: bone_channels,
        float_channels,
        controller_types,
        interpolator_types,
        events,
        warnings,
        actor_accumulator_track: None,
    })
}

pub fn fnv_cycle_type(raw: u32) -> Option<&'static str> {
    match raw {
        0 => Some("loop"),
        1 => Some("reverse"),
        2 => Some("clamp"),
        _ => None,
    }
}

pub fn normalize_kf_keyframe_times(
    keyframes: &mut [AnimationKeyframe],
    start_time: f64,
    frequency: f64,
) {
    for keyframe in keyframes {
        keyframe.time = (keyframe.time - start_time) / frequency;
    }
}

pub const COMPACT_SPLINE_DEGREE: usize = 3;

pub const COMPACT_SPLINE_INVALID_HANDLE: u32 = u16::MAX as u32;

pub const COMPACT_SPLINE_SHORT_MAX: f64 = i16::MAX as f64;

#[derive(Debug, thiserror::Error)]
pub enum CompactSplineError {
    #[error("missing {0}")]
    MissingField(&'static str),
    #[error("invalid {name} block reference {index}")]
    InvalidReference { name: &'static str, index: usize },
    #[error("{name} block {index} is {actual}, expected {expected}")]
    WrongBlockType {
        name: &'static str,
        index: usize,
        actual: String,
        expected: &'static str,
    },
    #[error("compact control-point array is missing or contains a non-short value")]
    InvalidControlPointArray,
    #[error("cubic B-spline needs at least 4 control points, got {0}")]
    InvalidControlPointCount(usize),
    #[error("invalid spline time range {start}..{stop}")]
    InvalidTimeRange { start: f64, stop: f64 },
    #[error("invalid {channel} compression offset/range ({offset}, {half_range})")]
    InvalidCompression {
        channel: &'static str,
        offset: f64,
        half_range: f64,
    },
    #[error(
        "{channel} handle {handle} needs {required} compact values, but only {available} exist"
    )]
    ControlPointRange {
        channel: &'static str,
        handle: usize,
        required: usize,
        available: usize,
    },
    #[error("{channel} sample {sample} is not finite")]
    NonFiniteSample {
        channel: &'static str,
        sample: usize,
    },
    #[error("rotation sample {0} is a degenerate quaternion")]
    DegenerateQuaternion(usize),
}

pub struct CompactSplineSampling {
    pub times: Vec<f64>,
    /// The first control point each sample reads and the weights of it and the next [`COMPACT_SPLINE_DEGREE`]; every other is 0.
    pub weights: Vec<(usize, [f64; COMPACT_SPLINE_DEGREE + 1])>,
}

impl CompactSplineSampling {
    pub fn new(num_control_points: usize, start: f64, stop: f64) -> Result<Self, CompactSplineError> {
        if num_control_points <= COMPACT_SPLINE_DEGREE {
            return Err(CompactSplineError::InvalidControlPointCount(
                num_control_points,
            ));
        }
        if !start.is_finite() || !stop.is_finite() || stop < start {
            return Err(CompactSplineError::InvalidTimeRange { start, stop });
        }

        let denominator = (num_control_points - 1) as f64;
        let parameter_end = (num_control_points - COMPACT_SPLINE_DEGREE) as f64;
        let mut times = Vec::with_capacity(num_control_points);
        let mut weights = Vec::with_capacity(num_control_points);
        for sample in 0..num_control_points {
            let fraction = sample as f64 / denominator;
            times.push(start + (stop - start) * fraction);
            weights.push(open_uniform_bspline_weights(
                num_control_points,
                parameter_end * fraction,
            ));
        }
        Ok(Self { times, weights })
    }
}

pub fn read_compact_spline_transform_channel(
    nif: &NifFile,
    interp: &nif_core_native::model::NifBlock,
    bone_name: &str,
) -> Result<BoneChannel, CompactSplineError> {
    let mut channel = BoneChannel {
        bone_name: bone_name.to_string(),
        rotations: Vec::new(),
        translations: Vec::new(),
        scales: Vec::new(),
    };

    let has_animated_handle = ["Translation Handle", "Rotation Handle", "Scale Handle"]
        .into_iter()
        .any(|field| {
            interp
                .u32_field(field)
                .unwrap_or(COMPACT_SPLINE_INVALID_HANDLE)
                != COMPACT_SPLINE_INVALID_HANDLE
        });

    if has_animated_handle {
        (|| -> Result<(), CompactSplineError> {
            let spline_ref = interp
                .block_ref_field("Spline Data")
                .ok_or(CompactSplineError::MissingField("Spline Data"))?;
            let spline_data =
                compact_spline_block(nif, spline_ref, "Spline Data", "NiBSplineData")?;
            let basis_ref = interp
                .block_ref_field("Basis Data")
                .ok_or(CompactSplineError::MissingField("Basis Data"))?;
            let basis_data =
                compact_spline_block(nif, basis_ref, "Basis Data", "NiBSplineBasisData")?;

            let num_control_points = basis_data
                .u32_field("Num Control Points")
                .ok_or(CompactSplineError::MissingField("Num Control Points"))?
                as usize;
            let start = interp
                .f64_field("Start Time")
                .ok_or(CompactSplineError::MissingField("Start Time"))?;
            let stop = interp
                .f64_field("Stop Time")
                .ok_or(CompactSplineError::MissingField("Stop Time"))?;
            let sampling = CompactSplineSampling::new(num_control_points, start, stop)?;
            let compact_points = compact_control_points(spline_data)?;

            channel.translations = read_compact_vector_channel(
                interp,
                &compact_points,
                &sampling,
                num_control_points,
                "translation",
                "Translation Handle",
                "Translation Offset",
                "Translation Half Range",
                3,
            )?;
            channel.rotations = read_compact_rotation_channel(
                interp,
                &compact_points,
                &sampling,
                num_control_points,
            )?;
            channel.scales = read_compact_vector_channel(
                interp,
                &compact_points,
                &sampling,
                num_control_points,
                "scale",
                "Scale Handle",
                "Scale Offset",
                "Scale Half Range",
                1,
            )?;

            Ok(())
        })()?;
    }

    let start = interp.f64_field("Start Time").unwrap_or(0.0);
    if channel.translations.is_empty()
        && let Some(value) = compact_base_translation(interp)
    {
        channel.translations.push(linear_keyframe(start, value));
    }
    if channel.rotations.is_empty()
        && let Some(value) = compact_base_rotation(interp)
    {
        channel.rotations.push(linear_keyframe(start, value));
    }
    if channel.scales.is_empty()
        && let Some(value) = compact_base_scale(interp)
    {
        channel.scales.push(linear_keyframe(start, vec![value]));
    }
    if channel.translations.is_empty() && channel.rotations.is_empty() && channel.scales.is_empty()
    {
        return Err(CompactSplineError::MissingField(
            "animated handle or valid transform base",
        ));
    }

    Ok(channel)
}

pub fn read_spline_transform_channel(
    nif: &NifFile,
    interp: &nif_core_native::model::NifBlock,
    bone_name: &str,
) -> Result<BoneChannel, ChannelDecodeError> {
    let spline_ref = interp
        .block_ref_field("Spline Data")
        .ok_or(ChannelDecodeError::MissingField("Spline Data"))?;
    let spline_data = compact_spline_block(nif, spline_ref, "Spline Data", "NiBSplineData")?;
    let basis_ref = interp
        .block_ref_field("Basis Data")
        .ok_or(ChannelDecodeError::MissingField("Basis Data"))?;
    let basis_data = compact_spline_block(nif, basis_ref, "Basis Data", "NiBSplineBasisData")?;
    let num_control_points = basis_data
        .u32_field("Num Control Points")
        .ok_or(ChannelDecodeError::MissingField("Num Control Points"))?
        as usize;
    let start = interp
        .f64_field("Start Time")
        .ok_or(ChannelDecodeError::MissingField("Start Time"))?;
    let stop = interp
        .f64_field("Stop Time")
        .ok_or(ChannelDecodeError::MissingField("Stop Time"))?;
    let sampling = CompactSplineSampling::new(num_control_points, start, stop)?;
    let float_points = float_control_points(spline_data)?;

    let mut channel = BoneChannel {
        bone_name: bone_name.to_string(),
        translations: read_float_spline_vector_channel(
            interp,
            &float_points,
            &sampling,
            num_control_points,
            "translation",
            "Translation Handle",
            3,
        )?,
        rotations: read_float_spline_vector_channel(
            interp,
            &float_points,
            &sampling,
            num_control_points,
            "rotation",
            "Rotation Handle",
            4,
        )?,
        scales: read_float_spline_vector_channel(
            interp,
            &float_points,
            &sampling,
            num_control_points,
            "scale",
            "Scale Handle",
            1,
        )?,
    };
    for (sample, key) in channel.rotations.iter_mut().enumerate() {
        let normalized = normalize_quaternion_wxyz(&key.value)
            .ok_or(CompactSplineError::DegenerateQuaternion(sample))?;
        key.value = vec![normalized[1], normalized[2], normalized[3], normalized[0]];
    }
    if channel.translations.is_empty()
        && let Some(value) = compact_base_translation(interp)
    {
        channel.translations.push(linear_keyframe(start, value));
    }
    if channel.rotations.is_empty()
        && let Some(value) = compact_base_rotation(interp)
    {
        channel.rotations.push(linear_keyframe(start, value));
    }
    if channel.scales.is_empty()
        && let Some(value) = compact_base_scale(interp)
    {
        channel.scales.push(linear_keyframe(start, vec![value]));
    }
    if channel.translations.is_empty() && channel.rotations.is_empty() && channel.scales.is_empty()
    {
        return Err(ChannelDecodeError::InvalidBaseValue {
            channel: "transform",
        });
    }
    Ok(channel)
}

pub fn read_tread_transform_channels(
    nif: &NifFile,
    interp: &nif_core_native::model::NifBlock,
) -> Result<Vec<BoneChannel>, ChannelDecodeError> {
    let data_ref = interp
        .block_ref_field("Data")
        .ok_or(ChannelDecodeError::MissingField("Data"))?;
    let data = nif
        .blocks
        .get(data_ref)
        .ok_or(ChannelDecodeError::InvalidReference {
            name: "Data",
            index: data_ref,
        })?;
    if data.type_name != "NiFloatData" {
        return Err(ChannelDecodeError::WrongBlockType {
            name: "Data",
            index: data_ref,
            actual: data.type_name.clone(),
            expected: "NiFloatData",
        });
    }
    let scalar_data = data
        .struct_field("Data")
        .ok_or(ChannelDecodeError::InvalidKeyData { channel: "tread" })?;
    let interpolation = interpolation_from_key_type(scalar_data.u32_or("Interpolation", 1));
    let scalar_keys = scalar_data.array_of_structs("Keys");
    if scalar_keys.is_empty() {
        return Err(ChannelDecodeError::InvalidKeyData { channel: "tread" });
    }

    let treads = interp.array_of_structs("Tread Transforms");
    if treads.is_empty() {
        return Err(ChannelDecodeError::InvalidKeyData { channel: "tread" });
    }
    treads
        .into_iter()
        .map(|tread| {
            let bone_name = tread.string_or("Name", "");
            if bone_name.trim().is_empty() {
                return Err(ChannelDecodeError::InvalidKeyData { channel: "tread" });
            }
            let first = read_tread_transform(&tread, "Transform 1")?;
            let second = read_tread_transform(&tread, "Transform 2")?;
            let translations = scalar_keys
                .iter()
                .map(|key| {
                    let amount = tread_scalar_value(key)?;
                    Ok(linear_or_tangent_keyframe(
                        key,
                        interpolation,
                        first
                            .translation
                            .iter()
                            .zip(second.translation)
                            .map(|(first, second)| first + (second - first) * amount)
                            .collect(),
                    ))
                })
                .collect::<Result<Vec<_>, ChannelDecodeError>>()?;
            let rotations = scalar_keys
                .iter()
                .map(|key| {
                    let amount = tread_scalar_value(key)?;
                    let value =
                        interpolate_quaternion_xyzw(first.rotation, second.rotation, amount)
                            .ok_or(ChannelDecodeError::InvalidBaseValue {
                                channel: "tread rotation",
                            })?;
                    Ok(linear_keyframe(key.f64_or("Time", 0.0), value.to_vec()))
                })
                .collect::<Result<Vec<_>, ChannelDecodeError>>()?;
            let scales = match (first.scale, second.scale) {
                (None, None) => Vec::new(),
                (Some(first), Some(second)) => scalar_keys
                    .iter()
                    .map(|key| {
                        let amount = tread_scalar_value(key)?;
                        Ok(linear_or_tangent_keyframe(
                            key,
                            interpolation,
                            vec![first + (second - first) * amount],
                        ))
                    })
                    .collect::<Result<Vec<_>, ChannelDecodeError>>()?,
                _ => {
                    return Err(ChannelDecodeError::InvalidBaseValue {
                        channel: "tread scale",
                    });
                }
            };
            Ok(BoneChannel {
                bone_name,
                rotations,
                translations,
                scales,
            })
        })
        .collect()
}

#[derive(Clone, Copy)]
pub struct TreadTransform {
    pub translation: [f64; 3],
    pub rotation: [f64; 4],
    pub scale: Option<f64>,
}

pub fn read_tread_transform(
    tread: &KfEntry,
    field: &'static str,
) -> Result<TreadTransform, ChannelDecodeError> {
    let transform = tread
        .struct_field(field)
        .ok_or(ChannelDecodeError::MissingField(field))?;
    let translation = transform
        .struct_field("Translation")
        .ok_or(ChannelDecodeError::MissingField("Translation"))?;
    let translation = [
        translation.f64_or("x", f64::NAN),
        translation.f64_or("y", f64::NAN),
        translation.f64_or("z", f64::NAN),
    ];
    if !translation.iter().all(|value| valid_compact_float(*value)) {
        return Err(ChannelDecodeError::InvalidBaseValue {
            channel: "tread translation",
        });
    }
    let rotation = transform
        .struct_field("Rotation")
        .ok_or(ChannelDecodeError::MissingField("Rotation"))?;
    let rotation = normalize_quaternion_wxyz(&[
        rotation.f64_or("w", f64::NAN),
        rotation.f64_or("x", f64::NAN),
        rotation.f64_or("y", f64::NAN),
        rotation.f64_or("z", f64::NAN),
    ])
    .ok_or(ChannelDecodeError::InvalidBaseValue {
        channel: "tread rotation",
    })?;
    let scale = transform
        .f64_opt("Scale")
        .filter(|value| valid_compact_float(*value));
    Ok(TreadTransform {
        translation,
        rotation: [rotation[1], rotation[2], rotation[3], rotation[0]],
        scale,
    })
}

pub fn tread_scalar_value(key: &KfEntry) -> Result<f64, ChannelDecodeError> {
    key.f64_opt("Value")
        .filter(|value| value.is_finite())
        .ok_or(ChannelDecodeError::InvalidKeyData { channel: "tread" })
}

pub fn interpolate_quaternion_xyzw(
    first: [f64; 4],
    mut second: [f64; 4],
    amount: f64,
) -> Option<[f64; 4]> {
    let dot = first
        .iter()
        .zip(second)
        .map(|(first, second)| first * second)
        .sum::<f64>();
    if dot < 0.0 {
        for value in &mut second {
            *value = -*value;
        }
    }
    let mut value = [0.0; 4];
    for index in 0..4 {
        value[index] = first[index] + (second[index] - first[index]) * amount;
    }
    let norm = value.iter().map(|value| value * value).sum::<f64>().sqrt();
    if !norm.is_finite() || norm <= f64::EPSILON {
        return None;
    }
    for component in &mut value {
        *component /= norm;
    }
    Some(value)
}

pub fn float_control_points(
    spline_data: &nif_core_native::model::NifBlock,
) -> Result<Vec<f64>, ChannelDecodeError> {
    let Some(NifValue::Array(values)) = spline_data.get_field("Float Control Points") else {
        return Err(ChannelDecodeError::InvalidFloatControlPointArray);
    };
    values
        .iter()
        .map(|value| match value {
            NifValue::Float(value) if value.is_finite() => Some(*value),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(ChannelDecodeError::InvalidFloatControlPointArray)
}

pub fn read_float_spline_vector_channel(
    interp: &nif_core_native::model::NifBlock,
    float_points: &[f64],
    sampling: &CompactSplineSampling,
    num_control_points: usize,
    channel: &'static str,
    handle_field: &'static str,
    dimensions: usize,
) -> Result<Vec<AnimationKeyframe>, ChannelDecodeError> {
    let handle = interp
        .u32_field(handle_field)
        .unwrap_or(COMPACT_SPLINE_INVALID_HANDLE);
    if handle == COMPACT_SPLINE_INVALID_HANDLE {
        return Ok(Vec::new());
    }
    let required = num_control_points * dimensions;
    let end = (handle as usize)
        .checked_add(required)
        .filter(|end| *end <= float_points.len())
        .ok_or(CompactSplineError::ControlPointRange {
            channel,
            handle: handle as usize,
            required,
            available: float_points.len(),
        })?;
    let control = &float_points[handle as usize..end];
    if !control.iter().all(|value| value.is_finite()) {
        return Err(CompactSplineError::NonFiniteSample { channel, sample: 0 }.into());
    }
    let samples = sampling
        .weights
        .iter()
        .enumerate()
        .map(|(sample_index, (first, weights))| {
            let mut value = vec![0.0; dimensions];
            for (control_index, weight) in (*first..).zip(weights.iter().copied()) {
                for component in 0..dimensions {
                    value[component] += weight * control[control_index * dimensions + component];
                }
            }
            if value.iter().all(|value| value.is_finite()) {
                Ok(value)
            } else {
                Err(CompactSplineError::NonFiniteSample {
                    channel,
                    sample: sample_index,
                })
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(sampling
        .times
        .iter()
        .copied()
        .zip(samples)
        .map(|(time, value)| linear_keyframe(time, value))
        .collect())
}

pub fn read_compact_spline_float_channel(
    nif: &NifFile,
    interp: &nif_core_native::model::NifBlock,
    target_name: &str,
    controller_type: &str,
    property_type: &str,
    controller_id: &str,
) -> Result<FloatChannel, ChannelDecodeError> {
    let keyframes = read_compact_spline_value(
        nif,
        interp,
        "float",
        "Handle",
        "Float Offset",
        "Float Half Range",
        1,
    )?;
    let keyframes = if keyframes.is_empty() {
        let value = interp
            .f64_field("Value")
            .filter(|value| valid_compact_float(*value))
            .ok_or(ChannelDecodeError::InvalidBaseValue { channel: "float" })?;
        vec![linear_keyframe(
            interp.f64_field("Start Time").unwrap_or(0.0),
            vec![value],
        )]
    } else {
        keyframes
    };
    Ok(FloatChannel {
        slot_name: canonical_float_slot_name(
            target_name,
            property_type,
            controller_type,
            controller_id,
            None,
        ),
        target_name: target_name.to_string(),
        keyframes,
    })
}

pub fn read_compact_spline_point3_channels(
    nif: &NifFile,
    interp: &nif_core_native::model::NifBlock,
    target_name: &str,
    controller_type: &str,
    property_type: &str,
    controller_id: &str,
) -> Result<Vec<FloatChannel>, ChannelDecodeError> {
    let mut vector_keys = read_compact_spline_value(
        nif,
        interp,
        "point3",
        "Handle",
        "Position Offset",
        "Position Half Range",
        3,
    )?;
    if vector_keys.is_empty() {
        let value = interp
            .struct_field("Value")
            .map(|value| {
                vec![
                    value.f64_or("x", f64::NAN),
                    value.f64_or("y", f64::NAN),
                    value.f64_or("z", f64::NAN),
                ]
            })
            .filter(|value| value.iter().all(|value| valid_compact_float(*value)))
            .ok_or(ChannelDecodeError::InvalidBaseValue { channel: "point3" })?;
        vector_keys.push(linear_keyframe(
            interp.f64_field("Start Time").unwrap_or(0.0),
            value,
        ));
    }
    split_point3_float_channels(
        &vector_keys,
        target_name,
        controller_type,
        property_type,
        controller_id,
    )
}

pub fn read_point3_channels(
    nif: &NifFile,
    interp: &nif_core_native::model::NifBlock,
    target_name: &str,
    controller_type: &str,
    property_type: &str,
    controller_id: &str,
) -> Result<Vec<FloatChannel>, ChannelDecodeError> {
    let vector_keys = if let Some(data_ref) = interp.block_ref_field("Data") {
        let data = nif
            .blocks
            .get(data_ref)
            .ok_or(ChannelDecodeError::InvalidReference {
                name: "Data",
                index: data_ref,
            })?;
        if data.type_name != "NiPosData" {
            return Err(ChannelDecodeError::WrongBlockType {
                name: "Data",
                index: data_ref,
                actual: data.type_name.clone(),
                expected: "NiPosData",
            });
        }
        let group = data
            .struct_field("Data")
            .ok_or(ChannelDecodeError::InvalidKeyData { channel: "point3" })?;
        let interpolation = interpolation_from_key_type(group.u32_or("Interpolation", 1));
        let keys = group.array_of_structs("Keys");
        if keys.is_empty() {
            return Err(ChannelDecodeError::InvalidKeyData { channel: "point3" });
        }
        keys.into_iter()
            .map(|key| {
                let value = key
                    .struct_field("Value")
                    .map(|value| {
                        vec![
                            value.f64_or("x", f64::NAN),
                            value.f64_or("y", f64::NAN),
                            value.f64_or("z", f64::NAN),
                        ]
                    })
                    .filter(|value| value.iter().all(|value| value.is_finite()))
                    .ok_or(ChannelDecodeError::InvalidKeyData { channel: "point3" })?;
                Ok(AnimationKeyframe {
                    time: key.f64_or("Time", 0.0),
                    value,
                    interpolation,
                })
            })
            .collect::<Result<Vec<_>, ChannelDecodeError>>()?
    } else {
        let value = interp
            .struct_field("Value")
            .map(|value| {
                vec![
                    value.f64_or("x", f64::NAN),
                    value.f64_or("y", f64::NAN),
                    value.f64_or("z", f64::NAN),
                ]
            })
            .filter(|value| value.iter().all(|value| valid_compact_float(*value)))
            .ok_or(ChannelDecodeError::InvalidBaseValue { channel: "point3" })?;
        vec![linear_keyframe(0.0, value)]
    };
    split_point3_float_channels(
        &vector_keys,
        target_name,
        controller_type,
        property_type,
        controller_id,
    )
}

pub fn split_point3_float_channels(
    vector_keys: &[AnimationKeyframe],
    target_name: &str,
    controller_type: &str,
    property_type: &str,
    controller_id: &str,
) -> Result<Vec<FloatChannel>, ChannelDecodeError> {
    ["x", "y", "z"]
        .into_iter()
        .enumerate()
        .map(|(component_index, component)| {
            let keyframes = vector_keys
                .iter()
                .map(|key| {
                    let value = *key
                        .value
                        .get(component_index)
                        .ok_or(ChannelDecodeError::NonScalarValue { channel: "point3" })?;
                    Ok(AnimationKeyframe {
                        value: vec![value],
                        ..key.clone()
                    })
                })
                .collect::<Result<Vec<_>, ChannelDecodeError>>()?;
            Ok(FloatChannel {
                slot_name: canonical_float_slot_name(
                    target_name,
                    property_type,
                    controller_type,
                    controller_id,
                    Some(component),
                ),
                target_name: target_name.to_string(),
                keyframes,
            })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn read_compact_spline_value(
    nif: &NifFile,
    interp: &nif_core_native::model::NifBlock,
    channel: &'static str,
    handle_field: &'static str,
    offset_field: &'static str,
    half_range_field: &'static str,
    dimensions: usize,
) -> Result<Vec<AnimationKeyframe>, ChannelDecodeError> {
    let handle = interp
        .u32_field(handle_field)
        .unwrap_or(COMPACT_SPLINE_INVALID_HANDLE);
    if handle == COMPACT_SPLINE_INVALID_HANDLE {
        return Ok(Vec::new());
    }
    let spline_ref = interp
        .block_ref_field("Spline Data")
        .ok_or(ChannelDecodeError::MissingField("Spline Data"))?;
    let spline_data = compact_spline_block(nif, spline_ref, "Spline Data", "NiBSplineData")?;
    let basis_ref = interp
        .block_ref_field("Basis Data")
        .ok_or(ChannelDecodeError::MissingField("Basis Data"))?;
    let basis_data = compact_spline_block(nif, basis_ref, "Basis Data", "NiBSplineBasisData")?;
    let num_control_points = basis_data
        .u32_field("Num Control Points")
        .ok_or(ChannelDecodeError::MissingField("Num Control Points"))?
        as usize;
    let start = interp
        .f64_field("Start Time")
        .ok_or(ChannelDecodeError::MissingField("Start Time"))?;
    let stop = interp
        .f64_field("Stop Time")
        .ok_or(ChannelDecodeError::MissingField("Stop Time"))?;
    let sampling = CompactSplineSampling::new(num_control_points, start, stop)?;
    let compact_points = compact_control_points(spline_data)?;
    read_compact_vector_channel(
        interp,
        &compact_points,
        &sampling,
        num_control_points,
        channel,
        handle_field,
        offset_field,
        half_range_field,
        dimensions,
    )
    .map_err(ChannelDecodeError::from)
}

pub fn compact_spline_block<'a>(
    nif: &'a NifFile,
    index: usize,
    name: &'static str,
    expected: &'static str,
) -> Result<&'a nif_core_native::model::NifBlock, CompactSplineError> {
    let block = nif
        .blocks
        .get(index)
        .ok_or(CompactSplineError::InvalidReference { name, index })?;
    if block.type_name != expected {
        return Err(CompactSplineError::WrongBlockType {
            name,
            index,
            actual: block.type_name.clone(),
            expected,
        });
    }
    Ok(block)
}

pub fn compact_control_points(
    spline_data: &nif_core_native::model::NifBlock,
) -> Result<Vec<i16>, CompactSplineError> {
    let Some(NifValue::Array(values)) = spline_data.get_field("Compact Control Points") else {
        return Err(CompactSplineError::InvalidControlPointArray);
    };
    values
        .iter()
        .map(|value| match value {
            NifValue::Int(value) => i16::try_from(*value).ok(),
            NifValue::UInt(value) => i16::try_from(*value).ok(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(CompactSplineError::InvalidControlPointArray)
}

#[allow(clippy::too_many_arguments)]
pub fn read_compact_vector_channel(
    interp: &nif_core_native::model::NifBlock,
    compact_points: &[i16],
    sampling: &CompactSplineSampling,
    num_control_points: usize,
    channel: &'static str,
    handle_field: &'static str,
    offset_field: &'static str,
    half_range_field: &'static str,
    dimensions: usize,
) -> Result<Vec<AnimationKeyframe>, CompactSplineError> {
    let handle = interp
        .u32_field(handle_field)
        .unwrap_or(COMPACT_SPLINE_INVALID_HANDLE);
    if handle == COMPACT_SPLINE_INVALID_HANDLE {
        return Ok(Vec::new());
    }
    let offset = interp
        .f64_field(offset_field)
        .ok_or(CompactSplineError::MissingField(offset_field))?;
    let half_range = interp
        .f64_field(half_range_field)
        .ok_or(CompactSplineError::MissingField(half_range_field))?;
    if !valid_compact_float(offset) || !valid_compact_float(half_range) {
        return Err(CompactSplineError::InvalidCompression {
            channel,
            offset,
            half_range,
        });
    }

    let samples = evaluate_compact_channel(
        compact_points,
        handle as usize,
        num_control_points,
        dimensions,
        offset,
        half_range,
        sampling,
        channel,
    )?;
    Ok(sampling
        .times
        .iter()
        .copied()
        .zip(samples)
        .map(|(time, value)| linear_keyframe(time, value))
        .collect())
}

pub fn read_compact_rotation_channel(
    interp: &nif_core_native::model::NifBlock,
    compact_points: &[i16],
    sampling: &CompactSplineSampling,
    num_control_points: usize,
) -> Result<Vec<AnimationKeyframe>, CompactSplineError> {
    let mut keys = read_compact_vector_channel(
        interp,
        compact_points,
        sampling,
        num_control_points,
        "rotation",
        "Rotation Handle",
        "Rotation Offset",
        "Rotation Half Range",
        4,
    )?;
    for (sample, key) in keys.iter_mut().enumerate() {
        let normalized = normalize_quaternion_wxyz(&key.value)
            .ok_or(CompactSplineError::DegenerateQuaternion(sample))?;
        key.value = vec![normalized[1], normalized[2], normalized[3], normalized[0]];
    }
    Ok(keys)
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_compact_channel(
    compact_points: &[i16],
    handle: usize,
    num_control_points: usize,
    dimensions: usize,
    offset: f64,
    half_range: f64,
    sampling: &CompactSplineSampling,
    channel: &'static str,
) -> Result<Vec<Vec<f64>>, CompactSplineError> {
    let required = num_control_points * dimensions;
    let end = handle
        .checked_add(required)
        .filter(|end| *end <= compact_points.len())
        .ok_or(CompactSplineError::ControlPointRange {
            channel,
            handle,
            required,
            available: compact_points.len(),
        })?;
    let control = &compact_points[handle..end];

    sampling
        .weights
        .iter()
        .enumerate()
        .map(|(sample_index, (first, weights))| {
            let mut value = vec![0.0; dimensions];
            for (control_index, weight) in (*first..).zip(weights.iter().copied()) {
                for component in 0..dimensions {
                    value[component] += weight
                        * decompress_compact(
                            control[control_index * dimensions + component],
                            offset,
                            half_range,
                        );
                }
            }
            if value.iter().all(|component| component.is_finite()) {
                Ok(value)
            } else {
                Err(CompactSplineError::NonFiniteSample {
                    channel,
                    sample: sample_index,
                })
            }
        })
        .collect()
}

pub fn decompress_compact(value: i16, offset: f64, half_range: f64) -> f64 {
    offset + value as f64 * half_range / COMPACT_SPLINE_SHORT_MAX
}

pub fn open_uniform_bspline_weights(num_control_points: usize, parameter: f64) -> (usize, [f64; COMPACT_SPLINE_DEGREE + 1]) {
    const ORDER: usize = COMPACT_SPLINE_DEGREE + 1;
    let endpoint = (num_control_points - COMPACT_SPLINE_DEGREE) as f64;
    let mut basis = [0.0; ORDER + 1];
    if parameter >= endpoint {
        return (num_control_points - ORDER, std::array::from_fn(|index| if index == ORDER - 1 { 1.0 } else { 0.0 }));
    }
    let knot = |index: usize| match index {
        index if index < ORDER => 0.0,
        index if index < num_control_points => (index - COMPACT_SPLINE_DEGREE) as f64,
        _ => endpoint,
    };
    let first = parameter as usize;
    basis[ORDER - 1] = 1.0;
    for current_order in 2..=ORDER {
        let mut next = [0.0; ORDER + 1];
        for offset in 0..ORDER {
            let index = first + offset;
            let left_denominator = knot(index + current_order - 1) - knot(index);
            let right_denominator = knot(index + current_order) - knot(index + 1);
            if left_denominator != 0.0 {
                next[offset] += (parameter - knot(index)) / left_denominator * basis[offset];
            }
            if right_denominator != 0.0 {
                next[offset] += (knot(index + current_order) - parameter) / right_denominator * basis[offset + 1];
            }
        }
        basis = next;
    }
    (first, std::array::from_fn(|index| basis[index]))
}

pub fn compact_base_translation(interp: &nif_core_native::model::NifBlock) -> Option<Vec<f64>> {
    let translation = interp
        .struct_field("Transform")?
        .struct_field("Translation")?;
    let value = vec![
        translation.f64_or("x", f64::NAN),
        translation.f64_or("y", f64::NAN),
        translation.f64_or("z", f64::NAN),
    ];
    value
        .iter()
        .all(|value| valid_compact_float(*value))
        .then_some(value)
}

pub fn compact_base_rotation(interp: &nif_core_native::model::NifBlock) -> Option<Vec<f64>> {
    let rotation = interp.struct_field("Transform")?.struct_field("Rotation")?;
    let wxyz = vec![
        rotation.f64_or("w", f64::NAN),
        rotation.f64_or("x", f64::NAN),
        rotation.f64_or("y", f64::NAN),
        rotation.f64_or("z", f64::NAN),
    ];
    if !wxyz.iter().all(|value| valid_compact_float(*value)) {
        return None;
    }
    let normalized = normalize_quaternion_wxyz(&wxyz)?;
    Some(vec![
        normalized[1],
        normalized[2],
        normalized[3],
        normalized[0],
    ])
}

pub fn compact_base_scale(interp: &nif_core_native::model::NifBlock) -> Option<f64> {
    let value = interp.struct_field("Transform")?.f64_opt("Scale")?;
    valid_compact_float(value).then_some(value)
}

pub fn valid_compact_float(value: f64) -> bool {
    value.is_finite() && value.abs() < f32::MAX as f64
}

pub fn normalize_quaternion_wxyz(value: &[f64]) -> Option<[f64; 4]> {
    let &[w, x, y, z, ..] = value else {
        return None;
    };
    let norm = (w * w + x * x + y * y + z * z).sqrt();
    if !norm.is_finite() || norm <= f64::EPSILON {
        return None;
    }
    Some([w / norm, x / norm, y / norm, z / norm])
}

pub fn linear_keyframe(time: f64, value: Vec<f64>) -> AnimationKeyframe {
    AnimationKeyframe {
        time,
        value,
        interpolation: Interpolation::Linear,
    }
}

pub fn read_transform_channel(
    nif: &NifFile,
    interp: &nif_core_native::model::NifBlock,
    bone_name: &str,
    warnings: &mut Vec<String>,
) -> Result<BoneChannel, ChannelDecodeError> {
    let start = interp.f64_field("Start Time").unwrap_or(0.0);
    let mut channel = BoneChannel {
        bone_name: bone_name.to_string(),
        rotations: compact_base_rotation(interp)
            .map(|value| vec![linear_keyframe(start, value)])
            .unwrap_or_default(),
        translations: compact_base_translation(interp)
            .map(|value| vec![linear_keyframe(start, value)])
            .unwrap_or_default(),
        scales: compact_base_scale(interp)
            .map(|value| vec![linear_keyframe(start, vec![value])])
            .unwrap_or_default(),
    };

    let data_ref = match interp.block_ref_field("Data") {
        Some(r) => r,
        None => {
            if channel.rotations.is_empty()
                && channel.translations.is_empty()
                && channel.scales.is_empty()
            {
                return Err(ChannelDecodeError::InvalidBaseValue {
                    channel: "transform",
                });
            }
            return Ok(channel);
        }
    };

    let data = match nif.blocks.get(data_ref) {
        Some(b) if b.type_name == "NiTransformData" => b,
        Some(b) => {
            return Err(ChannelDecodeError::WrongBlockType {
                name: "Data",
                index: data_ref,
                actual: b.type_name.clone(),
                expected: "NiTransformData",
            });
        }
        None => {
            return Err(ChannelDecodeError::InvalidReference {
                name: "Data",
                index: data_ref,
            });
        }
    };

    let rotations = read_rotation_keys(data, bone_name, warnings);
    if !rotations.is_empty() {
        channel.rotations = rotations;
    }
    let translations = read_translation_keys(data);
    if !translations.is_empty() {
        channel.translations = translations;
    }
    let scales = read_scale_keys(data);
    if !scales.is_empty() {
        channel.scales = scales;
    }
    if channel.rotations.is_empty() && channel.translations.is_empty() && channel.scales.is_empty()
    {
        return Err(ChannelDecodeError::InvalidKeyData {
            channel: "transform",
        });
    }
    Ok(channel)
}

pub fn read_rotation_keys(
    data: &nif_core_native::model::NifBlock,
    bone_name: &str,
    warnings: &mut Vec<String>,
) -> Vec<AnimationKeyframe> {
    let rot_type = data.u32_field("Rotation Type").unwrap_or(0);
    let num_keys = data.u32_field("Num Rotation Keys").unwrap_or(0);

    if num_keys == 0 && rot_type != 4 {
        return Vec::new();
    }

    if rot_type == 4 {
        return read_xyz_rotation_keys(data, bone_name, warnings);
    }

    let interp = match rot_type {
        2 => Interpolation::Quadratic,
        3 => Interpolation::Tbc,
        _ => Interpolation::Linear,
    };

    let mut keyframes = Vec::new();
    for qk in data.array_of_structs("Quaternion Keys") {
        let time = qk.f64_or("Time", 0.0);
        let val = qk.struct_field("Value");
        let w = val.as_ref().map_or(1.0, |v| v.f64_or("w", 1.0));
        let x = val.as_ref().map_or(0.0, |v| v.f64_or("x", 0.0));
        let y = val.as_ref().map_or(0.0, |v| v.f64_or("y", 0.0));
        let z = val.as_ref().map_or(0.0, |v| v.f64_or("z", 0.0));
        keyframes.push(AnimationKeyframe {
            time,
            value: vec![x, y, z, w],
            interpolation: interp,
        });
    }
    keyframes
}

pub fn read_xyz_rotation_keys(
    data: &nif_core_native::model::NifBlock,
    bone_name: &str,
    warnings: &mut Vec<String>,
) -> Vec<AnimationKeyframe> {
    let xyz_entries = data.array_of_structs("XYZ Rotations");
    if xyz_entries.len() < 3 {
        warnings.push(format!("Missing XYZ Rotations data for '{bone_name}'"));
        return Vec::new();
    }

    let mut axis_keys: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut all_times: Vec<f64> = Vec::new();

    for axis in xyz_entries.iter().take(3) {
        let pairs: Vec<(f64, f64)> = axis
            .array_of_structs("Keys")
            .iter()
            .map(|k| (k.f64_or("Time", 0.0), k.f64_or("Value", 0.0)))
            .collect();
        for (t, _) in &pairs {
            if !all_times.iter().any(|x| (x - t).abs() < 1e-12) {
                all_times.push(*t);
            }
        }
        axis_keys.push(pairs);
    }

    all_times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    all_times
        .iter()
        .map(|&t| {
            let rx = sample_at_time(&axis_keys[0], t);
            let ry = sample_at_time(&axis_keys[1], t);
            let rz = sample_at_time(&axis_keys[2], t);
            let (qx, qy, qz, qw) = euler_to_quat(rx, ry, rz);
            AnimationKeyframe {
                time: t,
                value: vec![qx, qy, qz, qw],
                interpolation: Interpolation::Linear,
            }
        })
        .collect()
}

pub fn read_translation_keys(data: &nif_core_native::model::NifBlock) -> Vec<AnimationKeyframe> {
    let trans = match data.struct_field("Translations") {
        Some(t) => t,
        None => return Vec::new(),
    };
    if trans.u32_or("Num Keys", 0) == 0 {
        return Vec::new();
    }
    let interp_val = trans.u32_or("Interpolation", 1);
    let interp = match interp_val {
        2 => Interpolation::Quadratic,
        3 => Interpolation::Tbc,
        _ => Interpolation::Linear,
    };

    trans
        .array_of_structs("Keys")
        .iter()
        .map(|k| {
            let time = k.f64_or("Time", 0.0);
            let val = k.struct_field("Value");
            let x = val.as_ref().map_or(0.0, |v| v.f64_or("x", 0.0));
            let y = val.as_ref().map_or(0.0, |v| v.f64_or("y", 0.0));
            let z = val.as_ref().map_or(0.0, |v| v.f64_or("z", 0.0));
            AnimationKeyframe {
                time,
                value: vec![x, y, z],
                interpolation: interp,
            }
        })
        .collect()
}

pub fn read_scale_keys(data: &nif_core_native::model::NifBlock) -> Vec<AnimationKeyframe> {
    let scales = match data.struct_field("Scales") {
        Some(s) => s,
        None => return Vec::new(),
    };
    if scales.u32_or("Num Keys", 0) == 0 {
        return Vec::new();
    }
    let keys = scales.array_of_structs("Keys");
    let interp = if keys.first().map_or(false, |k| k.has_field("Forward")) {
        Interpolation::Quadratic
    } else if keys.first().map_or(false, |k| k.has_field("TBC")) {
        Interpolation::Tbc
    } else {
        Interpolation::Linear
    };

    keys.iter()
        .map(|k| {
            let time = k.f64_or("Time", 0.0);
            let val = k.f64_or("Value", 1.0);
            AnimationKeyframe {
                time,
                value: vec![val],
                interpolation: interp,
            }
        })
        .collect()
}

pub fn read_float_channel(
    nif: &NifFile,
    interp: &nif_core_native::model::NifBlock,
    target_name: &str,
    controller_type: &str,
    property_type: &str,
    controller_id: &str,
) -> Result<FloatChannel, ChannelDecodeError> {
    let is_bool = matches!(
        interp.type_name.as_str(),
        "NiBoolInterpolator" | "NiBoolTimelineInterpolator"
    );
    let keyframes = if let Some(data_ref) = interp.block_ref_field("Data") {
        let data = nif
            .blocks
            .get(data_ref)
            .ok_or(ChannelDecodeError::InvalidReference {
                name: "Data",
                index: data_ref,
            })?;
        let expected = if is_bool { "NiBoolData" } else { "NiFloatData" };
        if data.type_name != expected {
            return Err(ChannelDecodeError::WrongBlockType {
                name: "Data",
                index: data_ref,
                actual: data.type_name.clone(),
                expected,
            });
        }
        let group = data
            .struct_field("Data")
            .ok_or(ChannelDecodeError::InvalidKeyData { channel: "scalar" })?;
        let interpolation = if is_bool {
            Interpolation::Constant
        } else {
            interpolation_from_key_type(group.u32_or("Interpolation", 1))
        };
        let keys = group.array_of_structs("Keys");
        if keys.is_empty() {
            return Err(ChannelDecodeError::InvalidKeyData { channel: "scalar" });
        }
        keys.into_iter()
            .map(|key| {
                let value = key
                    .f64_opt("Value")
                    .ok_or(ChannelDecodeError::InvalidKeyData { channel: "scalar" })?;
                if !value.is_finite() {
                    return Err(ChannelDecodeError::InvalidKeyData { channel: "scalar" });
                }
                Ok(linear_or_tangent_keyframe(&key, interpolation, vec![value]))
            })
            .collect::<Result<Vec<_>, ChannelDecodeError>>()?
    } else {
        let value = interp
            .f64_field("Value")
            .filter(|value| value.is_finite() && (!is_bool || *value <= 1.0))
            .ok_or(ChannelDecodeError::InvalidBaseValue { channel: "scalar" })?;
        vec![linear_keyframe(
            interp.f64_field("Start Time").unwrap_or(0.0),
            vec![value],
        )]
    };

    let prop = if property_type.is_empty() {
        if controller_type.contains("Visibility") {
            "visibility"
        } else if controller_type.contains("Alpha") {
            "alpha"
        } else {
            "float"
        }
    } else {
        property_type
    };

    Ok(FloatChannel {
        slot_name: canonical_float_slot_name(
            target_name,
            prop,
            controller_type,
            controller_id,
            None,
        ),
        target_name: target_name.to_string(),
        keyframes,
    })
}

pub fn interpolation_from_key_type(value: u32) -> Interpolation {
    match value {
        2 => Interpolation::Quadratic,
        3 => Interpolation::Tbc,
        5 => Interpolation::Constant,
        _ => Interpolation::Linear,
    }
}

pub fn linear_or_tangent_keyframe(
    key: &KfEntry,
    interpolation: Interpolation,
    value: Vec<f64>,
) -> AnimationKeyframe {
    AnimationKeyframe {
        time: key.f64_or("Time", 0.0),
        value,
        interpolation,
    }
}

pub fn canonical_float_slot_name(
    target_name: &str,
    property_type: &str,
    controller_type: &str,
    controller_id: &str,
    component: Option<&str>,
) -> String {
    serde_json::to_string(&[target_name, property_type, controller_type, controller_id, component.unwrap_or("")])
        .expect("string array serialization is infallible")
}

pub fn qualify_float_slot(channel: &mut FloatChannel, interpolator_id: &str) {
    channel
        .slot_name
        .push_str(&format!("|interpolator:{}:{interpolator_id}", interpolator_id.len()));
}

pub fn sample_at_time(pairs: &[(f64, f64)], t: f64) -> f64 {
    if pairs.is_empty() {
        return 0.0;
    }
    if pairs.len() == 1 || t <= pairs[0].0 {
        return pairs[0].1;
    }
    if t >= pairs[pairs.len() - 1].0 {
        return pairs[pairs.len() - 1].1;
    }
    for i in 0..pairs.len() - 1 {
        let (t0, v0) = pairs[i];
        let (t1, v1) = pairs[i + 1];
        if t0 <= t && t <= t1 {
            if (t1 - t0).abs() < 1e-9 {
                return v0;
            }
            return v0 + (t - t0) / (t1 - t0) * (v1 - v0);
        }
    }
    pairs[pairs.len() - 1].1
}

pub fn euler_to_quat(rx: f64, ry: f64, rz: f64) -> (f64, f64, f64, f64) {
    let (cx, sx) = ((rx / 2.0).cos(), (rx / 2.0).sin());
    let (cy, sy) = ((ry / 2.0).cos(), (ry / 2.0).sin());
    let (cz, sz) = ((rz / 2.0).cos(), (rz / 2.0).sin());
    let w = cx * cy * cz + sx * sy * sz;
    let x = sx * cy * cz - cx * sy * sz;
    let y = cx * sy * cz + sx * cy * sz;
    let z = cx * cy * sz - sx * sy * cz;
    (x, y, z, w)
}

pub fn keys_sorted(keys: &[AnimationKeyframe]) -> bool {
    keys.windows(2).all(|pair| pair[0].time <= pair[1].time)
}

/// `keys_sorted` for each key list of a channel. Checked once per clip, outside the per-frame loop; it stays true
/// while only key values change.
#[derive(Debug, Clone, Copy, Default)]
pub struct SortedKeys {
    pub translations: bool,
    pub rotations: bool,
    pub scales: bool,
}

impl SortedKeys {
    pub fn of(channel: &BoneChannel) -> Self {
        Self {
            translations: keys_sorted(&channel.translations),
            rotations: keys_sorted(&channel.rotations),
            scales: keys_sorted(&channel.scales),
        }
    }
}

/// The keys a sample at `t` is taken from. In a `sorted` list (`keys_sorted`) every pair before the last key earlier
/// than `t` ends before `t`, so the samplers return the same from this tail as from the whole list, and sampling a clip
/// costs frames x log(keys) instead of frames x keys. An unsorted list comes back whole.
pub fn keys_from(keys: &[AnimationKeyframe], t: f64, sorted: bool) -> &[AnimationKeyframe] {
    if !sorted {
        return keys;
    }
    &keys[keys.partition_point(|key| key.time < t).saturating_sub(1)..]
}

pub fn interp_keyframes(keys: &[AnimationKeyframe], t: f64) -> Vec<f64> {
    if keys.is_empty() {
        return Vec::new();
    }
    if keys.len() == 1 || t <= keys[0].time {
        return keys[0].value.clone();
    }
    if t >= keys[keys.len() - 1].time {
        return keys[keys.len() - 1].value.clone();
    }
    for i in 0..keys.len() - 1 {
        let (t0, t1) = (keys[i].time, keys[i + 1].time);
        if t0 <= t && t <= t1 {
            if keys[i].interpolation == Interpolation::Constant {
                if t < t1 {
                    return keys[i].value.clone();
                }
                continue;
            }
            if (t1 - t0).abs() < 1e-9 {
                return keys[i].value.clone();
            }
            let frac = (t - t0) / (t1 - t0);
            return keys[i]
                .value
                .iter()
                .zip(keys[i + 1].value.iter())
                .map(|(a, b)| a + frac * (b - a))
                .collect();
        }
    }
    keys[keys.len() - 1].value.clone()
}

pub fn sample_translation(keys: &[AnimationKeyframe], t: f64) -> (f64, f64, f64) {
    let v = interp_keyframes(keys, t);
    match v.as_slice() {
        [x, y, z, ..] => (*x, *y, *z),
        [x, y] => (*x, *y, 0.0),
        [x] => (*x, 0.0, 0.0),
        _ => (0.0, 0.0, 0.0),
    }
}

pub fn sample_rotation(keys: &[AnimationKeyframe], t: f64) -> (f64, f64, f64, f64) {
    let normalize = |value: &[f64]| {
        let [x, y, z, w, ..] = value else {
            return (0.0, 0.0, 0.0, 1.0);
        };
        let norm = (x * x + y * y + z * z + w * w).sqrt();
        if !norm.is_finite() || norm <= f64::EPSILON {
            (0.0, 0.0, 0.0, 1.0)
        } else {
            (x / norm, y / norm, z / norm, w / norm)
        }
    };
    if keys.is_empty() {
        return (0.0, 0.0, 0.0, 1.0);
    }
    if keys.len() == 1 || t <= keys[0].time {
        return normalize(&keys[0].value);
    }
    if t >= keys[keys.len() - 1].time {
        return normalize(&keys[keys.len() - 1].value);
    }
    for pair in keys.windows(2) {
        let (first, second) = (&pair[0], &pair[1]);
        if first.time <= t && t <= second.time {
            if (second.time - first.time).abs() < 1.0e-9 {
                return normalize(&first.value);
            }
            let first = normalize(&first.value);
            let mut second = normalize(&second.value);
            let dot =
                first.0 * second.0 + first.1 * second.1 + first.2 * second.2 + first.3 * second.3;
            if dot < 0.0 {
                second = (-second.0, -second.1, -second.2, -second.3);
            }
            let fraction = (t - pair[0].time) / (pair[1].time - pair[0].time);
            return normalize(&[
                first.0 + fraction * (second.0 - first.0),
                first.1 + fraction * (second.1 - first.1),
                first.2 + fraction * (second.2 - first.2),
                first.3 + fraction * (second.3 - first.3),
            ]);
        }
    }
    normalize(&keys[keys.len() - 1].value)
}

pub fn sample_scale_axes(keys: &[AnimationKeyframe], t: f64) -> [f64; 3] {
    let value = interp_keyframes(keys, t);
    match value.as_slice() {
        [x, y, z, ..] => [*x, *y, *z],
        [uniform] => [*uniform; 3],
        _ => [1.0; 3],
    }
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn target_sample_count(duration: f64, target_sample_rate_hz: f64) -> usize {
    if duration <= 0.0 {
        return 1;
    }
    ((duration * target_sample_rate_hz).round() as usize).max(1) + 1
}

#[derive(Debug)]
pub struct PlanarRootMotion {
    pub root_track_index: usize,
    pub root_bone_index: usize,
    pub samples: Vec<[f64; 4]>,
    pub has_yaw: bool,
    /// The root pitches or rolls: its pose keeps what is left once the extracted yaw is taken out.
    pub tilts: bool,
    pub start_rotation: (f64, f64, f64, f64),
}

pub struct Fo4AnimationClassLayout {
    pub root_level_container_signature: String,
    pub animation_container_signature: String,
    pub interleaved_animation_signature: String,
    pub animation_binding_signature: String,
    pub default_reference_frame_signature: String,
}

pub fn require_fo4_class_layout(
    registry: &mut havok_native::hkx::descriptors::DescriptorRegistry,
    class: &str,
    required_members: &[&str],
) -> Result<String, FnvKfConversionError> {
    let signature = registry
        .get(class)
        .map_err(|source| FnvKfConversionError::DescriptorLookup {
            class: class.to_string(),
            message: source.to_string(),
        })?
        .ok_or_else(|| FnvKfConversionError::MissingDescriptor {
            class: class.to_string(),
        })?
        .signature
        .clone();
    let members = registry.get_all_members(class).map_err(|source| {
        FnvKfConversionError::DescriptorLookup {
            class: class.to_string(),
            message: source.to_string(),
        }
    })?;
    for required_member in required_members {
        if !members.iter().any(|member| member.name == *required_member) {
            return Err(FnvKfConversionError::MissingDescriptorMember {
                class: class.to_string(),
                member: (*required_member).to_string(),
            });
        }
    }
    Ok(signature)
}

pub fn load_fo4_animation_class_layout() -> Result<Fo4AnimationClassLayout, FnvKfConversionError> {
    let mut registry =
        havok_native::hkx::descriptors::DescriptorRegistry::for_contents_version("hk_2014.1.0-r1");
    let root_level_container_signature =
        require_fo4_class_layout(&mut registry, "hkRootLevelContainer", &["namedVariants"])?;
    require_fo4_class_layout(
        &mut registry,
        "hkRootLevelContainerNamedVariant",
        &["name", "className", "variant"],
    )?;
    let animation_container_signature = require_fo4_class_layout(
        &mut registry,
        "hkaAnimationContainer",
        &[
            "skeletons",
            "animations",
            "bindings",
            "attachments",
            "skins",
        ],
    )?;
    let interleaved_animation_signature = require_fo4_class_layout(
        &mut registry,
        "hkaInterleavedUncompressedAnimation",
        &[
            "type",
            "duration",
            "numberOfTransformTracks",
            "numberOfFloatTracks",
            "extractedMotion",
            "annotationTracks",
            "transforms",
            "floats",
        ],
    )?;
    require_fo4_class_layout(
        &mut registry,
        "hkaAnnotationTrack",
        &["trackName", "annotations"],
    )?;
    require_fo4_class_layout(
        &mut registry,
        "hkaAnnotationTrackAnnotation",
        &["time", "text"],
    )?;
    let animation_binding_signature = require_fo4_class_layout(
        &mut registry,
        "hkaAnimationBinding",
        &[
            "originalSkeletonName",
            "animation",
            "transformTrackToBoneIndices",
            "floatTrackToFloatSlotIndices",
            "partitionIndices",
            "blendHint",
        ],
    )?;
    let default_reference_frame_signature = require_fo4_class_layout(
        &mut registry,
        "hkaDefaultAnimatedReferenceFrame",
        &["up", "forward", "duration", "referenceFrameSamples"],
    )?;
    Ok(Fo4AnimationClassLayout {
        root_level_container_signature,
        animation_container_signature,
        interleaved_animation_signature,
        animation_binding_signature,
        default_reference_frame_signature,
    })
}

pub fn extract_planar_root_motion(
    clip: &AnimationClip,
    declaration: &ClipDecl,
    sample_count: usize,
    extracted_motion_policy: FnvExtractedMotionPolicy,
) -> Result<Option<PlanarRootMotion>, FnvKfConversionError> {
    extract_planar_root_motion_from_mapping(
        clip,
        &declaration.binding.transform_track_to_bone_indices,
        sample_count,
        extracted_motion_policy,
    )
}

pub fn extract_planar_root_motion_from_mapping(
    clip: &AnimationClip,
    transform_track_to_bone_indices: &[usize],
    sample_count: usize,
    extracted_motion_policy: FnvExtractedMotionPolicy,
) -> Result<Option<PlanarRootMotion>, FnvKfConversionError> {
    if clip.accum_root.trim().is_empty() {
        return Ok(None);
    }
    let normalized_accum_root = normalize_fnv_bone_name(&clip.accum_root);
    let root_track_index = clip
        .channels
        .iter()
        .position(|channel| normalize_fnv_bone_name(&channel.bone_name) == normalized_accum_root);
    let Some(root_track_index) = root_track_index else {
        return match extracted_motion_policy {
            FnvExtractedMotionPolicy::RejectNonzero | FnvExtractedMotionPolicy::ExtractPlanarActorMotion => Ok(None),
            FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame => {
                Err(FnvKfConversionError::MissingAccumRootTrack {
                    name: clip.accum_root.clone(),
                })
            }
        };
    };
    let root_bone_index = transform_track_to_bone_indices[root_track_index];
    let root_channel = &clip.channels[root_track_index];
    let sorted = SortedKeys::of(root_channel);
    let start = sample_translation(&root_channel.translations, 0.0);
    let start_rotation = sample_rotation(&root_channel.rotations, 0.0);
    let mut samples = Vec::with_capacity(sample_count);
    let mut max_planar_delta = 0.0_f64;
    let mut max_vertical_delta = 0.0_f64;
    let mut max_pitch_delta = 0.0_f64;
    let mut max_roll_delta = 0.0_f64;
    let mut max_yaw_delta = 0.0_f64;
    let mut previous_yaw = 0.0_f64;
    for frame in 0..sample_count {
        let time = if sample_count > 1 {
            clip.duration * frame as f64 / (sample_count - 1) as f64
        } else {
            0.0
        };
        let translation = sample_translation(keys_from(&root_channel.translations, time, sorted.translations), time);
        let planar = [translation.0 - start.0, translation.1 - start.1];
        let rotation = sample_rotation(keys_from(&root_channel.rotations, time, sorted.rotations), time);
        let delta = quaternion_multiply(quaternion_conjugate(start_rotation), rotation);
        let (roll, pitch, mut yaw) = quaternion_to_euler(delta);
        while yaw - previous_yaw > std::f64::consts::PI {
            yaw -= std::f64::consts::TAU;
        }
        while yaw - previous_yaw < -std::f64::consts::PI {
            yaw += std::f64::consts::TAU;
        }
        previous_yaw = yaw;
        max_planar_delta = max_planar_delta.max(planar[0].hypot(planar[1]));
        max_vertical_delta = max_vertical_delta.max((translation.2 - start.2).abs());
        max_roll_delta = max_roll_delta.max(roll.abs());
        max_pitch_delta = max_pitch_delta.max(pitch.abs());
        max_yaw_delta = max_yaw_delta.max(yaw.abs());
        samples.push([planar[0], planar[1], 0.0, yaw]);
    }

    if max_vertical_delta > 1.0e-4 && extracted_motion_policy != FnvExtractedMotionPolicy::ExtractPlanarActorMotion {
        return Err(FnvKfConversionError::UnsupportedVerticalRootMotion {
            track: root_track_index,
            name: root_channel.bone_name.clone(),
            max_delta: max_vertical_delta,
        });
    }
    let has_yaw = max_yaw_delta > 1.0e-4;
    if max_planar_delta <= 1.0e-4 && !has_yaw {
        return Ok(None);
    }
    Ok(Some(PlanarRootMotion {
        root_track_index,
        root_bone_index,
        samples,
        has_yaw,
        tilts: max_pitch_delta > 1.0e-4 || max_roll_delta > 1.0e-4,
        start_rotation,
    }))
}

pub fn quaternion_conjugate(value: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    (-value.0, -value.1, -value.2, value.3)
}

pub fn quaternion_multiply(
    left: (f64, f64, f64, f64),
    right: (f64, f64, f64, f64),
) -> (f64, f64, f64, f64) {
    (
        left.3 * right.0 + left.0 * right.3 + left.1 * right.2 - left.2 * right.1,
        left.3 * right.1 - left.0 * right.2 + left.1 * right.3 + left.2 * right.0,
        left.3 * right.2 + left.0 * right.1 - left.1 * right.0 + left.2 * right.3,
        left.3 * right.3 - left.0 * right.0 - left.1 * right.1 - left.2 * right.2,
    )
}

pub fn quaternion_to_euler(value: (f64, f64, f64, f64)) -> (f64, f64, f64) {
    let (x, y, z, w) = value;
    let roll = (2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y));
    let pitch_term = (2.0 * (w * y - z * x)).clamp(-1.0, 1.0);
    let pitch = pitch_term.asin();
    let yaw = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z));
    (roll, pitch, yaw)
}

pub fn clip_to_havok_xml_with_float_tracks(
    clip: &AnimationClip,
    declaration: &ClipDecl,
    float_track_to_float_slot_indices: &[usize],
    original_skeleton_name: &str,
    target_sample_rate_hz: f64,
    extracted_motion_policy: FnvExtractedMotionPolicy,
) -> Result<(String, FnvClipMotion), FnvKfConversionError> {
    clip_xml(clip, declaration, float_track_to_float_slot_indices, original_skeleton_name, target_sample_rate_hz, extracted_motion_policy, None)
}

/// A clip's samples as the values its packfile stores: what each is once written to the clip's XML
/// with six decimals and read back.
#[derive(Default)]
pub struct ClipSamples {
    transforms: Vec<HkxValue>,
    floats: Vec<HkxValue>,
    reference_frame: Vec<HkxValue>,
}

/// [`clip_to_havok_xml_with_float_tracks`] with the samples kept out of the XML (most of its text).
/// [`pack_clip_xml`] packs the two into the file the whole XML packs into.
pub fn clip_to_havok_xml_and_samples(
    clip: &AnimationClip,
    declaration: &ClipDecl,
    float_track_to_float_slot_indices: &[usize],
    original_skeleton_name: &str,
    target_sample_rate_hz: f64,
    extracted_motion_policy: FnvExtractedMotionPolicy,
) -> Result<(String, ClipSamples, FnvClipMotion), FnvKfConversionError> {
    let mut samples = ClipSamples::default();
    let (xml, motion) = clip_xml(
        clip,
        declaration,
        float_track_to_float_slot_indices,
        original_skeleton_name,
        target_sample_rate_hz,
        extracted_motion_policy,
        Some(&mut samples),
    )?;
    Ok((xml, samples, motion))
}

/// The packfile `havok_xml_to_hkx` makes of a clip's whole XML, from the XML without its samples.
pub fn pack_clip_xml(xml: &str, samples: ClipSamples) -> Result<Vec<u8>, FnvKfConversionError> {
    let file = havok_native::hkx::tagxml::read_tagxml_string(xml).map_err(FnvKfConversionError::Pack)?;
    let mut arrays = [
        ("hkaInterleavedUncompressedAnimation", "transforms", samples.transforms),
        ("hkaInterleavedUncompressedAnimation", "floats", samples.floats),
        ("hkaDefaultAnimatedReferenceFrame", "referenceFrameSamples", samples.reference_frame),
    ];
    let mut objects = file.objects().to_vec();
    for object in &mut objects {
        for member in &mut object.members {
            for (class, name, values) in &mut arrays {
                if object.class_name == *class && member.name == *name {
                    member.value = HkxValue::Array(std::mem::take(values));
                }
            }
        }
    }
    let file = havok_native::hkx::HkxFile::from_tagxml(file.class_version(), file.contents_version(), objects);
    Ok(havok_native::hkx::write_hkx(&file, &mut havok_native::hkx::descriptors::DescriptorRegistry::new()))
}

/// `format!("{value:.6}").parse::<f32>()`, which is what the XML reader makes of a sample, without the text.
fn through_six_decimals(value: f64) -> f32 {
    let scaled = value * 1e6;
    // `scaled` is within half an ulp of the true product, so further than that from a rounding
    // boundary it rounds to the digits the text has. `digits / 1e6` is then the f64 nearest the
    // decimal, and an f64 that is not halfway between two f32 rounds to the f32 the decimal does.
    if scaled.abs() < 1e15 && ((scaled - scaled.trunc()).abs() - 0.5).abs() > scaled.abs() * 2.0 * f64::EPSILON {
        let digits = scaled.round();
        let decimal = digits / 1e6;
        if decimal.to_bits() & 0x1FFF_FFFF != 0x1000_0000 {
            // The text keeps the sign of a value that rounds to zero.
            return if digits == 0.0 && value.is_sign_negative() { -0.0 } else { decimal as f32 };
        }
    }
    format!("{value:.6}").parse().expect("a formatted float parses")
}

fn clip_xml(
    clip: &AnimationClip,
    declaration: &ClipDecl,
    float_track_to_float_slot_indices: &[usize],
    original_skeleton_name: &str,
    target_sample_rate_hz: f64,
    extracted_motion_policy: FnvExtractedMotionPolicy,
    mut samples: Option<&mut ClipSamples>,
) -> Result<(String, FnvClipMotion), FnvKfConversionError> {
    let six = through_six_decimals;
    let num_bones = clip.channels.len();
    let declared = declaration.binding.declared_transform_tracks;
    let mapped = declaration.binding.transform_track_to_bone_indices.len();
    if declared != num_bones || mapped != num_bones {
        return Err(FnvKfConversionError::InvalidBindingTrackCount {
            declared,
            mapped,
            channels: num_bones,
        });
    }
    if float_track_to_float_slot_indices.len() != clip.float_channels.len() {
        return Err(FnvKfConversionError::InvalidFloatBindingTrackCount {
            mapped: float_track_to_float_slot_indices.len(),
            channels: clip.float_channels.len(),
        });
    }
    if original_skeleton_name.trim().is_empty() {
        return Err(FnvKfConversionError::EmptyOriginalSkeletonName);
    }
    if !target_sample_rate_hz.is_finite() || target_sample_rate_hz <= 0.0 {
        return Err(FnvKfConversionError::InvalidTargetSampleRate(
            target_sample_rate_hz,
        ));
    }

    let duration = clip.duration.max(0.0);
    let num_frames = target_sample_count(duration, target_sample_rate_hz);
    let root_motion =
        extract_planar_root_motion(clip, declaration, num_frames, extracted_motion_policy)?;
    let class_layout = load_fo4_animation_class_layout()?;

    // Interleaved per frame: bone0@t0, bone1@t0, ..., bone0@t1, ...
    let sorted: Vec<SortedKeys> = clip.channels.iter().map(SortedKeys::of).collect();
    let mut transform_data = String::new();
    for frame in 0..num_frames {
        let t = if num_frames > 1 {
            duration * frame as f64 / (num_frames - 1) as f64
        } else {
            0.0
        };
        for (track_index, (ch, sorted)) in clip.channels.iter().zip(&sorted).enumerate() {
            let (mut tx, mut ty, mut tz) = sample_translation(keys_from(&ch.translations, t, sorted.translations), t);
            if clip.actor_accumulator_track == Some(track_index) {
                tx = 0.0;
                ty = 0.0;
                tz = 0.0;
            } else if root_motion
                .as_ref()
                .is_some_and(|motion| motion.root_track_index == track_index)
            {
                tx = 0.0;
                ty = 0.0;
            }
            let (qx, qy, qz, qw) = if let Some(motion) = root_motion
                .as_ref()
                .filter(|motion| motion.root_track_index == track_index && motion.has_yaw)
            {
                if motion.tilts {
                    let (sin, cos) = (motion.samples[frame][3] / 2.0).sin_cos();
                    quaternion_multiply((0.0, 0.0, -sin, cos), sample_rotation(keys_from(&ch.rotations, t, sorted.rotations), t))
                } else {
                    motion.start_rotation
                }
            } else {
                sample_rotation(keys_from(&ch.rotations, t, sorted.rotations), t)
            };
            let [sx, sy, sz] = sample_scale_axes(keys_from(&ch.scales, t, sorted.scales), t);
            if let Some(samples) = samples.as_deref_mut() {
                // The packfile pads the translation and the scale to four floats.
                samples.transforms.push(HkxValue::F32List(vec![
                    six(tx), six(ty), six(tz), 0.0, six(qx), six(qy), six(qz), six(qw), six(sx), six(sy), six(sz), 0.0,
                ]));
                continue;
            }
            transform_data.push_str(&format!(
                "\n                    ({tx:.6} {ty:.6} {tz:.6})\
                 ({qx:.6} {qy:.6} {qz:.6} {qw:.6})\
                 ({sx:.6} {sy:.6} {sz:.6})"
            ));
        }
    }
    let total_transforms = num_frames * num_bones;
    let num_float_tracks = clip.float_channels.len();
    let float_sorted: Vec<bool> = clip.float_channels.iter().map(|channel| keys_sorted(&channel.keyframes)).collect();
    let mut float_data = String::new();
    for frame in 0..num_frames {
        let time = if num_frames > 1 {
            duration * frame as f64 / (num_frames - 1) as f64
        } else {
            0.0
        };
        for (track, channel) in clip.float_channels.iter().enumerate() {
            let value = interp_keyframes(keys_from(&channel.keyframes, time, float_sorted[track]), time)
                .first()
                .copied()
                .filter(|value| value.is_finite())
                .ok_or(FnvKfConversionError::InvalidFloatSample { track, frame })?;
            if let Some(samples) = samples.as_deref_mut() {
                samples.floats.push(HkxValue::F32(six(value)));
                continue;
            }
            float_data.push_str(&format!("\n                    {value:.6}"));
        }
    }
    let total_float_samples = num_frames * num_float_tracks;

    // Events go on the first track only.
    let mut annotation_section = String::new();
    for (i, ch) in clip.channels.iter().enumerate() {
        let annot_content = if i == 0 && !clip.events.is_empty() {
            let count = clip.events.len();
            let mut rows = String::new();
            for ev in &clip.events {
                rows.push_str(&format!(
                    "\n                            <hkobject>\
                     \n                                <hkparam name=\"time\">{:.6}</hkparam>\
                     \n                                <hkparam name=\"text\">{}</hkparam>\
                     \n                            </hkobject>",
                    ev.time,
                    xml_escape(&ev.text)
                ));
            }
            format!(
                "\n                    <hkparam name=\"annotations\" numelements=\"{count}\">{rows}\n                    </hkparam>"
            )
        } else {
            "\n                    <hkparam name=\"annotations\" numelements=\"0\"></hkparam>"
                .to_string()
        };
        annotation_section.push_str(&format!(
            "\n                <hkobject>\
             \n                    <hkparam name=\"trackName\">{}</hkparam>{annot_content}\
             \n                </hkobject>",
            xml_escape(&ch.bone_name)
        ));
    }

    let bone_indices: String = declaration
        .binding
        .transform_track_to_bone_indices
        .iter()
        .map(|index| format!("\n                    {index}"))
        .collect();
    let float_slot_indices: String = float_track_to_float_slot_indices
        .iter()
        .map(|index| format!("\n                    {index}"))
        .collect();

    let (extracted_motion_ref, reference_frame_section, motion) = match root_motion {
        Some(root_motion) => {
            let end_sample = root_motion
                .samples
                .last()
                .copied()
                .unwrap_or([0.0, 0.0, 0.0, 0.0]);
            let end_displacement = [end_sample[0], end_sample[1]];
            let reference_frame_samples = match samples.as_deref_mut() {
                Some(samples) => {
                    samples.reference_frame = root_motion.samples.iter().map(|sample| HkxValue::F32List(sample.map(six).to_vec())).collect();
                    String::new()
                }
                None => root_motion
                    .samples
                    .iter()
                    .map(|sample| {
                        format!(
                            "\n                    ({:.6} {:.6} {:.6} {:.6})",
                            sample[0], sample[1], sample[2], sample[3]
                        )
                    })
                    .collect::<String>(),
            };
            let section = format!(
                r##"
        <hkobject name="#0005" class="hkaDefaultAnimatedReferenceFrame" signature="{reference_frame_signature}">
            <hkparam name="up">(0.000000 0.000000 1.000000 0.000000)</hkparam>
            <hkparam name="forward">(0.000000 1.000000 0.000000 0.000000)</hkparam>
            <hkparam name="duration">{duration:.6}</hkparam>
            <hkparam name="referenceFrameSamples" numelements="{num_frames}">{reference_frame_samples}
            </hkparam>
        </hkobject>"##,
                reference_frame_signature = class_layout.default_reference_frame_signature
            );
            (
                "#0005",
                section,
                if root_motion.has_yaw {
                    FnvClipMotion::ExtractedPlanarYaw {
                        root_track_index: root_motion.root_track_index,
                        root_bone_index: root_motion.root_bone_index,
                        sample_count: num_frames,
                        end_displacement,
                        end_yaw_radians: end_sample[3],
                    }
                } else {
                    FnvClipMotion::ExtractedPlanar {
                        root_track_index: root_motion.root_track_index,
                        root_bone_index: root_motion.root_bone_index,
                        sample_count: num_frames,
                        end_displacement,
                    }
                },
            )
        }
        None => ("#null", String::new(), FnvClipMotion::InPlace),
    };

    let xml = format!(
        r##"<?xml version="1.0" encoding="ascii"?>
<hkpackfile classversion="11" contentsversion="hk_2014.1.0-r1" toplevelobject="#0001">
    <hksection name="__data__">
        <hkobject name="#0001" class="hkRootLevelContainer" signature="{root_level_container_signature}">
            <hkparam name="namedVariants" numelements="1">
                <hkobject>
                    <hkparam name="name">Merged Animation Container</hkparam>
                    <hkparam name="className">hkaAnimationContainer</hkparam>
                    <hkparam name="variant">#0002</hkparam>
                </hkobject>
            </hkparam>
        </hkobject>
        <hkobject name="#0002" class="hkaAnimationContainer" signature="{animation_container_signature}">
            <hkparam name="skeletons" numelements="0"></hkparam>
            <hkparam name="animations" numelements="1">#0003</hkparam>
            <hkparam name="bindings" numelements="1">#0004</hkparam>
            <hkparam name="attachments" numelements="0"></hkparam>
            <hkparam name="skins" numelements="0"></hkparam>
        </hkobject>
        <hkobject name="#0003" class="hkaInterleavedUncompressedAnimation" signature="{interleaved_animation_signature}">
            <hkparam name="type">HK_INTERLEAVED_ANIMATION</hkparam>
            <hkparam name="duration">{duration:.6}</hkparam>
            <hkparam name="numberOfTransformTracks">{num_bones}</hkparam>
            <hkparam name="numberOfFloatTracks">{num_float_tracks}</hkparam>
            <hkparam name="extractedMotion">{extracted_motion_ref}</hkparam>
            <hkparam name="annotationTracks" numelements="{num_bones}">{annotation_section}
            </hkparam>
            <hkparam name="transforms" numelements="{total_transforms}">{transform_data}
            </hkparam>
            <hkparam name="floats" numelements="{total_float_samples}">{float_data}
            </hkparam>
        </hkobject>
        <hkobject name="#0004" class="hkaAnimationBinding" signature="{animation_binding_signature}">
            <hkparam name="originalSkeletonName">{}</hkparam>
            <hkparam name="animation">#0003</hkparam>
            <hkparam name="transformTrackToBoneIndices" numelements="{num_bones}">{bone_indices}
            </hkparam>
            <hkparam name="floatTrackToFloatSlotIndices" numelements="{num_float_tracks}">{float_slot_indices}
            </hkparam>
            <hkparam name="partitionIndices" numelements="0"></hkparam>
            <hkparam name="blendHint">NORMAL</hkparam>
        </hkobject>
        {reference_frame_section}
    </hksection>
</hkpackfile>
"##,
        xml_escape(original_skeleton_name),
        root_level_container_signature = class_layout.root_level_container_signature,
        animation_container_signature = class_layout.animation_container_signature,
        interleaved_animation_signature = class_layout.interleaved_animation_signature,
        animation_binding_signature = class_layout.animation_binding_signature,
    );

    Ok((xml, motion))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FnvExtractedMotionPolicy {
    #[default]
    RejectNonzero,
    ExtractPlanarReferenceFrame,
    // Actor accumulators discard vertical travel; child pose tracks retain their vertical motion.
    ExtractPlanarActorMotion,
}

pub fn validate_output_clip_path(value: &str) -> Result<String, ConversionError> {
    let normalized = value.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Err(ConversionError::InvalidData("expected a non-empty path relative to the Meshes directory".to_string()));
    }
    if normalized.starts_with('/') || normalized.contains(':') {
        return Err(ConversionError::InvalidData("expected a relative path without a drive or root prefix".to_string()));
    }
    if normalized
        .split('/')
        .any(|component| component.is_empty() || component == "." || component == "..")
    {
        return Err(
            ConversionError::InvalidData("empty, current-directory, and parent-directory components are forbidden".to_string()),
        );
    }
    if !normalized.to_ascii_lowercase().ends_with(".hkx") {
        return Err(
            ConversionError::InvalidData("expected an .hkx target; .xml/.hkt and other extensions are forbidden".to_string()),
        );
    }
    let lowercase = normalized.to_ascii_lowercase();
    if lowercase.starts_with("meshes/") {
        return Err(
            ConversionError::InvalidData("path must be relative to Meshes and must not include the Meshes prefix".to_string()),
        );
    }
    if lowercase.starts_with("data/") {
        return Err(ConversionError::InvalidData("path must not include the Data prefix".to_string()));
    }
    Ok(normalized.replace('/', "\\"))
}

pub fn clip_to_havok_xml(
    clip: &AnimationClip,
    declaration: &ClipDecl,
    original_skeleton_name: &str,
    target_sample_rate_hz: f64,
    extracted_motion_policy: FnvExtractedMotionPolicy,
) -> Result<(String, FnvClipMotion), FnvKfConversionError> {
    clip_to_havok_xml_with_float_tracks(
        clip,
        declaration,
        &[],
        original_skeleton_name,
        target_sample_rate_hz,
        extracted_motion_policy,
    )
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    #[test]
    fn split_kf_decoder_preserves_source_errors_and_sequence_selection() {
        let malformed = decode_fnv_creature_kf(b"not a KF", "broken.kf", None).err().unwrap();
        assert_eq!(malformed.to_string(), parse_fnv_creature_kf(b"not a KF", "broken.kf", None, None).unwrap_err().to_string());
        let mut nif = NifFile::new("fnv");
        let first = nif.add_block("NiControllerSequence", None);
        nif.blocks[first].set_field("Name", NifValue::String("first".into()));
        let second = nif.add_block("NiControllerSequence", None);
        nif.blocks[second].set_field("Name", NifValue::String("second".into()));
        let bytes = nif.to_bytes().unwrap();
        assert!(matches!(decode_fnv_creature_kf(&bytes, "multiple.kf", None),
            Err(KfParseError::MultipleSequences { count: 2, .. })));
        assert!(matches!(decode_fnv_creature_kf(&bytes, "multiple.kf", Some(2)),
            Err(KfParseError::SequenceIndexOutOfRange { index: 2, count: 2, .. })));
    }

    #[test]
    fn unbound_scene_and_absent_bone_tracks_are_omitted() {
        let mut clip = AnimationClip { accum_root: "Bip02".into(), channels: ["Bip02", "Bip02 Head", "Bip01", "Bip01 Pelvis", "Unknown", "Torch", "Weapon", "SideWeapon", "Camera01"]
            .map(|name| BoneChannel { bone_name: name.into(), rotations: vec![], translations: vec![], scales: vec![] }).into(), ..Default::default() };
        let original = clip.clone();
        omit_unbound_stationary_scene_tracks(&mut clip, &["Bip02".into(), "Bip02 Head".into()], "creatures/horse/forward.kf");
        assert_eq!(clip.channels.iter().map(|channel| channel.bone_name.as_str()).collect::<Vec<_>>(), ["Bip02", "Bip02 Head", "Unknown"]);
        let mut human = original;
        omit_unbound_stationary_scene_tracks(&mut human, &["Bip01".into()], "creatures/horse/forward.kf");
        assert_eq!(human.channels.len(), 9);
        {
            let clip = |names: &[&str]| AnimationClip { channels: names.iter()
                .map(|name| BoneChannel { bone_name: (*name).into(), rotations: vec![], translations: vec![], scales: vec![] }).collect(), ..Default::default() };
            let bones = ["Bip01".to_string(), "Bip01 Spine".to_string()];
            let mut turret = clip(&["Bip01", "bip01  spine", "Bip01 Head", "##Barrel"]);
            omit_tracks_for_absent_bones(&mut turret, &bones);
            assert_eq!(turret.channels.iter().map(|channel| channel.bone_name.as_str()).collect::<Vec<_>>(), ["Bip01", "bip01  spine", "##Barrel"]);
            assert_eq!(bind_fnv_kf_transform_tracks(&bones, &clip(&["Bip01", "bip01  spine"])).unwrap(), [0, 1]);
            let mut foreign = clip(&["Bip02", "Bip02 Head"]);
            omit_tracks_for_absent_bones(&mut foreign, &bones);
            assert_eq!(foreign.channels.len(), 2);
        }
    }

    #[test]
    fn oblivion_controller_strings_resolve_palette_offsets_and_reject_invalid_offsets() {
        let mut nif = NifFile::new("oblivion");
        let id = nif.add_block("NiStringPalette", None);
        nif.blocks[id].set_field("Palette", NifValue::Struct([("Palette".into(), NifValue::String("Bip01\0NiTransformController\0".into()))].into_iter().collect()));
        let entry = |offset| KfEntry(NifValue::Struct([("String Palette".into(), NifValue::Ref(id as i32)),
            ("Node Name Offset".into(), NifValue::UInt(offset))].into_iter().collect()));
        assert_eq!(controlled_string(&nif, &entry(0), "Node Name").unwrap(), "Bip01");
        assert_eq!(controlled_string(&nif, &entry(6), "Node Name").unwrap(), "NiTransformController");
        assert!(controlled_string(&nif, &entry(1), "Node Name").is_err());
        assert!(controlled_string(&nif, &entry(1000), "Node Name").is_err());
        assert_eq!(controlled_string(&nif, &entry(u32::MAX as u64), "Node Name").unwrap(), "");
        let direct = KfEntry(NifValue::Struct([("Node Name".into(), NifValue::String("Bip01 Head".into()))].into_iter().collect()));
        assert_eq!(controlled_string(&nif, &direct, "Node Name").unwrap(), "Bip01 Head");
    }
}
