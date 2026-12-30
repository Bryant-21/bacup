//! Live, read-only FNV/FO3 candidate preparation for the shared creature producer.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use rayon::prelude::*;

use havok_native::convert::creature_ragdoll::{
    lower_primitive_shapes_to_fo4_convex_hulls, reconstruct_fo4_creature_ragdoll_packfile,
};
use nif_core_native::convert_file::{ConvertFileOptions, convert_nif_file};
use nif_core_native::creature_closure::{
    CreatureClosureReceipt, CreatureClosureRequest, CreatureNifInput, CreatureNifRole,
    refresh_staged_creature_nif_artifact, seal_embedded_creature_collision,
    stage_creature_nif_closure_with_body_parts,
};
use nif_core_native::creature_ragdoll::{
    extract_fnv_fo3_creature_ragdoll, install_fo4_creature_controller_with_origin,
    install_fo4_creature_ragdoll_collision,
};
use nif_core_native::model::NifFile;
use thiserror::Error;

#[path = "action_selection.rs"]
mod creature_action_selection;
#[path = "automatic_selection.rs"]
mod creature_automatic_selection;

#[path = "attack_selection.rs"]
mod creature_attack_selection;

#[path = "channel_selection.rs"]
mod creature_channel_selection;

#[path = "aim_selection.rs"]
mod creature_aim_selection;

#[path = "movement_selection.rs"]
mod creature_movement_selection;

#[path = "template_preparations.rs"]
mod creature_template_preparations;

#[path = "actor_projection.rs"]
mod creature_actor_projection;

#[path = "property_sequences.rs"]
mod creature_property_sequences;

pub use creature_automatic_selection::validate_automatic_phase_projection;
pub use creature_aim_selection::candidates as source_aim_candidates;

use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperState};
use conv_legacy_model::ids::FormKey;
use conv_legacy_model::record::{FieldValue, Record};
use conv_translate::driver::Cand;
use conv_translate::world::World;
use super::run::{
    CreatureActorActionReservationReceipt, CreatureActorActionReservationRequest,
};
use conv_rigs::{
    BoneDecl, CapabilityClipRole, CapabilityGraphManifest, CapabilityRoleGenerator, Capsule,
    ClipDecl, ClipMotionPolicy, CreatureActorActionRecordPlan, CreatureAttackRecordProjection,
    CreatureAttackRecordVariant, CreatureAttackTargetData, CreatureBodyNifRecordPart,
    CreatureBodyPartProjection, CreatureClipRole, CreatureControllerDecl, CreatureGraphTemplate,
    CreatureManifest, CreatureMeleeRecordKeyPlan, CreatureNpcInventoryEntry,
    CreatureNpcInventoryOwnership, CreatureNpcRecordKeyPlan, CreatureNpcRecordVariant,
    CreaturePrimaryRecordMapping, CreatureRecordEditorIds, CreatureRecordFormKeys,
    CreatureRecordKeyPlan, CreatureRecordManifest, CreatureRecordProjectionManifest,
    CreatureTargetRecordReference, EventDecl, EventUsage, GraphDeclarations, NoRagdollReason,
    OverlayClipRole, PropertyDecl, RaceDataMapping, RagdollDisposition,
    SOURCE_RIG_RUNTIME_MODEL_CLOSURE_VERSION, ScaffoldPaths, SkeletonDecl, SourceCreatureIdentity,
    SourceOwnedRagdollReceipt, SourceRigArtifactProvenance, SourceRigArtifactReceipt,
    SourceRigArtifactRole, SourceRigConvertedArtifactRequestReceipt, SourceRigExecutableRecipe,
    SourceRigFieldDecision, SourceRigRecordBatchIntent, SourceRigRuntimeModelArtifactKind,
    SourceRigRuntimeModelArtifactReceipt, SourceRigRuntimeModelClosureReceipt,
    SourceRigRuntimeModelRowExpectation, SourceRigRuntimeModelRowKey,
    SourceRigRuntimeModelRowReceipt, TargetFormKey, VariableDecl, VariableType, VariableValue,
    deterministic_standard_event, projection_dependencies, required_actor_action_records,
    validate_source_rig_runtime_model_closure,
};
use conv_rigs::CreatureTemplateProjection;
use conv_legacy_model::sym::StringInterner;

use super::legacy::LegacyRecordSource;
use super::catalog::{
    LegacyCreatureGame, RigFamilyKey, StableFormKey, game_data_root,
};
use super::dependencies::{
    CreatureDependencyCandidateReceipt, DependencyReferenceResolution,
    FnvFo3CreatureDependencyRegistry, RuntimeDependencyRecordReceipt,
};
use super::live_builder::{
    FnvFo3LiveRecipeBuildError, FnvFo3LiveRecipeBuildInput, FnvFo3LiveRecipeEvidence,
    build_live_fnv_fo3_creature_recipe_evidence,
};
use super::motion::{
    KfParseEvidence, MotionCandidate, MotionEventKind, MotionRole, RootMotionEvidence,
    stage_request_from_motion_candidate,
};
use super::templates::{LegacyTemplateBranchReceipt, LegacyTemplateProfile};
use super::candidate_adapter::{
    FnvFo3AdapterError, FnvFo3CandidateBlocker, FnvFo3CandidateDestination,
    FnvFo3ConvertedArtifact, FnvFo3PreparationRegistry,
    build_preparation_registry, canonical_recipe_source_key,
};
use super::recipe::{
    CanonicalAssetClaim, CreatureFamilyRecipeJob, CreatureFamilyRecipeRegistry,
    CreatureGraphCapability, CreatureRecordRecipeDisposition, FamilyRecipeDisposition,
    IndexedAssetKind, RagdollCapabilityEvidence,
};
use super::debris::{classify_legacy_debris, legacy_debris_model_rows};
use super::rig_bridge::{
    FnvFo3SourceRigAdapterInput, canonical_fnv_fo3_family_id,
};

#[derive(Clone, Copy)]
pub struct FnvFo3LivePreparationBuildInput<'a> {
    pub world: &'a World,
    pub raw_records: &'a [super::catalog::LegacyRecordSource<'a>],
    pub winning_records: &'a [LegacyRecordSource<'a>],
    pub retargeted_sources: &'a [LegacyRecordSource<'a>],
    pub dependency_registry: &'a FnvFo3CreatureDependencyRegistry,
    pub source_data_root: &'a Path,
    pub mod_data_roots: &'a [PathBuf],
    pub target_data_root: &'a Path,
    pub private_staging_root: &'a Path,
    pub mapper_state: &'a MapperState,
    pub compiled_script: &'a dyn Fn(FormKey, FormKey) -> Result<conv_rigs::CreatureNpcScriptAttachment, ConversionError>,
    pub actor_action_reservations: &'a [CreatureActorActionReservationReceipt],
    pub destinations: &'a [FnvFo3CandidateDestination],
    pub editor_id_prefix: &'a str,
    pub converted_masters: &'a [String],
    pub retargeted_records: &'a BTreeMap<StableFormKey, RetargetedRecord>,
}

/// A record a FO3 run retargets onto FNV.esm: only the converted copy exists, the source record does not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RetargetedRecord {
    pub signature: String,
    pub ranged_weapon: bool,
    pub equip_slot: Option<conv_rigs::TargetFormKey>,
}

#[derive(Debug, Error)]
pub enum FnvFo3LivePreparationBuildError {
    #[error(transparent)]
    Recipe(#[from] FnvFo3LiveRecipeBuildError),
    #[error(transparent)]
    Adapter(#[from] FnvFo3AdapterError),
    #[error("invalid live FNV/FO3 preparation input: {0}")]
    Input(String),
}

pub fn fnv_fo3_actor_action_reservation_requests(
    evidence: &FnvFo3LiveRecipeEvidence,
    dependency_registry: &FnvFo3CreatureDependencyRegistry,
    editor_id_prefix: &str,
) -> Result<Vec<CreatureActorActionReservationRequest>, FnvFo3LivePreparationBuildError> {
    if editor_id_prefix.trim().is_empty()
        || !editor_id_prefix
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return Err(FnvFo3LivePreparationBuildError::Input(
            "editor_id_prefix must be a nonempty ASCII EditorID prefix".to_string(),
        ));
    }
    let owners = actor_action_owners_by_family(evidence, dependency_registry);
    let mut requests = Vec::new();
    let mut editor_ids = BTreeSet::new();
    for family in evidence
        .recipe_registry
        .families
        .iter()
        .filter(|family| matches!(family.disposition, FamilyRecipeDisposition::Ready))
    {
        let family_id = canonical_fnv_fo3_family_id(&family.rig);
        if !owners.contains_key(&family_id) {
            continue;
        }
        // A family without a buildable graph reserves nothing; prepare_live_family hits the same error and blocks it.
        let Ok(graph) = select_family_graph(family).and_then(|selected| build_capability_graph(&selected, None)) else {
            continue;
        };
        let family_hash = blake3::hash(family_id.as_bytes()).to_hex().to_string();
        let root_behavior = super::source_idles::source_family_behavior_path(&family.rig);
        for (ordinal, requirement) in required_actor_action_records(&graph, &root_behavior)
            .into_iter()
            .enumerate()
        {
            let editor_id = format!(
                "{editor_id_prefix}FnvFo3Action_{}_{}",
                &family_hash[..16],
                ordinal + 1
            );
            if !editor_ids.insert(editor_id.to_ascii_lowercase()) {
                return Err(FnvFo3LivePreparationBuildError::Input(format!(
                    "Actor Action EditorID collision for family {family_id}"
                )));
            }
            requests.push(CreatureActorActionReservationRequest {
                family_id: family_id.clone(),
                requirement,
                editor_id,
            });
        }
    }
    requests.sort_by(|left, right| {
        left.family_id
            .to_ascii_lowercase()
            .cmp(&right.family_id.to_ascii_lowercase())
            .then_with(|| left.requirement.cmp(&right.requirement))
            .then_with(|| left.editor_id.cmp(&right.editor_id))
    });
    Ok(requests)
}

fn actor_action_record_plans_by_family(
    evidence: &FnvFo3LiveRecipeEvidence,
    dependency_registry: &FnvFo3CreatureDependencyRegistry,
    reservations: &[CreatureActorActionReservationReceipt],
    editor_id_prefix: &str,
    interner: &StringInterner,
) -> Result<BTreeMap<String, Vec<CreatureActorActionRecordPlan>>, FnvFo3LivePreparationBuildError>
{
    let expected =
        fnv_fo3_actor_action_reservation_requests(evidence, dependency_registry, editor_id_prefix)?;
    let mut receipts = BTreeMap::new();
    for receipt in reservations {
        let key = (
            receipt.family_id.clone(),
            receipt.requirement.clone(),
            receipt.editor_id.clone(),
        );
        if receipts.insert(key, receipt).is_some() {
            return Err(FnvFo3LivePreparationBuildError::Input(format!(
                "duplicate Actor Action reservation receipt for family {}",
                receipt.family_id
            )));
        }
    }
    if receipts.len() != expected.len() {
        return Err(FnvFo3LivePreparationBuildError::Input(format!(
            "Actor Action reservation count mismatch: expected {} received {}",
            expected.len(),
            receipts.len()
        )));
    }
    let mut plans = BTreeMap::<String, Vec<CreatureActorActionRecordPlan>>::new();
    for request in expected {
        let key = (
            request.family_id.clone(),
            request.requirement.clone(),
            request.editor_id.clone(),
        );
        let receipt = receipts.remove(&key).ok_or_else(|| {
            FnvFo3LivePreparationBuildError::Input(format!(
                "missing Actor Action reservation for family {} event {}",
                request.family_id, request.requirement.animation_event
            ))
        })?;
        let plan = receipt
            .record_plan(interner)
            .map_err(|error| FnvFo3LivePreparationBuildError::Input(error.to_string()))?;
        plans.entry(request.family_id).or_default().push(plan);
    }
    if let Some((key, _)) = receipts.into_iter().next() {
        return Err(FnvFo3LivePreparationBuildError::Input(format!(
            "unexpected Actor Action reservation for family {}",
            key.0
        )));
    }
    for plans in plans.values_mut() {
        plans.sort_by_key(|plan| {
            (
                plan.requirement.clone(),
                plan.editor_id.to_ascii_lowercase(),
                plan.form_key.local,
            )
        });
    }
    Ok(plans)
}

fn actor_action_owners_by_family(
    evidence: &FnvFo3LiveRecipeEvidence,
    dependency_registry: &FnvFo3CreatureDependencyRegistry,
) -> BTreeMap<String, StableFormKey> {
    let record_by_source = evidence
        .recipe_registry
        .records
        .iter()
        .map(|record| (canonical_recipe_source_key(&record.source), record))
        .collect::<BTreeMap<_, _>>();
    let family_by_rig = evidence
        .recipe_registry
        .families
        .iter()
        .map(|family| (family.rig.clone(), family))
        .collect::<BTreeMap<_, _>>();
    let mut owners = BTreeMap::<String, StableFormKey>::new();
    for candidate in dependency_registry
        .candidates
        .iter()
        .filter(|candidate| candidate.blockers.is_empty())
    {
        let Some(record) = record_by_source.get(&canonical_recipe_source_key(&candidate.source))
        else {
            continue;
        };
        let rig = match &record.disposition {
            CreatureRecordRecipeDisposition::VisualOwner { rig, .. }
            | CreatureRecordRecipeDisposition::Proxy { rig, .. } => rig,
            CreatureRecordRecipeDisposition::RejectedProxy { .. }
            | CreatureRecordRecipeDisposition::Special { .. } => continue,
        };
        if !matches!(
            family_by_rig.get(rig).map(|family| &family.disposition),
            Some(FamilyRecipeDisposition::Ready)
        ) {
            continue;
        }
        owners
            .entry(canonical_fnv_fo3_family_id(rig))
            .and_modify(|owner| *owner = owner.clone().min(candidate.source.clone()))
            .or_insert_with(|| candidate.source.clone());
    }
    owners
}

#[derive(Clone)]
struct PreparedLiveFamily {
    replacement_runtime_paths: BTreeMap<String, String>,
    body_part_segments: Vec<nif_core_native::skin::creature_parts::CreatureBodyPartSegment>,
    closure: CreatureClosureReceipt,
    closure_staged_data_root: PathBuf,
    rig: CreatureManifest,
    graph: CapabilityGraphManifest,
    attack_weapon_sources: BTreeMap<String, Vec<StableFormKey>>,
    /// Source animation group of each melee event.
    melee_attack_groups: BTreeMap<String, u8>,
    natural_attack_seconds: BTreeMap<String, f32>,
    unattachable_weapons: BTreeSet<StableFormKey>,
    artifact_requests: Vec<SourceRigConvertedArtifactRequestReceipt>,
    artifact_receipts: Vec<SourceRigArtifactReceipt>,
    converted_artifacts: Vec<FnvFo3ConvertedArtifact>,
    body_runtime_paths: BTreeMap<String, String>,
    bridge_degradations: Vec<conv_rigs::CreatureDegradationReceipt>,
}

#[derive(Clone)]
struct PreparedLegacyDebrisRecord {
    expectations: Vec<SourceRigRuntimeModelRowExpectation>,
    rows: Vec<SourceRigRuntimeModelRowReceipt>,
}

#[derive(Clone)]
struct SelectedClip {
    thrown_attack: bool,
    candidate: MotionCandidate,
    role: CreatureClipRole,
    name: String,
    state_name: String,
    trigger_event: Option<String>,
    target_looping: bool,
    locomotion_sample: Option<(f32, f32)>,
    source_idle: Option<CapabilityRoleGenerator>,
    source_aim: Option<CapabilityRoleGenerator>,
    source_attack: Option<conv_rigs::SourceAttackContract>,
    attack_blend_only: bool,
    source_movement: Option<conv_rigs::SourceMovementClip>,
    automatic_attack: Option<creature_automatic_selection::SelectedAutomaticAttack>,
    source_weapon: Option<StableFormKey>,
    equipment_index: Option<u8>,
}

#[derive(Clone)]
struct SelectedOverlay {
    candidate: MotionCandidate,
    name: String,
    clip_name: String,
    start_event: String,
    stop_event: String,
}

#[derive(Clone)]
struct SelectedGraph {
    source_channels: Vec<conv_rigs::SourceAnimationClip>,
    template: CreatureGraphTemplate,
    clips: Vec<SelectedClip>,
    overlays: Vec<SelectedOverlay>,
    idle_event: String,
    bridge_omissions: Vec<String>,
}

#[derive(Clone, Copy)]
enum ActionPointSettings {
    Fallout { base: f32, multiplier: f32 },
    OblivionFatigue,
}

#[derive(Clone, Copy)]
struct LegacyCreatureStats {
    level: u16,
    health: u16,
    action_points: u16,
    damage: u16,
    reach: f32,
}

#[derive(Clone, Debug)]
struct LegacyAttackProjectionPolicy {
    damage_multiplier: f32,
    chance: f32,
    strike_angle: f32,
    action_point_cost: f32,
    target_data: CreatureAttackTargetData,
}

/// The raw winners the FieldValue maps beside it hold (the winning `CREA`s, and per game the `CREA`/`LVLC`/`LVLN`
/// winners), keyed the same way.
pub struct RawTemplates<'a> {
    pub world: &'a World,
    pub creatures: BTreeMap<StableFormKey, &'a Cand>,
    pub by_game: BTreeMap<LegacyCreatureGame, BTreeMap<StableFormKey, &'a Cand>>,
}

impl<'a> RawTemplates<'a> {
    fn new(world: &'a World, sources: &'a [super::catalog::LegacyRecordSource<'a>]) -> Self {
        let mut winners = BTreeMap::<(LegacyCreatureGame, StableFormKey), &super::catalog::LegacyRecordSource<'a>>::new();
        for source in sources.iter().filter(|s| matches!(&s.record.source_sig, b"CREA" | b"LVLC" | b"LVLN")) {
            let key = (source.provenance.game, StableFormKey::of(world, source.record.source));
            if winners.get(&key).is_none_or(|current| source.provenance.precedence > current.provenance.precedence) {
                winners.insert(key, source);
            }
        }
        let mut raw = RawTemplates { world, creatures: BTreeMap::new(), by_game: BTreeMap::new() };
        for ((game, key), source) in winners {
            if &source.record.source_sig == b"CREA" {
                raw.creatures.insert(key.clone(), source.record);
            }
            raw.by_game.entry(game).or_default().insert(key, source.record);
        }
        raw.by_game.entry(LegacyCreatureGame::Fnv).or_default();
        raw.by_game.entry(LegacyCreatureGame::Fo3).or_default();
        raw
    }
}

const TEMPLATE_TRAITS: u16 = 0x0001;
const TEMPLATE_STATS: u16 = 0x0002;
const TEMPLATE_SPELL_LIST: u16 = 0x0008;
const TEMPLATE_MODEL_ANIMATION: u16 = 0x0040;
const TEMPLATE_BASE_DATA: u16 = 0x0080;
const TEMPLATE_INVENTORY: u16 = 0x0100;

fn validate_preparation_input(input: &FnvFo3LivePreparationBuildInput<'_>) -> Result<(), FnvFo3LivePreparationBuildError> {
    if input.editor_id_prefix.trim().is_empty() {
        return Err(FnvFo3LivePreparationBuildError::Input(
            "editor_id_prefix is empty".to_string(),
        ));
    }
    if input.private_staging_root == input.source_data_root
        || input.private_staging_root == input.target_data_root
        || [LegacyCreatureGame::Fnv, LegacyCreatureGame::Fo3]
            .into_iter()
            .any(|game| input.private_staging_root == game_data_root(input.source_data_root, game))
    {
        return Err(FnvFo3LivePreparationBuildError::Input(
            "private staging root aliases an immutable source or target data root".to_string(),
        ));
    }
    Ok(())
}

pub fn build_live_fnv_fo3_candidate_preparations(
    input: FnvFo3LivePreparationBuildInput<'_>,
    interner: &StringInterner,
) -> Result<FnvFo3PreparationRegistry, FnvFo3LivePreparationBuildError> {
    validate_preparation_input(&input)?;
    let evidence = build_live_fnv_fo3_creature_recipe_evidence(
        FnvFo3LiveRecipeBuildInput {
            world: input.world,
            raw_records: input.raw_records,
            winning_records: input.winning_records,
            retargeted_sources: input.retargeted_sources,
            dependency_registry: input.dependency_registry,
            source_data_root: input.source_data_root,
            mod_data_roots: input.mod_data_roots,
        },
        interner,
    )?;
    build_live_fnv_fo3_candidate_preparations_with_evidence(input, &evidence, interner, &mut Vec::new())
}

/// Reuses recipe evidence the caller already built from the same input. `laps` receives `(step, seconds)` for the
/// caller's timing rows.
pub fn build_live_fnv_fo3_candidate_preparations_with_evidence(
    input: FnvFo3LivePreparationBuildInput<'_>,
    evidence: &FnvFo3LiveRecipeEvidence,
    interner: &StringInterner,
    laps: &mut Vec<(&'static str, f64)>,
) -> Result<FnvFo3PreparationRegistry, FnvFo3LivePreparationBuildError> {
    let mut last = std::time::Instant::now();
    let mut lap = |step: &'static str| {
        laps.push((step, last.elapsed().as_secs_f64()));
        last = std::time::Instant::now();
    };
    validate_preparation_input(&input)?;
    let shared_recipe_registry = Arc::new(evidence.recipe_registry.clone());
    let record_by_source = evidence
        .recipe_registry
        .records
        .iter()
        .map(|record| (canonical_recipe_source_key(&record.source), record))
        .collect::<BTreeMap<_, _>>();
    let family_by_rig = evidence
        .recipe_registry
        .families
        .iter()
        .map(|family| (family.rig.clone(), family))
        .collect::<BTreeMap<_, _>>();
    let winning_record_by_source = winning_creature_records(input.winning_records, interner)?;
    let winning_runtime_record_by_source =
        winning_runtime_records(input.winning_records, interner)?;
    let template_records_by_game = [LegacyCreatureGame::Fnv, LegacyCreatureGame::Fo3, LegacyCreatureGame::Oblivion]
        .into_iter().map(|game| (game, winning_runtime_record_by_source.iter()
            .filter(|((source_game, _), record)| *source_game == game && matches!(record.sig.as_str(), "CREA" | "LVLC" | "LVLN"))
            .map(|((_, key), record)| (key.clone(), *record)).collect::<BTreeMap<_, _>>()))
        .collect::<BTreeMap<_, _>>();
    let raw_templates = RawTemplates::new(input.world, input.raw_records);
    let action_point_settings = load_action_point_settings(input.winning_records, interner);
    let dependency_record_by_source = input
        .dependency_registry
        .records
        .iter()
        .map(|record| (record.source.clone(), record))
        .collect::<BTreeMap<_, _>>();
    let debris_records_by_game = debris_dependencies_by_game(&input.dependency_registry.records);
    let mut next_mapper_state = input.mapper_state.clone();
    let mut allocator = FormKeyMapper::from_state(&mut next_mapper_state, interner);
    let target_plugin = input.mapper_state.options.output_plugin_name.clone();
    let mut family_cache = PreparedFamilies::new();
    let mut runtime_model_cache = RuntimeModelCache::default();
    let actor_action_owners = actor_action_owners_by_family(&evidence, input.dependency_registry);
    let actor_action_plans = actor_action_record_plans_by_family(
        &evidence,
        input.dependency_registry,
        input.actor_action_reservations,
        input.editor_id_prefix,
        interner,
    )?;
    if actor_action_plans.keys().any(|family_id| !actor_action_owners.contains_key(family_id)) {
        return Err(FnvFo3LivePreparationBuildError::Input(
            "Ready Actor Action family reservation has no deterministic creature owner".to_string(),
        ));
    }
    lap("indexes_and_action_plans");
    let (mut pending, mut candidate_inputs) = (Vec::new(), Vec::new());
    let mut prepared_action_families = BTreeSet::new();
    // Exactly the families the loop below prepares through its own (pure) gates, one per staging namespace so no two threads share a directory.
    let mut eager_families = BTreeMap::new();
    for candidate in input.dependency_registry.candidates.iter().filter(|candidate| candidate.blockers.is_empty()) {
        let eager_family = (|| {
            let record = record_by_source.get(&canonical_recipe_source_key(&candidate.source))?;
            let (_, template_source) = stable_map_entry(&template_records_by_game[&record.provenance.game], &candidate.source)?;
            if !matches!(legacy_template_target(template_source, interner), Ok(None)) {
                return None;
            }
            let (CreatureRecordRecipeDisposition::VisualOwner { rig, .. } | CreatureRecordRecipeDisposition::Proxy { rig, .. }) = &record.disposition else {
                return None;
            };
            let family = *family_by_rig.get(rig).filter(|family| matches!(family.disposition, FamilyRecipeDisposition::Ready))?;
            primary_reservation(&candidate.source, input.mapper_state, interner).ok()?;
            winning_record_by_source.get(&candidate.source)?;
            let settings = action_point_settings.get(&record.provenance.game).copied()?;
            let (_, stats) = resolve_template_group_record(&candidate.source, TEMPLATE_STATS, &winning_record_by_source, singular_proxy_owner(record), interner).ok()?;
            legacy_creature_stats(stats, settings, interner).ok()?;
            Some(family)
        })();
        if let Some(family) = eager_family {
            eager_families.entry(canonical_fnv_fo3_family_id(&family.rig)).or_insert(family);
        }
    }
    // Template candidates reach their branch families inside the serial loop; prepare those on the pool too. One the loop
    // never asks for (an earlier branch failed) is removed below. A namespace two Ready rigs share is left to the loop.
    let mut namespace_owners = BTreeMap::<String, usize>::new();
    for family in evidence.recipe_registry.families.iter().filter(|family| matches!(family.disposition, FamilyRecipeDisposition::Ready)) {
        *namespace_owners.entry(canonical_fnv_fo3_family_id(&family.rig)).or_default() += 1;
    }
    let mut speculative_families = BTreeMap::new();
    for candidate in input.dependency_registry.candidates.iter().filter(|candidate| candidate.blockers.is_empty()) {
        let Some(record) = record_by_source.get(&canonical_recipe_source_key(&candidate.source)) else {
            continue;
        };
        for family in creature_template_preparations::branch_families(
            candidate, record, &evidence, &template_records_by_game[&record.provenance.game], &raw_templates, interner,
        ) {
            let family_id = canonical_fnv_fo3_family_id(&family.rig);
            if namespace_owners.get(&family_id) == Some(&1) && !eager_families.contains_key(&family_id) {
                speculative_families.entry(family_id).or_insert(family);
            }
        }
    }
    lap("select_families");
    let mut pooled_families = PreparedFamilies::new();
    let families = eager_families.into_values().map(|family| (true, family))
        .chain(speculative_families.into_values().map(|family| (false, family)))
        .collect::<Vec<_>>();
    for (eager, rig, prepared) in families.into_par_iter().map(|(eager, family)| (eager, family.rig.clone(), prepare_live_family(
        family,
        &evidence,
        input.source_data_root,
        input.mod_data_roots,
        input.private_staging_root,
        &winning_runtime_record_by_source,
        interner,
    ))).collect::<Vec<_>>() {
        if eager { family_cache.insert(rig, prepared); } else { pooled_families.insert(rig, prepared); }
    }
    lap("prepare_families_pooled");

    let mut live_blockers = BTreeMap::<StableFormKey, Vec<FnvFo3CandidateBlocker>>::new();
    for candidate in input
        .dependency_registry
        .candidates
        .iter()
        .filter(|candidate| candidate.blockers.is_empty())
    {
        let recipe_source = canonical_recipe_source_key(&candidate.source);
        let Some(record) = record_by_source.get(&recipe_source) else {
            continue;
        };
        let debris_records = debris_records_by_game.get(&candidate.provenance.game).map_or(&[][..], Vec::as_slice);
        match creature_template_preparations::prepare(
            input, candidate, record, &evidence, &shared_recipe_registry,
            &winning_record_by_source, &winning_runtime_record_by_source,
            &template_records_by_game[&record.provenance.game],
            &raw_templates,
            &dependency_record_by_source, debris_records, action_point_settings.get(&record.provenance.game).copied(),
            &mut prepared_action_families, &actor_action_plans,
            &mut family_cache, &mut pooled_families, &mut runtime_model_cache, &mut allocator, interner,
        ) {
            Ok(Some(preparations)) => {
                pending.extend(preparations);
                finish_pending(&mut pending, &mut candidate_inputs, CANDIDATE_FINISH_BATCH);
                continue;
            }
            Ok(None) => {}
            Err(detail) => {
                live_blockers.entry(candidate.source.clone()).or_default()
                    .push(FnvFo3CandidateBlocker::RecordProjection { detail: detail.to_string() });
                continue;
            }
        }
        let rig = match &record.disposition {
            CreatureRecordRecipeDisposition::VisualOwner { rig, .. }
            | CreatureRecordRecipeDisposition::Proxy { rig, .. } => rig,
            CreatureRecordRecipeDisposition::RejectedProxy { .. }
            | CreatureRecordRecipeDisposition::Special { .. } => continue,
        };
        if !matches!(
            family_by_rig.get(rig).map(|family| &family.disposition),
            Some(FamilyRecipeDisposition::Ready)
        ) {
            continue;
        }
        let reservation = match primary_reservation(&candidate.source, input.mapper_state, interner)
        {
            Ok(reservation) => reservation,
            Err(blocker) => {
                live_blockers
                    .entry(candidate.source.clone())
                    .or_default()
                    .push(blocker);
                continue;
            }
        };
        let Some(source_record) = winning_record_by_source.get(&candidate.source).copied() else {
            live_blockers
                .entry(candidate.source.clone())
                .or_default()
                .push(FnvFo3CandidateBlocker::RecordProjection {
                    detail: "winning CREA source record is unavailable to the live builder"
                        .to_string(),
                });
            continue;
        };
        let Some(settings) = action_point_settings.get(&record.provenance.game).copied() else {
            live_blockers
                .entry(candidate.source.clone())
                .or_default()
                .push(FnvFo3CandidateBlocker::RecordProjection {
                    detail: format!(
                        "missing exact {:?} fAVDActionPointsBase/fAVDActionPointsMult winners",
                        record.provenance.game
                    ),
                });
            continue;
        };
        let proxy_owner = singular_proxy_owner(record);
        let inherited_stats = match resolve_template_group_record(
                &candidate.source,
                TEMPLATE_STATS,
                &winning_record_by_source,
                proxy_owner,
                interner,
            ) {
            Ok((_, stats)) => stats,
            Err(detail) => {
                live_blockers
                    .entry(candidate.source.clone())
                    .or_default()
                    .push(FnvFo3CandidateBlocker::RecordProjection { detail: detail.to_string() });
                continue;
            }
        };
        let stats = match legacy_creature_stats(
            inherited_stats,
            settings,
            interner,
        ) {
            Ok(stats) => stats,
            Err(detail) => {
                live_blockers
                    .entry(candidate.source.clone())
                    .or_default()
                    .push(FnvFo3CandidateBlocker::RecordProjection { detail: detail.to_string() });
                continue;
            }
        };
        let family_job = *family_by_rig
            .get(rig)
            .expect("Ready family was resolved above");
        let family_id = canonical_fnv_fo3_family_id(&family_job.rig);
        // The first candidate that prepares owns its family's actions: a precomputed owner can still block later and would
        // leave the family with none.
        let actor_action_records = if !prepared_action_families.contains(&family_id) {
            actor_action_plans.get(&family_id).cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let family_assets = family_cache.entry(rig.clone()).or_insert_with(|| {
            pooled_families.remove(rig).unwrap_or_else(|| prepare_live_family(
                family_job,
                &evidence,
                input.source_data_root,
                input.mod_data_roots,
                input.private_staging_root,
                &winning_runtime_record_by_source,
                interner,
            ))
        });
        let family_assets = match family_assets {
            Ok(assets) => assets,
            Err(detail) => {
                live_blockers
                    .entry(candidate.source.clone())
                    .or_default()
                    .push(FnvFo3CandidateBlocker::AssetPreparation {
                        detail: detail.to_string(),
                    });
                continue;
            }
        };
        match prepare_live_candidate(
            candidate,
            record,
            family_job,
            source_record,
            stats,
            reservation,
            family_assets,
            &evidence,
            &shared_recipe_registry,
            &winning_record_by_source,
            &dependency_record_by_source,
            debris_records,
            &winning_runtime_record_by_source,
            &mut runtime_model_cache,
            input.source_data_root,
            input.mod_data_roots,
            input.private_staging_root,
            input.mapper_state,
            &mut allocator,
            &target_plugin,
            input.editor_id_prefix,
            input.converted_masters,
            input.retargeted_records,
            actor_action_records,
            input.compiled_script,
            None,
            None,
            None,
            &raw_templates,
            interner,
        ) {
            Ok(preparation) => {
                prepared_action_families.insert(family_id);
                pending.push(preparation);
                finish_pending(&mut pending, &mut candidate_inputs, CANDIDATE_FINISH_BATCH);
            }
            Err(detail) => live_blockers
                .entry(candidate.source.clone())
                .or_default()
                .push(FnvFo3CandidateBlocker::RecordProjection { detail: detail.to_string() }),
        }
    }

    finish_pending(&mut pending, &mut candidate_inputs, 1);
    lap("prepare_candidates");
    for rig in pooled_families.keys() {
        let staged = input.private_staging_root.join("families").join(family_staging_namespace(rig));
        if source_vfs::exists(&staged) {
            fs::remove_dir_all(&staged).map_err(|error| FnvFo3LivePreparationBuildError::Input(format!(
                "remove unused speculative family staging {}: {error}", staged.display()
            )))?;
        }
    }

    let mut registry = build_preparation_registry(
        input.dependency_registry,
        &evidence.recipe_registry,
        input.destinations.to_vec(),
        candidate_inputs,
        live_blockers,
    )?;
    registry.converter_ids = next_mapper_state.converter_ids.resolved()[input.mapper_state.converter_ids.resolved().len()..].to_vec();
    lap("registry");
    Ok(registry)
}

/// A pending candidate holds several times what its finished recipe does.
const CANDIDATE_FINISH_BATCH: usize = 64;

fn finish_pending(
    pending: &mut Vec<super::candidate_adapter::PendingCandidate>,
    finished: &mut Vec<super::candidate_adapter::PreparedCandidate>,
    batch: usize,
) {
    if pending.len() >= batch {
        finished.par_extend(pending.par_drain(..).map(|candidate| candidate.finish(live_source_rig_field_receipts)));
    }
}

fn primary_reservation(
    source: &StableFormKey,
    mapper_state: &MapperState,
    interner: &StringInterner,
) -> Result<FormKey, FnvFo3CandidateBlocker> {
    let source = FormKey {
        local: source.local,
        plugin: interner.intern(&source.plugin),
    };
    let Some(target) = mapper_state.source_to_target.get(&source).copied() else {
        return Err(FnvFo3CandidateBlocker::MissingPrimaryNpcReservation);
    };
    if target.plugin != interner.intern(&mapper_state.options.output_plugin_name)
        || target.local == 0
        || target.local > 0x00ff_ffff
    {
        return Err(FnvFo3CandidateBlocker::InvalidPrimaryNpcReservation {
            detail: format!(
                "reserved target {:06X} is not a generated key in {}",
                target.local, mapper_state.options.output_plugin_name
            ),
        });
    }
    Ok(target)
}

#[allow(clippy::too_many_arguments)]
fn prepare_live_candidate(
    candidate: &CreatureDependencyCandidateReceipt,
    record: &super::recipe::CreatureRecordRecipeEntry,
    family: &CreatureFamilyRecipeJob,
    source_record: &Record,
    stats: LegacyCreatureStats,
    reservation: FormKey,
    family_assets: &PreparedLiveFamily,
    evidence: &FnvFo3LiveRecipeEvidence,
    shared_recipe_registry: &Arc<CreatureFamilyRecipeRegistry>,
    winning_records: &BTreeMap<StableFormKey, &Record>,
    dependency_records: &BTreeMap<StableFormKey, &RuntimeDependencyRecordReceipt>,
    debris_records: &[&RuntimeDependencyRecordReceipt],
    winning_runtime_records: &BTreeMap<(LegacyCreatureGame, StableFormKey), &Record>,
    runtime_model_cache: &mut RuntimeModelCache,
    source_data_root: &Path,
    mod_data_roots: &[PathBuf],
    private_staging_root: &Path,
    mapper_state: &MapperState,
    allocator: &mut FormKeyMapper<'_>,
    target_plugin: &str,
    editor_id_prefix: &str,
    converted_masters: &[String],
    retargeted_records: &BTreeMap<StableFormKey, RetargetedRecord>,
    mut actor_action_records: Vec<CreatureActorActionRecordPlan>,
    compiled_script: &dyn Fn(FormKey, FormKey) -> Result<conv_rigs::CreatureNpcScriptAttachment, ConversionError>,
    template_branch: Option<LegacyTemplateBranchReceipt>,
    templates: Option<CreatureTemplateProjection>,
    template_leaf: Option<TargetFormKey>,
    raw_templates: &RawTemplates<'_>,
    interner: &StringInterner,
) -> Result<super::candidate_adapter::PendingCandidate, ConversionError> {
    let direct_profile = if template_branch.is_none() {
        let _ = winning_records;
        match super::templates::resolve_template_plan(raw_templates.world, &candidate.source, record.provenance.game, &raw_templates.creatures)? {
            super::templates::LegacyTemplatePlan::Creature(profile) => Some(profile),
            super::templates::LegacyTemplatePlan::Leveled { .. } | super::templates::LegacyTemplatePlan::Base(_) => return Err(ConversionError::InvalidData("leveled template bypassed its branch projection".to_string())),
        }
    } else { None };
    let template_profile = template_branch.as_ref().map(|branch| branch.profile()).transpose()?.or(direct_profile.as_ref());
    let body = match &record.disposition {
        CreatureRecordRecipeDisposition::VisualOwner { body, .. } => body,
        CreatureRecordRecipeDisposition::Proxy {
            terminal_visual_owners,
            ..
        } => {
            let [owner] = terminal_visual_owners.as_slice() else {
                return Err(ConversionError::InvalidData(format!(
                    "CREA proxy resolves {} visual owners; a singular NPC cannot choose one",
                    terminal_visual_owners.len()
                )));
            };
            let owner_recipe = evidence
                .recipe_registry
                .records
                .iter()
                .find(|entry| &entry.source == owner)
                .ok_or_else(|| {
                    ConversionError::InvalidData(format!("proxy visual owner {owner} is absent from recipe registry"))
                })?;
            match &owner_recipe.disposition {
                CreatureRecordRecipeDisposition::VisualOwner { body, .. } => body,
                _ => return Err(ConversionError::InvalidData(format!("proxy visual owner {owner} is not a body owner"))),
            }
        }
        CreatureRecordRecipeDisposition::RejectedProxy { .. }
        | CreatureRecordRecipeDisposition::Special { .. } => {
            return Err(ConversionError::InvalidData("non-executable recipe disposition reached stage2".to_string()));
        }
    };
    if body.body_paths.is_empty() {
        return Err(ConversionError::InvalidData("body variant has no NIF parts".to_string()));
    }
    let mut source_identity = SourceCreatureIdentity {
        namespace: legacy_game_name(record.provenance.game).to_string(),
        plugin: candidate.source.plugin.clone(),
        local_form_id: candidate.source.local,
    };
    if let Some(branch) = &template_branch {
        if !branch.wrapper { source_identity = branch.generated_identity.clone(); }
    }
    let mut editor_id_stem = candidate_editor_id_stem(
        editor_id_prefix,
        record.provenance.game,
        candidate.source.local,
    )?;
    let mut creature_id = format!("{}|{}", legacy_game_name(record.provenance.game), super::stable_form(&candidate.source));
    if let Some(branch) = &template_branch {
        let path = creature_template_preparations::path_id(&branch.entry_indices);
        editor_id_stem.push_str(&format!("_T{}", path.replace('.', "_")));
        creature_id.push_str(&format!("|T{path}"));
    }
    let target = |form_key: FormKey| TargetFormKey::new(form_key.local, target_plugin);
    let allocate = |allocator: &mut FormKeyMapper<'_>, kind: &str, role: &str| -> Result<TargetFormKey, ConversionError> {
        Ok(target(super::keyed_form_key(allocator, interner, kind, format_args!("{creature_id}|{role}"))?))
    };
    let mut form_keys = CreatureRecordFormKeys {
        race: allocate(allocator, "RACE.creature", "race")?,
        npc: target(reservation),
        skin: allocate(allocator, "ARMO.creature", "skin")?,
        armor_addon: allocate(allocator, "ARMA.creature", "0")?,
        body_part_data: allocate(allocator, "BPTD.creature", "bptd")?,
        unarmed_weapon: TargetFormKey::new(0, target_plugin),
    };
    let mut editor_ids = CreatureRecordEditorIds {
        race: format!("{editor_id_stem}_Race"),
        npc: format!("{editor_id_stem}_Npc"),
        skin: format!("{editor_id_stem}_Skin"),
        armor_addon: format!("{editor_id_stem}_Arma"),
        body_part_data: format!("{editor_id_stem}_BodyParts"),
        unarmed_weapon: format!("{editor_id_stem}_Unarmed"),
    };
    let available_body_paths = body
        .body_paths
        .iter()
        .filter_map(|body_path| {
            family_assets
                .body_runtime_paths
                .get(&canonical_mesh_path(body_path))
                .cloned()
        })
        .collect::<Vec<_>>();
    if available_body_paths.is_empty() {
        return Err(ConversionError::InvalidData("prepared family contains no available body NIF".to_string()));
    }
    let body_nif_parts = available_body_paths
        .into_iter()
        .enumerate()
        .map(|(index, body_nif)| {
            Ok(CreatureBodyNifRecordPart {
                body_nif,
                armor_addon_form_key: if index == 0 {
                    form_keys.armor_addon.clone()
                } else {
                    allocate(allocator, "ARMA.creature", &index.to_string())?
                },
                armor_addon_editor_id: if index == 0 {
                    editor_ids.armor_addon.clone()
                } else {
                    format!("{editor_id_stem}_Arma_{index:02}")
                },
            })
        })
        .collect::<Result<Vec<_>, ConversionError>>()?;
    let body_nif = body_nif_parts[0].body_nif.clone();
    let (_, base_record) = candidate_template_group_record(
        &candidate.source,
        TEMPLATE_BASE_DATA,
        winning_records,
        singular_proxy_owner(record),
        template_profile,
        interner,
    )?;
    let display_name = source_display_name(base_record, record, interner);
    let (traits_source, traits_record) = candidate_template_group_record(
        &candidate.source,
        TEMPLATE_TRAITS,
        winning_records,
        singular_proxy_owner(record),
        template_profile,
        interner,
    )?;
    let traits_dependencies = dependency_records
        .get(&traits_source)
        .copied()
        .ok_or_else(|| {
            ConversionError::InvalidData(format!("dependency registry omitted inherited traits owner {traits_source}"))
        })?;
    let source_death_item = exact_optional_record_form_key(traits_record, "INAM", interner)?;
    let followed_death_items =
        direct_followed_sources_at_locator(traits_dependencies, "LVLI", "INAM[");
    let retargeted_death_items = retargeted_sources_at_locator(traits_dependencies, retargeted_records, "LVLI", "INAM[");
    let npc_death_item = match (source_death_item.as_ref(), followed_death_items.as_slice(), retargeted_death_items.as_slice()) {
        (None, [], []) => None,
        // A user mod's creature on a base leveled list: the converted base carries it.
        (Some(source), [followed], []) | (Some(source), [], [followed]) if source == followed => Some(mapped_target_reference(
            source,
            "LVLI",
            mapper_state,
            interner,
        )?),
        _ => {
            return Err(ConversionError::InvalidData(format!(
                "inherited CREA traits owner {traits_source} has INAM {source_death_item:?} but {} followed LVLI receipts",
                followed_death_items.len()
            )));
        }
    };
    let (spell_source, spell_record) = candidate_template_group_record(
        &candidate.source,
        TEMPLATE_SPELL_LIST,
        winning_records,
        singular_proxy_owner(record),
        template_profile,
        interner,
    )?;
    let spell_dependencies = dependency_records
        .get(&spell_source)
        .copied()
        .ok_or_else(|| ConversionError::InvalidData(format!("dependency registry omitted inherited spell owner {spell_source}")))?;
    // shortcut: Oblivion spell omissions have dependency receipts; restore after magic conversion is available.
    let source_spells = if spell_dependencies.provenance.game == LegacyCreatureGame::Oblivion { Vec::new() }
        else { direct_followed_sources_at_locator(spell_dependencies, "SPEL", "SPLO[") };
    let npc_spells = source_spells
        .iter()
        .map(|source| mapped_target_reference(source, "SPEL", mapper_state, interner))
        .collect::<Result<Vec<_>, _>>()?;
    let hit_effect = if family.rig.game == LegacyCreatureGame::Oblivion { None } else { creature_hit_effect(spell_record, interner)? }
        .filter(|effect| !source_spells.contains(&effect.spell));
    let hit_spell = hit_effect.as_ref().map(|effect| {
        let on_attacker = StableFormKey { plugin: crate::translate::hit_effects::on_attacker_plugin(&effect.spell.plugin), local: effect.spell.local };
        mapped_target_reference(&on_attacker, "SPEL", mapper_state, interner)
            .or_else(|_| mapped_target_reference(&effect.spell, "SPEL", mapper_state, interner))
    });
    let (inventory_source, inventory_record) = candidate_template_group_record(
        &candidate.source,
        TEMPLATE_INVENTORY,
        winning_records,
        singular_proxy_owner(record),
        template_profile,
        interner,
    )?;
    let inventory_dependencies = dependency_records
        .get(&inventory_source)
        .copied()
        .ok_or_else(|| {
            ConversionError::InvalidData(format!("dependency registry omitted inherited inventory owner {inventory_source}"))
        })?;
    let direct_inventory_weapons =
        direct_followed_sources_at_locator(inventory_dependencies, "WEAP", "CNTO[");
    let npc_inventory = exact_inventory_entries(
        inventory_record,
        inventory_dependencies,
        retargeted_records,
        mapper_state,
        interner,
    )?;
    let inventory_weapons = exact_inventory_weapon_sources(
        inventory_dependencies,
        &direct_inventory_weapons,
        dependency_records,
    )?;
    let retargeted_ranged_weapons = retargeted_inventory_weapons(inventory_dependencies, dependency_records, retargeted_records, true)?;
    let retargeted_melee_weapons = retargeted_inventory_weapons(inventory_dependencies, dependency_records, retargeted_records, false)?;
    let owns_no_weapon = inventory_weapons.is_empty() && retargeted_ranged_weapons.is_empty() && retargeted_melee_weapons.is_empty();
    let melee_weapons = exact_weapon_sources_by_kind(
        &inventory_weapons,
        false, family.rig.game, winning_runtime_records, interner,
    )?.into_iter().chain(retargeted_melee_weapons.iter().cloned()).collect::<Vec<_>>();
    let owned_equipment = inventory_weapons.iter().chain(&retargeted_melee_weapons).chain(&retargeted_ranged_weapons).cloned().collect::<Vec<_>>();
    let inventory_weapons = exact_weapon_sources_by_kind(
        &inventory_weapons, true, family.rig.game, winning_runtime_records, interner,
    )?.into_iter().chain(retargeted_ranged_weapons.iter().cloned())
        .filter(|weapon| !family_assets.unattachable_weapons.contains(&canonical_recipe_source_key(weapon))).collect::<Vec<_>>();
    let attack_policy = exact_legacy_attack_projection_policy(&[source_record, traits_record])?;
    // A retargeted gun has no receipt here; its FNV.esm record already names its own ammo and projectile.
    let runtime_dependencies = |weapons: &[StableFormKey]| exact_weapon_set_runtime_dependencies(
        &weapons.iter().filter(|weapon| !retargeted_ranged_weapons.contains(weapon)).cloned().collect::<Vec<_>>(),
        candidate, dependency_records, mapper_state, interner,
    );

    let melee_events = graph_events(&family_assets.graph, CreatureClipRole::MeleeAttack);
    let projectile_events = graph_events(&family_assets.graph, CreatureClipRole::ProjectileAttack);
    let continuous_events = graph_events(
        &family_assets.graph,
        CreatureClipRole::ContinuousAttackStart,
    );
    let mut attacks = Vec::new();
    let mut melee_key_plan = Vec::new();
    for (index, event) in melee_events.iter().enumerate() {
        let event_weapons = if family_assets.attack_weapon_sources.get(&event.to_ascii_lowercase()).is_some_and(|weapons| !weapons.is_empty()) {
            let weapons = attack_weapons_for_event(&family_assets.attack_weapon_sources, event, &melee_weapons)?;
            if weapons.is_empty() { continue; }
            weapons
        } else {
            Vec::new()
        };
        let ordinal = index + 1;
        let attack_id = format!("source_unarmed_{ordinal:02}");
        let projection = if event_weapons.is_empty() {
            let attack_seconds = *family_assets.natural_attack_seconds.get(&event.to_ascii_lowercase())
                .ok_or_else(|| ConversionError::InvalidData(format!("natural melee event {event} has no exact source clip duration")))?;
            let (weapon_form_key, weapon_editor_id) = shared_unarmed_weapon(
                allocator, interner, target_plugin, editor_id_prefix, record.provenance.game,
                stats.reach, stats.damage, attack_seconds, attack_policy.action_point_cost,
            )?;
            if melee_key_plan.is_empty() {
                form_keys.unarmed_weapon = weapon_form_key.clone();
                editor_ids.unarmed_weapon = weapon_editor_id.clone();
            }
            melee_key_plan.push(CreatureMeleeRecordKeyPlan {
                attack_id: attack_id.clone(),
                form_key: weapon_form_key.clone(),
                // The key plan's primary is the recipe's primary attack, which an equipment melee event can precede.
                primary: attacks.is_empty(),
            });
            CreatureAttackRecordProjection::MeleeUnarmed {
                weapon_form_key,
                weapon_editor_id,
                damage: stats.damage,
                reach: stats.reach,
                attack_seconds,
            }
        } else {
            CreatureAttackRecordProjection::MeleeEquipment {
                equipment: event_weapons
                    .iter()
                    .map(|source| mapped_target_reference(source, "WEAP", mapper_state, interner))
                    .collect::<Result<Vec<_>, _>>()?,
            }
        };
        let mut target_data = attack_policy.target_data.clone();
        let group = family_assets.melee_attack_groups.get(&event.to_ascii_lowercase()).copied();
        if matches!(group, Some(92..=96)) {
            target_data.attack_flags |= 4;
        }
        if let (Some(effect), Some(Ok(spell))) = (&hit_effect, &hit_spell)
            && matches!(projection, CreatureAttackRecordProjection::MeleeUnarmed { .. })
            && effect.applies_to(group)
        {
            target_data.contact_spell = Some(spell.clone());
        }
        attacks.push(CreatureAttackRecordVariant {
            id: attack_id,
            event: event.clone(),
            primary: attacks.is_empty(),
            projection,
            damage_multiplier: attack_policy.damage_multiplier,
            chance: attack_policy.chance,
            strike_angle: attack_policy.strike_angle,
            action_point_cost: attack_policy.action_point_cost,
            target_data,
        });
    }
    for (index, event) in projectile_events.iter().enumerate() {
        let event_weapons = attack_weapons_for_event(&family_assets.attack_weapon_sources, event, &inventory_weapons)?;
        if event_weapons.is_empty() {
            continue;
        }
        let (projectile, ammunition) = runtime_dependencies(&event_weapons)?;
        attacks.push(CreatureAttackRecordVariant {
            id: format!("source_projectile_{:02}", index + 1),
            event: event.clone(),
            primary: attacks.is_empty(),
            projection: CreatureAttackRecordProjection::RangedEquipment {
                equipment: event_weapons.iter().map(|source| mapped_target_reference(source, "WEAP", mapper_state, interner)).collect::<Result<Vec<_>, _>>()?,
                projectile,
                ammunition,
            },
            damage_multiplier: attack_policy.damage_multiplier,
            chance: attack_policy.chance,
            strike_angle: attack_policy.strike_angle,
            action_point_cost: attack_policy.action_point_cost,
            target_data: attack_policy.target_data.clone(),
        });
    }
    for (index, event) in continuous_events.iter().enumerate() {
        let event_weapons = attack_weapons_for_event(&family_assets.attack_weapon_sources, event, &inventory_weapons)?;
        if event_weapons.is_empty() {
            continue;
        }
        let (projectile, ammunition) = runtime_dependencies(&event_weapons)?;
        attacks.push(CreatureAttackRecordVariant {
            id: format!("source_continuous_{:02}", index + 1),
            event: event.clone(),
            primary: attacks.is_empty(),
            projection: CreatureAttackRecordProjection::RangedEquipment {
                equipment: event_weapons.iter().map(|source| mapped_target_reference(source, "WEAP", mapper_state, interner)).collect::<Result<Vec<_>, _>>()?,
                projectile,
                ammunition,
            },
            damage_multiplier: attack_policy.damage_multiplier,
            chance: attack_policy.chance,
            strike_angle: attack_policy.strike_angle,
            action_point_cost: attack_policy.action_point_cost,
            target_data: attack_policy.target_data.clone(),
        });
    }
    {
        // FNV turrets and robots fire without a dedicated attack clip; the bridge holds the current pose and fires from the
        // weapon's equip-slot node, so each uncovered usable gun gets a clip-less row.
        let covered = attacks.iter().filter_map(|attack| match &attack.projection {
            CreatureAttackRecordProjection::RangedEquipment { equipment, .. } => Some(equipment.iter().map(|target| target.form_key.clone())),
            _ => None,
        }).flatten().collect::<BTreeSet<_>>();
        let mut ordinal = 0;
        for weapon in &inventory_weapons {
            let target = mapped_target_reference(weapon, "WEAP", mapper_state, interner)?;
            if covered.contains(&target.form_key) {
                continue;
            }
            ordinal += 1;
            let (projectile, ammunition) = runtime_dependencies(std::slice::from_ref(weapon))?;
            attacks.push(CreatureAttackRecordVariant {
                id: format!("source_clipless_ranged_{ordinal:02}"),
                event: format!("projectile_fnvfo3_clipless_{ordinal:02}"),
                primary: attacks.is_empty(),
                projection: CreatureAttackRecordProjection::RangedEquipment { equipment: vec![target], projectile, ammunition },
                damage_multiplier: attack_policy.damage_multiplier,
                chance: attack_policy.chance,
                strike_angle: attack_policy.strike_angle,
                action_point_cost: attack_policy.action_point_cost,
                target_data: attack_policy.target_data.clone(),
            });
        }
    }
    // A gun rig whose source NPC carries no weapon at all never fires in the source either, so it converts without attacks
    // instead of blocking. Likewise a rig whose attacks all need a WEAP on an NPC that owns none.
    let weapon_bound = |event: &String| family_assets.attack_weapon_sources.get(&event.to_ascii_lowercase()).is_some_and(|sources| !sources.is_empty());
    let unarmed_gun = owns_no_weapon && melee_events.iter().all(weapon_bound);
    if attacks.is_empty() && !unarmed_gun && !(melee_events.is_empty() && projectile_events.is_empty() && continuous_events.is_empty()) {
        return Err(ConversionError::InvalidData(format!(
            "no source attack matches this NPC's usable weapons (melee events {melee_events:?}, ranged {projectile_events:?}, continuous {continuous_events:?}; event weapons {:?}; usable melee {melee_weapons:?}, ranged {inventory_weapons:?}, owned {owned_equipment:?})",
            family_assets.attack_weapon_sources
        )));
    }
    let profile = template_profile.ok_or(ConversionError::InvalidData("creature projection has no resolved source profile".into()))?;
    let (_, stats_record) = stable_map_entry(winning_records, &profile.owners[1])
        .ok_or(ConversionError::InvalidData("creature profile Stats owner is absent".into()))?;
    let profile_race_data = super::profile_race_data::prepare(
        family, &profile.owners[1], stats_record, interner,
    )?;
    let race_data = match &profile_race_data.derivation.mapping {
        RaceDataMapping::Mapped { target } => target.clone(),
        RaceDataMapping::Missing { .. } => return Err(ConversionError::InvalidData("creature profile has no complete FO4 RACE.DATA mapping".into())),
    };
    let root = family_assets.rig.animation_skeleton.body_part_root(
        family
            .actual_root_node
            .as_deref()
            .ok_or_else(|| ConversionError::InvalidData("Ready family has no exact root node".to_string()))?,
    );
    let base = CreatureRecordManifest {
        target_plugin: target_plugin.to_string(),
        editor_id_prefix: editor_id_prefix.to_string(),
        form_keys: form_keys.clone(),
        editor_ids: editor_ids.clone(),
        display_name: display_name.clone(),
        body_nif,
        converted_masters: converted_masters.to_vec(),
    };
    let armor_addon_keys = body_nif_parts
        .iter()
        .map(|part| part.armor_addon_form_key.clone())
        .collect();
    let family_folder = super::movement_types::family_folder(&family.rig.skeleton_path);
    let movement_choice = if family.rig.game == LegacyCreatureGame::Oblivion {
        family.race_data.as_ref().filter(|data| data.measured_evidence.movement.as_ref().is_some_and(|movement| movement.linear.is_some()))
            .and_then(|data| data.movement_settings.oblivion_walk_min.as_ref().map(|(_, min)| {
                conv_rigs::movement_types::MovementTypeChoice::Synthesized(super::movement_types::oblivion_controller_speeds(
                    f32::from_bits(*min), f32::from_bits(data.movement_settings.f_move_base_speed_bits),
                    f32::from_bits(data.movement_settings.locomotion_multiplier_bits), profile_race_data.speed_multiplier,
                ))
            }))
    } else {
        family.indexed_motion_evidence.as_ref()
            .and_then(|motion| super::movement_types::family_movement_type(motion, profile_race_data.speed_multiplier))
    };
    let movement = movement_choice
        .map(|choice| -> Result<_, ConversionError> { Ok(conv_rigs::CreatureMovementTypes {
            default: match choice {
                conv_rigs::movement_types::MovementTypeChoice::Vanilla { local, .. } => {
                    conv_rigs::CreatureMovementType::Vanilla { form_key: TargetFormKey::new(local, "Fallout4.esm") }
                }
                conv_rigs::movement_types::MovementTypeChoice::Synthesized(speeds) => conv_rigs::CreatureMovementType::Synthesized {
                    form_key: allocate(allocator, "MOVT.creature", "movement")?,
                    editor_id: format!("{editor_id_stem}_MT"),
                    speeds,
                    sprint: None,
                },
            },
            fly: None,
        }) })
        .transpose()?;
    let race_runtime = conv_rigs::CreatureRaceRuntime {
        health: Some(f32::from(stats.health)),
        gore: super::movement_types::source_gore(traits_record, family_folder, interner),
        movement,
        ground_race: None,
        npc_skins: Vec::new(),
    };
    let _body_part_owner = template_profile.map(|profile| &profile.owners[6]).unwrap_or(&candidate.source);
    let source_body_part = source_body_part_key(template_profile.map(|profile| &profile.owners[6]).unwrap_or(&candidate.source), winning_records, singular_proxy_owner(record), interner)?;
    let mut projection = CreatureRecordProjectionManifest { race_runtime,
        race_keywords: vec![super::profile_race_data::controller_scale_keyword()],
        templates,
        equipment_slots: super::muzzle::family_equipment_slots(
            family.indexed_motion_evidence.as_ref().map(|motion| motion.weapon_attacks.as_slice()).unwrap_or_default(),
            &owned_equipment, mapper_state, retargeted_records, interner,
        )?,
        base,
        source_primary_identity: source_identity.clone(),
        race_data,
        body_parts: if let Some(source_key) = source_body_part {
            let body_record = winning_runtime_records
                .get(&(record.provenance.game, source_key.clone()))
                .copied()
                .ok_or(ConversionError::InvalidData("source BPTD is absent from winning records".into()))?;
            let dependency = dependency_records.get(&source_key);
            conv_rigs::body_parts::project_source_body_parts(
                body_record,
                legacy_game_name(record.provenance.game),
                &root,
                &family_assets.body_part_segments,
                interner,
                |row, field, raw| {
                    let Some(dependency) = dependency else {
                        return master_body_part_reference(&source_key, record.provenance.game, field, raw, mapper_state, interner);
                    };
                    let locator = format!("BPND[{row}].{field}@");
                    let reference = dependency
                        .references
                        .iter()
                        .find(|reference| {
                            reference
                                .source_locators
                                .iter()
                                .any(|value| value.starts_with(&locator))
                        })
                        .ok_or_else(|| ConversionError::Missing(format!("BPTD dependency missing {locator}")))?;
                    match &reference.resolution {
                        DependencyReferenceResolution::Followed { signature } => mapped_target_reference(&reference.target, signature, mapper_state, interner),
                        DependencyReferenceResolution::TargetIntrinsic { signature, mapped_target } => Ok(CreatureTargetRecordReference::new(signature, TargetFormKey::new(mapped_target.local, &mapped_target.plugin))),
                        _ => Err(ConversionError::InvalidData(format!("BPTD dependency {locator} is not translated"))),
                    }
                },
                |path| {
                    if path.is_empty() {
                        Ok(String::new())
                    } else {
                        family_assets.replacement_runtime_paths.get(&canonical_mesh_path(path)).cloned().ok_or_else(|| ConversionError::InvalidData(format!("unstaged BPTD replacement {path}")))
                    }
                },
            )?
        } else {
            CreatureBodyPartProjection::root_only_32(root)
        },
        body_nif_parts,
        npc_inventory: Vec::new(),
        npc_spells: Vec::new(),
        npc_death_item: None,
        npc_equipment: Vec::new(),
        variants: vec![CreatureNpcRecordVariant {
            actor_data: None,
            source_identity: source_identity.clone(),
            form_key: form_keys.npc.clone(),
            editor_id: editor_ids.npc.clone(),
            display_name,
            primary: true,
            level: stats.level,
            health: stats.health,
            action_points: stats.action_points,
            npc_inventory: Some(npc_inventory),
            npc_equipment: Some(Vec::new()),
            npc_spells: Some(npc_spells),
            npc_perks: Vec::new(),
            npc_death_item: candidate_death_item_override(npc_death_item),
        }],
        attacks,
    };
    let mut key_plan = CreatureRecordKeyPlan {
        planned_source_identity: source_identity.clone(),
        base: form_keys,
        armor_addons: armor_addon_keys,
        npc_variants: vec![CreatureNpcRecordKeyPlan {
            source_identity: source_identity.clone(),
            form_key: target(reservation),
            primary: true,
        }],
        melee_attacks: melee_key_plan,
    };
    projection.variants[0].actor_data = Some(creature_actor_projection::prepare_candidate_actor_data(
        template_profile.ok_or(ConversionError::InvalidData("creature projection has no resolved source profile".into()))?,
        winning_records, dependency_records, mapper_state, interner,
    )?);
    if let Some(style) = ranged_creature_combat_style(&projection.attacks, mapper_state, interner) {
        projection.variants[0].actor_data.as_mut().unwrap().combat_style = Some(style);
    }
    let profile = template_profile.ok_or(ConversionError::InvalidData("creature script has no resolved source profile".into()))?;
    if family.rig.game != LegacyCreatureGame::Oblivion {
        let actor_data = projection.variants[0].actor_data.as_mut().unwrap();
        actor_data.opens_doors = Some(profile.actor_flags & creature_actor_projection::SOURCE_CANT_OPEN_DOORS == 0);
        actor_data.keywords = creature_actor_projection::creature_type_keywords(stats_record, interner);
        actor_data.player_level_range = super::race_data::player_level_range(stats_record, interner);
    }
    let (_, script_owner) = stable_map_entry(winning_records, &profile.owners[9])
        .ok_or(ConversionError::Missing("creature Script template owner is missing".into()))?;
    let mut degradations = Vec::new();
    if let Some(effect) = &hit_effect
        && !projection.attacks.iter().any(|attack| attack.target_data.contact_spell.is_some())
    {
        let reason = match hit_spell {
            Some(Err(error)) => error.to_string(),
            _ => format!("no natural attack plays its animation group {}", effect.attack_group),
        };
        degradations.push(hit_effect_receipt(&candidate.source, &effect.spell, &reason));
    }
    if let Some(source_script) = exact_optional_record_form_key(script_owner, "SCRI", interner)? {
        let attached = compiled_script(FormKey { local: source_script.local, plugin: interner.intern(&source_script.plugin) }, reservation);
        let (script, omitted) = script_or_receipt(attached, &candidate.source, &source_script);
        projection.variants[0].actor_data.as_mut().unwrap().script = script;
        degradations.extend(omitted);
    }
    if let Some(leaf_key) = template_leaf {
        let branch = template_branch.as_ref().ok_or(ConversionError::InvalidData("template leaf has no source branch receipt".into()))?;
        if !branch.wrapper { return Err(ConversionError::InvalidData("secondary template leaf is only valid on the wrapper recipe".to_string())); }
        let mut leaf = projection.variants[0].clone();
        leaf.source_identity = branch.generated_identity.clone();
        leaf.form_key = leaf_key.clone();
        leaf.editor_id.push_str("_Selected");
        leaf.primary = false;
        projection.variants.push(leaf);
        key_plan.npc_variants.push(CreatureNpcRecordKeyPlan {
            source_identity: branch.generated_identity.clone(),
            form_key: leaf_key,
            primary: false,
        });
    }
    bind_attack_actor_action_conditions(&mut actor_action_records, family_assets, family, mapper_state, interner)?;
    let required_target_records = projection_dependencies(&projection);
    let batch_intent = SourceRigRecordBatchIntent {
        family_id: canonical_fnv_fo3_family_id(&family.rig),
        primary_mapping: CreaturePrimaryRecordMapping {
            source: source_identity,
            target: target(reservation),
        },
        required_target_records,
    }
    .with_actor_action_dependencies(&actor_action_records);
    let source_game = legacy_game_name(record.provenance.game);
    let initial_receipts =
        SourceRigExecutableRecipe::required_field_receipts_from_source_for_intent_with_actor_actions(
            &family_assets.rig,
            &family_assets.graph,
            &projection,
            &key_plan,
            &actor_action_records,
            &batch_intent,
            None,
            source_game,
        );
    let runtime_staged_data_root = private_staging_root.join("runtime_models").join("data");
    let runtime_model_closure = prepare_candidate_runtime_model_closure(
        candidate,
        debris_records,
        winning_runtime_records,
        runtime_model_cache,
        source_data_root,
        mod_data_roots,
        &runtime_staged_data_root,
        interner,
    )?;
    let mut converted_artifacts = family_assets.converted_artifacts.clone();
    if let Some(receipt) = &runtime_model_closure {
        converted_artifacts.extend(
            receipt
                .canonical_target_artifacts().map_err(ConversionError::external)?
                .into_iter()
                .map(|artifact| FnvFo3ConvertedArtifact {
                    source_path: runtime_staged_data_root
                        .join(path_from_runtime(&artifact.target_data_path)),
                    runtime_path: artifact.target_data_path,
                }),
        );
    }
    let source_rig = FnvFo3SourceRigAdapterInput {
        template_branch,
        profile_race_data: Some(profile_race_data),
        registry: Arc::clone(shared_recipe_registry),
        family: family.rig.clone(),
        creature_closure: family_assets.closure.clone(),
        creature_closure_request_blake3: family_assets.closure.request_blake3.clone(),
        artifact_requests: family_assets.artifact_requests.clone(),
        artifact_receipts: family_assets.artifact_receipts.clone(),
        runtime_model_closure,
        rig: family_assets.rig.clone(),
        graph: family_assets.graph.clone(),
        projection,
        key_plan,
        actor_action_records,
        batch_intent,
        field_receipts: initial_receipts,
    };
    super::candidate_adapter::FnvFo3CandidatePreparationInput {
        source: candidate.source.clone(),
        family: family.rig.clone(),
        source_rig,
        closure_staged_data_root: family_assets.closure_staged_data_root.clone(),
        converted_artifacts,
        bridge_degradations: family_assets.bridge_degradations.iter().cloned().chain(degradations).collect(),
    }.prepare_live(&evidence.recipe_registry.content_hash_blake3, source_game)
}

fn live_source_rig_field_receipts(
    bridge: &mut conv_rigs::SourceRigRecipeBridgeInput,
    source_game: &str,
) -> Vec<conv_rigs::SourceRigFieldReceipt> {
    let power_groups = Arc::new(SourceRigFieldDecision::Derived {
                source_games: vec![source_game.to_string()],
                source_fields: vec!["NiControllerSequence.name:source_attack_group".to_string(), "WEAP.DNAM.animation_type".to_string()],
                policy_id: "fnv_fo3_source_power_groups_92_96_to_fo4_power_attack_v1".to_string(),
    });
    let inert_attacks = Arc::new(SourceRigFieldDecision::Derived {
                source_games: vec![source_game.to_string()],
                source_fields: vec![
                    "effective_CREA_negative_proof:ATKD".to_string(),
                    "effective_CREA_negative_proof:ATKE".to_string(),
                ],
                policy_id: "fnv_fo3_legacy_no_attack_surface_to_inert_fo4_atkd_v1".to_string(),
    });
    let exact_projection = Arc::new(SourceRigFieldDecision::Derived {
                source_games: vec![source_game.to_string()],
                source_fields: vec![
                    "CREA".to_string(),
                    "GMST:fAVDActionPointsBase+fAVDActionPointsMult".to_string(),
                    "pair_recipe_and_dependency_receipts".to_string(),
                ],
                policy_id: "fnv_fo3_exact_creature_projection_v1".to_string(),
    });
    for receipt in &mut bridge.field_receipts {
        receipt.decision = if receipt.field.starts_with("projection.attacks[") && receipt.field.ends_with(".target_data.attack_flags") {
            power_groups.clone()
        } else if is_legacy_inert_attack_policy_field(&receipt.field) {
            inert_attacks.clone()
        } else {
            exact_projection.clone()
        };
    }
    bridge.insert_bridge_field_receipts(exact_projection);
    std::mem::take(&mut bridge.field_receipts)
}

fn candidate_death_item_override(
    death_item: Option<CreatureTargetRecordReference>,
) -> Option<Option<CreatureTargetRecordReference>> {
    death_item.map(Some)
}

fn debris_dependencies_by_game(
    records: &[RuntimeDependencyRecordReceipt],
) -> BTreeMap<LegacyCreatureGame, Vec<&RuntimeDependencyRecordReceipt>> {
    let mut by_game = BTreeMap::<_, Vec<_>>::new();
    for record in records.iter().filter(|record| record.signature == "DEBR") {
        by_game.entry(record.provenance.game).or_default().push(record);
    }
    by_game
}

#[derive(Default)]
struct RuntimeModelCache {
    records: BTreeMap<(LegacyCreatureGame, StableFormKey), Result<PreparedLegacyDebrisRecord, ConversionError>>,
    /// The checked closure of each set of debris: checking one reads and hashes every file in it, and most creatures share theirs.
    closures: BTreeMap<(LegacyCreatureGame, Vec<StableFormKey>), SourceRigRuntimeModelClosureReceipt>,
}

fn prepare_candidate_runtime_model_closure(
    candidate: &CreatureDependencyCandidateReceipt,
    debris_records: &[&RuntimeDependencyRecordReceipt],
    winning_runtime_records: &BTreeMap<(LegacyCreatureGame, StableFormKey), &Record>,
    cache: &mut RuntimeModelCache,
    source_data_root: &Path,
    mod_data_roots: &[PathBuf],
    staged_data_root: &Path,
    interner: &StringInterner,
) -> Result<Option<SourceRigRuntimeModelClosureReceipt>, ConversionError> {
    let debris = debris_records
        .iter()
        .copied()
        .filter(|record| candidate.closure_form_keys.contains(&record.source))
        .collect::<Vec<_>>();
    if debris.is_empty() {
        return Ok(None);
    }
    let closure_key = (candidate.provenance.game, debris.iter().map(|record| record.source.clone()).collect());
    if let Some(receipt) = cache.closures.get(&closure_key) {
        return Ok(Some(receipt.clone()));
    }

    let mut expectations = Vec::new();
    let mut rows = Vec::new();
    for dependency in debris {
        let cache_key = (dependency.provenance.game, dependency.source.clone());
        let prepared = if let Some(prepared) = cache.records.get(&cache_key) {
            prepared.clone()
        } else {
            let prepared = winning_runtime_records
                .get(&cache_key)
                .copied()
                .ok_or_else(|| {
                    ConversionError::InvalidData(format!(
                        "winning {:?} DEBR source {} is unavailable to stage2",
                        dependency.provenance.game, dependency.source
                    ))
                })
                .and_then(|record| {
                    prepare_legacy_debris_record(
                        dependency.provenance.game,
                        record,
                        source_data_root,
                        mod_data_roots,
                        staged_data_root,
                        interner,
                    )
                });
            cache.records.insert(cache_key, prepared.clone());
            prepared
        }?;
        expectations.extend(prepared.expectations);
        rows.extend(prepared.rows);
    }
    expectations.sort_by(|left, right| left.key.cmp(&right.key));
    rows.sort_by(|left, right| left.key.cmp(&right.key));
    let receipt = SourceRigRuntimeModelClosureReceipt {
        version: SOURCE_RIG_RUNTIME_MODEL_CLOSURE_VERSION,
        rows,
    };
    let source_game = legacy_game_name(candidate.provenance.game).to_string();
    let source_roots = BTreeMap::from([(source_game, debris_source_roots(source_data_root, mod_data_roots, candidate.provenance.game))]);
    validate_source_rig_runtime_model_closure(
        &expectations,
        &receipt,
        &source_roots,
        staged_data_root,
    ).map_err(ConversionError::external)?;
    cache.closures.insert(closure_key, receipt.clone());
    Ok(Some(receipt))
}

fn debris_source_roots(source_data_root: &Path, mod_data_roots: &[PathBuf], game: LegacyCreatureGame) -> Vec<PathBuf> {
    mod_data_roots.iter().cloned().chain([game_data_root(source_data_root, game)]).collect()
}

fn root_holding<'a>(roots: &'a [PathBuf], data_path: &str) -> &'a PathBuf {
    roots.iter()
        .find(|root| source_vfs::is_file(&root.join(path_from_runtime(data_path))))
        .unwrap_or_else(|| roots.last().expect("the base root is always present"))
}

fn prepare_legacy_debris_record(
    game: LegacyCreatureGame,
    record: &Record,
    source_data_root: &Path,
    mod_data_roots: &[PathBuf],
    staged_data_root: &Path,
    interner: &StringInterner,
) -> Result<PreparedLegacyDebrisRecord, ConversionError> {
    let support = classify_legacy_debris(record);
    if !support.is_ready() {
        return Err(ConversionError::InvalidData(format!(
            "DEBR runtime-model staging rejected source shape: {}",
            support.reason_codes.join(",")
        )));
    }
    let source_game = legacy_game_name(game);
    let source_roots = debris_source_roots(source_data_root, mod_data_roots, game);
    let source_plugin = interner
        .resolve(record.form_key.plugin)
        .ok_or_else(|| ConversionError::InvalidData("DEBR runtime-model source plugin is unresolved".to_string()))?;
    let source_record = SourceCreatureIdentity {
        namespace: source_game.to_string(),
        plugin: source_plugin.to_string(),
        local_form_id: record.form_key.local,
    };
    let model_rows = legacy_debris_model_rows(record, source_game, interner)?;
    let mut expectations = Vec::with_capacity(model_rows.len());
    let mut receipts = Vec::with_capacity(model_rows.len());
    for (row_index, row) in model_rows.into_iter().enumerate() {
        let key = SourceRigRuntimeModelRowKey {
            source_game: source_game.to_string(),
            source_record: source_record.clone(),
            source_signature: "DEBR".to_string(),
            row_index: row_index as u32,
        };
        expectations.push(SourceRigRuntimeModelRowExpectation {
            key: key.clone(),
            percentage: row.percentage,
            has_collision: row.has_collision,
            source_model_filename: row.source_model_filename.clone(),
        });

        let source_data_path = format!("meshes\\{}", row.source_model_filename);
        let target_data_path = format!("meshes\\{}", row.target_model_filename);
        let source_root = root_holding(&source_roots, &source_data_path);
        let source_path = source_root.join(path_from_runtime(&source_data_path));
        let target_path = staged_data_root.join(path_from_runtime(&target_data_path));
        let source_bytes = source_vfs::read(&source_path).map_err(|error| ConversionError::context(format!(
                "failed to read DEBR source model {}: {error}",
                source_path.display()
            ), error))?;
        let source_nif = NifFile::from_bytes(&source_bytes, Some(source_path.clone()))
            .map_err(|error| ConversionError::context(format!("failed to parse DEBR source model: {error}"), error))?;
        let namespace = row
            .target_model_filename
            .split('\\')
            .next()
            .ok_or_else(|| ConversionError::InvalidData("DEBR target model namespace is empty".to_string()))?;
        let report = convert_nif_file(
            &source_path,
            &target_path,
            source_game,
            "fo4",
            None,
            &ConvertFileOptions {
                asset_prefix: Some(namespace.to_string()),
                material_namespace: Some(namespace.to_string()),
                source_material_dir: Some(source_root.clone()),
                ..ConvertFileOptions::default()
            },
        )
        .map_err(|error| ConversionError::context(format!("DEBR NIF conversion failed: {error}"), error))?;
        if !report.supported || !report.errors.is_empty() {
            return Err(ConversionError::InvalidData(format!(
                "DEBR NIF conversion was not target-valid: {}",
                report.errors.join(";")
            )));
        }
        if !report.emitted_bgsms.is_empty() || !report.emitted_textures.is_empty() {
            return Err(ConversionError::InvalidData("DEBR NIF conversion emitted unreceipted ancillary assets".to_string()));
        }
        let target_bytes = source_vfs::read(&target_path).map_err(|error| ConversionError::context(format!(
                "failed to read converted DEBR model {}: {error}",
                target_path.display()
            ), error))?;
        let target_nif = NifFile::from_bytes(&target_bytes, Some(target_path.clone()))
            .map_err(|error| ConversionError::context(format!("failed to reread converted DEBR model: {error}"), error))?;
        let mut artifacts = BTreeMap::<String, SourceRigRuntimeModelArtifactReceipt>::new();
        insert_runtime_model_artifact(
            &mut artifacts,
            SourceRigRuntimeModelArtifactKind::Nif,
            vec![source_data_path.clone()],
            target_data_path.clone(),
            &target_bytes,
        )?;
        stage_debris_referenced_assets(
            &source_nif,
            &target_nif,
            namespace,
            &source_roots,
            staged_data_root,
            &mut artifacts,
        )?;
        receipts.push(SourceRigRuntimeModelRowReceipt {
            key,
            percentage: row.percentage,
            has_collision: row.has_collision,
            source_model_filename: row.source_model_filename,
            source_data_path,
            source_byte_len: source_bytes.len() as u64,
            source_blake3: blake3::hash(&source_bytes).to_hex().to_string(),
            target_model_filename: row.target_model_filename,
            target_data_path,
            target_byte_len: target_bytes.len() as u64,
            target_blake3: blake3::hash(&target_bytes).to_hex().to_string(),
            artifacts: artifacts.into_values().collect(),
        });
    }
    Ok(PreparedLegacyDebrisRecord {
        expectations,
        rows: receipts,
    })
}

fn stage_debris_referenced_assets(
    source_nif: &NifFile,
    target_nif: &NifFile,
    namespace: &str,
    source_roots: &[PathBuf],
    staged_data_root: &Path,
    artifacts: &mut BTreeMap<String, SourceRigRuntimeModelArtifactReceipt>,
) -> Result<(), ConversionError> {
    let source_references = source_nif.referenced_asset_paths();
    let source_textures = source_references
        .textures
        .iter()
        .map(|path| mk_core::asset_path::to_forward_lower(path))
        .collect::<BTreeSet<_>>();
    let source_materials = source_references
        .materials
        .iter()
        .map(|path| mk_core::asset_path::to_forward_lower(path))
        .collect::<BTreeSet<_>>();
    let target_references = target_nif.referenced_asset_paths();
    for target in &target_references.textures {
        let source = source_path_for_namespaced_target(target, "textures", namespace)?;
        if !source_textures.contains(&mk_core::asset_path::to_forward_lower(&source)) {
            return Err(ConversionError::InvalidData(format!(
                "converted DEBR NIF texture {target:?} lacks exact source reference evidence"
            )));
        }
        stage_debris_runtime_asset(
            SourceRigRuntimeModelArtifactKind::Dds,
            &source,
            target,
            source_roots,
            staged_data_root,
            artifacts,
        )?;
    }
    for target in &target_references.materials {
        let source = source_path_for_namespaced_target(target, "materials", namespace)?;
        if !source_materials.contains(&mk_core::asset_path::to_forward_lower(&source)) {
            return Err(ConversionError::InvalidData(format!(
                "converted DEBR NIF material {target:?} lacks exact source reference evidence"
            )));
        }
        let kind = if target.to_ascii_lowercase().ends_with(".bgsm") {
            SourceRigRuntimeModelArtifactKind::Bgsm
        } else if target.to_ascii_lowercase().ends_with(".bgem") {
            SourceRigRuntimeModelArtifactKind::Bgem
        } else {
            return Err(ConversionError::Unsupported(format!("unsupported DEBR material path {target:?}")));
        };
        stage_debris_runtime_asset(
            kind,
            &source,
            target,
            source_roots,
            staged_data_root,
            artifacts,
        )?;
        let staged_material = staged_data_root.join(path_from_runtime(target));
        for texture in materials_native::texture_paths::read_material_texture_paths(&staged_material) {
            stage_debris_runtime_asset(
                SourceRigRuntimeModelArtifactKind::Dds,
                &texture,
                &texture,
                source_roots,
                staged_data_root,
                artifacts,
            )?;
        }
    }
    Ok(())
}

fn stage_debris_runtime_asset(
    kind: SourceRigRuntimeModelArtifactKind,
    source_data_path: &str,
    target_data_path: &str,
    source_roots: &[PathBuf],
    staged_data_root: &Path,
    artifacts: &mut BTreeMap<String, SourceRigRuntimeModelArtifactReceipt>,
) -> Result<(), ConversionError> {
    let source_data_path = runtime_backslashes(source_data_path)?;
    let target_data_path = runtime_backslashes(target_data_path)?;
    let source_path = root_holding(source_roots, &source_data_path).join(path_from_runtime(&source_data_path));
    let target_path = staged_data_root.join(path_from_runtime(&target_data_path));
    let bytes = source_vfs::read(&source_path).map_err(|error| ConversionError::context(format!(
            "failed to read DEBR runtime asset {}: {error}",
            source_path.display()
        ), error))?;
    write_exact_staged_asset(&target_path, &bytes)?;
    insert_runtime_model_artifact(
        artifacts,
        kind,
        vec![source_data_path],
        target_data_path,
        &bytes,
    )
}

fn insert_runtime_model_artifact(
    artifacts: &mut BTreeMap<String, SourceRigRuntimeModelArtifactReceipt>,
    kind: SourceRigRuntimeModelArtifactKind,
    mut source_paths: Vec<String>,
    target_data_path: String,
    bytes: &[u8],
) -> Result<(), ConversionError> {
    source_paths.sort_by_key(|path| mk_core::asset_path::to_forward_lower(path));
    source_paths.dedup_by(|left, right| mk_core::asset_path::to_forward_lower(left) == mk_core::asset_path::to_forward_lower(right));
    let key = mk_core::asset_path::to_forward_lower(&target_data_path);
    let hash = blake3::hash(bytes).to_hex().to_string();
    match artifacts.get_mut(&key) {
        Some(existing)
            if existing.kind != kind
                || existing.byte_len != bytes.len() as u64
                || !existing.blake3.eq_ignore_ascii_case(&hash) =>
        {
            Err(ConversionError::Conflict(format!(
                "DEBR runtime target {target_data_path:?} has conflicting artifacts"
            )))
        }
        Some(existing) => {
            existing.source_paths.extend(source_paths);
            existing
                .source_paths
                .sort_by_key(|path| mk_core::asset_path::to_forward_lower(path));
            existing
                .source_paths
                .dedup_by(|left, right| mk_core::asset_path::to_forward_lower(left) == mk_core::asset_path::to_forward_lower(right));
            Ok(())
        }
        None => {
            artifacts.insert(
                key,
                SourceRigRuntimeModelArtifactReceipt {
                    kind,
                    source_paths,
                    target_data_path,
                    byte_len: bytes.len() as u64,
                    blake3: hash,
                },
            );
            Ok(())
        }
    }
}

fn source_path_for_namespaced_target(
    target: &str,
    root: &str,
    namespace: &str,
) -> Result<String, ConversionError> {
    let canonical = mk_core::asset_path::to_forward_lower(target);
    let mut parts = canonical.split('/').collect::<Vec<_>>();
    if parts.first().copied() != Some(root) || parts.len() < 2 {
        return Err(ConversionError::InvalidData(format!("invalid DEBR referenced asset path {target:?}")));
    }
    if parts
        .get(1)
        .is_some_and(|part| part.eq_ignore_ascii_case(namespace))
    {
        parts.remove(1);
    }
    Ok(parts.join("\\"))
}

fn write_exact_staged_asset(path: &Path, bytes: &[u8]) -> Result<(), ConversionError> {
    if source_vfs::is_file(&path) {
        let existing = source_vfs::read(path).map_err(|error| ConversionError::context(format!("failed to reread staged asset {}: {error}", path.display()), error))?;
        if existing != bytes {
            return Err(ConversionError::Conflict(format!(
                "staged DEBR runtime path {} has conflicting bytes",
                path.display()
            )));
        }
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| ConversionError::InvalidData(format!("staged DEBR asset {} has no parent", path.display())))?;
    fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!(
            "failed to create staged DEBR asset directory {}: {error}",
            parent.display()
        ), error))?;
    fs::write(path, bytes)
        .map_err(|error| ConversionError::context(format!("failed to stage DEBR asset {}: {error}", path.display()), error))
}

fn runtime_backslashes(path: &str) -> Result<String, ConversionError> {
    let path = path.trim().replace('/', "\\");
    if path.is_empty()
        || path.starts_with('\\')
        || path.contains(':')
        || path
            .split('\\')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(ConversionError::InvalidData(format!("invalid DEBR runtime asset path {path:?}")));
    }
    Ok(path)
}

fn path_from_runtime(path: &str) -> PathBuf {
    path.replace('/', "\\").split('\\').collect()
}

fn candidate_editor_id_stem(
    prefix: &str,
    game: LegacyCreatureGame,
    local: u32,
) -> Result<String, ConversionError> {
    let prefix = prefix.trim().trim_end_matches('_');
    if prefix.is_empty()
        || !prefix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(
            ConversionError::InvalidData("editor-id prefix must contain only ASCII letters, digits, and '_'".to_string()),
        );
    }
    Ok(format!(
        "{prefix}_Creature_{}_{local:06X}",
        legacy_game_name(game)
    ))
}

#[allow(clippy::too_many_arguments)]
fn shared_unarmed_weapon(
    allocator: &mut FormKeyMapper<'_>,
    interner: &StringInterner,
    target_plugin: &str,
    editor_id_prefix: &str,
    game: LegacyCreatureGame,
    reach: f32,
    damage: u16,
    attack_seconds: f32,
    action_point_cost: f32,
) -> Result<(TargetFormKey, String), ConversionError> {
    let game = legacy_game_name(game);
    let form_key = super::keyed_form_key(
        allocator,
        interner,
        "WEAP.creature_unarmed_shared",
        format_args!("{game}|reach={reach}|damage={damage}|seconds={attack_seconds}|ap={action_point_cost}"),
    )?;
    let prefix = editor_id_prefix.trim().trim_end_matches('_');
    Ok((
        TargetFormKey::new(form_key.local, target_plugin),
        format!("{prefix}_Creature_{game}_Unarmed_{:06X}", form_key.local),
    ))
}

fn source_display_name(
    record: &Record,
    recipe: &super::recipe::CreatureRecordRecipeEntry,
    interner: &StringInterner,
) -> String {
    record
        .fields
        .iter()
        .find(|field| field.sig.as_str() == "FULL")
        .and_then(|field| match field.value {
            FieldValue::String(value) => interner.resolve(value),
            _ => None,
        })
        .filter(|value| !value.trim().is_empty())
        .or(recipe.editor_id.as_deref())
        .unwrap_or("Legacy Creature")
        .to_string()
}

pub fn source_body_part_key(
    source: &StableFormKey,
    records: &BTreeMap<StableFormKey, &Record>,
    visual_owner: Option<&StableFormKey>,
    interner: &StringInterner,
) -> Result<Option<StableFormKey>, ConversionError> {
    let (_, owner) = resolve_template_group_record(
        source, TEMPLATE_MODEL_ANIMATION, records, visual_owner, interner,
    )?;
    exact_optional_record_form_key(owner, "PNAM", interner)
}

pub fn resolve_template_group_record<'a>(
    source: &StableFormKey,
    group_flag: u16,
    records: &'a BTreeMap<StableFormKey, &'a Record>,
    singular_proxy_owner: Option<&StableFormKey>,
    interner: &StringInterner,
) -> Result<(StableFormKey, &'a Record), ConversionError> {
    let mut current = source.clone();
    let mut last_creature = None;
    let mut visited = BTreeSet::new();
    loop {
        if !visited.insert(canonical_recipe_source_key(&current)) {
            return Err(ConversionError::InvalidData(format!(
                "template group 0x{group_flag:04X} cycles at {current}"
            )));
        }
        let Some((resolved_source, record)) = stable_map_entry(records, &current) else {
            // A master's template the run does not carry: GECK copied its fields, models included, into the creature. It is settled
            // before the proxy jump, which would lead a creature that is its own visual owner back to itself.
            let uncarried_master = last_creature.as_ref().is_some_and(|(owner, _): &(StableFormKey, _)| !owner.plugin.eq_ignore_ascii_case(&current.plugin));
            if uncarried_master && let Some(owner) = last_creature {
                return Ok(owner);
            }
            if let Some(owner) = singular_proxy_owner
                && &current != owner
            {
                current = owner.clone();
                continue;
            }
            if group_flag != TEMPLATE_MODEL_ANIMATION
                && let Some(owner) = last_creature
            {
                return Ok(owner);
            }
            return Err(ConversionError::InvalidData(format!(
                "template group 0x{group_flag:04X} target {current} is not a winning CREA"
            )));
        };
        current = resolved_source.clone();
        let record = *record;
        last_creature = Some((current.clone(), record));
        let template = legacy_template_target(record, interner)?;
        if template.is_none() {
            return Ok((current, record));
        }
        let flags = legacy_template_flags(record, interner)?;
        if flags & group_flag == 0 {
            return Ok((current, record));
        }
        current = template.expect("template presence was checked");
    }
}

fn candidate_template_group_record<'a>(
    source: &StableFormKey,
    group_flag: u16,
    records: &'a BTreeMap<StableFormKey, &'a Record>,
    singular_proxy_owner: Option<&StableFormKey>,
    profile: Option<&LegacyTemplateProfile>,
    interner: &StringInterner,
) -> Result<(StableFormKey, &'a Record), ConversionError> {
    if let Some(profile) = profile {
        let owner = &profile.owners[group_flag.trailing_zeros() as usize];
        return stable_map_entry(records, owner)
            .map(|(key, record)| (key.clone(), *record))
            .ok_or_else(|| ConversionError::InvalidData(format!("selected creature template owner {owner} is unavailable")));
    }
    resolve_template_group_record(source, group_flag, records, singular_proxy_owner, interner)
}

fn singular_proxy_owner(
    record: &super::recipe::CreatureRecordRecipeEntry,
) -> Option<&StableFormKey> {
    match &record.disposition {
        CreatureRecordRecipeDisposition::Proxy {
            terminal_visual_owners,
            ..
        } => terminal_visual_owners
            .as_slice()
            .first()
            .filter(|_| terminal_visual_owners.len() == 1),
        _ => None,
    }
}

fn legacy_template_flags(record: &Record, interner: &StringInterner) -> Result<u16, ConversionError> {
    let value = record
        .fields
        .iter()
        .find(|field| field.sig.as_str() == "ACBS")
        .map(|field| &field.value)
        .ok_or_else(|| ConversionError::InvalidData("CREA.ACBS is absent".to_string()))?;
    let flags = match value {
        FieldValue::Struct(fields) => fields
            .iter()
            .find(|(name, _)| interner.resolve(*name) == Some("template_flags"))
            .and_then(|(_, value)| integer_value(value)),
        FieldValue::Bytes(bytes) if bytes.len() >= 24 => {
            Some(i64::from(u16::from_le_bytes([bytes[22], bytes[23]])))
        }
        FieldValue::Bytes(bytes) if bytes.len() == 16 => Some(0),
        _ => None,
    }
    .and_then(|value| u16::try_from(value).ok())
    .ok_or_else(|| ConversionError::InvalidData("CREA.ACBS.template_flags is undecodable".to_string()))?;
    Ok(flags)
}

fn legacy_template_target(
    record: &Record,
    interner: &StringInterner,
) -> Result<Option<StableFormKey>, ConversionError> {
    let targets = record
        .fields
        .iter()
        .filter(|field| field.sig.as_str() == "TPLT")
        .flat_map(|field| form_keys_in_value(&field.value))
        .map(|target| {
            interner
                .resolve(target.plugin)
                .map(|plugin| StableFormKey {
                    local: target.local,
                    plugin: plugin.to_string(),
                })
                .ok_or_else(|| ConversionError::InvalidData("CREA.TPLT plugin symbol is unresolved".to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    match targets.as_slice() {
        [] => Ok(None),
        [target] => Ok(Some(target.clone())),
        _ => Err(ConversionError::InvalidData(format!("CREA has {} decoded TPLT targets", targets.len()))),
    }
}

fn form_keys_in_value(value: &FieldValue) -> Vec<FormKey> {
    match value {
        FieldValue::FormKey(form_key) => vec![*form_key],
        FieldValue::List(values) => values.iter().flat_map(form_keys_in_value).collect(),
        FieldValue::Struct(fields) => fields
            .iter()
            .flat_map(|(_, value)| form_keys_in_value(value))
            .collect(),
        _ => Vec::new(),
    }
}

/// `EITM` with the attack animation group (`EAMT`) that applies it.
#[derive(Debug, PartialEq, Eq)]
struct CreatureHitEffect {
    spell: StableFormKey,
    attack_group: u16,
}

impl CreatureHitEffect {
    const ANY_ATTACK: u16 = 255;

    fn applies_to(&self, group: Option<u8>) -> bool {
        self.attack_group == Self::ANY_ATTACK || group.is_some_and(|group| u16::from(group) == self.attack_group)
    }
}

fn creature_hit_effect(record: &Record, interner: &StringInterner) -> Result<Option<CreatureHitEffect>, ConversionError> {
    let Some(spell) = exact_optional_record_form_key(record, "EITM", interner)? else { return Ok(None) };
    let animation = record.fields.iter().find(|field| field.sig.as_str() == "EAMT").map(|field| &field.value);
    let attack_group = match animation {
        None => Some(CreatureHitEffect::ANY_ATTACK),
        Some(FieldValue::Uint(group)) => u16::try_from(*group).ok(),
        Some(FieldValue::Int(group)) => u16::try_from(*group).ok(),
        Some(FieldValue::Bytes(bytes)) => bytes.as_slice().try_into().ok().map(u16::from_le_bytes),
        _ => None,
    }
    .ok_or_else(|| ConversionError::InvalidData(format!("creature attack effect {spell} has no readable EAMT animation: {animation:?}")))?;
    Ok(Some(CreatureHitEffect { spell, attack_group }))
}

fn hit_effect_receipt(creature: &StableFormKey, spell: &StableFormKey, reason: &str) -> conv_rigs::CreatureDegradationReceipt {
    let mut receipt = conv_rigs::CreatureDegradationReceipt {
        code: "creature_hit_effect_omitted".into(),
        detail: format!("EITM {spell}: {reason}"),
        policy_id: "fnv_fo3_creature_hit_effect_v1".into(),
        disposition: conv_rigs::CreatureFallbackDisposition::Omitted,
        affected_source_keys: vec![creature.to_string(), spell.to_string()],
        source_signature: Some("SPEL".into()),
    };
    receipt.canonicalize();
    receipt
}

fn script_or_receipt<T>(
    attached: Result<T, ConversionError>,
    creature: &StableFormKey,
    script: &StableFormKey,
) -> (Option<T>, Option<conv_rigs::CreatureDegradationReceipt>) {
    let error = match attached {
        Ok(attachment) => return (Some(attachment), None),
        Err(error) => error,
    };
    let mut receipt = conv_rigs::CreatureDegradationReceipt {
        code: "creature_script_omitted".into(),
        detail: format!("SCRI {script}: {error}"),
        policy_id: "fnv_fo3_creature_script_attach_or_omit_v1".into(),
        disposition: conv_rigs::CreatureFallbackDisposition::Omitted,
        affected_source_keys: vec![creature.to_string(), script.to_string()],
        source_signature: Some("SCPT".into()),
    };
    receipt.canonicalize();
    (None, Some(receipt))
}

fn exact_optional_record_form_key(
    record: &Record,
    signature: &str,
    interner: &StringInterner,
) -> Result<Option<StableFormKey>, ConversionError> {
    let fields = record
        .fields
        .iter()
        .filter(|field| field.sig.as_str() == signature)
        .collect::<Vec<_>>();
    let field = match fields.as_slice() {
        [] => return Ok(None),
        [field] => *field,
        _ => return Err(ConversionError::InvalidData(format!("CREA has {} {signature} fields", fields.len()))),
    };
    match &field.value {
        FieldValue::FormKey(form_key) if form_key.local == 0 => Ok(None),
        FieldValue::FormKey(form_key) => interner
            .resolve(form_key.plugin)
            .map(|plugin| {
                Some(StableFormKey {
                    local: form_key.local,
                    plugin: plugin.to_string(),
                })
            })
            .ok_or_else(|| ConversionError::InvalidData(format!("CREA.{signature} plugin symbol is unresolved"))),
        FieldValue::Bytes(bytes) if bytes.len() == 4 && bytes.iter().all(|byte| *byte == 0) => {
            Ok(None)
        }
        FieldValue::Uint(0) | FieldValue::Int(0) => Ok(None),
        _ => Err(ConversionError::InvalidData(format!(
            "CREA.{signature} is not one decoded FormKey or null"
        ))),
    }
}

fn direct_followed_sources(
    record: &RuntimeDependencyRecordReceipt,
    signature: &str,
) -> Vec<StableFormKey> {
    record
        .references
        .iter()
        .filter_map(|reference| match &reference.resolution {
            DependencyReferenceResolution::Followed { signature: actual }
                if actual == signature =>
            {
                Some(reference.target.clone())
            }
            _ => None,
        })
        .collect()
}

fn direct_followed_sources_at_locator(
    record: &RuntimeDependencyRecordReceipt,
    signature: &str,
    locator_prefix: &str,
) -> Vec<StableFormKey> {
    let mut sources = record
        .references
        .iter()
        .filter_map(|reference| {
            let order = reference
                .source_locators
                .iter()
                .filter_map(|locator| locator_index(locator, locator_prefix))
                .min()?;
            match &reference.resolution {
                DependencyReferenceResolution::Followed { signature: actual }
                    if actual == signature =>
                {
                    Some((order, reference.target.clone()))
                }
                _ => None,
            }
        })
        .collect::<Vec<_>>();
    sources.sort_by_key(|(order, source)| (*order, source.clone()));
    sources.into_iter().map(|(_, source)| source).collect()
}

/// A link of a master's body-part record, by its raw FormID: index 0 is the game's base master, any other the record's
/// own plugin. shortcut: holds for FNV/FO3 DLCs, which master only the base game.
fn master_body_part_reference(
    owner: &StableFormKey,
    game: LegacyCreatureGame,
    field: &str,
    raw: u32,
    mapper_state: &MapperState,
    interner: &StringInterner,
) -> Result<CreatureTargetRecordReference, ConversionError> {
    let base = match game {
        LegacyCreatureGame::Fnv => "FalloutNV.esm",
        LegacyCreatureGame::Fo3 => "Fallout3.esm",
        LegacyCreatureGame::Oblivion => "Oblivion.esm",
    };
    let plugin = if raw >> 24 == 0 { base.to_string() } else { owner.plugin.clone() };
    let signature = conv_rigs::body_parts::source_body_part_link_signature(legacy_game_name(game), field)?;
    mapped_target_reference(&StableFormKey { local: raw & 0x00FF_FFFF, plugin }, &signature, mapper_state, interner)
}

fn retargeted_sources_at_locator(
    record: &RuntimeDependencyRecordReceipt,
    retargeted_records: &BTreeMap<StableFormKey, RetargetedRecord>,
    signature: &str,
    locator_prefix: &str,
) -> Vec<StableFormKey> {
    record.references.iter()
        .filter(|reference| reference.source_locators.iter().any(|locator| locator.starts_with(locator_prefix)))
        .filter(|reference| matches!(&reference.resolution, DependencyReferenceResolution::TargetIntrinsic { signature: kind, mapped_target }
            if kind == "retargeted" && stable_map_entry(retargeted_records, mapped_target).is_some_and(|(_, record)| record.signature == signature)))
        .map(|reference| reference.target.clone())
        .collect()
}

pub fn exact_inventory_weapon_sources(
    inventory: &RuntimeDependencyRecordReceipt,
    direct_weapons: &[StableFormKey],
    records: &BTreeMap<StableFormKey, &RuntimeDependencyRecordReceipt>,
) -> Result<Vec<StableFormKey>, ConversionError> {
    let mut weapons = direct_weapons.iter().cloned().collect::<BTreeSet<_>>();
    for list in inventory_leveled_lists(inventory, records)? {
        weapons.extend(direct_followed_sources(list, "WEAP"));
    }
    Ok(weapons.into_iter().collect())
}

fn inventory_leveled_lists<'r>(
    inventory: &RuntimeDependencyRecordReceipt,
    records: &BTreeMap<StableFormKey, &'r RuntimeDependencyRecordReceipt>,
) -> Result<Vec<&'r RuntimeDependencyRecordReceipt>, ConversionError> {
    let mut lists = Vec::new();
    let mut pending_lists = direct_followed_sources_at_locator(inventory, "LVLI", "CNTO[");
    let mut visited_lists = BTreeSet::new();
    while let Some(list) = pending_lists.pop() {
        if !visited_lists.insert(canonical_recipe_source_key(&list)) {
            continue;
        }
        let (_, receipt) = stable_map_entry(records, &list)
            .ok_or_else(|| ConversionError::InvalidData(format!("inventory LVLI dependency receipt {list} is absent")))?;
        if receipt.signature != "LVLI" {
            return Err(ConversionError::InvalidData(format!(
                "inventory LVLI dependency {list} resolved as {}",
                receipt.signature
            )));
        }
        pending_lists.extend(direct_followed_sources(receipt, "LVLI"));
        lists.push(*receipt);
    }
    Ok(lists)
}

/// The ranged or melee weapons an inventory reaches that a FO3 run retargets onto FNV.esm. They are no source record of
/// this run, so the source-record weapon lists never see them; without this, a super mutant whose rifle comes from a
/// shared list never attacks with it.
fn retargeted_inventory_weapons(
    inventory: &RuntimeDependencyRecordReceipt,
    records: &BTreeMap<StableFormKey, &RuntimeDependencyRecordReceipt>,
    retargeted_records: &BTreeMap<StableFormKey, RetargetedRecord>,
    ranged: bool,
) -> Result<Vec<StableFormKey>, ConversionError> {
    Ok(retargeted_inventory_sources(inventory, records)?.into_iter()
        .filter(|(_, mapped_target)| stable_map_entry(retargeted_records, mapped_target)
            .is_some_and(|(_, record)| record.signature == "WEAP" && record.ranged_weapon == ranged))
        .map(|(source, _)| source).collect())
}

pub(super) fn retargeted_inventory_sources(
    inventory: &RuntimeDependencyRecordReceipt,
    records: &BTreeMap<StableFormKey, &RuntimeDependencyRecordReceipt>,
) -> Result<Vec<(StableFormKey, StableFormKey)>, ConversionError> {
    let rows = inventory.references.iter()
        .filter(|reference| reference.source_locators.iter().any(|locator| locator.starts_with("CNTO[")));
    let nested = inventory_leveled_lists(inventory, records)?.into_iter().flat_map(|list| list.references.iter());
    Ok(rows.chain(nested).filter_map(|reference| match &reference.resolution {
        DependencyReferenceResolution::TargetIntrinsic { signature, mapped_target } if signature == "retargeted" =>
            Some((reference.target.clone(), mapped_target.clone())),
        _ => None,
    }).collect::<BTreeSet<_>>().into_iter().collect())
}

pub fn exact_embedded_inventory_weapon_sources(
    inventory_weapons: &[StableFormKey],
    traits: &RuntimeDependencyRecordReceipt,
    records: &BTreeMap<StableFormKey, &RuntimeDependencyRecordReceipt>,
) -> Result<Vec<StableFormKey>, ConversionError> {
    let lists = direct_followed_sources_at_locator(traits, "FLST", "LNAM[");
    let [list] = lists.as_slice() else {
        if lists.is_empty() { return Ok(Vec::new()); }
        return Err(ConversionError::InvalidData(format!("creature traits {} has {} weapon admissibility lists", traits.source, lists.len())));
    };
    let (_, receipt) = stable_map_entry(records, list)
        .ok_or_else(|| ConversionError::InvalidData(format!("creature weapon FLST dependency receipt {list} is absent")))?;
    if receipt.signature != "FLST" { return Err(ConversionError::InvalidData(format!("creature weapon list {list} is not FLST"))); }
    let admitted = direct_followed_sources_at_locator(receipt, "WEAP", "LNAM[")
        .iter().map(canonical_recipe_source_key).collect::<BTreeSet<_>>();
    Ok(inventory_weapons.iter().filter(|weapon| admitted.contains(&canonical_recipe_source_key(weapon))).cloned().collect())
}

fn stable_map_entry<'a, T>(
    records: &'a BTreeMap<StableFormKey, T>,
    source: &StableFormKey,
) -> Option<(&'a StableFormKey, &'a T)> {
    records.get_key_value(source).or_else(|| {
        records.iter().find(|(candidate, _)| {
            candidate.local == source.local && candidate.plugin.eq_ignore_ascii_case(&source.plugin)
        })
    })
}

fn locator_index(locator: &str, prefix: &str) -> Option<usize> {
    let suffix = locator.strip_prefix(prefix)?;
    suffix.split_once(']')?.0.parse().ok()
}

fn exact_inventory_entries(
    source_record: &Record,
    dependency_record: &RuntimeDependencyRecordReceipt,
    retargeted_records: &BTreeMap<StableFormKey, RetargetedRecord>,
    mapper_state: &MapperState,
    interner: &StringInterner,
) -> Result<Vec<CreatureNpcInventoryEntry>, ConversionError> {
    let mut entries = Vec::new();
    let mut conto_index = 0usize;
    let mut coed_index = 0usize;
    for (field_index, field) in source_record.fields.iter().enumerate() {
        if field.sig.as_str() != "CNTO" {
            if field.sig.as_str() == "COED" {
                coed_index += 1;
            }
            continue;
        }
        let index = conto_index;
        conto_index += 1;
        let references = dependency_record
            .references
            .iter()
            .filter(|reference| {
                reference
                    .source_locators
                    .iter()
                    .any(|locator| locator_index(locator, "CNTO[") == Some(index))
            })
            .collect::<Vec<_>>();
        let [reference] = references.as_slice() else {
            return Err(ConversionError::InvalidData(format!(
                "CNTO[{index}] resolved {} dependency references",
                references.len()
            )));
        };
        let signature = match &reference.resolution {
            DependencyReferenceResolution::Followed { signature } => signature.as_str(),
            DependencyReferenceResolution::TargetIntrinsic { signature, mapped_target } if signature == "retargeted" => {
                stable_map_entry(retargeted_records, mapped_target)
                    .map(|(_, record)| record.signature.as_str())
                    .ok_or_else(|| ConversionError::InvalidData(format!(
                        "CNTO[{index}] retargeted dependency {} has no record in {}",
                        reference.target, mapped_target.plugin
                    )))?
            }
            // shortcut: preview creatures omit ingredient loot and the scrolls the translate refuses; remove when both convert.
            DependencyReferenceResolution::OutOfRuntimeScope { signature }
                if matches!(signature.as_str(), "INGR" | "BOOK") && dependency_record.provenance.game == LegacyCreatureGame::Oblivion => continue,
            resolution => {
                return Err(ConversionError::InvalidData(format!(
                    "CNTO[{index}] dependency {} is not runtime-followed: {resolution:?}",
                    reference.target
                )));
            }
        };
        let count = inventory_count(&field.value, interner)
            .ok_or_else(|| ConversionError::InvalidData(format!("CNTO[{index}].count is undecodable")))?;
        if let Some(item) = inventory_item(&field.value, interner) {
            let plugin = interner
                .resolve(item.plugin)
                .ok_or_else(|| ConversionError::InvalidData(format!("CNTO[{index}].item plugin symbol is unresolved")))?;
            if item.local != reference.target.local
                || !plugin.eq_ignore_ascii_case(&reference.target.plugin)
            {
                return Err(ConversionError::InvalidData(format!(
                    "CNTO[{index}].item differs from dependency locator receipt"
                )));
            }
        }
        entries.push(CreatureNpcInventoryEntry {
            target_record: mapped_target_reference(
                &reference.target,
                signature,
                mapper_state,
                interner,
            )?,
            count,
            ownership: source_record
                .fields
                .get(field_index + 1)
                .filter(|field| field.sig.as_str() == "COED")
                .map(|field| {
                    exact_inventory_ownership(
                        &field.value,
                        coed_index,
                        dependency_record,
                        mapper_state,
                        interner,
                    )
                })
                .transpose()?,
        });
    }
    Ok(entries)
}

fn exact_inventory_ownership(
    value: &FieldValue,
    coed_index: usize,
    dependency_record: &RuntimeDependencyRecordReceipt,
    mapper_state: &MapperState,
    interner: &StringInterner,
) -> Result<CreatureNpcInventoryOwnership, ConversionError> {
    if let FieldValue::Bytes(bytes) = value {
        if bytes.len() != 12 {
            return Err(ConversionError::InvalidData(format!(
                "COED[{coed_index}] is not the exact 12-byte layout"
            )));
        }
        let owner_raw = u32::from_le_bytes(bytes[0..4].try_into().expect("COED size checked"));
        let rank_or_global_raw =
            u32::from_le_bytes(bytes[4..8].try_into().expect("COED size checked"));
        let condition = f32::from_le_bytes(bytes[8..12].try_into().expect("COED size checked"));
        if !condition.is_finite() || condition < 0.0 {
            return Err(ConversionError::InvalidData(format!(
                "COED[{coed_index}].item_condition is invalid: {condition}"
            )));
        }
        let owner_reference = ownership_reference_at_locator(
            owner_raw,
            dependency_record,
            &format!("COED[{coed_index}].owner"),
            mapper_state,
            interner,
        )?;
        if owner_reference
            .as_ref()
            .is_some_and(|owner| owner.signature == "FACT")
        {
            return Ok(CreatureNpcInventoryOwnership::FactionRank {
                faction: owner_reference.expect("FACT owner was checked"),
                required_rank: rank_or_global_raw as i32,
                condition,
            });
        }
        let global = ownership_reference_at_locator(
            rank_or_global_raw,
            dependency_record,
            &format!("COED[{coed_index}].global_variable_required_rank"),
            mapper_state,
            interner,
        )?;
        return Ok(CreatureNpcInventoryOwnership::OwnerGlobal {
            owner: owner_reference,
            global,
            condition,
        });
    }
    let FieldValue::Struct(fields) = value else {
        return Err(ConversionError::InvalidData(format!(
            "COED[{coed_index}] is not a decoded struct or 12-byte layout"
        )));
    };
    let owner = named_value(fields, "owner", interner)
        .ok_or_else(|| ConversionError::InvalidData(format!("COED[{coed_index}].owner is absent")))?;
    let owner_reference = ownership_reference(
        owner,
        dependency_record,
        &format!("COED[{coed_index}].owner"),
        mapper_state,
        interner,
    )?;
    let rank_or_global = named_value(fields, "global_variable_required_rank", interner)
        .ok_or_else(|| ConversionError::InvalidData(format!("COED[{coed_index}].global_variable_required_rank is absent")))?;
    let condition = named_value(fields, "item_condition", interner)
        .and_then(numeric_f32)
        .ok_or_else(|| ConversionError::InvalidData(format!("COED[{coed_index}].item_condition is undecodable")))?;
    if owner_reference
        .as_ref()
        .is_some_and(|owner| owner.signature == "FACT")
    {
        let required_rank = integer_value(rank_or_global)
            .and_then(|rank| i32::try_from(rank).ok())
            .ok_or_else(|| ConversionError::InvalidData(format!("COED[{coed_index}].required_rank is undecodable")))?;
        return Ok(CreatureNpcInventoryOwnership::FactionRank {
            faction: owner_reference.expect("FACT owner was checked"),
            required_rank,
            condition,
        });
    }
    let global = ownership_reference(
        rank_or_global,
        dependency_record,
        &format!("COED[{coed_index}].global_variable_required_rank"),
        mapper_state,
        interner,
    )?;
    Ok(CreatureNpcInventoryOwnership::OwnerGlobal {
        owner: owner_reference,
        global,
        condition,
    })
}

fn ownership_reference_at_locator(
    raw: u32,
    dependency_record: &RuntimeDependencyRecordReceipt,
    locator: &str,
    mapper_state: &MapperState,
    interner: &StringInterner,
) -> Result<Option<CreatureTargetRecordReference>, ConversionError> {
    if raw == 0 {
        return Ok(None);
    }
    let references = dependency_record
        .references
        .iter()
        .filter(|reference| {
            reference
                .source_locators
                .iter()
                .any(|source_locator| source_locator == locator)
        })
        .collect::<Vec<_>>();
    let [reference] = references.as_slice() else {
        return Err(ConversionError::InvalidData(format!(
            "{locator} resolved {} dependency references",
            references.len()
        )));
    };
    let signature = match &reference.resolution {
        DependencyReferenceResolution::Followed { signature } => signature,
        DependencyReferenceResolution::TargetIntrinsic { signature, .. } if signature == "retargeted" => signature,
        resolution => {
            return Err(ConversionError::InvalidData(format!(
                "{locator} dependency {} is not runtime-followed: {resolution:?}",
                reference.target
            )));
        }
    };
    Ok(Some(mapped_target_reference(
        &reference.target,
        signature,
        mapper_state,
        interner,
    )?))
}

fn ownership_reference(
    value: &FieldValue,
    dependency_record: &RuntimeDependencyRecordReceipt,
    locator: &str,
    mapper_state: &MapperState,
    interner: &StringInterner,
) -> Result<Option<CreatureTargetRecordReference>, ConversionError> {
    if integer_value(value) == Some(0) {
        return Ok(None);
    }
    let FieldValue::FormKey(source_key) = value else {
        return Err(ConversionError::InvalidData(format!("{locator} is neither a FormKey nor null")));
    };
    let plugin = interner
        .resolve(source_key.plugin)
        .ok_or_else(|| ConversionError::InvalidData(format!("{locator} plugin symbol is unresolved")))?;
    let source = StableFormKey {
        local: source_key.local,
        plugin: plugin.to_string(),
    };
    let references = dependency_record
        .references
        .iter()
        .filter(|reference| {
            reference.target == source
                && reference
                    .source_locators
                    .iter()
                    .any(|source_locator| source_locator == locator)
        })
        .collect::<Vec<_>>();
    let [reference] = references.as_slice() else {
        return Err(ConversionError::InvalidData(format!(
            "{locator} resolved {} dependency references",
            references.len()
        )));
    };
    let signature = match &reference.resolution {
        DependencyReferenceResolution::Followed { signature } => signature,
        DependencyReferenceResolution::TargetIntrinsic { signature, .. } if signature == "retargeted" => signature,
        resolution => {
            return Err(ConversionError::InvalidData(format!(
                "{locator} dependency {} is not runtime-followed: {resolution:?}",
                reference.target
            )));
        }
    };
    Ok(Some(mapped_target_reference(
        &reference.target,
        signature,
        mapper_state,
        interner,
    )?))
}

fn inventory_item(value: &FieldValue, interner: &StringInterner) -> Option<FormKey> {
    let FieldValue::Struct(fields) = value else {
        return None;
    };
    fields.iter().find_map(|(name, value)| {
        (interner.resolve(*name) == Some("item"))
            .then_some(value)
            .and_then(|value| match value {
                FieldValue::FormKey(item) => Some(*item),
                _ => None,
            })
    })
}

fn inventory_count(value: &FieldValue, interner: &StringInterner) -> Option<i32> {
    match value {
        FieldValue::Struct(fields) => fields.iter().find_map(|(name, value)| {
            (interner.resolve(*name) == Some("count"))
                .then_some(value)
                .and_then(integer_value)
                .and_then(|count| i32::try_from(count).ok())
        }),
        FieldValue::Bytes(bytes) if bytes.len() == 8 => {
            Some(i32::from_le_bytes(bytes[4..8].try_into().ok()?))
        }
        _ => None,
    }
}

fn exact_weapon_sources_by_kind(
    sources: &[StableFormKey],
    ranged: bool,
    game: LegacyCreatureGame,
    records: &BTreeMap<(LegacyCreatureGame, StableFormKey), &Record>,
    interner: &StringInterner,
) -> Result<Vec<StableFormKey>, ConversionError> {
    let mut weapons = Vec::new();
    for source in sources {
        let record = records.iter().find_map(|((record_game, key), record)| {
            (*record_game == game && key.local == source.local && key.plugin.eq_ignore_ascii_case(&source.plugin)).then_some(*record)
        }).ok_or_else(|| ConversionError::InvalidData(format!("creature attack WEAP {source} is absent from source records")))?;
        let is_ranged = if game == LegacyCreatureGame::Oblivion {
            super::weapon_attacks::oblivion_weapon_kind(record)? >= 4
        } else {
            super::weapon_attacks::weapon_attack_evidence(record, interner)?.is_ranged()
        };
        if is_ranged == ranged && !weapons.contains(source) {
            weapons.push(source.clone());
        }
    }
    Ok(weapons)
}

fn graph_events(graph: &CapabilityGraphManifest, role: CreatureClipRole) -> Vec<String> {
    let mut events = graph
        .roles
        .iter()
        .filter(|entry| entry.role == role && entry.generator.is_attack_entry())
        .filter_map(|entry| entry.trigger_event.clone())
        .collect::<Vec<_>>();
    events.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    events
}

fn attack_weapons_for_event(
    event_weapons: &BTreeMap<String, Vec<StableFormKey>>,
    event: &str,
    inventory_weapons: &[StableFormKey],
) -> Result<Vec<StableFormKey>, ConversionError> {
    let sources = event_weapons.get(&event.to_ascii_lowercase())
        .ok_or_else(|| ConversionError::InvalidData(format!("creature attack event {event} lacks a source WEAP binding")))?;
    Ok(inventory_weapons.iter().filter(|weapon| sources.iter().any(|source| {
        source.local == weapon.local && source.plugin.eq_ignore_ascii_case(&weapon.plugin)
    })).cloned().collect())
}

fn selected_attack_weapon_sources(
    selected: &SelectedGraph,
    family: &CreatureFamilyRecipeJob,
) -> BTreeMap<String, Vec<StableFormKey>> {
    let mut entries = BTreeMap::new();
    for clip in &selected.clips {
        if clip.attack_blend_only { continue; }
        if !matches!(clip.role, CreatureClipRole::MeleeAttack | CreatureClipRole::ProjectileAttack | CreatureClipRole::ContinuousAttackStart) {
            continue;
        }
        let Some(event) = &clip.trigger_event else { continue; };
        if clip.automatic_attack.as_ref().is_some_and(|automatic| !automatic.generator.is_attack_entry()) {
            continue;
        }
        let weapons = if let Some(source) = &clip.source_weapon {
            vec![source.clone()]
        } else if clip.role == CreatureClipRole::MeleeAttack {
            Vec::new()
        } else {
            family.indexed_motion_evidence.iter().flat_map(|motion| &motion.weapon_attacks)
                .filter(|weapon| (weapon.is_ranged() != (clip.role == CreatureClipRole::MeleeAttack)) && weapon.matches_clip(&clip.candidate.source_kf, &clip.candidate.sequence_name))
                .map(|weapon| weapon.source.clone()).collect()
        };
        entries.insert(event.to_ascii_lowercase(), weapons);
    }
    entries
}

fn bind_attack_actor_action_conditions(
    plans: &mut [CreatureActorActionRecordPlan],
    assets: &PreparedLiveFamily,
    family: &CreatureFamilyRecipeJob,
    mapper: &MapperState,
    interner: &StringInterner,
) -> Result<(), ConversionError> {
    for plan in plans.iter_mut().filter(|plan| matches!(plan.requirement.kind, conv_rigs::ActorActionKind::Melee | conv_rigs::ActorActionKind::FireSingle | conv_rigs::ActorActionKind::FireAuto | conv_rigs::ActorActionKind::Throw)) {
        let event = plan.requirement.animation_event.to_ascii_lowercase();
        plan.graph_condition = assets.graph.roles.iter().find(|role| {
            role.trigger_event.as_ref().is_some_and(|value| value.eq_ignore_ascii_case(&event))
                || role.trigger_aliases.iter().any(|value| value.eq_ignore_ascii_case(&event))
        }).and_then(|role| role.generator.source_attack()).map(|contract| conv_rigs::CreatureActorActionGraphCondition {
            name: contract.gate_variable.clone(), value: contract.group,
        });
        let sources = assets.attack_weapon_sources.get(&event)
            .ok_or_else(|| ConversionError::InvalidData(format!("projectile Actor Action {event} lacks exact source WEAP")))?;
        if sources.is_empty() && plan.requirement.kind == conv_rigs::ActorActionKind::Melee {
            plan.weapon_exclusions = family.indexed_motion_evidence.iter().flat_map(|motion| &motion.weapon_attacks)
                .filter(|weapon| !weapon.is_ranged())
                .map(|weapon| mapped_target_reference(&weapon.source, "WEAP", mapper, interner).map(|target| target.form_key))
                .collect::<Result<Vec<_>, _>>()?;
            continue;
        }
        let [source] = sources.as_slice() else {
            return Err(ConversionError::InvalidData(format!("projectile Actor Action {event} has {} source weapons", sources.len())));
        };
        let weapon = family.indexed_motion_evidence.iter().flat_map(|motion| &motion.weapon_attacks)
            .find(|weapon| weapon.source.local == source.local && weapon.source.plugin.eq_ignore_ascii_case(&source.plugin))
            .ok_or_else(|| ConversionError::InvalidData(format!("projectile Actor Action {event} lacks source weapon evidence")))?;
        if weapon.equipment_index.is_none() {
            return Err(ConversionError::InvalidData(format!("weapon Actor Action {event} lacks an exact equipment index")));
        }
        plan.weapon_condition = Some(conv_rigs::CreatureActorActionWeaponCondition {
            weapon: mapped_target_reference(source, "WEAP", mapper, interner)?.form_key,
            equipment_index: weapon.equipment_index,
        });
    }
    Ok(())
}

fn exact_legacy_attack_projection_policy(
    effective_records: &[&Record],
) -> Result<LegacyAttackProjectionPolicy, ConversionError> {
    for record in effective_records {
        if let Some(field) = record
            .fields
            .iter()
            .find(|field| matches!(field.sig.as_str(), "ATKD" | "ATKE"))
        {
            return Err(ConversionError::Unsupported(format!(
                "effective legacy CREA {:06X} contains unsupported per-attack {} data",
                record.form_key.local,
                field.sig.as_str()
            )));
        }
    }
    Ok(LegacyAttackProjectionPolicy {
        damage_multiplier: 1.0,
        chance: 1.0,
        // FO4's fCombatHitConeAngle default; IsTargetWithinStrikeAngle compares the facing error against this, so 0 never passes.
        strike_angle: 35.0,
        action_point_cost: 0.0,
        target_data: CreatureAttackTargetData::default(),
    })
}

fn is_legacy_inert_attack_policy_field(field: &str) -> bool {
    field.starts_with("projection.attacks[")
        && [
            ".damage_multiplier",
            ".chance",
            ".strike_angle",
            ".action_point_cost",
            ".target_data.attack_angle",
            ".target_data.knockdown",
            ".target_data.recovery_time",
            ".target_data.action_points_multiplier",
            ".target_data.stagger_offset",
        ]
        .iter()
        .any(|suffix| field.ends_with(suffix))
}

fn exact_melee_attack_seconds(family: &CreatureFamilyRecipeJob, candidate: &MotionCandidate) -> Result<f32, ConversionError> {
    let motion = family
        .indexed_motion_evidence
        .as_ref()
        .ok_or_else(|| ConversionError::InvalidData("Ready family has no indexed KF timing evidence".to_string()))?;
    let sequence = motion
        .kf_evidence
        .iter()
        .filter(|entry| {
            canonical_mesh_path(&entry.source_kf) == canonical_mesh_path(&candidate.source_kf)
        })
        .filter_map(|entry| match &entry.sequence {
            KfParseEvidence::Parsed(sequence)
                if sequence.sequence_index == candidate.sequence_index =>
            {
                Some(sequence)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let [sequence] = sequence.as_slice() else {
        return Err(ConversionError::InvalidData(format!(
            "melee KF timing selection resolved {} exact sequences",
            sequence.len()
        )));
    };
    let seconds = (sequence.stop_time - sequence.start_time) / sequence.frequency;
    if !seconds.is_finite() || seconds <= 0.0 || seconds > f64::from(f32::MAX) {
        return Err(ConversionError::InvalidData(format!("invalid source melee sequence duration {seconds}")));
    }
    Ok(seconds as f32)
}

/// A creature with a gun gets the seeded range-holding combat style instead of its lowered source style, whose
/// cover/crouch/wait a creature rig can't perform. None without a ranged attack, or when the seed is absent.
fn ranged_creature_combat_style(
    attacks: &[CreatureAttackRecordVariant],
    mapper_state: &MapperState,
    interner: &StringInterner,
) -> Option<CreatureTargetRecordReference> {
    use conv_rigs::CreatureAttackRecordProjection as P;
    let ranged = attacks.iter().any(|attack| matches!(attack.projection,
        P::RangedProjectile { .. } | P::RangedEquipment { .. } | P::Stationary { .. } | P::ContinuousRobot { .. }));
    if !ranged {
        return None;
    }
    let melee = attacks.iter().any(|attack| matches!(attack.projection, P::MeleeUnarmed { .. } | P::MeleeEquipment { .. }));
    let local = if melee { crate::translate::seed::RANGED_MELEE_CREATURE_COMBAT_STYLE } else { crate::translate::seed::RANGED_CREATURE_COMBAT_STYLE };
    let source = StableFormKey { local, plugin: crate::translate::seed::CREATURE_COMBAT_STYLE_PLUGIN.to_string() };
    mapped_target_reference(&source, "CSTY", mapper_state, interner).ok()
}

/// The capsule measures the skeleton's BSBound, so it sits where that bound sits; centring it on the foot origin floats
/// every creature by half its height.
fn install_bound_controller(
    skeleton: &mut NifFile,
    capsule: &conv_rigs::race_data::CapsuleEvidence,
) -> Result<(), ConversionError> {
    let center = skeleton
        .blocks
        .iter()
        .find(|block| block.type_name == "BSBound")
        .and_then(|bound| super::race_data::nif_vec3(bound.get_field("Center")))
        .ok_or_else(|| ConversionError::InvalidData("visual skeleton has no BSBound Center".to_string()))?;
    install_fo4_creature_controller_with_origin(
        skeleton,
        capsule.total_height / 69.99125,
        capsule.radius / 69.99125,
        [0.0, 0.0, 1.0],
        center[2] / 69.99125,
    )
    .map_err(|error| ConversionError::context(format!("install FO4 CharacterController collision: {error}"), error))
}

#[cfg(test)]
mod bound_controller_tests {
    use super::*;
    use nif_core_native::model::NifValue;

    #[test]
    fn foot_origin_dog_capsule_spans_its_source_bound() {
        let mut nif = NifFile::new("fo4");
        nif.blocks[0].set_field("Children", NifValue::Array(Vec::new()));
        let bound = nif.add_block("BSBound", None);
        nif.blocks[bound].set_field("Center", NifValue::Vec3([0.0, 0.0, 35.389_488]));
        nif.blocks[bound].set_field("Dimensions", NifValue::Vec3([29.562_954, 62.754_925, 35.508_25]));
        let capsule = conv_rigs::race_data::CapsuleEvidence {
            radius: 29.562_954,
            total_height: 35.508_25 * 2.0,
            architecture: conv_rigs::race_data::ControllerArchitecture::Quadruped,
        };
        install_bound_controller(&mut nif, &capsule).unwrap();

        let system = nif.blocks.iter().find(|block| block.type_name == "bhkPhysicsSystem").unwrap();
        let blob = nif_core_native::cloth::byte_array_to_bytes(system.get_field("Binary Data").unwrap()).unwrap();
        let file = havok_native::hkx::HkxFile::read(&blob).unwrap();
        let shape = file.objects().iter().find(|object| object.class_name == "hknpCapsuleShape").unwrap();
        let value = |name: &str| &shape.members.iter().find(|member| member.name == name).unwrap().value;
        let havok_native::hkx::types::HkxValue::F32(rounding) = value("convexRadius") else { panic!("no radius") };
        let havok_native::hkx::types::HkxValue::Array(vertices) = value("vertices") else { panic!("no hull") };
        let (low, high) = vertices.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), vertex| {
            let havok_native::hkx::types::HkxValue::F32List(v) = vertex else { panic!("no vertex") };
            (low.min(v[2] - rounding), high.max(v[2] + rounding))
        });
        let (low, high) = (low * 69.99125, high * 69.99125);
        assert!((low - (35.389_488 - 35.508_25)).abs() < 0.01 && (high - (35.389_488 + 35.508_25)).abs() < 0.01, "{low}..{high}");
    }
}

#[cfg(test)]
mod shared_unarmed_weapon_tests {
    use super::*;
    use conv_legacy_model::formkey_mapper::MapperOptions;

    #[test]
    fn creatures_with_equal_attacks_share_one_weapon_and_other_lengths_get_their_own() {
        let interner = StringInterner::new();
        let mut state = MapperState::new(std::iter::empty(), MapperOptions { output_plugin_name: "FO3.esm".into(), ..MapperOptions::default() });
        let mut allocator = FormKeyMapper::from_state(&mut state, &interner);
        let mut weapon = |seconds| shared_unarmed_weapon(&mut allocator, &interner, "FO3.esm", "B21_", LegacyCreatureGame::Fo3, 0.64, 100, seconds, 20.0).unwrap();
        let (radroach, radroach_id) = weapon(1.5);
        let (mirelurk, mirelurk_id) = weapon(1.5);
        let (longer, longer_id) = weapon(2.0);
        assert_eq!((&radroach, &radroach_id), (&mirelurk, &mirelurk_id), "equal attacks share the record");
        assert_ne!(radroach.local, longer.local, "another attack length is another record");
        assert_ne!(radroach_id, longer_id);
        assert_eq!(radroach_id, format!("B21_Creature_fo3_Unarmed_{:06X}", radroach.local));
    }
}

#[cfg(test)]
mod ranged_combat_style_tests {
    use super::*;
    use conv_legacy_model::formkey_mapper::MapperOptions;
    use conv_rigs::CreatureAttackRecordProjection as P;
    use super::super::catalog::CreatureProvenance;
    use super::super::dependencies::{DependencyReferenceReceipt, PairRecordLoweringDisposition};

    fn attack(projection: P) -> CreatureAttackRecordVariant {
        CreatureAttackRecordVariant { id: String::new(), event: String::new(), primary: false, projection, damage_multiplier: 1.0,
            chance: 1.0, strike_angle: 0.0, action_point_cost: 0.0, target_data: Default::default() }
    }

    #[test]
    fn debris_prefilter_preserves_registry_selection_order_and_missing_sources() {
        use LegacyCreatureGame::{Fnv, Fo3, Oblivion};
        let key = |local| StableFormKey { local, plugin: "Shared.esm".into() };
        let records = [(Fnv, "DEBR", 9), (Fo3, "DEBR", 9), (Fnv, "CREA", 2),
            (Fo3, "DEBR", 2), (Fnv, "DEBR", 2), (Fnv, "DEBR", 9), (Fnv, "DEBR", 3), (Fo3, "LVLI", 2)]
            .into_iter().enumerate().map(|(index, (game, signature, local))| RuntimeDependencyRecordReceipt {
                source: key(local), signature: signature.into(), references: Vec::new(), degradations: Vec::new(),
                provenance: CreatureProvenance { game, source_plugin: "Shared.esm".into(), precedence: index as u32 },
                lowering: PairRecordLoweringDisposition::Ready { mechanism: String::new() },
            }).collect::<Vec<_>>();
        let by_game = debris_dependencies_by_game(&records);
        assert_eq!(by_game[&Fnv].iter().map(|record| record.provenance.precedence).collect::<Vec<_>>(), vec![0, 4, 5, 6]);
        assert_eq!(by_game[&Fo3].iter().map(|record| record.provenance.precedence).collect::<Vec<_>>(), vec![1, 3]);
        assert!(!by_game.contains_key(&Oblivion));
        let interner = StringInterner::new();
        for game in [Fnv, Fo3, Oblivion] {
            let debris_records = by_game.get(&game).map_or(&[][..], Vec::as_slice);
            for closure in [vec![2, 9, 9, 99], vec![3], vec![99], Vec::new()] {
                let candidate = CreatureDependencyCandidateReceipt {
                    source: key(100), provenance: CreatureProvenance { game, source_plugin: "Shared.esm".into(), precedence: 0 },
                    dependency_seed_form_keys: Vec::new(), closure_form_keys: closure.into_iter().map(key).collect(),
                    ammo_effect_folds: Vec::new(), blockers: Vec::new(),
                };
                let legacy = records.iter().filter(|record| record.signature == "DEBR"
                    && record.provenance.game == game && candidate.closure_form_keys.contains(&record.source)).collect::<Vec<_>>();
                let filtered = debris_records.iter().copied()
                    .filter(|record| candidate.closure_form_keys.contains(&record.source)).collect::<Vec<_>>();
                assert_eq!(filtered, legacy);
                let mut cache = RuntimeModelCache::default();
                let result = prepare_candidate_runtime_model_closure(
                    &candidate, debris_records, &BTreeMap::new(), &mut cache,
                    Path::new("source"), &[], Path::new("staged"), &interner,
                );
                if let Some(first) = legacy.first() {
                    assert_eq!(result.unwrap_err().to_string(), format!(
                        "winning {:?} DEBR source {} is unavailable to stage2", game, first.source));
                    assert_eq!(cache.records.len(), 1);
                    assert!(cache.records.contains_key(&(game, first.source.clone())));
                } else {
                    assert_eq!(result.unwrap(), None);
                    assert!(cache.records.is_empty());
                }
            }
        }
    }

    // ALMerchantBrighamBrahmin: TPLT 0A4E5D@FalloutNV.esm, which a user-mod run does not carry, with every template flag
    // set. GECK copied its model, so the creature owns each group itself.
    #[test]
    fn a_debris_asset_is_read_from_the_root_that_holds_it() {
        let temp = tempfile::tempdir().unwrap();
        let (mod_root, base_root) = (temp.path().join("mod"), temp.path().join("base"));
        let write = |root: &Path, path: &str| {
            let path = root.join(path_from_runtime(path));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"x").unwrap();
        };
        write(&mod_root, r"meshes\thefrontier\gore\tfrobotgore01.nif");
        write(&base_root, r"textures\clutter\junk\scrapmetal01.dds");
        let roots = [mod_root.clone(), base_root.clone()];
        assert_eq!(root_holding(&roots, r"meshes\thefrontier\gore\tfrobotgore01.nif"), &mod_root);
        assert_eq!(root_holding(&roots, r"textures\clutter\junk\scrapmetal01.dds"), &base_root);
        assert_eq!(root_holding(&roots, r"textures\missing.dds"), &base_root);
    }

    #[test]
    fn creature_health_reads_the_int32_geck_writes() {
        use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
        use conv_legacy_model::record::FieldEntry;
        let interner = StringInterner::new();
        let record = |data: &str| {
            let mut record = Record::new(SigCode(*b"CREA"), FormKey { local: 0x730702, plugin: interner.intern("The Frontier.esm") });
            let bytes = (0..data.len()).step_by(2).map(|at| u8::from_str_radix(&data[at..at + 2], 16).unwrap()).collect();
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"DATA"), value: FieldValue::Bytes(bytes) });
            record
        };
        assert_eq!(legacy_creature_health(&record("06463232A0860100010005050505050505"), &interner), Some(100_000));
        assert_eq!(legacy_creature_health(&record("0646323264000000010005050505050505"), &interner), Some(100));
        let struct_record = |health: i64, unused_1: i64| {
            let mut record = record("06");
            let field = |name: &str, value: i64| (interner.intern(name), FieldValue::Int(value));
            record.fields[0].value = FieldValue::Struct(vec![field("health", health), field("unused_1", unused_1), field("unused_2", 0)].into());
            record
        };
        assert_eq!(legacy_creature_health(&struct_record(-31072, 1), &interner), Some(100_000));
        assert_eq!(legacy_creature_health(&struct_record(250, 0), &interner), Some(250));
    }

    #[test]
    fn a_template_in_an_uncarried_master_leaves_every_group_to_the_creature() {
        use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
        use conv_legacy_model::record::FieldEntry;
        let interner = StringInterner::new();
        let creature = |local: u32, template: FormKey| {
            let mut record = Record::new(SigCode(*b"CREA"), FormKey { local, plugin: interner.intern("Mod.esp") });
            let mut acbs = vec![0u8; 24];
            acbs[22..].copy_from_slice(&0x03DFu16.to_le_bytes());
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"ACBS"), value: FieldValue::Bytes(acbs.into()) });
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"TPLT"), value: FieldValue::FormKey(template) });
            record
        };
        let brahmin = creature(0x3A76, FormKey { local: 0x0A4E5D, plugin: interner.intern("FalloutNV.esm") });
        let orphan = creature(0x3A77, FormKey { local: 0x3A78, plugin: interner.intern("Mod.esp") });
        let own = |local| StableFormKey { local, plugin: "Mod.esp".into() };
        let records = BTreeMap::from([(own(0x3A76), &brahmin), (own(0x3A77), &orphan)]);
        let (owner, _) = resolve_template_group_record(&own(0x3A76), TEMPLATE_MODEL_ANIMATION, &records, None, &interner).unwrap();
        assert_eq!(owner, own(0x3A76));
        let (owner, _) = resolve_template_group_record(&own(0x3A76), TEMPLATE_INVENTORY, &records, Some(&own(0x3A76)), &interner).unwrap();
        assert_eq!(owner, own(0x3A76));
        assert!(resolve_template_group_record(&own(0x3A77), TEMPLATE_MODEL_ANIMATION, &records, None, &interner).is_err());
    }

    #[test]
    fn a_rifle_retargeted_onto_fnv_under_nested_lists_is_a_usable_ranged_weapon() {
        let fo3 = |local| StableFormKey { local, plugin: "Fallout3.esm".into() };
        let fnv = |local| StableFormKey { local, plugin: "FNV.esm".into() };
        let reference = |target, locator: &str, resolution| DependencyReferenceReceipt { target, source_locators: vec![locator.into()], resolution };
        let followed_list = || DependencyReferenceResolution::Followed { signature: "LVLI".into() };
        let retargeted = |local| DependencyReferenceResolution::TargetIntrinsic { signature: "retargeted".into(), mapped_target: fnv(local) };
        let receipt = |source, signature: &str, references| RuntimeDependencyRecordReceipt {
            source, signature: signature.into(), references, degradations: Vec::new(),
            provenance: CreatureProvenance { game: LegacyCreatureGame::Fo3, source_plugin: "Fallout3.esm".into(), precedence: 0 },
            lowering: PairRecordLoweringDisposition::Ready { mechanism: String::new() },
        };
        let creature = receipt(fo3(0x014C50), "CREA", vec![reference(fo3(0x03954D), "CNTO[0].item@0", followed_list())]);
        let outer = receipt(fo3(0x03954D), "LVLI", vec![reference(fo3(0x0A01EC), "LVLO[0].item@4", followed_list())]);
        let inner = receipt(fo3(0x0A01EC), "LVLI", vec![
            reference(fo3(0x004333), "LVLO[0].item@4", retargeted(0x004333)),
            reference(fo3(0x0040E0), "LVLO[1].item@4", retargeted(0x0040E0)),
        ]);
        let records = BTreeMap::from([(outer.source.clone(), &outer), (inner.source.clone(), &inner)]);        let retargeted_records = BTreeMap::from([
            (fnv(0x004333), RetargetedRecord { signature: "WEAP".into(), ranged_weapon: true, equip_slot: None }),
            (fnv(0x0040E0), RetargetedRecord { signature: "WEAP".into(), ranged_weapon: false, equip_slot: None }),
        ]);
        assert_eq!(retargeted_inventory_weapons(&creature, &records, &retargeted_records, true).unwrap(), vec![fo3(0x004333)]);
        assert!(exact_inventory_weapon_sources(&creature, &[], &records).unwrap().is_empty(), "no source WEAP record to follow");
    }

    #[test]
    fn a_death_item_on_the_converted_base_is_a_retargeted_leveled_list() {
        let base = |local| StableFormKey { local, plugin: "FalloutNV.esm".into() };
        let converted = |local| StableFormKey { local, plugin: "FNV.esm".into() };
        let retargeted = |local| DependencyReferenceResolution::TargetIntrinsic { signature: "retargeted".into(), mapped_target: converted(local) };
        let creature = RuntimeDependencyRecordReceipt {
            source: StableFormKey { local: 0x945C10, plugin: "The Frontier.esm".into() }, signature: "CREA".into(), degradations: Vec::new(),
            provenance: CreatureProvenance { game: LegacyCreatureGame::Fnv, source_plugin: "The Frontier.esm".into(), precedence: 0 },
            lowering: PairRecordLoweringDisposition::Ready { mechanism: String::new() },
            references: vec![
                DependencyReferenceReceipt { target: base(0x17412F), source_locators: vec!["INAM[0]".into()], resolution: retargeted(0x17412F) },
                DependencyReferenceReceipt { target: base(0x0040E0), source_locators: vec!["CNTO[0].item@0".into()], resolution: retargeted(0x0040E0) },
            ],
        };
        let records = BTreeMap::from([
            (converted(0x17412F), RetargetedRecord { signature: "LVLI".into(), ranged_weapon: false, equip_slot: None }),
            (converted(0x0040E0), RetargetedRecord { signature: "LVLI".into(), ranged_weapon: false, equip_slot: None }),
        ]);
        assert_eq!(retargeted_sources_at_locator(&creature, &records, "LVLI", "INAM["), vec![base(0x17412F)]);
        assert!(retargeted_sources_at_locator(&creature, &records, "WEAP", "INAM[").is_empty());
    }

    #[test]
    fn a_hit_effect_applies_to_the_attack_its_animation_names() {
        let interner = StringInterner::new();
        let plugin = interner.intern("FalloutNV.esm");
        let creature = |animation: Option<FieldValue>| {
            let mut record = Record::new(conv_legacy_model::ids::SigCode::from_str("CREA").unwrap(), FormKey { local: 1, plugin });
            let entry = |sig: &str, value| conv_legacy_model::record::FieldEntry { sig: conv_legacy_model::ids::SubrecordSig::from_str(sig).unwrap(), value };
            record.fields.push(entry("EITM", FieldValue::FormKey(FormKey { local: 0x12A22E, plugin })));
            record.fields.extend(animation.map(|value| entry("EAMT", value)));
            super::creature_hit_effect(&record, &interner).unwrap().unwrap()
        };
        let sting = creature(Some(FieldValue::Bytes(93u16.to_le_bytes().into_iter().collect())));
        assert_eq!([Some(92), Some(93), None].map(|group| sting.applies_to(group)), [false, true, false]);
        for any in [creature(Some(FieldValue::Uint(255))), creature(None)] {
            assert_eq!([Some(92), Some(93), None].map(|group| any.applies_to(group)), [true; 3]);
        }
    }

    #[test]
    fn an_unattachable_creature_script_is_an_omission_receipt() {
        let key = |local| StableFormKey { local, plugin: "FalloutNV.esm".into() };
        assert_eq!(script_or_receipt(Ok(7), &key(0x15FFF0), &key(0x800)), (Some(7), None));
        let (script, receipt) = script_or_receipt::<u8>(Err(ConversionError::InvalidData("not admitted".into())), &key(0x15FFF0), &key(0x800));
        let receipt = receipt.unwrap();
        assert!(script.is_none());
        assert_eq!((receipt.code.as_str(), receipt.disposition), ("creature_script_omitted", conv_rigs::CreatureFallbackDisposition::Omitted));
        assert!(receipt.detail.contains("not admitted"));
        assert_eq!(receipt.validate(), Ok(()));
    }

    #[test]
    fn a_master_body_part_links_by_its_raw_formid_through_the_seed() {
        let interner = StringInterner::new();
        let mut state = MapperState::new(std::iter::empty(), MapperOptions::default());
        let converted = interner.intern("FNV.esm");
        state.source_to_target.insert(FormKey { local: 0x12345, plugin: interner.intern("FalloutNV.esm") }, FormKey { local: 0x12345, plugin: converted });
        state.source_to_target.insert(FormKey { local: 0x900, plugin: interner.intern("DeadMoney.esm") }, FormKey { local: 0x900_900, plugin: converted });
        let owner = StableFormKey { local: 0x800, plugin: "DeadMoney.esm".into() };
        let link = |field: &str, raw: u32| master_body_part_reference(&owner, LegacyCreatureGame::Fnv, field, raw, &state, &interner)
            .map(|reference| (reference.signature, reference.form_key.local, reference.form_key.plugin));
        assert_eq!(link("explodable_debris", 0x0001_2345).unwrap(), ("DEBR".into(), 0x12345, "FNV.esm".into()));
        assert_eq!(link("severable_impact_dataset", 0x0100_0900).unwrap(), ("IPDS".into(), 0x900_900, "FNV.esm".into()));
        assert!(link("explodable_explosion", 0x0100_0901).is_err(), "an unseeded link is no target");
    }

    #[test]
    fn gun_creatures_take_the_seeded_style_for_their_melee_mix() {
        let interner = StringInterner::new();
        let mut state = MapperState::new(std::iter::empty(), MapperOptions::default());
        let plugin = interner.intern(crate::translate::seed::CREATURE_COMBAT_STYLE_PLUGIN);
        let output = interner.intern("FalloutNV.esm");
        state.source_to_target.insert(FormKey { local: 1, plugin }, FormKey { local: 0x900, plugin: output });
        state.source_to_target.insert(FormKey { local: 2, plugin }, FormKey { local: 0x901, plugin: output });
        let gun = attack(P::RangedEquipment { equipment: Vec::new(), projectile: None, ammunition: None });
        let claw = attack(P::MeleeEquipment { equipment: Vec::new() });
        let style = |attacks: &[CreatureAttackRecordVariant]| ranged_creature_combat_style(attacks, &state, &interner).map(|style| style.form_key.local);
        assert_eq!(style(&[gun.clone()]), Some(0x900));
        assert_eq!(style(&[claw.clone(), gun.clone()]), Some(0x901));
        assert_eq!(style(&[claw]), None);
        let unseeded = MapperState::new(std::iter::empty(), MapperOptions::default());
        assert!(ranged_creature_combat_style(&[gun], &unseeded, &interner).is_none());
    }

    #[test]
    fn race_keyword_and_equip_slot_dependencies_pass_the_recipe_checks() {
        let interner = StringInterner::new();
        let mut recipe = conv_rigs::test_support::executable_recipe_fixture("fnv", "FalloutNV.esm", "fnv");
        recipe.projection.race_keywords = vec![super::super::profile_race_data::controller_scale_keyword()];
        recipe.projection.equipment_slots = vec![conv_rigs::CreatureEquipmentSlotBinding {
            equip_slot: CreatureTargetRecordReference::new("EQUP", TargetFormKey::new(0x01_3F42, "Fallout4.esm")),
            node: "Weapon".into(),
            weapon_types: 0,
            preserve_weapon_slots: false,
            weapons: Vec::new(),
        }];
        recipe.batch_intent.required_target_records = projection_dependencies(&recipe.projection);
        recipe.field_receipts = SourceRigExecutableRecipe::required_field_receipts_from_source_for_intent(
            &recipe.rig, &recipe.graph, &recipe.projection, &recipe.key_plan, &recipe.batch_intent, None, "fnv");
        recipe.rebuild_record_family_batch(&interner).unwrap();
    }
}

fn mapped_target_reference(
    source: &StableFormKey,
    signature: &str,
    mapper_state: &MapperState,
    interner: &StringInterner,
) -> Result<CreatureTargetRecordReference, ConversionError> {
    let source_key = FormKey {
        local: source.local,
        plugin: interner.intern(&source.plugin),
    };
    let target = mapper_state
        .source_to_target
        .get(&source_key)
        .copied()
        .or_else(|| {
            let plugin = mapper_state.source_to_target.keys().map(|key| key.plugin)
                .find(|plugin| interner.resolve(*plugin).is_some_and(|name| name.eq_ignore_ascii_case(&source.plugin)))?;
            mapper_state.source_to_target.get(&FormKey { local: source.local, plugin }).copied()
        })
        .ok_or_else(|| {
            ConversionError::InvalidData(format!("{signature} dependency {source} has no translated target mapping"))
        })?;
    let plugin = interner
        .resolve(target.plugin)
        .ok_or_else(|| ConversionError::InvalidData(format!("target plugin symbol for {source} is unresolved")))?;
    let signature = match signature { "CLOT" => "ARMO", "SLGM" | "SGST" | "APPA" => "MISC", other => other };
    Ok(CreatureTargetRecordReference::new(
        signature,
        TargetFormKey::new(target.local, plugin),
    ))
}

fn exact_weapon_set_runtime_dependencies(
    source_weapons: &[StableFormKey],
    candidate: &CreatureDependencyCandidateReceipt,
    records: &BTreeMap<StableFormKey, &RuntimeDependencyRecordReceipt>,
    mapper_state: &MapperState,
    interner: &StringInterner,
) -> Result<
    (
        Option<CreatureTargetRecordReference>,
        Option<CreatureTargetRecordReference>,
    ),
    ConversionError,
> {
    let mut ammunition = BTreeSet::new();
    let mut projectiles = BTreeSet::new();
    for source_weapon in source_weapons {
        let weapon = records
            .get(source_weapon)
            .copied()
            .ok_or_else(|| ConversionError::InvalidData(format!("WEAP dependency receipt {source_weapon} is absent")))?;
        ammunition.extend(
            direct_followed_sources(weapon, "AMMO")
                .into_iter()
                .filter(|source| candidate.closure_form_keys.contains(source)),
        );
        projectiles.extend(
            direct_followed_sources(weapon, "PROJ")
                .into_iter()
                .filter(|source| candidate.closure_form_keys.contains(source)),
        );
    }
    for source_ammo in &ammunition {
        if let Some(ammo) = records.get(source_ammo) {
            projectiles.extend(
                direct_followed_sources(ammo, "PROJ")
                    .into_iter()
                    .filter(|source| candidate.closure_form_keys.contains(source)),
            );
        }
    }
    let projectile = (projectiles.len() == 1)
        .then(|| {
            projectiles
                .iter()
                .next()
                .expect("single projectile checked")
        })
        .map(|source| mapped_target_reference(source, "PROJ", mapper_state, interner))
        .transpose()?;
    let ammunition = (ammunition.len() == 1)
        .then(|| ammunition.iter().next().expect("single ammunition checked"))
        .map(|source| mapped_target_reference(source, "AMMO", mapper_state, interner))
        .transpose()?;
    Ok((projectile, ammunition))
}

type PreparedFamilies = BTreeMap<RigFamilyKey, Result<PreparedLiveFamily, ConversionError>>;

fn family_staging_namespace(rig: &RigFamilyKey) -> String {
    let namespace_hash = blake3::hash(canonical_fnv_fo3_family_id(rig).as_bytes()).to_hex().to_string();
    format!("b21_fnvfo3_{}", &namespace_hash[..16])
}

fn prepare_live_family(
    family: &CreatureFamilyRecipeJob,
    _evidence: &FnvFo3LiveRecipeEvidence,
    source_data_root: &Path,
    mod_data_roots: &[PathBuf],
    private_staging_root: &Path,
    source_records: &BTreeMap<(LegacyCreatureGame, StableFormKey), &Record>,
    interner: &StringInterner,
) -> Result<PreparedLiveFamily, ConversionError> {
    let source_data_root = game_data_root(source_data_root, family.rig.game);
    let data_roots = mod_data_roots.iter().cloned().chain([source_data_root.clone()]).collect::<Vec<_>>();
    let selected = select_family_graph(family)?;
    let mut bridge_omissions = selected.bridge_omissions.clone();
    let family_id = canonical_fnv_fo3_family_id(&family.rig);
    let namespace_hash = blake3::hash(family_id.as_bytes()).to_hex().to_string();
    let staging_namespace = family_staging_namespace(&family.rig);
    let creature_name = format!("FnvFo3Creature_{}", &namespace_hash[..16]);
    let target_namespace = format!("actors/{creature_name}");
    let runtime_root = format!("Actors\\{creature_name}");
    let source_game = legacy_game_name(family.rig.game);
    let source_owner = family_id.clone();
    let members = family.members.iter().map(canonical_recipe_source_key).collect::<BTreeSet<_>>();
    let member_body_parts = source_records.iter().filter(|((game, key), _)| *game == family.rig.game && members.contains(&canonical_recipe_source_key(key)))
        .map(|(_, record)| exact_optional_record_form_key(record, "PNAM", interner)).collect::<Result<Vec<_>,_>>()?.into_iter().flatten().map(|key| canonical_recipe_source_key(&key)).collect::<BTreeSet<_>>();
    let source_body_parts = source_records.iter().filter(|((game, _), record)| *game == family.rig.game && record.sig.as_str() == "BPTD")
        .filter(|((_, key), record)| member_body_parts.contains(&canonical_recipe_source_key(key)) || record.fields.iter().any(|field| field.sig.as_str() == "MODL" && matches!(&field.value, FieldValue::String(value) if interner.resolve(*value).is_some_and(|path| canonical_mesh_path(&path) == canonical_mesh_path(&family.rig.skeleton_path)))))
        .map(|(_, record)| *record)
        .collect::<Vec<_>>();
    let body_part_segments = conv_rigs::body_parts::creature_body_part_segments(
        &source_body_parts,
        source_game,
        interner,
    )?;

    let mut closure_inputs = vec![CreatureNifInput {
        role: CreatureNifRole::Skeleton,
        source_data_relative_path: data_relative_mesh_path(&family.rig.skeleton_path),
        source_owner: source_owner.clone(),
        body_variant: None,
    }];
    // The source engine spawns no gore piece for a limb replacement its Data lacks (The Frontier's SmallBodyGore01.nif).
    let (replacement_models, absent_replacements): (Vec<_>, Vec<_>) = conv_rigs::body_parts::creature_body_part_replacement_models(&source_body_parts, interner)
        .into_iter()
        .partition(|path| source_vfs::is_file(&source_mesh_path(&data_roots, path)));
    if !absent_replacements.is_empty() {
        bridge_omissions.push(format!("BPTD limb replacement models absent from the source Data: {absent_replacements:?}"));
    }
    closure_inputs.extend(replacement_models.into_iter().map(|path| CreatureNifInput {
        role: CreatureNifRole::BodyPartReplacement,
        source_data_relative_path: data_relative_mesh_path(&path),
        source_owner: source_owner.clone(),
        body_variant: None,
    }));
    let mut body_paths = family
        .body_variants
        .iter()
        .flat_map(|body| body.body_paths.iter())
        .map(|path| canonical_mesh_path(path))
        .filter(|path| source_vfs::is_file(&source_mesh_path(&data_roots, path)))
        .collect::<BTreeSet<_>>();
    if body_paths.is_empty() {
        return Err(ConversionError::InvalidData("Ready family contains no source body NIF".to_string()));
    }
    closure_inputs.extend(
        body_paths
            .iter()
            .enumerate()
            .map(|(index, path)| CreatureNifInput {
                role: CreatureNifRole::Body,
                source_data_relative_path: data_relative_mesh_path(path),
                source_owner: source_owner.clone(),
                body_variant: Some(format!("body_{index:04}")),
            }),
    );
    let family_staging_root = private_staging_root
        .join("families")
        .join(&staging_namespace);
    let closure_staging_root = family_staging_root.join("closure");
    let mut closure = stage_creature_nif_closure_with_body_parts(
        &CreatureClosureRequest {
            source_game: source_game.to_string(),
            source_data_root: source_data_root.clone(),
            mod_data_roots: mod_data_roots.to_vec(),
            private_staging_root: closure_staging_root.clone(),
            target_namespace,
            texture_fallbacks: BTreeMap::from([(
                "textures/creatures/deathclaw/deathclaw_alphamale.dds".to_string(),
                "textures/creatures/deathclaw/deathclaw.dds".to_string(),
            )]),
            inputs: closure_inputs,
        },
        &body_part_segments,
    )
    .map_err(|error| ConversionError::context(format!("creature NIF closure failed: {error}"), error))?;
    let closure_staged_data_root = closure_staging_root.join("data");
    let replacement_runtime_paths = closure.inputs.iter().filter(|input| input.role == CreatureNifRole::BodyPartReplacement).map(|input| (canonical_mesh_path(&input.source_data_relative_path), runtime_nif_path(&input.target_data_relative_path)))
        .chain(absent_replacements.iter().map(|path| (canonical_mesh_path(path), String::new())))
        .collect();
    let visual_skeleton_input = closure
        .inputs
        .iter()
        .find(|input| input.role == CreatureNifRole::Skeleton)
        .ok_or_else(|| ConversionError::InvalidData("creature closure omitted the visual skeleton NIF".to_string()))?;
    let visual_skeleton_target = visual_skeleton_input.target_data_relative_path.clone();
    let visual_skeleton_nif = runtime_nif_path(&visual_skeleton_target);
    let visual_skeleton_path = closure_staged_data_root
        .join(visual_skeleton_target.replace('/', std::path::MAIN_SEPARATOR_STR));
    let mut body_runtime_paths = BTreeMap::new();
    for input in closure
        .inputs
        .iter()
        .filter(|input| input.role == CreatureNifRole::Body)
    {
        body_runtime_paths.insert(
            canonical_mesh_path(&input.source_data_relative_path),
            runtime_nif_path(&input.target_data_relative_path),
        );
    }
    if body_paths
        .iter()
        .any(|path| !body_runtime_paths.contains_key(path))
    {
        return Err(ConversionError::InvalidData("creature closure did not retain every body variant".to_string()));
    }

    let skeleton_claim = exact_asset_claim(
        family,
        &family.rig.skeleton_path,
        IndexedAssetKind::Skeleton,
    )?;
    let skeleton_runtime_path = format!("{runtime_root}\\CharacterAssets\\Skeleton.hkx");
    let skeleton_source_path = source_mesh_path(&data_roots, &family.rig.skeleton_path);
    let skeleton_runtime_name = skeleton_claim
        .skeleton_runtime_name
        .as_deref()
        .ok_or_else(|| ConversionError::InvalidData("source skeleton runtime name evidence is absent".to_string()))?;
    let skeleton = conv_anims::skeleton::convert_source_owned_skeleton_artifact(
        &skeleton_source_path,
        &skeleton_runtime_path,
        skeleton_runtime_name,
        &[],
    )
    .map_err(|error| ConversionError::context(format!("source-owned skeleton conversion failed: {error}"), error))?;

    let converted_root = family_staging_root.join("converted");
    let mut artifact_requests = Vec::new();
    let mut artifact_receipts = Vec::new();
    let mut converted_artifacts = Vec::new();
    stage_converted_artifact(
        &converted_root,
        SourceRigArtifactRole::AnimationSkeleton,
        SourceRigArtifactProvenance::ReconstructedSourceSkeleton,
        &skeleton_runtime_path,
        skeleton_claim.content_hash_blake3.clone(),
        &skeleton.hkx_bytes,
        source_game,
        &mut artifact_requests,
        &mut artifact_receipts,
        &mut converted_artifacts,
    )?;

    let mut clip_declarations = Vec::new();
    let mut property_clips = Vec::new();
    let mut clip_motion_policies = BTreeMap::new();
    let mut natural_attack_seconds = BTreeMap::new();
    for selection in &selected.clips {
        let runtime_path = format!("{runtime_root}\\Animations\\{}.hkx", selection.name);
        let source_path = source_mesh_path(&data_roots, &selection.candidate.source_kf);
        let source_bytes = source_vfs::read(&source_path)
            .map_err(|error| ConversionError::context(format!("read source KF {}: {error}", source_path.display()), error))?;
        let event_map = HashMap::new();
        let mut request = stage_request_from_motion_candidate(
            &selection.candidate,
            &family.rig.skeleton_path,
            &skeleton,
            &runtime_path,
            &event_map,
            None,
        )
        .map_err(|error| ConversionError::context(format!(
                "KF request {} failed: {error}",
                selection.candidate.source_kf
            ), error))?;
        creature_action_selection::configure_attack_request(family, selection, &mut request)?;
        if request.omit_unbound_overlay_tracks && !selection.candidate.binding.overlay_targets.is_empty() {
            bridge_omissions.push(format!("unbound overlay tracks of {}: {:?}", selection.candidate.source_kf, selection.candidate.binding.overlay_targets));
        }
        let captured = property_clips.len();
        if let Err(error) = creature_property_sequences::capture(&mut property_clips, &source_bytes, &request,
            &selection.candidate, &selection.name, selection.target_looping, selection.source_idle.as_ref())
        {
            property_clips.truncate(captured);
            bridge_omissions.push(format!("property tracks of {}: {error}", selection.candidate.source_kf));
        }
        let staged = conv_anims::stage_fnv_creature_kf(&source_bytes, request)
            .map_err(|error| ConversionError::context(format!(
                    "KF conversion {} failed: {error}",
                    selection.candidate.source_kf
                ), error))?;
        if selection.role == CreatureClipRole::MeleeAttack && selection.source_weapon.is_none() && !selection.attack_blend_only
            && let Some(event) = &selection.trigger_event
        {
            natural_attack_seconds.insert(event.to_ascii_lowercase(), exact_melee_attack_seconds(family, &selection.candidate)?);
        }
        clip_motion_policies.insert(
            selection.name.clone(),
            staged_clip_motion_policy(&staged.receipt.motion),
        );
        let binding = staged.receipt.binding.clone();
        clip_declarations.push(ClipDecl {
            name: selection.name.clone(),
            path: runtime_path.clone(),
            binding,
            looping: selection.target_looping,
        });
        stage_converted_artifact(
            &converted_root,
            SourceRigArtifactRole::AnimationClip {
                clip_name: selection.name.clone(),
            },
            SourceRigArtifactProvenance::ConvertedSourceClip,
            &runtime_path,
            motion_candidate_hash(&selection.candidate),
            &staged.hkx_bytes,
            source_game,
            &mut artifact_requests,
            &mut artifact_receipts,
            &mut converted_artifacts,
        )?;
    }
    for overlay in &selected.overlays {
        let runtime_path = format!("{runtime_root}\\Animations\\{}.hkx", overlay.clip_name);
        let source_path = source_mesh_path(&data_roots, &overlay.candidate.source_kf);
        let source_bytes = source_vfs::read(&source_path)
            .map_err(|error| ConversionError::context(format!("read source KF {}: {error}", source_path.display()), error))?;
        let event_map = HashMap::new();
        let request = stage_request_from_motion_candidate(
            &overlay.candidate,
            &family.rig.skeleton_path,
            &skeleton,
            &runtime_path,
            &event_map,
            None,
        )
        .map_err(|error| ConversionError::context(format!("overlay KF request failed: {error}"), error))?;
        if request.omit_unbound_overlay_tracks && !overlay.candidate.binding.overlay_targets.is_empty() {
            bridge_omissions.push(format!("unbound overlay tracks of {}: {:?}", overlay.candidate.source_kf, overlay.candidate.binding.overlay_targets));
        }
        let captured = property_clips.len();
        if let Err(error) = creature_property_sequences::capture(&mut property_clips, &source_bytes, &request,
            &overlay.candidate, &overlay.clip_name, overlay.candidate.looping, None)
        {
            property_clips.truncate(captured);
            bridge_omissions.push(format!("property tracks of {}: {error}", overlay.candidate.source_kf));
        }
        let staged = conv_anims::stage_fnv_creature_kf(&source_bytes, request)
            .map_err(|error| ConversionError::context(format!("overlay KF conversion failed: {error}"), error))?;
        clip_motion_policies.insert(
            overlay.clip_name.clone(),
            staged_clip_motion_policy(&staged.receipt.motion),
        );
        let binding = staged.receipt.binding.clone();
        clip_declarations.push(ClipDecl {
            name: overlay.clip_name.clone(),
            path: runtime_path.clone(),
            binding,
            looping: overlay.candidate.looping,
        });
        stage_converted_artifact(
            &converted_root,
            SourceRigArtifactRole::AnimationClip {
                clip_name: overlay.clip_name.clone(),
            },
            SourceRigArtifactProvenance::ConvertedSourceClip,
            &runtime_path,
            motion_candidate_hash(&overlay.candidate),
            &staged.hkx_bytes,
            source_game,
            &mut artifact_requests,
            &mut artifact_receipts,
            &mut converted_artifacts,
        )?;
    }

    let property_sequences = match creature_property_sequences::attach(&property_clips, &mut closure, &closure_staged_data_root) {
        Err(error) => {
            bridge_omissions.push(format!("property sequences: {error}"));
            Vec::new()
        }
        Ok(sequences) => sequences,
    };
    let mut embedded_ragdoll_body_count = None;
    let ragdoll = match family.ragdoll.as_ref() {
        Some(RagdollCapabilityEvidence::Supported { owner_asset, .. }) => {
            let source = source_mesh_path(&data_roots, owner_asset);
            let nif = NifFile::load(&source)
                .map_err(|error| ConversionError::context(format!("load ragdoll owner {}: {error}", source.display()), error))?;
            let ir = extract_fnv_fo3_creature_ragdoll(&nif)
                .map_err(|error| ConversionError::context(format!("extract source ragdoll: {error}"), error))?;
            let lowered = lower_primitive_shapes_to_fo4_convex_hulls(&ir, 12)
                .map_err(|error| ConversionError::context(format!("lower source ragdoll shapes: {error}"), error))?;
            let mut visual_skeleton = NifFile::load(&visual_skeleton_path).map_err(|error| ConversionError::context(format!(
                    "load staged visual skeleton {}: {error}",
                    visual_skeleton_path.display()
                ), error))?;
            let body_count = install_fo4_creature_ragdoll_collision(&mut visual_skeleton, &lowered)
                .map_err(|error| ConversionError::context(format!("install embedded FO4 ragdoll collision: {error}"), error))?;
            visual_skeleton
                .save(Some(visual_skeleton_path.clone()))
                .map_err(|error| ConversionError::context(format!("save ragdoll-bearing visual skeleton: {error}"), error))?;
            embedded_ragdoll_body_count = Some(body_count);
            let bytes = reconstruct_fo4_creature_ragdoll_packfile(&lowered)
                .map_err(|error| ConversionError::context(format!("reconstruct FO4 ragdoll: {error}"), error))?;
            let runtime_path = format!("{runtime_root}\\CharacterAssets\\Ragdoll.hkx");
            let claim = exact_asset_claim(family, owner_asset, IndexedAssetKind::Skeleton)?;
            stage_converted_artifact(
                &converted_root,
                SourceRigArtifactRole::Ragdoll,
                SourceRigArtifactProvenance::ReconstructedSourceRagdoll,
                &runtime_path,
                claim.content_hash_blake3.clone(),
                &bytes,
                source_game,
                &mut artifact_requests,
                &mut artifact_receipts,
                &mut converted_artifacts,
            )?;
            RagdollDisposition::SourceOwned {
                runtime_path,
                receipt: SourceOwnedRagdollReceipt {
                    byte_len: bytes.len() as u64,
                    blake3: blake3::hash(&bytes).to_hex().to_string(),
                    powered_ragdoll: None,
                },
            }
        }
        Some(RagdollCapabilityEvidence::ExplicitlyUnsupported { .. }) => {
            RagdollDisposition::NoRagdoll {
                reason: NoRagdollReason::UnsupportedSourceRagdoll,
            }
        }
        None => return Err(ConversionError::InvalidData("Ready family has no ragdoll disposition".to_string())),
    };

    let graph = build_capability_graph(&selected, Some(&clip_motion_policies))?;
    let mut root_declarations = graph_declarations(&graph, &ragdoll);
    let mut core_declarations = graph_declarations(
        &graph,
        &RagdollDisposition::NoRagdoll {
            reason: NoRagdollReason::UnsupportedSourceRagdoll,
        },
    );
    if graph.template == CreatureGraphTemplate::StationaryTurret {
        add_stationary_aim_declarations(&mut root_declarations);
        add_stationary_aim_declarations(&mut core_declarations);
    }
    let race = family
        .race_data
        .as_ref()
        .ok_or_else(|| ConversionError::InvalidData("Ready family has no RACE.DATA evidence".to_string()))?;
    let capsule = race
        .measured_evidence
        .capsule
        .as_ref()
        .ok_or_else(|| ConversionError::InvalidData("Ready family has no source controller capsule".to_string()))?;
    let mut visual_skeleton = NifFile::load(&visual_skeleton_path).map_err(|error| ConversionError::context(format!(
            "reload staged visual skeleton {}: {error}",
            visual_skeleton_path.display()
        ), error))?;
    install_bound_controller(&mut visual_skeleton, capsule)?;
    let weapon_model = |model: &str| -> Result<NifFile, ConversionError> {
        let path = source_mesh_path(&data_roots, model);
        NifFile::load(&path)
            .map_err(|error| ConversionError::context(format!("read embedded weapon model {}: {error}", path.display()), error))
    };
    super::muzzle::graft_embedded_weapon_nodes(
        &mut visual_skeleton,
        family.indexed_motion_evidence.as_ref().map(|motion| motion.weapon_attacks.as_slice()).unwrap_or_default(),
        &body_paths.iter().cloned().collect::<Vec<_>>(),
        &weapon_model,
    )?;
    let unattachable_weapons = super::muzzle::validate_weapon_attachment_nodes(
        &visual_skeleton,
        family.indexed_motion_evidence.as_ref().map(|motion| motion.weapon_attacks.as_slice()).unwrap_or_default(),
    )?;
    if !unattachable_weapons.is_empty() {
        bridge_omissions.push(format!("attacks of weapons whose attachment node no source part carries: {unattachable_weapons:?}"));
    }
    if let Some(motion) = family.indexed_motion_evidence.as_ref().filter(|motion| !motion.folded_weapons.is_empty()) {
        bridge_omissions.push(format!("mirrored weapons folded to fit five slots, each pair firing from its kept side (kept, folded): {:?}", motion.folded_weapons));
    }
    let unattachable_weapons = unattachable_weapons.iter().map(canonical_recipe_source_key).collect::<BTreeSet<_>>();
    super::muzzle::install_projectile_node_aliases(
        &mut visual_skeleton,
        &super::muzzle::family_muzzle_nodes(&family.indexed_motion_evidence.as_ref().map(|motion| motion.weapon_attacks.as_slice()).unwrap_or_default()
            .iter().filter(|weapon| !unattachable_weapons.contains(&canonical_recipe_source_key(&weapon.source))).cloned().collect::<Vec<_>>()),
    )?;
    visual_skeleton
        .save(Some(visual_skeleton_path.clone()))
        .map_err(|error| ConversionError::context(format!("save controller-bearing visual skeleton: {error}"), error))?;
    if let Some(body_count) = embedded_ragdoll_body_count {
        seal_embedded_creature_collision(
            &mut closure,
            &closure_staged_data_root,
            &visual_skeleton_target,
            body_count,
        )
        .map_err(|error| ConversionError::context(format!("seal embedded ragdoll NIF receipt: {error}"), error))?;
    } else {
        refresh_staged_creature_nif_artifact(
            &mut closure,
            &closure_staged_data_root,
            &visual_skeleton_target,
        )
        .map_err(|error| ConversionError::context(format!("refresh controller-bearing NIF receipt: {error}"), error))?;
    }
    let rig = CreatureManifest {
        property_sequences,
        creature_name: creature_name.clone(),
        visual_skeleton_nif,
        animation_skeleton: SkeletonDecl {
            path: skeleton_runtime_path,
            runtime_name: skeleton.skeleton_name.clone(),
            bones: skeleton
                .ordered_bone_names
                .iter()
                .zip(&skeleton.parent_indices)
                .map(|(name, parent)| BoneDecl {
                    name: name.clone(),
                    parent_index: usize::try_from(*parent).ok(),
                })
                .collect(),
            float_slots: skeleton.float_slot_names.clone(),
        },
        controller: CreatureControllerDecl {
            collision_filter_info: 1,
            rigid_body_type: 255,
            model_up_ms: [0.0, 0.0, 1.0, 0.0],
            model_forward_ms: [1.0, 0.0, 0.0, 0.0],
            model_right_ms: [0.0, -1.0, 0.0, 0.0],
            model_scale: 1.0,
        },
        ragdoll,
        clips: clip_declarations,
        idle_clip: selected
            .clips
            .iter()
            .find(|clip| is_primary_idle(selected.template, clip.role))
            .map(|clip| clip.name.clone())
            .ok_or_else(|| ConversionError::InvalidData("selected graph has no primary idle clip".to_string()))?,
        capsule: Capsule {
            height: capsule.total_height,
            radius: capsule.radius,
        },
        paths: ScaffoldPaths {
            project: format!("{runtime_root}\\{creature_name}Project.hkx"),
            character: format!("{runtime_root}\\Characters\\FnvFo3Character.hkx"),
            root_behavior: format!("{runtime_root}\\Behaviors\\FnvFo3RootBehavior.hkx"),
            core_behavior: format!("{runtime_root}\\Behaviors\\FnvFo3CoreBehavior.hkx"),
        },
        root: root_declarations,
        core: core_declarations,
    };
    rig.validate()
        .map_err(|error| ConversionError::context(format!("live source-rig validation failed: {error}"), error))?;
    artifact_requests.sort_by_key(|request| {
        (
            request.runtime_path.to_ascii_lowercase(),
            request.role.clone(),
        )
    });
    artifact_receipts.sort_by_key(|receipt| {
        (
            receipt.runtime_path.to_ascii_lowercase(),
            receipt.role.clone(),
        )
    });
    converted_artifacts.sort();
    body_paths.clear();
    let attack_weapon_sources = selected_attack_weapon_sources(&selected, family);
    let melee_attack_groups = selected.clips.iter().filter(|clip| !clip.attack_blend_only && clip.role == CreatureClipRole::MeleeAttack)
        .filter_map(|clip| {
            let (group, _) = super::weapon_attacks::exact_source_attack_group(&clip.candidate.source_kf, &clip.candidate.sequence_name)?;
            Some((clip.trigger_event.as_ref()?.to_ascii_lowercase(), group))
        }).collect();
    let bridge_degradations = bridge_omissions.iter().map(|detail| {
        let mut receipt = conv_rigs::CreatureDegradationReceipt {
            code: "bridge_clip_feature_omitted".into(),
            detail: format!("{family_id}: {detail}"),
            policy_id: "fnv_fo3_animation_bridge_source_kf_playback_v1".into(),
            disposition: conv_rigs::CreatureFallbackDisposition::Omitted,
            affected_source_keys: Vec::new(),
            source_signature: None,
        };
        receipt.canonicalize();
        receipt
    }).collect();
    Ok(PreparedLiveFamily {
        bridge_degradations,
        replacement_runtime_paths,
        body_part_segments,
        closure,
        closure_staged_data_root,
        rig,
        graph,
        attack_weapon_sources,
        melee_attack_groups,
        natural_attack_seconds,
        unattachable_weapons,
        artifact_requests,
        artifact_receipts,
        converted_artifacts,
        body_runtime_paths,
    })
}

/// A humanoid rig carries every human gun clip; only a family that owns a ranged WEAP can fire one (FNV
/// LegionCreature on `characters/_male` owns no weapon and fights hand to hand).
pub(super) fn humanoid_overlay_template(melee_clips: bool, ranged_clips: bool, owns_ranged_weapon: bool) -> CreatureGraphTemplate {
    match (melee_clips, ranged_clips && owns_ranged_weapon) {
        (true, true) => CreatureGraphTemplate::GroundMeleeRanged,
        (false, true) => CreatureGraphTemplate::GroundRangedProjectile,
        (true, false) => CreatureGraphTemplate::GroundMelee,
        (false, false) => CreatureGraphTemplate::PassiveGround,
    }
}

fn select_family_graph(family: &CreatureFamilyRecipeJob) -> Result<SelectedGraph, ConversionError> {
    let mut bridge_omissions = Vec::new();
    let contract = family
        .graph_contract
        .as_ref()
        .ok_or_else(|| ConversionError::InvalidData("Ready family has no graph contract".to_string()))?;
    let has = |role| {
        family
            .required_motion
            .iter()
            .any(|entry| entry.role == role)
    };
    let has_ranged =
        || has(MotionRole::RangedAttack) || has(MotionRole::Fire) || has(MotionRole::Projectile);
    let template = match contract.capability {
        CreatureGraphCapability::PassiveGround => CreatureGraphTemplate::PassiveGround,
        CreatureGraphCapability::GroundMelee => CreatureGraphTemplate::GroundMelee,
        CreatureGraphCapability::GroundRangedProjectile => {
            CreatureGraphTemplate::GroundRangedProjectile
        }
        CreatureGraphCapability::GroundMeleeRanged => CreatureGraphTemplate::GroundMeleeRanged,
        CreatureGraphCapability::GroundSwim => CreatureGraphTemplate::GroundSwim,
        CreatureGraphCapability::GroundFly => CreatureGraphTemplate::GroundFly,
        CreatureGraphCapability::Swim => CreatureGraphTemplate::Swim,
        CreatureGraphCapability::Fly => CreatureGraphTemplate::Fly,
        CreatureGraphCapability::StationaryTurret => CreatureGraphTemplate::StationaryTurret,
        CreatureGraphCapability::RobotContinuousAttack => {
            CreatureGraphTemplate::RobotContinuousAttack
        }
        CreatureGraphCapability::HumanoidWeaponOverlay => humanoid_overlay_template(
            has(MotionRole::MeleeAttack),
            has_ranged(),
            family.indexed_motion_evidence.iter().flat_map(|motion| &motion.weapon_attacks).any(|weapon| weapon.is_ranged()),
        ),
    };
    let mut clips = Vec::new();
    let mut overlays = Vec::new();
    let mut used_events = BTreeSet::new();
    let idle_event = if matches!(
        template,
        CreatureGraphTemplate::StationaryTurret | CreatureGraphTemplate::RobotContinuousAttack
    ) {
        "g_defaultState".to_string()
    } else {
        "Idle".to_string()
    };
    used_events.insert(idle_event.to_ascii_lowercase());

    match template {
        CreatureGraphTemplate::GroundMelee
        | CreatureGraphTemplate::GroundRangedProjectile
        | CreatureGraphTemplate::GroundMeleeRanged
        | CreatureGraphTemplate::PassiveGround => {
            add_first_motion_clip(
                family,
                &mut clips,
                &mut used_events,
                CreatureClipRole::Idle,
                MotionRole::Idle,
                "idle",
                "Idle",
                false,
                false,
            )?;
            if has(MotionRole::GroundLocomotion) {
                add_first_motion_clip(
                    family,
                    &mut clips,
                    &mut used_events,
                    CreatureClipRole::GroundForward,
                    MotionRole::GroundLocomotion,
                    "ground_forward",
                    "GroundForward",
                    true,
                    false,
                )?;
            }
        }
        CreatureGraphTemplate::GroundSwim | CreatureGraphTemplate::GroundFly => {
            add_first_motion_clip(
                family,
                &mut clips,
                &mut used_events,
                CreatureClipRole::Idle,
                MotionRole::Idle,
                "idle",
                "GroundIdle",
                false,
                false,
            )?;
            add_first_motion_clip(
                family,
                &mut clips,
                &mut used_events,
                CreatureClipRole::GroundForward,
                MotionRole::GroundLocomotion,
                "ground_forward",
                "GroundForward",
                true,
                false,
            )?;
            let motion_role = if template == CreatureGraphTemplate::GroundSwim {
                MotionRole::Swim
            } else {
                MotionRole::Fly
            };
            let (idle_candidate, forward_candidate) = secondary_motion_pair(family, motion_role)?;
            add_selected_clip(
                &mut clips,
                &mut used_events,
                idle_candidate,
                if template == CreatureGraphTemplate::GroundSwim {
                    CreatureClipRole::SwimIdle
                } else {
                    CreatureClipRole::FlyIdle
                },
                "secondary_idle",
                "SecondaryIdle",
                true,
                false,
            )?;
            add_selected_clip(
                &mut clips,
                &mut used_events,
                forward_candidate,
                if template == CreatureGraphTemplate::GroundSwim {
                    CreatureClipRole::SwimForward
                } else {
                    CreatureClipRole::FlyForward
                },
                "secondary_forward",
                "SecondaryForward",
                true,
                false,
            )?;
        }
        CreatureGraphTemplate::Swim | CreatureGraphTemplate::Fly => {
            add_first_motion_clip(
                family,
                &mut clips,
                &mut used_events,
                if template == CreatureGraphTemplate::Swim {
                    CreatureClipRole::SwimIdle
                } else {
                    CreatureClipRole::FlyIdle
                },
                MotionRole::Idle,
                "idle",
                "Idle",
                false,
                false,
            )?;
            add_first_motion_clip(
                family,
                &mut clips,
                &mut used_events,
                if template == CreatureGraphTemplate::Swim {
                    CreatureClipRole::SwimForward
                } else {
                    CreatureClipRole::FlyForward
                },
                if template == CreatureGraphTemplate::Swim {
                    MotionRole::Swim
                } else {
                    MotionRole::Fly
                },
                "secondary_forward",
                "SecondaryForward",
                true,
                false,
            )?;
        }
        CreatureGraphTemplate::StationaryTurret => {
            let idle_role = if has(MotionRole::StationaryOrTurret) {
                MotionRole::StationaryOrTurret
            } else {
                MotionRole::Idle
            };
            add_first_motion_clip(
                family,
                &mut clips,
                &mut used_events,
                CreatureClipRole::StationaryIdle,
                idle_role,
                "stationary_idle",
                "StationaryIdle",
                false,
                false,
            )?;
        }
        CreatureGraphTemplate::RobotContinuousAttack => {
            add_first_motion_clip(
                family,
                &mut clips,
                &mut used_events,
                CreatureClipRole::Idle,
                MotionRole::Idle,
                "idle",
                "RobotIdle",
                false,
                false,
            )?;
            let continuous = motion_candidates(family, MotionRole::ContinuousOrRobot)?;
            let start = named_motion_candidate(continuous, &["start", "begin"])?;
            let looped = continuous
                .iter()
                .find(|candidate| candidate.looping)
                .cloned()
                .ok_or_else(|| ConversionError::InvalidData("continuous robot family has no looping attack phase".to_string()))?;
            let stop = named_motion_candidate(continuous, &["stop", "end", "release"])?;
            if motion_candidate_hash(&start) == motion_candidate_hash(&looped)
                || motion_candidate_hash(&start) == motion_candidate_hash(&stop)
                || motion_candidate_hash(&looped) == motion_candidate_hash(&stop)
            {
                return Err(
                    ConversionError::InvalidData("continuous robot start/loop/stop phases are not three distinct source sequences"
                        .to_string()),
                );
            }
            for (candidate, role, name, state) in [
                (
                    start,
                    CreatureClipRole::ContinuousAttackStart,
                    "continuous_start",
                    "ContinuousStart",
                ),
                (
                    looped,
                    CreatureClipRole::ContinuousAttackLoop,
                    "continuous_loop",
                    "ContinuousLoop",
                ),
                (
                    stop,
                    CreatureClipRole::ContinuousAttackStop,
                    "continuous_stop",
                    "ContinuousStop",
                ),
            ] {
                add_selected_clip(
                    &mut clips,
                    &mut used_events,
                    candidate,
                    role,
                    name,
                    state,
                    true,
                    false,
                )?;
            }
        }
    }

    creature_action_selection::add_lifecycle_clips(family, &mut clips, &mut used_events)?;
    creature_action_selection::add_source_idle_clips(family, &mut clips, &mut used_events)?;

    let stationary_unarmed = template == CreatureGraphTemplate::StationaryTurret
        && !has_ranged()
        && !family.indexed_motion_evidence.iter().flat_map(|motion| &motion.weapon_attacks).any(|weapon| weapon.is_ranged());
    if has(MotionRole::MeleeAttack)
        && (stationary_unarmed
            || matches!(
                template,
                CreatureGraphTemplate::GroundMelee
                    | CreatureGraphTemplate::GroundMeleeRanged
                    | CreatureGraphTemplate::GroundSwim
                    | CreatureGraphTemplate::GroundFly
                    | CreatureGraphTemplate::Swim
                    | CreatureGraphTemplate::Fly
            ))
    {
        add_motion_attack_clips(
            family,
            &mut clips,
            &mut used_events,
            CreatureClipRole::MeleeAttack,
            MotionRole::MeleeAttack,
            "melee_attack",
            "MeleeAttack",
            true,
            false,
        )?;
    }
    let has_projectile_clip = has_ranged()
        || (template == CreatureGraphTemplate::StationaryTurret && has(MotionRole::MeleeAttack) && !stationary_unarmed);
    if has_projectile_clip
        && matches!(
            template,
            CreatureGraphTemplate::GroundRangedProjectile
                | CreatureGraphTemplate::GroundMeleeRanged
                | CreatureGraphTemplate::GroundSwim
                | CreatureGraphTemplate::GroundFly
                | CreatureGraphTemplate::Swim
                | CreatureGraphTemplate::Fly
                | CreatureGraphTemplate::StationaryTurret
        )
    {
        add_motion_attack_clips(
            family,
            &mut clips,
            &mut used_events,
            CreatureClipRole::ProjectileAttack,
            if has(MotionRole::RangedAttack) {
                MotionRole::RangedAttack
            } else if has(MotionRole::Fire) {
                MotionRole::Fire
            } else if has(MotionRole::Projectile) {
                MotionRole::Projectile
            } else {
                MotionRole::MeleeAttack
            },
            "projectile_attack",
            "ProjectileAttack",
            false,
            template == CreatureGraphTemplate::StationaryTurret,
        )?;
    }
    if contract.capability == CreatureGraphCapability::HumanoidWeaponOverlay {
        let candidate =
            first_stationary_motion_candidate_with_looping(family, MotionRole::Overlay, true)?
                .clone();
        let start_event = exact_overlay_event(&candidate, true)?;
        let stop_event = exact_overlay_event(&candidate, false)?;
        if !used_events.insert(start_event.to_ascii_lowercase())
            || !used_events.insert(stop_event.to_ascii_lowercase())
        {
            return Err(ConversionError::InvalidData("overlay start/stop events collide with graph events".to_string()));
        }
        overlays.push(SelectedOverlay {
            candidate,
            name: "weapon_overlay".to_string(),
            clip_name: "weapon_overlay".to_string(),
            start_event,
            stop_event,
        });
    }
    creature_automatic_selection::expand(family, &mut clips)?;
    creature_attack_selection::attach(family, &mut clips, &mut bridge_omissions)?;
    creature_aim_selection::attach(family, &mut clips, &mut bridge_omissions)?;
    creature_movement_selection::attach(family, &mut clips)?;
    if let Some(motion) = &family.indexed_motion_evidence {
        for clip in &mut clips {
            clip.equipment_index = clip.source_weapon.as_ref().and_then(|source| {
                motion.weapon_attacks.iter().find(|weapon| &weapon.source == source)
                    .and_then(|weapon| weapon.equipment_index)
            });
        }
    }
    let source_channels = creature_channel_selection::collect(family, &clips, &overlays)?;
    Ok(SelectedGraph {
        bridge_omissions,
        source_channels,
        template,
        clips,
        overlays,
        idle_event,
    })
}

#[allow(clippy::too_many_arguments)]
fn add_motion_attack_clips(
    family: &CreatureFamilyRecipeJob,
    clips: &mut Vec<SelectedClip>,
    used_events: &mut BTreeSet<String>,
    role: CreatureClipRole,
    motion_role: MotionRole,
    name_prefix: &str,
    state_prefix: &str,
    melee_event: bool,
    project_looping_as_one_shot: bool,
) -> Result<(), ConversionError> {
    let motion_candidates = motion_candidates(family, motion_role)?;
    let mut candidates = motion_candidates
        .iter()
        .filter(|candidate| !candidate.looping || (role == CreatureClipRole::ProjectileAttack && creature_automatic_selection::is_automatic(family, candidate)))
        .cloned()
        .collect::<Vec<_>>();
    if candidates.is_empty() && project_looping_as_one_shot {
        candidates.extend(
            motion_candidates
                .iter()
                .filter(|candidate| candidate.looping)
                .cloned(),
        );
    }
    if candidates.is_empty() {
        return Err(ConversionError::InvalidData(format!(
            "Ready family has no non-looping {motion_role:?} attack candidate"
        )));
    }
    for (index, candidate) in candidates.into_iter().enumerate() {
        let automatic = role == CreatureClipRole::ProjectileAttack && creature_automatic_selection::is_automatic(family, &candidate);
        let ordinal = index + 1;
        add_selected_clip_with_cycle_projection(
            clips,
            used_events,
            candidate,
            role,
            &format!("{name_prefix}_{ordinal:02}"),
            &format!("{state_prefix}{ordinal}"),
            true,
            melee_event,
            project_looping_as_one_shot || automatic,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn add_first_motion_clip(
    family: &CreatureFamilyRecipeJob,
    clips: &mut Vec<SelectedClip>,
    used_events: &mut BTreeSet<String>,
    role: CreatureClipRole,
    motion_role: MotionRole,
    name: &str,
    state_name: &str,
    trigger: bool,
    melee_event: bool,
) -> Result<(), ConversionError> {
    if role == CreatureClipRole::GroundForward {
        return creature_action_selection::add_locomotion_clips(
            family,
            clips,
            used_events,
            name,
            state_name,
        );
    }
    let candidate =
        first_motion_candidate_with_looping(family, motion_role, clip_role_expects_looping(role))?
            .clone();
    add_selected_clip(
        clips,
        used_events,
        candidate,
        role,
        name,
        state_name,
        trigger,
        melee_event,
    )
}

fn add_selected_clip(
    clips: &mut Vec<SelectedClip>,
    used_events: &mut BTreeSet<String>,
    candidate: MotionCandidate,
    role: CreatureClipRole,
    name: &str,
    state_name: &str,
    trigger: bool,
    melee_event: bool,
) -> Result<(), ConversionError> {
    add_selected_clip_with_cycle_projection(
        clips,
        used_events,
        candidate,
        role,
        name,
        state_name,
        trigger,
        melee_event,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn add_selected_clip_with_cycle_projection(
    clips: &mut Vec<SelectedClip>,
    used_events: &mut BTreeSet<String>,
    candidate: MotionCandidate,
    role: CreatureClipRole,
    name: &str,
    state_name: &str,
    trigger: bool,
    melee_event: bool,
    project_looping_as_one_shot: bool,
) -> Result<(), ConversionError> {
    let expected_looping = clip_role_expects_looping(role);
    let cycle_projection_is_valid =
        project_looping_as_one_shot && candidate.looping && !expected_looping;
    if candidate.looping != expected_looping && !cycle_projection_is_valid {
        return Err(ConversionError::InvalidData(format!(
            "source sequence {} looping={} cannot satisfy {:?} looping={expected_looping}",
            candidate.source_kf, candidate.looping, role
        )));
    }
    let ordinal = clips.iter().filter(|clip| clip.role == role).count() + 1;
    let trigger_event = trigger
        .then(|| selected_trigger_event(&candidate, role, ordinal, melee_event, used_events))
        .transpose()?;
    clips.push(SelectedClip {
        thrown_attack: false,
        candidate,
        role,
        name: name.to_string(),
        state_name: state_name.to_string(),
        trigger_event,
        target_looping: expected_looping,
        locomotion_sample: None,
        source_idle: None,
        source_aim: None,
        source_attack: None,
        attack_blend_only: false,
        source_movement: None,
        automatic_attack: None,
        source_weapon: None,
        equipment_index: None,
    });
    Ok(())
}

fn clip_role_expects_looping(role: CreatureClipRole) -> bool {
    matches!(
        role,
        CreatureClipRole::Idle
            | CreatureClipRole::WeaponAim
            | CreatureClipRole::GroundForward
            | CreatureClipRole::SwimIdle
            | CreatureClipRole::SwimForward
            | CreatureClipRole::FlyIdle
            | CreatureClipRole::FlyForward
            | CreatureClipRole::StationaryIdle
            | CreatureClipRole::ContinuousAttackLoop
            | CreatureClipRole::TurnLeft
            | CreatureClipRole::TurnRight
            | CreatureClipRole::ScriptedLoop
    )
}

fn selected_trigger_event(
    candidate: &MotionCandidate,
    role: CreatureClipRole,
    ordinal: usize,
    melee: bool,
    used_events: &mut BTreeSet<String>,
) -> Result<String, ConversionError> {
    let event = candidate.events.iter().find(|event| {
        if !melee {
            return false;
        }
        let normalized = event.raw_text.to_ascii_lowercase();
        let unused = !used_events.contains(&normalized);
        unused && event.raw_text.starts_with("melee") && event.raw_text.len() > "melee".len()
    });
    if let Some(event) = event {
        used_events.insert(event.raw_text.to_ascii_lowercase());
        return Ok(event.raw_text.clone());
    }
    let event = if matches!(role, CreatureClipRole::Idle | CreatureClipRole::SwimIdle | CreatureClipRole::FlyIdle | CreatureClipRole::StationaryIdle) {
        format!("B21_{role:?}_fnvfo3_{ordinal:02}")
    } else {
        deterministic_standard_event(role, "fnvfo3", ordinal)
    };
    if !used_events.insert(event.to_ascii_lowercase()) {
        return Err(ConversionError::InvalidData(format!(
            "deterministic fallback event {event:?} collides in the generated graph"
        )));
    }
    Ok(event)
}

fn exact_overlay_event(candidate: &MotionCandidate, start: bool) -> Result<String, ConversionError> {
    let event = candidate.events.iter().find(|event| {
        let text = event.raw_text.to_ascii_lowercase();
        if start {
            event.kind == MotionEventKind::Begin || text.contains("start") || text.ends_with("on")
        } else {
            event.kind == MotionEventKind::End
                || text.contains("stop")
                || text.contains("release")
                || text.ends_with("off")
        }
    });
    event.map(|event| event.raw_text.clone()).ok_or_else(|| {
        ConversionError::InvalidData(format!(
            "overlay sequence {} lacks an exact {} event",
            candidate.source_kf,
            if start { "start" } else { "stop" }
        ))
    })
}

fn first_motion_candidate_with_looping(
    family: &CreatureFamilyRecipeJob,
    role: MotionRole,
    looping: bool,
) -> Result<&MotionCandidate, ConversionError> {
    motion_candidates(family, role)?
        .iter()
        .filter(|candidate| candidate.looping == looping)
        .min_by_key(|candidate| {
            role == MotionRole::Idle && !candidate.sequence_name.eq_ignore_ascii_case("Idle")
        })
        .ok_or_else(|| {
            ConversionError::InvalidData(format!("Ready family has no {role:?} motion candidate with looping={looping}"))
        })
}

fn first_stationary_motion_candidate_with_looping(
    family: &CreatureFamilyRecipeJob,
    role: MotionRole,
    looping: bool,
) -> Result<&MotionCandidate, ConversionError> {
    motion_candidates(family, role)?
        .iter()
        .filter(|candidate| {
            candidate.looping == looping
                && matches!(
                    candidate.root_motion,
                    RootMotionEvidence::None | RootMotionEvidence::Stationary { .. }
                )
        })
        .min_by_key(|candidate| {
            role == MotionRole::Idle && !candidate.sequence_name.eq_ignore_ascii_case("Idle")
        })
        .ok_or_else(|| {
            ConversionError::InvalidData(format!(
                "Ready family has no stationary {role:?} motion candidate with looping={looping}"
            ))
        })
}

fn motion_candidates(
    family: &CreatureFamilyRecipeJob,
    role: MotionRole,
) -> Result<&[MotionCandidate], ConversionError> {
    family
        .required_motion
        .iter()
        .find(|required| required.role == role)
        .map(|required| required.candidates.as_slice())
        .filter(|candidates| !candidates.is_empty())
        .ok_or_else(|| ConversionError::InvalidData(format!("Ready family has no {role:?} motion evidence")))
}

fn secondary_motion_pair(
    family: &CreatureFamilyRecipeJob,
    role: MotionRole,
) -> Result<(MotionCandidate, MotionCandidate), ConversionError> {
    let candidates = motion_candidates(family, role)?;
    let idle = candidates
        .iter()
        .find(|candidate| {
            candidate.looping
                && matches!(
                    candidate.root_motion,
                    RootMotionEvidence::None | RootMotionEvidence::Stationary { .. }
                )
        })
        .cloned()
        .ok_or_else(|| ConversionError::InvalidData(format!("{role:?} motion has no looping stationary idle sequence")))?;
    let forward = candidates
        .iter()
        .find(|candidate| {
            candidate.looping
                && matches!(candidate.root_motion, RootMotionEvidence::Planar { .. })
                && motion_candidate_hash(candidate) != motion_candidate_hash(&idle)
        })
        .cloned()
        .ok_or_else(|| ConversionError::InvalidData(format!("{role:?} motion has no distinct looping planar sequence")))?;
    Ok((idle, forward))
}

fn named_motion_candidate(
    candidates: &[MotionCandidate],
    tokens: &[&str],
) -> Result<MotionCandidate, ConversionError> {
    candidates
        .iter()
        .find(|candidate| {
            let name = candidate.sequence_name.to_ascii_lowercase();
            let path = candidate.source_kf.to_ascii_lowercase();
            tokens
                .iter()
                .any(|token| name.contains(token) || path.contains(token))
        })
        .cloned()
        .ok_or_else(|| ConversionError::InvalidData(format!("motion set has no sequence matching {tokens:?}")))
}

fn build_capability_graph(
    selected: &SelectedGraph,
    clip_motion_policies: Option<&BTreeMap<String, ClipMotionPolicy>>,
) -> Result<CapabilityGraphManifest, ConversionError> {
    let mut explicit_events = BTreeMap::<String, EventDecl>::new();
    let insert_event = |events: &mut BTreeMap<String, EventDecl>, name: &str, usage| {
        events.insert(
            name.to_ascii_lowercase(),
            EventDecl {
                name: name.to_string(),
                usage,
                flags: 0,
            },
        );
    };
    insert_event(
        &mut explicit_events,
        &selected.idle_event,
        EventUsage::Generic,
    );
    if selected.clips.iter().any(|clip| clip.automatic_attack.is_some()) {
        insert_event(&mut explicit_events, "attackStop", EventUsage::Generic);
        insert_event(&mut explicit_events, "attackRelease", EventUsage::Generic);
    }
    if selected.clips.iter().any(|clip| clip.thrown_attack) {
        insert_event(&mut explicit_events, "weaponAttach", EventUsage::Generic);
        insert_event(&mut explicit_events, "weaponDetach", EventUsage::Generic);
    }
    if selected.clips.iter().any(|clip| matches!(clip.role, CreatureClipRole::ScriptedAction | CreatureClipRole::ScriptedLoop)) {
        insert_event(&mut explicit_events, "IdleStop", EventUsage::Generic);
    }
    for clip in &selected.clips {
        if let Some(CapabilityRoleGenerator::SourceIdle { complete_event, .. }) = &clip.source_idle {
            insert_event(&mut explicit_events, complete_event, EventUsage::Generic);
        }
    }
    if selected.clips.iter().any(|clip| clip.role == CreatureClipRole::MeleeAttack) {
        for name in ["preHitFrame", "weaponSwing", "HitFrame", "attackWinStart", "attackStop"] {
            insert_event(&mut explicit_events, name, EventUsage::Generic);
        }
    }
    if selected.clips.iter().any(|clip| matches!(clip.role,
        CreatureClipRole::ProjectileAttack | CreatureClipRole::ContinuousAttackStart
        | CreatureClipRole::ContinuousAttackLoop | CreatureClipRole::ContinuousAttackStop
    )) {
        insert_event(&mut explicit_events, "weaponFire", EventUsage::Generic);
        for clip in &selected.clips {
            let name = clip.equipment_index.map(|index| format!("attackState{index}"))
                .unwrap_or_else(|| "attackState".to_string());
            insert_event(&mut explicit_events, &name, EventUsage::Generic);
        }
    }
    let roles = selected
        .clips
        .iter()
        .filter(|clip| !clip.attack_blend_only && (clip.locomotion_sample.is_none() || clip.trigger_event.is_some()))
        .map(|clip| {
            if let Some(event) = &clip.trigger_event {
                insert_event(
                    &mut explicit_events,
                    event,
                    if clip.role == CreatureClipRole::MeleeAttack {
                        EventUsage::MeleeAttack
                    } else {
                        EventUsage::Generic
                    },
                );
            }
            CapabilityClipRole {
                equipment_index: clip.equipment_index,
                role: clip.role,
                state_name: clip.state_name.clone(),
                clip_name: clip.name.clone(),
                generator: {
                    let base = clip.source_aim.clone().or_else(|| clip.thrown_attack.then_some(CapabilityRoleGenerator::ThrownAttack)).or_else(|| clip.automatic_attack.as_ref().map(|attack| attack.generator.clone()))
                        .unwrap_or_else(|| creature_action_selection::role_generator(selected, clip));
                    let base = creature_movement_selection::wrap(selected, clip, base);
                    clip.source_attack.as_ref().map(|contract| CapabilityRoleGenerator::SourceAttack { contract:contract.clone(), generator:Box::new(base.clone()) }).unwrap_or(base)
                },
                trigger_event: clip.trigger_event.clone(),
                trigger_aliases: Vec::new(),
                motion: clip_motion_policies
                    .and_then(|policies| policies.get(&clip.name))
                    .copied()
                    .unwrap_or_else(|| motion_policy(&clip.candidate)),
            }
        })
        .collect::<Vec<_>>();
    if roles
        .iter()
        .any(|role| role.role == CreatureClipRole::Death)
    {
        insert_event(
            &mut explicit_events,
            "B21_DeathAnimationComplete",
            EventUsage::Generic,
        );
    }
    for role in &roles {
        if role.generator.source_attack().is_some_and(|contract| contract.window.is_some()) {
            for event in conv_rigs::SourceAttackContract::window_events(&role.state_name) {
                insert_event(&mut explicit_events, &event, EventUsage::Generic);
            }
        }
    }
    let overlays = selected
        .overlays
        .iter()
        .map(|overlay| {
            insert_event(
                &mut explicit_events,
                &overlay.start_event,
                EventUsage::Generic,
            );
            insert_event(
                &mut explicit_events,
                &overlay.stop_event,
                EventUsage::Generic,
            );
            OverlayClipRole {
                name: overlay.name.clone(),
                clip_name: overlay.clip_name.clone(),
                start_event: overlay.start_event.clone(),
                stop_event: overlay.stop_event.clone(),
                motion: clip_motion_policies
                    .and_then(|policies| policies.get(&overlay.clip_name))
                    .copied()
                    .unwrap_or_else(|| motion_policy(&overlay.candidate)),
            }
        })
        .collect();
    Ok(CapabilityGraphManifest {
        source_channels: selected.source_channels.clone(),
        template: selected.template,
        roles,
        idle_event: selected.idle_event.clone(),
        explicit_events: explicit_events.into_values().collect(),
        candidate_attack_bindings: Vec::new(),
        source_inert_attack_receipts: Vec::new(),
        overlays,
    })
}

fn motion_policy(candidate: &MotionCandidate) -> ClipMotionPolicy {
    if matches!(candidate.root_motion, RootMotionEvidence::Planar { .. }) {
        ClipMotionPolicy {
            animation_driven: true,
            extracted_planar_reference_frames: 1,
        }
    } else {
        ClipMotionPolicy::default()
    }
}

fn staged_clip_motion_policy(motion: &conv_anims::FnvClipMotion) -> ClipMotionPolicy {
    let extracted_planar_reference_frames = match motion {
        conv_anims::FnvClipMotion::InPlace => 0,
        conv_anims::FnvClipMotion::ExtractedPlanar { sample_count, .. }
        | conv_anims::FnvClipMotion::ExtractedPlanarYaw { sample_count, .. } => {
            *sample_count
        }
    };
    ClipMotionPolicy {
        animation_driven: extracted_planar_reference_frames > 0,
        extracted_planar_reference_frames,
    }
}

fn graph_declarations(
    graph: &CapabilityGraphManifest,
    ragdoll: &RagdollDisposition,
) -> GraphDeclarations {
    let mut events = graph.explicit_events.clone();
    if graph.any_animation_driven() {
        events.push(EventDecl {
            name: "startAnimationDriven".to_string(),
            usage: EventUsage::Generic,
            flags: 0,
        });
    }
    if matches!(ragdoll, RagdollDisposition::SourceOwned { .. }) {
        for name in [
            "Ragdoll",
            "RagdollInstant",
            "g_InitializeGraph",
            "g_InitializeGraphInstant",
            "AddRagdollToWorld",
            "RemoveCharacterControllerFromWorld",
        ] {
            events.push(EventDecl {
                name: name.to_string(),
                usage: EventUsage::Generic,
                flags: 0,
            });
        }
    }
    events.sort_by_key(|event| event.name.to_ascii_lowercase());
    events.dedup_by(|left, right| left.name.eq_ignore_ascii_case(&right.name));
    let mut variables = vec![VariableDecl {
        name: "bGraphDriven".to_string(),
        variable_type: VariableType::Bool,
        initial_value: VariableValue::Bool(true),
    }];
    for (name, opening) in graph.roles.iter().filter_map(|role| role.generator.source_attack())
        .map(|contract| (contract.gate_variable.clone(), contract.opening_group)).collect::<BTreeMap<_, _>>()
    {
        variables.push(VariableDecl { name, variable_type:VariableType::Int32, initial_value:VariableValue::Int32(opening) });
    }
    if graph.roles.iter().any(|role| role.generator.source_attack().is_some()) {
        variables.push(VariableDecl { name:"B21SourceAttackActive".to_string(), variable_type:VariableType::Int32, initial_value:VariableValue::Int32(0) });
        variables.push(VariableDecl { name:"B21SourceMovementActive".to_string(), variable_type:VariableType::Int32, initial_value:VariableValue::Int32(0) });
    }
    let has_source_aim = graph.roles.iter().any(|role| matches!(role.generator, CapabilityRoleGenerator::SourceAim { .. }));
    if has_source_aim {
        variables.push(VariableDecl { name:"B21SourceWeaponBank".to_string(), variable_type:VariableType::Int32, initial_value:VariableValue::Int32(0) });
    }
    if has_source_aim || graph.roles.iter().any(|role| role.generator.source_attack().is_some_and(|contract| !contract.aim_children.is_empty())) {
        variables.push(VariableDecl { name:"B21SourceWeaponPitch".to_string(), variable_type:VariableType::Real, initial_value:VariableValue::Real(0.0) });
    }
    for name in graph.roles.iter().filter_map(|role| role.generator.source_attack()).filter_map(|contract| contract.opening_variable.clone()).collect::<BTreeSet<_>>() {
        variables.push(VariableDecl { name, variable_type:VariableType::Int32, initial_value:VariableValue::Int32(32) });
    }
    if graph
        .roles
        .iter()
        .any(|role| matches!(role.generator.base_generator(), CapabilityRoleGenerator::Locomotion { .. }))
    {
        for name in ["Speed", "Direction"] {
            variables.push(VariableDecl {
                name: name.to_string(),
                variable_type: VariableType::Real,
                initial_value: VariableValue::Real(0.0),
            });
        }
    }
    if graph
        .roles
        .iter()
        .any(|role| role.role == CreatureClipRole::Death)
    {
        variables.push(VariableDecl {
            name: "bSupportedDeathAnim".to_string(),
            variable_type: VariableType::Bool,
            initial_value: VariableValue::Bool(true),
        });
    }
    if graph.any_animation_driven() {
        variables.push(VariableDecl {
            name: "bAnimationDriven".to_string(),
            variable_type: VariableType::Bool,
            initial_value: VariableValue::Bool(false),
        });
    }
    GraphDeclarations {
        events,
        variables,
        character_properties: Vec::new(),
    }
}

fn add_stationary_aim_declarations(declarations: &mut GraphDeclarations) {
    for (name, value) in [
        ("AimHeadingMaxCCW", 90.0),
        ("AimHeadingMaxCW", 90.0),
        ("fDirectAtHeadingSavedGain", 0.0),
        ("AimHeadingCurrent", 0.0),
        ("AimPitchCurrent", 0.0),
        ("fAimOnGain", 0.05),
        ("camerafromx", 0.0),
        ("camerafromy", 0.0),
        ("camerafromz", 0.0),
    ] {
        declarations.variables.push(VariableDecl {
            name: name.to_string(),
            variable_type: VariableType::Real,
            initial_value: VariableValue::Real(value),
        });
    }
    declarations.variables.push(VariableDecl {
        name: "bAimActive".to_string(),
        variable_type: VariableType::Bool,
        initial_value: VariableValue::Bool(false),
    });
    for (name, value) in [
        ("DirectAtHeadingSourceBoneIndex", 0),
        ("DirectAtHeadingBoneIndex", 2),
    ] {
        declarations.character_properties.push(PropertyDecl {
            name: name.to_string(),
            variable_type: VariableType::Int32,
            initial_value: VariableValue::Int32(value),
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn stage_converted_artifact(
    converted_root: &Path,
    role: SourceRigArtifactRole,
    provenance: SourceRigArtifactProvenance,
    runtime_path: &str,
    source_evidence_blake3: String,
    bytes: &[u8],
    source_game: &str,
    requests: &mut Vec<SourceRigConvertedArtifactRequestReceipt>,
    receipts: &mut Vec<SourceRigArtifactReceipt>,
    artifacts: &mut Vec<FnvFo3ConvertedArtifact>,
) -> Result<(), ConversionError> {
    let path = runtime_path
        .split('\\')
        .fold(converted_root.to_path_buf(), |path, part| path.join(part));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| ConversionError::context(format!("create converted artifact directory: {error}"), error))?;
    }
    fs::write(&path, bytes)
        .map_err(|error| ConversionError::context(format!("write converted artifact {}: {error}", path.display()), error))?;
    let request_bytes = serde_json::to_vec(&(
        &role,
        runtime_path,
        source_game,
        &source_evidence_blake3,
        "fnv_fo3_source_owned_conversion_v1",
    ))
    .map_err(|error| ConversionError::context(format!("serialize converted artifact request: {error}"), error))?;
    requests.push(SourceRigConvertedArtifactRequestReceipt {
        role: role.clone(),
        runtime_path: runtime_path.to_string(),
        source_game: source_game.to_string(),
        source_evidence_blake3,
        conversion_request_blake3: blake3::hash(&request_bytes).to_hex().to_string(),
    });
    receipts.push(SourceRigArtifactReceipt {
        role,
        provenance,
        runtime_path: runtime_path.to_string(),
        byte_len: bytes.len() as u64,
        blake3: blake3::hash(bytes).to_hex().to_string(),
    });
    artifacts.push(FnvFo3ConvertedArtifact {
        runtime_path: runtime_path.to_string(),
        source_path: path,
    });
    Ok(())
}

fn exact_asset_claim<'a>(
    family: &'a CreatureFamilyRecipeJob,
    path: &str,
    kind: IndexedAssetKind,
) -> Result<&'a CanonicalAssetClaim, ConversionError> {
    let claims = family
        .assets
        .iter()
        .filter(|claim| {
            claim.game == family.rig.game
                && canonical_mesh_path(&claim.path) == canonical_mesh_path(path)
                && claim.kind == kind
        })
        .collect::<Vec<_>>();
    match claims.as_slice() {
        [claim] if claim.content_hash_blake3.len() == 64 => Ok(claim),
        _ => Err(ConversionError::InvalidData(format!(
            "expected one hash-bound {kind:?} claim for {path}, got {}",
            claims.len()
        ))),
    }
}

fn is_primary_idle(template: CreatureGraphTemplate, role: CreatureClipRole) -> bool {
    match template {
        CreatureGraphTemplate::Swim => role == CreatureClipRole::SwimIdle,
        CreatureGraphTemplate::Fly => role == CreatureClipRole::FlyIdle,
        CreatureGraphTemplate::StationaryTurret => role == CreatureClipRole::StationaryIdle,
        _ => role == CreatureClipRole::Idle,
    }
}

fn motion_candidate_hash(candidate: &MotionCandidate) -> String {
    blake3::hash(
        &serde_json::to_vec(candidate).expect("MotionCandidate serialization is infallible"),
    )
    .to_hex()
    .to_string()
}

fn source_mesh_path(data_roots: &[PathBuf], path: &str) -> PathBuf {
    let relative = data_relative_mesh_path(path);
    let mut paths = data_roots.iter().map(|root| relative.split('/').fold(root.clone(), |root, part| root.join(part)));
    let last = paths.next_back().unwrap_or_else(|| PathBuf::from(&relative));
    paths.find(|path| source_vfs::is_file(&path)).unwrap_or(last)
}

fn data_relative_mesh_path(path: &str) -> String {
    format!("meshes/{}", canonical_mesh_path(path))
}

fn canonical_mesh_path(path: &str) -> String {
    let path = path
        .trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase();
    path.strip_prefix("meshes/").unwrap_or(&path).to_string()
}

fn runtime_nif_path(data_relative_path: &str) -> String {
    data_relative_path
        .replace('/', "\\")
        .strip_prefix("meshes\\")
        .unwrap_or(&data_relative_path.replace('/', "\\"))
        .to_string()
}

fn legacy_game_name(game: LegacyCreatureGame) -> &'static str {
    match game {
        LegacyCreatureGame::Fnv => "fnv",
        LegacyCreatureGame::Fo3 => "fo3",
        LegacyCreatureGame::Oblivion => "oblivion",
    }
}

fn winning_creature_records<'a>(
    sources: &'a [LegacyRecordSource<'a>],
    interner: &StringInterner,
) -> Result<BTreeMap<StableFormKey, &'a Record>, FnvFo3LivePreparationBuildError> {
    let mut winners = BTreeMap::<StableFormKey, (&LegacyRecordSource<'a>, &'a Record)>::new();
    for source in sources
        .iter()
        .filter(|source| source.record.sig.as_str() == "CREA")
    {
        let Some(plugin) = interner.resolve(source.record.form_key.plugin) else {
            continue;
        };
        let key = StableFormKey {
            local: source.record.form_key.local,
            plugin: plugin.to_string(),
        };
        match winners.get(&key) {
            Some((current, _)) if current.provenance.precedence > source.provenance.precedence => {}
            Some((current, _)) if current.provenance.precedence == source.provenance.precedence => {
                return Err(FnvFo3LivePreparationBuildError::Input(format!(
                    "winning CREA collision for {key} at precedence {}",
                    source.provenance.precedence
                )));
            }
            _ => {
                winners.insert(key, (source, source.record));
            }
        }
    }
    Ok(winners
        .into_iter()
        .map(|(key, (_, record))| (key, record))
        .collect())
}

fn winning_runtime_records<'a>(
    sources: &'a [LegacyRecordSource<'a>],
    interner: &StringInterner,
) -> Result<
    BTreeMap<(LegacyCreatureGame, StableFormKey), &'a Record>,
    FnvFo3LivePreparationBuildError,
> {
    let mut winners = BTreeMap::<
        (LegacyCreatureGame, StableFormKey),
        (&LegacyRecordSource<'a>, &'a Record),
    >::new();
    for source in sources {
        let Some(plugin) = interner.resolve(source.record.form_key.plugin) else {
            continue;
        };
        let key = (
            source.provenance.game,
            StableFormKey {
                local: source.record.form_key.local,
                plugin: plugin.to_string(),
            },
        );
        match winners.get(&key) {
            Some((current, _)) if current.provenance.precedence > source.provenance.precedence => {}
            Some((current, _)) if current.provenance.precedence == source.provenance.precedence => {
                return Err(FnvFo3LivePreparationBuildError::Input(format!(
                    "winning {:?} record collision for {} at precedence {}",
                    key.0, key.1, source.provenance.precedence
                )));
            }
            _ => {
                winners.insert(key, (source, source.record));
            }
        }
    }
    Ok(winners
        .into_iter()
        .map(|(key, (_, record))| (key, record))
        .collect())
}

fn load_action_point_settings(
    sources: &[LegacyRecordSource<'_>],
    interner: &StringInterner,
) -> BTreeMap<LegacyCreatureGame, ActionPointSettings> {
    const BASE: &str = "favdactionpointsbase";
    const MULTIPLIER: &str = "favdactionpointsmult";
    let mut winners = BTreeMap::<(LegacyCreatureGame, String), (u32, Option<f32>, bool)>::new();
    for source in sources
        .iter()
        .filter(|source| source.record.sig.as_str() == "GMST")
    {
        let Some(editor_id) = source.record.eid.and_then(|eid| interner.resolve(eid)) else {
            continue;
        };
        let editor_id = editor_id.to_ascii_lowercase();
        if !matches!(editor_id.as_str(), BASE | MULTIPLIER) {
            continue;
        }
        let value = scalar_number(source.record, "DATA", "float_float", interner);
        let key = (source.provenance.game, editor_id);
        match winners.get_mut(&key) {
            Some((precedence, current, collision))
                if *precedence == source.provenance.precedence =>
            {
                *current = None;
                *collision = true;
            }
            Some((precedence, _, _)) if *precedence > source.provenance.precedence => {}
            entry => {
                if let Some(entry) = entry {
                    *entry = (source.provenance.precedence, value, false);
                } else {
                    winners.insert(key, (source.provenance.precedence, value, false));
                }
            }
        }
    }
    [LegacyCreatureGame::Fnv, LegacyCreatureGame::Fo3]
        .into_iter()
        .filter_map(|game| {
            let base = winners.get(&(game, BASE.to_string()))?;
            let multiplier = winners.get(&(game, MULTIPLIER.to_string()))?;
            let (Some(base), Some(multiplier)) = (base.1, multiplier.1) else {
                return None;
            };
            (!base.is_finite() || base < 0.0 || !multiplier.is_finite() || multiplier <= 0.0)
                .then_some(())
                .map_or_else(
                    || Some((game, ActionPointSettings::Fallout { base, multiplier })),
                    |_| None,
                )
        })
        .chain(sources.iter().any(|source| source.provenance.game == LegacyCreatureGame::Oblivion)
            .then_some((LegacyCreatureGame::Oblivion, ActionPointSettings::OblivionFatigue)))
        .collect()
}

fn legacy_creature_stats(
    stats_record: &Record,
    action_points: ActionPointSettings,
    interner: &StringInterner,
) -> Result<LegacyCreatureStats, ConversionError> {
    if matches!(action_points, ActionPointSettings::OblivionFatigue) {
        let bytes = |signature: &str, length: usize| stats_record.fields.iter()
            .find(|field| field.sig.as_str() == signature)
            .and_then(|field| match &field.value { FieldValue::Bytes(bytes) if bytes.len() == length => Some(bytes.as_slice()), _ => None })
            .ok_or_else(|| ConversionError::InvalidData(format!("Oblivion CREA.{signature} requires {length} bytes")));
        let acbs = bytes("ACBS", 16)?;
        let data = bytes("DATA", 20)?;
        let word = |bytes: &[u8], at| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        return Ok(LegacyCreatureStats {
            level: i16::from_le_bytes([acbs[10], acbs[11]]).max(1) as u16,
            health: word(data, 6),
            action_points: word(acbs, 6),
            damage: word(data, 10),
            reach: scalar_integer(stats_record, "RNAM", interner)
                .and_then(|v| u8::try_from(v).ok())
                .map(|v| f32::from(v) / 100.0)
                .ok_or_else(|| ConversionError::InvalidData("Oblivion CREA.RNAM is missing".into()))?,
        });
    }
    let ActionPointSettings::Fallout { base, multiplier } = action_points else { unreachable!() };
    let level = struct_integer(stats_record, "ACBS", "level", interner)
        .and_then(|value| u16::try_from(value).ok())
        .ok_or_else(|| ConversionError::Missing("CREA.ACBS.level is missing or outside u16".to_string()))?;
    let health = legacy_creature_health(stats_record, interner)
        .and_then(|value| u16::try_from(value.min(i64::from(u16::MAX))).ok())
        .ok_or_else(|| ConversionError::Missing("CREA.DATA.health is missing, negative, or outside u16".to_string()))?;
    let damage = struct_integer_or_bytes(stats_record, "DATA", "damage", 8, true, interner)
        .and_then(|value| u16::try_from(value).ok())
        .ok_or_else(|| ConversionError::Missing("CREA.DATA.damage is missing, negative, or outside u16".to_string()))?;
    let agility = struct_integer_or_bytes(
        stats_record,
        "DATA",
        "attribute_agility",
        15,
        false,
        interner,
    )
    .and_then(|value| u16::try_from(value).ok())
    .ok_or_else(|| ConversionError::Missing("CREA.DATA.attribute_agility is missing or outside u16".to_string()))?;
    let computed_action_points = base + f32::from(agility) * multiplier;
    let rounded_action_points = computed_action_points.round();
    if !computed_action_points.is_finite()
        || computed_action_points <= 0.0
        || (computed_action_points - rounded_action_points).abs() > f32::EPSILON
        || rounded_action_points > f32::from(u16::MAX)
    {
        return Err(ConversionError::InvalidData(format!(
            "legacy action-point formula produced nonintegral/out-of-range value {computed_action_points}"
        )));
    }
    let reach_percent = scalar_integer(stats_record, "RNAM", interner)
        .and_then(|value| u16::try_from(value).ok())
        .ok_or_else(|| ConversionError::Missing("CREA.RNAM attack reach is missing or outside u16".to_string()))?;
    Ok(LegacyCreatureStats {
        level,
        health,
        action_points: rounded_action_points as u16,
        damage,
        reach: f32::from(reach_percent) / 100.0,
    })
}

fn scalar_number(
    record: &Record,
    signature: &str,
    member: &str,
    interner: &StringInterner,
) -> Option<f32> {
    let value = record
        .fields
        .iter()
        .find(|field| field.sig.as_str() == signature)
        .map(|field| &field.value)?;
    match value {
        FieldValue::Float(value) => Some(*value as f32),
        FieldValue::Int(value) => Some(*value as f32),
        FieldValue::Uint(value) => Some(*value as f32),
        FieldValue::Bytes(bytes) if bytes.len() == 4 => {
            Some(f32::from_le_bytes(bytes.as_slice().try_into().ok()?))
        }
        FieldValue::Struct(fields) => fields
            .iter()
            .find(|(name, _)| interner.resolve(*name) == Some(member))
            .and_then(|(_, value)| numeric_f32(value)),
        _ => None,
    }
}

fn numeric_f32(value: &FieldValue) -> Option<f32> {
    match value {
        FieldValue::Float(value) => Some(*value as f32),
        FieldValue::Int(value) => Some(*value as f32),
        FieldValue::Uint(value) => Some(*value as f32),
        _ => None,
    }
}

fn struct_integer(
    record: &Record,
    signature: &str,
    member: &str,
    interner: &StringInterner,
) -> Option<i64> {
    let value = record
        .fields
        .iter()
        .find(|field| field.sig.as_str() == signature)
        .map(|field| &field.value)?;
    match value {
        FieldValue::Struct(fields) => fields
            .iter()
            .find(|(name, _)| interner.resolve(*name) == Some(member))
            .and_then(|(_, value)| integer_value(value)),
        FieldValue::Bytes(bytes) if signature == "ACBS" && bytes.len() == 24 => {
            let offset = match member {
                "level" => 8,
                "speed_multiplier" => 14,
                _ => return None,
            };
            Some(i64::from(u16::from_le_bytes(
                bytes[offset..offset + 2].try_into().ok()?,
            )))
        }
        _ => None,
    }
}

/// CREA.DATA health as GECK writes it: an int32 whose high half xEdit calls unused. Some turrets carry 100000 to stay
/// unkillable; the caller keeps them so at u16::MAX.
fn legacy_creature_health(record: &Record, interner: &StringInterner) -> Option<i64> {
    let value = &record.fields.iter().find(|field| field.sig.as_str() == "DATA")?.value;
    let bytes = match value {
        FieldValue::Bytes(bytes) => <[u8; 4]>::try_from(bytes.get(4..8)?).ok()?,
        FieldValue::Struct(fields) => {
            let member = |name| fields.iter().find(|(member, _)| interner.resolve(*member) == Some(name)).and_then(|(_, value)| integer_value(value));
            let [low, high] = i16::try_from(member("health")?).ok()?.to_le_bytes();
            [low, high, u8::try_from(member("unused_1").unwrap_or(0)).ok()?, u8::try_from(member("unused_2").unwrap_or(0)).ok()?]
        }
        _ => return None,
    };
    Some(i64::from(i32::from_le_bytes(bytes)))
}

fn struct_integer_or_bytes(
    record: &Record,
    signature: &str,
    member: &str,
    byte_offset: usize,
    signed_i16: bool,
    interner: &StringInterner,
) -> Option<i64> {
    let value = record
        .fields
        .iter()
        .find(|field| field.sig.as_str() == signature)
        .map(|field| &field.value)?;
    match value {
        FieldValue::Struct(fields) => fields
            .iter()
            .find(|(name, _)| interner.resolve(*name) == Some(member))
            .and_then(|(_, value)| integer_value(value)),
        FieldValue::Bytes(bytes) if signed_i16 && bytes.len() >= byte_offset + 2 => {
            Some(i64::from(i16::from_le_bytes([
                bytes[byte_offset],
                bytes[byte_offset + 1],
            ])))
        }
        FieldValue::Bytes(bytes) if !signed_i16 && bytes.len() > byte_offset => {
            Some(i64::from(bytes[byte_offset]))
        }
        _ => None,
    }
}

fn scalar_integer(record: &Record, signature: &str, _interner: &StringInterner) -> Option<i64> {
    record
        .fields
        .iter()
        .find(|field| field.sig.as_str() == signature)
        .and_then(|field| integer_value(&field.value))
}

fn integer_value(value: &FieldValue) -> Option<i64> {
    match value {
        FieldValue::Int(value) => Some(*value),
        FieldValue::Uint(value) => i64::try_from(*value).ok(),
        _ => None,
    }
}

fn named_value<'a>(
    fields: &'a [(conv_legacy_model::sym::Sym, FieldValue)],
    name: &str,
    interner: &StringInterner,
) -> Option<&'a FieldValue> {
    fields.iter().find_map(|(field_name, value)| {
        (interner.resolve(*field_name) == Some(name)).then_some(value)
    })
}
