//! Transactional orchestration for broad source-rig creature batches. `DiscoverCreatureCorpusPhase` writes `debug/creature_corpus/plan.json` and a preflight registry;
//! `ExecuteCreatureCorpusPhase` stages complete rig families, audits their closure, then publishes assets and registers them with the output sink.
//! Record-bearing families fail closed until their record batch can commit after asset promotion. No path borrows RACE DATA from a donor creature.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use super::{Phase, PhaseCtx, PhaseError, PhaseReport};
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::record::{FieldValue, Record};
use crate::run::{
    CreatureDependencyAdmission, CreaturePlanInput, SkyrimCreatureReservationOwner, SkyrimCreatureReservationSource,
    SkyrimCreatureReservedRecordKind,
};
use conv_rules_legacy::translate::idles::HumanIdle;
use crate::skyrimse_fo4_runtime::creature_catalog as skyrim_catalog;
use crate::skyrimse_fo4_runtime::creature_motion as skyrim_motion;
use crate::skyrimse_fo4_runtime::creature_candidate_adapter as skyrim_dependencies;
use crate::skyrimse_fo4_runtime::creature_live as skyrim_live;
use crate::skyrimse_fo4_runtime::creature_race_data as skyrim_race_data;
use crate::skyrimse_fo4_runtime::creature_recipe as skyrim_recipe;
use crate::skyrimse_fo4_runtime::wolf_creature::canonical_skyrim_wolf_runtime_contract;
use crate::source_read::{
    decode_record_from_parsed, iter_form_keys_of_sig, snapshot_records_by_form_keys,
};
use crate::source_rig::{
    CreatureCapability, CreatureCorpusCandidate, CreatureCorpusPlan, CreatureGraphTemplate,
    CreatureRejectionReason, Fo4RaceDataField, Fo4RaceDataTarget, MotionAttack, MotionAttackKind,
    MotionSet, RaceDataMapping, RecordVariant, RigFamily, SourceCreatureIdentity,
};
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;
use conv_rules_legacy::creature::gecko::canonical_gecko_asset_evidence;
use conv_rules_legacy::creature::{npc_appearance, race_appearance};
use conv_rules_legacy::translate::creatures::{
    build as fnv_build, catalog as fnv_catalog, dependencies as fnv_dependencies, legacy as fnv_legacy,
    live as fnv_run, live_builder as fnv_live_builder, live_preparations as fnv_live, motion as fnv_motion,
    candidate_adapter as fnv_candidates, plan as fnv_plan, race_data as fnv_race_data, recipe as fnv_recipe,
    weapon_attacks as fnv_weapon_attacks,
};
use conv_rules_legacy::translate::Family;


const PLAN_VERSION: u32 = 1;
const DEFAULT_DEBUG_DIR: &str = "debug/creature_corpus";
const PLAN_FILE: &str = "plan.json";
const DISCOVERY_REGISTRY_FILE: &str = "capability_registry.json";
const EXECUTION_REGISTRY_FILE: &str = "execution_registry.json";
const DEPENDENCY_REGISTRY_FILE: &str = "dependency_registry.json";
const LIVE_PREPARATION_REGISTRY_FILE: &str = "live_preparation_registry.json";
const LIVE_RECIPE_DIAGNOSTICS_FILE: &str = "live_recipe_diagnostics.json";
const LIVE_PREPARED_DIR: &str = "live_prepared";
const LIVE_PREPARED_WORK_DIR: &str = "live_prepared.work";

pub struct PlanCreatureDependenciesPhase;
pub struct DiscoverCreatureCorpusPhase;

pub struct ExecuteCreatureCorpusPhase;

/// Consecutive named sub-steps of one phase, for `ConversionRun::step_timings`.
struct Steps {
    parent: &'static str,
    started: std::time::Instant,
    last: std::time::Instant,
    rows: Vec<(&'static str, String, f64)>,
}

impl Steps {
    fn new(parent: &'static str) -> Self {
        let now = std::time::Instant::now();
        Self { parent, started: now, last: now, rows: Vec::new() }
    }

    fn lap(&mut self, name: &str) {
        let now = std::time::Instant::now();
        self.rows.push((self.parent, format!("{}.{name}", self.parent), (now - self.last).as_secs_f64()));
        self.last = now;
    }

    fn finish(mut self, run: &crate::run::ConversionRun) {
        self.rows.push((self.parent, format!("{}.total", self.parent), self.started.elapsed().as_secs_f64()));
        for (parent, name, seconds) in self.rows {
            run.event_tx.timing(name, seconds, vec![("parent".to_string(), serde_json::json!(parent))]);
        }
    }
}

struct LiveCorpusDiscovery {
    corpus: CreatureCorpusPlan,
    native_catalog: NativeCatalogBridgeRegistry,
    jobs: Vec<CreatureCorpusJob>,
    preparation: CreatureLivePreparationRegistry,
}

#[derive(Clone, Debug, Serialize)]
struct CreatureLivePreparationRegistry {
    version: u32,
    source_game: String,
    candidate_count: usize,
    family_count: usize,
    ready_candidate_count: usize,
    accounted_candidate_count: usize,
    blocked_candidate_count: usize,
    ready_family_count: usize,
    accounted_family_count: usize,
    blocked_family_count: usize,
    terminals: Vec<CreatureLiveFamilyTerminal>,
    /// Blocked families whose reserved RACE/NPC_ stay as translated (the fallback receipt).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fallback_families: Vec<String>,
}

#[derive(Serialize)]
struct FnvFo3LiveRecipeDiagnostics<'a> {
    motion_families: &'a [fnv_motion::CreatureMotionFamilyEvidence],
    motion_sets: &'a [fnv_motion::CreatureFamilyMotionSet],
    movement_issues: &'a [fnv_race_data::LegacyMovementIssue],
    graph_contracts: &'a [fnv_recipe::CreatureGraphContractEvidence],
    recipe_registry: &'a fnv_recipe::CreatureFamilyRecipeRegistry,
}

#[derive(Clone, Debug, Serialize)]
struct CreatureLiveFamilyTerminal {
    family_id: String,
    member_source_keys: Vec<String>,
    disposition: String,
    blockers: Vec<CreatureLivePreparationBlocker>,
    warnings: Vec<crate::source_rig::CreatureDegradationReceipt>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
struct CreatureLivePreparationBlocker {
    code: String,
    detail: String,
}

struct LivePreparedFamilyBundle {
    family_id: String,
    member_source_keys: Vec<String>,
    asset_recipe: crate::source_rig::SourceRigExecutableRecipe,
    candidate_recipes: Vec<crate::source_rig::SourceRigExecutableRecipe>,
    closure: nif_core_native::creature_closure::CreatureClosureReceipt,
    closure_staged_data_root: PathBuf,
    converted_artifacts: Vec<LivePreparedConvertedArtifact>,
}

struct LivePreparedConvertedArtifact {
    runtime_path: String,
    source_path: PathBuf,
    /// The bundling step's hash of `source_path`, so materializing does not read the file again.
    source_blake3: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct CreatureDependencyPhaseRegistry {
    version: u32,
    source_game: String,
    candidate_count: usize,
    curated_exclusion_count: usize,
    ready_candidate_count: usize,
    blocked_candidate_count: usize,
    dependency_record_count: usize,
    admitted_translation_count: usize,
    blocker_counts: BTreeMap<String, usize>,
    reservation_blockers: Vec<CreatureReservationBlockerRegistryEntry>,
    admissions: Vec<CreatureDependencyAdmissionRegistryEntry>,
}

#[derive(Clone, Debug, Serialize)]
struct CreatureReservationBlockerRegistryEntry {
    source_key: String,
    code: String,
    detail: String,
}

enum CreatureReservationPlan {
    Skyrim(Vec<SkyrimCreatureReservationSource>),
    Legacy {
        primary_creature_sources: Vec<FormKey>,
        ancillary_npc_sources: Vec<FormKey>,
    },
}

/// The FNV/FO3 source as the creature planner and live cluster read it: the translator source world, the planner's
/// records decoded raw, and its decoded runtime records in the cluster's record model (the run's interner).
struct LegacySourceRecords {
    world: conv_translate::world::World,
    raw: Vec<conv_translate::driver::Cand>,
    records: Vec<Record>,
    /// fo3:fo4: the WEAPs retargeted onto FNV.esm, from Fallout3.esm (`RunConfig::retargeted_source_weapons`).
    retargeted: Vec<Record>,
    provenance: fnv_catalog::CreatureProvenance,
}

impl LegacySourceRecords {
    fn raw_sources(&self) -> Vec<fnv_catalog::LegacyRecordSource<'_>> {
        self.raw.iter().map(|record| fnv_catalog::LegacyRecordSource { record, provenance: self.provenance.clone() }).collect()
    }

    fn sources(&self) -> Vec<fnv_legacy::LegacyRecordSource<'_>> {
        self.records.iter().map(|record| fnv_legacy::LegacyRecordSource { record, provenance: self.provenance.clone() }).collect()
    }

    fn retargeted_sources(&self) -> Vec<fnv_legacy::LegacyRecordSource<'_>> {
        self.retargeted.iter().map(|record| fnv_legacy::LegacyRecordSource { record, provenance: self.provenance.clone() }).collect()
    }

    fn load_orders(&self) -> [fnv_dependencies::LegacyPluginLoadOrder; 1] {
        [fnv_dependencies::LegacyPluginLoadOrder {
            game: self.provenance.game,
            source_plugin: self.world.source.name.clone(),
            source_master_names: self.world.source.masters.clone(),
        }]
    }
}

#[derive(Clone, Debug, Serialize)]
struct CreatureDependencyAdmissionRegistryEntry {
    source_key: String,
    signature: String,
    mechanism: String,
    owner_family_ids: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DiscoveryProfile {
    #[default]
    AllCreaturesV1,
    InjectedFixtureV1,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryParams {
    #[serde(default)]
    profile: DiscoveryProfile,
    #[serde(default)]
    jobs: Vec<JobDeclaration>,
    #[serde(default = "default_debug_dir")]
    debug_dir: String,
    #[cfg(test)]
    #[serde(default)]
    fixture: Option<InjectedCorpusFixture>,
}

#[cfg(test)]
#[derive(Clone, Debug, Deserialize)]
struct InjectedCorpusFixture {
    rig_families: Vec<RigFamily>,
    motion_sets: Vec<MotionSet>,
    candidates: Vec<CreatureCorpusCandidate>,
}

#[derive(Clone, Debug, Deserialize)]
struct ExecutionParams {
    #[serde(default = "default_plan_path")]
    plan_path: String,
    #[serde(default)]
    mode: ExecutionMode,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    #[default]
    Strict,
    BestEffort,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreatureAdapterProfile {
    EvidenceBoundRecipe,
    SkyrimWolf,
    FnvGecko,
    UnsupportedCapability,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactSourceRoot {
    #[default]
    Mod,
    SourceExtracted,
    TargetExtracted,
    TargetData,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    ProjectHkx,
    CharacterHkx,
    RootBehaviorHkx,
    CoreBehaviorHkx,
    SkeletonHkx,
    IdleHkx,
    LocomotionHkx,
    MeleeHkx,
    SkeletonNif,
    VisualNif,
    Material,
    Texture,
    Asset,
    Record,
}

impl ArtifactKind {
    fn is_record(self) -> bool {
        self == Self::Record
    }

    fn is_hkx(self) -> bool {
        matches!(
            self,
            Self::ProjectHkx
                | Self::CharacterHkx
                | Self::RootBehaviorHkx
                | Self::CoreBehaviorHkx
                | Self::SkeletonHkx
                | Self::IdleHkx
                | Self::LocomotionHkx
                | Self::MeleeHkx
        )
    }

    fn is_nif(self) -> bool {
        matches!(self, Self::SkeletonNif | Self::VisualNif)
    }
}

#[derive(Clone, Debug, Deserialize)]
struct JobDeclaration {
    output_slug: String,
    #[serde(default)]
    adapter: Option<CreatureAdapterProfile>,
    #[serde(default)]
    unsupported_capability: Option<String>,
    publish_root: String,
    #[serde(default)]
    artifacts: Vec<ArtifactDeclaration>,
    #[serde(default)]
    executable_recipe: Option<ExecutableRecipeDeclaration>,
}

#[derive(Clone, Debug, Deserialize)]
struct ExecutableRecipeDeclaration {
    #[serde(default)]
    recipe_source_root: ArtifactSourceRoot,
    recipe_path: String,
    #[serde(default)]
    creature_closure_receipt_source_root: ArtifactSourceRoot,
    creature_closure_receipt_path: String,
    #[serde(default)]
    creature_closure_staged_data_source_root: ArtifactSourceRoot,
    creature_closure_staged_data_root: String,
    converted_artifacts: Vec<ConvertedArtifactDeclaration>,
}

#[derive(Clone, Debug, Deserialize)]
struct ConvertedArtifactDeclaration {
    runtime_path: String,
    #[serde(default)]
    source_root: ArtifactSourceRoot,
    source_path: String,
}

#[derive(Clone, Debug, Deserialize)]
struct ArtifactDeclaration {
    #[serde(default)]
    source_root: ArtifactSourceRoot,
    source_path: String,
    target_path: String,
    kind: ArtifactKind,
    #[serde(default)]
    record_signature: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
    #[serde(default)]
    root: bool,
    #[serde(default)]
    skeleton_name: Option<String>,
    #[serde(default)]
    float_slot_names: Vec<String>,
    #[serde(default)]
    sequence_index: Option<usize>,
    #[serde(default)]
    event_map: BTreeMap<String, String>,
    #[serde(default)]
    target_sample_rate_hz: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatureCorpusExecutionPlan {
    pub version: u32,
    pub debug_dir: String,
    pub native_catalog: NativeCatalogBridgeRegistry,
    pub corpus: CreatureCorpusPlan,
    pub jobs: Vec<CreatureCorpusJob>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeBridgeSubject {
    RaceCandidate,
    CreatureCandidate,
    RecordVariant,
    TemplateDependency,
    RejectedDependent,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct NativeBridgeEntry {
    pub source_key: String,
    pub subject: NativeBridgeSubject,
    pub disposition: String,
    pub reason_codes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeCatalogBridgeRegistry {
    pub catalog: String,
    pub winner_count: usize,
    pub candidate_count: usize,
    pub dependent_count: usize,
    pub rejected_dependent_count: usize,
    pub entries_blake3: String,
    pub entries: Vec<NativeBridgeEntry>,
    #[serde(default)]
    pub motion: NativeMotionBridgeRegistry,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeMotionDisposition {
    ReadyGroundMelee,
    ReadyRangedCreature,
    ReadyMixedCreature,
    Incomplete,
    Ambiguous,
    Unclassified,
    EvidenceIncomplete,
    ConversionIncomplete,
    UnsupportedOverlay,
    #[default]
    AdapterUnavailable,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct NativeMotionKfEntry {
    pub source_kf: String,
    pub disposition: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct NativeMotionFamilyEntry {
    pub family_id: String,
    pub disposition: NativeMotionDisposition,
    pub motion_set_emitted: bool,
    pub has_melee: bool,
    pub has_ranged: bool,
    pub has_overlay: bool,
    pub kfs: Vec<NativeMotionKfEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NativeMotionBridgeRegistry {
    pub catalog: String,
    pub family_count: usize,
    pub terminal_family_count: usize,
    pub referenced_kf_count: usize,
    pub emitted_motion_set_count: usize,
    pub entries_blake3: String,
    pub entries: Vec<NativeMotionFamilyEntry>,
}

impl Default for NativeMotionBridgeRegistry {
    fn default() -> Self {
        Self {
            catalog: "adapter_unavailable".to_string(),
            family_count: 0,
            terminal_family_count: 0,
            referenced_kf_count: 0,
            emitted_motion_set_count: 0,
            entries_blake3: blake3::hash(b"[]").to_hex().to_string(),
            entries: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatureCorpusJob {
    pub job_id: String,
    pub source_key: String,
    pub output_slug: String,
    pub family_id: String,
    pub adapter: CreatureAdapterProfile,
    pub unsupported_capability: Option<String>,
    pub publish_root: String,
    #[serde(default)]
    pub graph_paths: Vec<String>,
    pub artifacts: Vec<PlannedArtifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_recipe: Option<PlannedExecutableRecipe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_source_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_recipes: Vec<PlannedCandidateRecipe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family_bundle_blake3: Option<String>,
    pub preflight_issues: Vec<PreflightIssue>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct PlannedCandidateRecipe {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_root_key: Option<String>,
    pub source_key: String,
    pub recipe_source_root: ArtifactSourceRoot,
    pub recipe_path: String,
    pub recipe_blake3: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlannedExecutableRecipe {
    pub source_key: String,
    pub family_id: String,
    pub publish_root: String,
    pub recipe_source_root: ArtifactSourceRoot,
    pub recipe_path: String,
    pub recipe_blake3: String,
    pub creature_closure_receipt_source_root: ArtifactSourceRoot,
    pub creature_closure_receipt_path: String,
    pub creature_closure_receipt_blake3: String,
    pub creature_closure_staged_data_source_root: ArtifactSourceRoot,
    pub creature_closure_staged_data_root: String,
    pub converted_artifacts: Vec<PlannedConvertedArtifact>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlannedConvertedArtifact {
    pub runtime_path: String,
    pub source_root: ArtifactSourceRoot,
    pub source_path: String,
    pub source_blake3: String,
}

impl PlannedCandidateRecipe {
    fn corpus_source_key(&self) -> Result<&str, PhaseError> {
        let Some(root) = self.source_root_key.as_deref() else { return Ok(&self.source_key); };
        let source_parts = self.source_key.split('|').collect::<Vec<_>>();
        let root_parts = root.split('|').collect::<Vec<_>>();
        if source_parts.len() != 3 || root_parts.len() != 3
            || !source_parts[0].eq_ignore_ascii_case(root_parts[0])
            || !source_parts[2].eq_ignore_ascii_case(root_parts[2])
            || !source_parts[1].to_ascii_lowercase().strip_prefix("b21_legacytemplate_")
                .and_then(|plugin| plugin.strip_suffix(".esm")).is_some_and(is_blake3_hex) {
            return Err(PhaseError::BadParams("generated creature source origin is malformed or crosses a source boundary".into()));
        }
        Ok(root)
    }

    fn from_asset_recipe(recipe: &PlannedExecutableRecipe) -> Self {
        Self {
            source_root_key: None,
            source_key: recipe.source_key.clone(),
            recipe_source_root: recipe.recipe_source_root,
            recipe_path: recipe.recipe_path.clone(),
            recipe_blake3: recipe.recipe_blake3.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlannedArtifact {
    pub source_root: ArtifactSourceRoot,
    pub source_path: String,
    pub target_path: String,
    pub kind: ArtifactKind,
    pub record_signature: Option<String>,
    pub dependencies: Vec<String>,
    pub root: bool,
    pub source_blake3: Option<String>,
    #[serde(default)]
    pub skeleton_name: Option<String>,
    #[serde(default)]
    pub float_slot_names: Vec<String>,
    #[serde(default)]
    pub sequence_index: Option<usize>,
    #[serde(default)]
    pub event_map: BTreeMap<String, String>,
    #[serde(default)]
    pub target_sample_rate_hz: Option<f64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum PreflightIssue {
    UnsupportedCapability { capability: String },
    MissingSourceRoot { root: ArtifactSourceRoot },
    MissingSourceArtifact { path: String },
    SourceArtifactNotFile { path: String },
    SourceArtifactRead { path: String, message: String },
    MissingAdapterArtifact { kind: ArtifactKind },
    MissingRecordSignature { signature: String },
    CanonicalAdapterPathMissing { path: String },
    UnconvertedSourceArtifact { path: String, kind: ArtifactKind },
    MissingExecutableRecipe,
    InvalidExecutableRecipe { message: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiscoveryRegistry {
    pub version: u32,
    pub candidate_count: usize,
    pub planned_count: usize,
    pub rejected_count: usize,
    pub job_count: usize,
    pub jobs_preflight_ready: usize,
    pub jobs_preflight_failed: usize,
    pub native_catalog: String,
    pub native_winner_count: usize,
    pub native_dependent_count: usize,
    pub native_rejected_dependent_count: usize,
    pub native_entries_blake3: String,
    pub native_motion_family_count: usize,
    pub native_motion_referenced_kf_count: usize,
    pub native_motion_emitted_set_count: usize,
    pub native_motion_entries_blake3: String,
    pub capability_available: BTreeMap<String, usize>,
    pub capability_missing: BTreeMap<String, usize>,
    pub rejection_reason_counts: BTreeMap<String, usize>,
    pub preflight_issue_counts: BTreeMap<String, usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalDisposition {
    Published,
    Failed,
    UnsupportedCapability,
    AbortedStrict,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobExecutionRegistry {
    pub job_id: String,
    pub family_id: String,
    pub disposition: TerminalDisposition,
    pub assets_published: usize,
    pub records_deferred: usize,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FamilyExecutionRegistry {
    pub family_id: String,
    pub staging_dir: String,
    pub publish_root: String,
    pub disposition: TerminalDisposition,
    pub job_ids: Vec<String>,
    pub assets_published: usize,
    pub records_deferred: usize,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CandidateExecutionRegistry {
    pub source_key: String,
    pub owner_family_id: String,
    pub disposition: TerminalDisposition,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatchExecutionRegistry {
    pub version: u32,
    pub mode: ExecutionMode,
    pub source_rejected_count: usize,
    pub strict_aborted: bool,
    pub candidate_disposition_counts: BTreeMap<String, usize>,
    pub job_disposition_counts: BTreeMap<String, usize>,
    pub family_disposition_counts: BTreeMap<String, usize>,
    pub candidates: Vec<CandidateExecutionRegistry>,
    pub jobs: Vec<JobExecutionRegistry>,
    pub families: Vec<FamilyExecutionRegistry>,
}

impl Phase for PlanCreatureDependenciesPhase {
    fn name(&self) -> &'static str {
        "plan_creature_dependencies"
    }

    fn requires_source_plugin(&self) -> bool {
        true
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        if ctx.run.target != Game::Fo4 {
            return Err(PhaseError::BadParams(
                "creature dependency planning requires Fallout 4 as the target".to_string(),
            ));
        }
        let debug_dir = canonical_debug_dir(
            ctx.params
                .get("debug_dir")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(DEFAULT_DEBUG_DIR),
        )?;
        let mut steps = Steps::new("plan_creature_dependencies");
        let (registry, admissions, reservation_plan) = match ctx.run.source {
            Game::SkyrimSe => plan_skyrim_creature_dependencies(ctx)?,
            Game::Fnv | Game::Fo3 | Game::Oblivion => plan_legacy_creature_dependencies(ctx, &mut steps)?,
            source => {
                return Err(PhaseError::BadParams(format!(
                    "creature dependency planning does not support {} -> fo4",
                    source.as_str()
                )));
            }
        };
        let registry_path = ctx
            .mod_path
            .join(path_from_canonical(&debug_dir))
            .join(DEPENDENCY_REGISTRY_FILE);
        write_json(&registry_path, &registry)?;
        let plan = match reservation_plan {
            CreatureReservationPlan::Skyrim(skyrim_sources) => {
                let (human_idles, held_objects) = stage_skyrim_human_idles(ctx)?;
                CreaturePlanInput {
                    skyrim_sources,
                    human_idles,
                    held_objects,
                    // A reservation-blocked candidate projects no records; the registry lists it.
                    expected_candidates: registry.candidate_count - registry.reservation_blockers.len(),
                    ..Default::default()
                }
            }
            CreatureReservationPlan::Legacy {
                primary_creature_sources,
                ancillary_npc_sources,
            } => CreaturePlanInput {
                primary: primary_creature_sources,
                ancillary: ancillary_npc_sources,
                expected_candidates: registry.candidate_count,
                ..Default::default()
            },
        };
        ctx.run
            .store_creature_dependency_plan(admissions, plan)
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        steps.lap("store");
        steps.finish(ctx.run);
        let admitted_translation_count = registry.admitted_translation_count as u32;
        Ok(PhaseReport {
            records_deferred: admitted_translation_count,
            warnings: registry.blocked_candidate_count as u32,
            ..Default::default()
        })
    }
}

fn plan_skyrim_creature_dependencies(
    ctx: &PhaseCtx<'_>,
) -> Result<
    (
        CreatureDependencyPhaseRegistry,
        Vec<CreatureDependencyAdmission>,
        CreatureReservationPlan,
    ),
    PhaseError,
> {
    let records = read_live_records(
        ctx,
        skyrim_dependencies::required_skyrim_creature_dependency_signatures(),
    )?;
    let catalog = skyrim_catalog::build_creature_corpus_plan(&records, &ctx.run.interner);
    let (source_plugin, source_masters) = crate::source_read::plugin_context_for_handle(ctx.run.source_handle_id)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    let dependency = skyrim_dependencies::build_skyrim_creature_dependency_registry_with_context(
        &records,
        &catalog,
        &ctx.run.interner,
        &source_plugin,
        &source_masters,
        &crate::skyrimse_fo4_runtime::translate_lowering::TranslateLowering::for_handle(ctx.run.source_handle_id).map_err(|error| PhaseError::Internal(error.to_string()))?,
        &converted_base_records(ctx.run),
    )
    .map_err(|error| PhaseError::Internal(error.to_string()))?;

    let mut owners_by_record = BTreeMap::<String, BTreeSet<String>>::new();
    let mut blocker_counts = BTreeMap::new();
    for candidate in &dependency.candidates {
        match &candidate.disposition {
            skyrim_dependencies::SkyrimCreatureDependencyCandidateDisposition::Ready => {
                let owner = candidate.family_id.as_ref().ok_or_else(|| {
                    PhaseError::Internal(format!(
                        "ready Skyrim creature candidate {} has no family",
                        stable_form_key_string(candidate.source_race, &ctx.run.interner)
                            .unwrap_or_else(|_| format!("{:06X}", candidate.source_race.local))
                    ))
                })?;
                for form_key in &candidate.closure {
                    owners_by_record
                        .entry(stable_form_key_string(*form_key, &ctx.run.interner)?)
                        .or_default()
                        .insert(owner.clone());
                }
            }
            skyrim_dependencies::SkyrimCreatureDependencyCandidateDisposition::Blocked {
                blockers,
            } => {
                for blocker in blockers {
                    *blocker_counts
                        .entry(skyrim_dependency_blocker_code(blocker))
                        .or_insert(0) += 1;
                }
            }
            skyrim_dependencies::SkyrimCreatureDependencyCandidateDisposition::CuratedExclusion => {
            }
        }
    }

    let mut admissions = Vec::new();
    let mut registry_admissions = Vec::new();
    for record in &dependency.records {
        let skyrim_dependencies::SkyrimRecordLoweringDisposition::Ready { kind } =
            &record.disposition
        else {
            continue;
        };
        if *kind == skyrim_dependencies::SkyrimRecordLoweringKind::SourceRigProjection {
            continue;
        }
        let source_key = stable_form_key_string(record.source.form_key, &ctx.run.interner)?;
        let Some(owner_family_ids) = ready_owner_ids(&owners_by_record, &source_key) else {
            continue;
        };
        let source_signature = SigCode::from_str(&record.source.signature)
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        let mechanism = skyrim_lowering_mechanism(*kind).to_string();
        admissions.push(CreatureDependencyAdmission {
            source_form_key: record.source.form_key,
            source_signature,
            owner_family_ids: owner_family_ids.clone(),
            legacy_idle: None,
        });
        registry_admissions.push(CreatureDependencyAdmissionRegistryEntry {
            source_key,
            signature: record.source.signature.clone(),
            mechanism,
            owner_family_ids,
        });
    }
    sort_dependency_admissions(&mut admissions, &ctx.run.interner)?;
    registry_admissions.sort_by(|left, right| {
        left.source_key
            .to_ascii_lowercase()
            .cmp(&right.source_key.to_ascii_lowercase())
            .then_with(|| left.signature.cmp(&right.signature))
    });
    let (reservation_sources, mut reservation_blockers) =
        build_skyrim_creature_reservation_sources(ctx, &catalog, &dependency)?;
    reservation_blockers.sort_by(|left, right| {
        left.source_key
            .to_ascii_lowercase()
            .cmp(&right.source_key.to_ascii_lowercase())
            .then_with(|| left.code.cmp(&right.code))
    });
    for blocker in &reservation_blockers {
        *blocker_counts.entry(blocker.code.clone()).or_insert(0) += 1;
    }
    let ready_candidate_keys = dependency
        .candidates
        .iter()
        .filter(|candidate| {
            matches!(
                candidate.disposition,
                skyrim_dependencies::SkyrimCreatureDependencyCandidateDisposition::Ready
            )
        })
        .map(|candidate| stable_form_key_string(candidate.source_race, &ctx.run.interner))
        .collect::<Result<BTreeSet<_>, PhaseError>>()?;
    let ready_reservation_blocker_count = reservation_blockers
        .iter()
        .filter(|blocker| ready_candidate_keys.contains(&blocker.source_key))
        .count();
    let ready_candidate_count = dependency
        .accounting
        .ready_candidates
        .checked_sub(ready_reservation_blocker_count)
        .ok_or_else(|| {
            PhaseError::Internal(
                "Skyrim creature reservation blockers exceed ready dependency candidates"
                    .to_string(),
            )
        })?;
    let blocked_candidate_count =
        dependency.accounting.blocked_candidates + ready_reservation_blocker_count;

    Ok((
        CreatureDependencyPhaseRegistry {
            version: 1,
            source_game: "skyrimse".to_string(),
            candidate_count: dependency.accounting.candidate_races,
            curated_exclusion_count: dependency.accounting.curated_exclusions,
            ready_candidate_count,
            blocked_candidate_count,
            dependency_record_count: dependency.records.len(),
            admitted_translation_count: admissions.len(),
            blocker_counts,
            reservation_blockers,
            admissions: registry_admissions,
        },
        admissions,
        CreatureReservationPlan::Skyrim(reservation_sources),
    ))
}

/// The base-game records a user mod's mapper seed maps onto its converted base (a seed onto null has none).
fn converted_base_records(run: &crate::run::ConversionRun) -> HashSet<FormKey> {
    run.config
        .mapper_seed
        .iter()
        .filter(|(_, (_, target_local))| *target_local != 0)
        .map(|((plugin, local), _)| FormKey { local: *local, plugin: run.interner.intern(plugin) })
        .collect()
}

fn build_skyrim_creature_reservation_sources(
    ctx: &PhaseCtx<'_>,
    catalog: &skyrim_catalog::CreatureCorpusPlan,
    dependency: &skyrim_dependencies::SkyrimCreatureDependencyRegistry,
) -> Result<
    (
        Vec<SkyrimCreatureReservationSource>,
        Vec<CreatureReservationBlockerRegistryEntry>,
    ),
    PhaseError,
> {
    let candidates = dependency
        .candidates
        .iter()
        .filter(|candidate| {
            !matches!(
                candidate.disposition,
                skyrim_dependencies::SkyrimCreatureDependencyCandidateDisposition::CuratedExclusion
            )
        })
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let mesh_root = extracted_mesh_root(ctx.source_extracted_dir);
    let race_evidence = skyrim_motion::race_motion_evidence_from_creature_plan(catalog);
    let motion = match skyrim_motion::load_extracted_skyrim_creature_motion_catalog(
        &mesh_root.join("actors"),
        &mesh_root.join("animationdata"),
        &race_evidence,
    ) {
        Ok(motion) => motion,
        Err(error) => {
            return Ok((
                Vec::new(),
                candidates
                    .into_iter()
                    .map(|candidate| {
                        Ok(CreatureReservationBlockerRegistryEntry {
                            source_key: stable_form_key_string(
                                candidate.source_race,
                                &ctx.run.interner,
                            )?,
                            code: "skyrim_motion_catalog_unavailable".to_string(),
                            detail: error.to_string(),
                        })
                    })
                    .collect::<Result<Vec<_>, PhaseError>>()?,
            ));
        }
    };

    let mut motion_by_project = BTreeMap::<String, Vec<(String, String)>>::new();
    for family in &motion.families {
        let project_path = normalize_skyrim_motion_project_path(&family.project_path);
        motion_by_project
            .entry(project_path.clone())
            .or_default()
            .push((family.family_id.clone(), project_path));
    }
    let race_by_source = catalog
        .races
        .iter()
        .map(|race| (race.source_race, race))
        .collect::<HashMap<_, _>>();
    let dependency_record_by_source = dependency
        .records
        .iter()
        .map(|record| (record.source.form_key, record))
        .collect::<HashMap<_, _>>();

    let mut sources = Vec::new();
    let mut blockers = Vec::new();
    for candidate in candidates {
        let source_key = stable_form_key_string(candidate.source_race, &ctx.run.interner)?;
        let Some(race) = race_by_source.get(&candidate.source_race).copied() else {
            blockers.push(CreatureReservationBlockerRegistryEntry {
                source_key,
                code: "skyrim_reservation_missing_catalog_race".to_string(),
                detail: "ready dependency candidate is absent from the live creature catalog"
                    .to_string(),
            });
            continue;
        };
        let matches = race
            .project_paths
            .first()
            .into_iter()
            .filter_map(|path| motion_by_project.get(&normalize_skyrim_motion_project_path(path)))
            .flatten()
            .cloned()
            .collect::<BTreeSet<_>>();
        let [(motion_family_id, normalized_project_path)] =
            matches.iter().collect::<Vec<_>>().as_slice()
        else {
            blockers.push(CreatureReservationBlockerRegistryEntry {
                source_key,
                code: if matches.is_empty() {
                    "skyrim_reservation_motion_project_missing".to_string()
                } else {
                    "skyrim_reservation_motion_project_ambiguous".to_string()
                },
                detail: format!(
                    "primary decoded RACE project from {:?} resolved to {} exact motion families: {:?}",
                    race.project_paths,
                    matches.len(),
                    matches
                ),
            });
            continue;
        };
        let owner = SkyrimCreatureReservationOwner {
            source_race: candidate.source_race,
            motion_family_id: (*motion_family_id).clone(),
            normalized_project_path: (*normalized_project_path).clone(),
        };

        let mut candidate_sources = Vec::new();
        let mut invalid_projection = None;
        for form_key in &candidate.closure {
            let Some(record) = dependency_record_by_source.get(form_key).copied() else {
                invalid_projection = Some(format!(
                    "closure record {} has no dependency record receipt",
                    stable_form_key_string(*form_key, &ctx.run.interner)?
                ));
                break;
            };
            let Some(kind) =
                skyrim_reservation_kind(&record.source.signature, *form_key, candidate.source_race)
            else {
                continue;
            };
            candidate_sources.push(SkyrimCreatureReservationSource {
                source: *form_key,
                kind,
                owners: vec![owner.clone()],
            });
        }
        if invalid_projection.is_none()
            && !candidate_sources.iter().any(|source| {
                source.source == candidate.source_race
                    && source.kind == SkyrimCreatureReservedRecordKind::Race
            })
        {
            invalid_projection =
                Some("candidate closure has no exact source RACE projection".to_string());
        }
        if let Some(detail) = invalid_projection {
            blockers.push(CreatureReservationBlockerRegistryEntry {
                source_key,
                code: "skyrim_reservation_projection_invalid".to_string(),
                detail,
            });
            continue;
        }
        sources.extend(candidate_sources);
    }
    Ok((sources, blockers))
}

fn normalize_skyrim_motion_project_path(path: &str) -> String {
    let normalized = path.replace('\\', "/").to_ascii_lowercase();
    normalized
        .strip_prefix("actors/")
        .unwrap_or(&normalized)
        .to_string()
}

const PLAYER_NPC: u32 = 0x07;

fn skyrim_reservation_kind(
    signature: &str,
    source: FormKey,
    candidate_race: FormKey,
) -> Option<SkyrimCreatureReservedRecordKind> {
    match signature {
        "RACE" if source == candidate_race => Some(SkyrimCreatureReservedRecordKind::Race),
        // A creature's conditions name the Player, which stays FO4's own.
        "NPC_" if source.local == PLAYER_NPC => None,
        "NPC_" => Some(SkyrimCreatureReservedRecordKind::Npc),
        "ARMO" => Some(SkyrimCreatureReservedRecordKind::Armor),
        "ARMA" => Some(SkyrimCreatureReservedRecordKind::ArmorAddon),
        "BPTD" => Some(SkyrimCreatureReservedRecordKind::BodyPartData),
        _ => None,
    }
}

fn plan_legacy_creature_dependencies(
    ctx: &mut PhaseCtx<'_>,
    steps: &mut Steps,
) -> Result<
    (
        CreatureDependencyPhaseRegistry,
        Vec<CreatureDependencyAdmission>,
        CreatureReservationPlan,
    ),
    PhaseError,
> {
    let source = load_legacy_source_records(ctx)?;
    steps.lap("load_sources");
    let excluded_signatures = excluded_signatures(ctx);
    // One dependency registry serves both the IDLE-route evidence and the plan; the routes do not change it.
    let registry = fnv_plan::dependency_registry(&source.world, &source.raw, &excluded_signatures).map_err(|error| PhaseError::Internal(error.to_string()))?;
    steps.lap("dependency_registry");
    let routes = if excluded_signatures.contains("IDLE") {
        None
    } else {
        let source_data_root = legacy_source_data_root(ctx);
        let evidence = live_recipe_evidence(ctx, &source, &registry, &source_data_root)
            .map_err(|error| PhaseError::Internal(format!("source creature IDLE admission evidence: {error}")))?;
        steps.lap("evidence");
        let routes = fnv_run::idle_routes(&evidence);
        ctx.run.legacy.creature_recipe_evidence = Some((registry.clone(), evidence));
        Some(routes)
    };
    let plan = fnv_plan::plan_with_registry(&source.world, &source.raw, &excluded_signatures, routes.as_deref(), registry).map_err(|error| PhaseError::Internal(error.to_string()))?;
    steps.lap("plan");
    let idle_rigs = match &routes {
        Some(routes) => fnv_plan::source_idle_bindings(&source.world, &source.raw, routes, source.provenance.game)
            .map_err(|error| PhaseError::Internal(error.to_string()))?,
        None => BTreeMap::new(),
    };
    steps.lap("idle_bindings");
    let interner = &ctx.run.interner;
    let old_key = |key: conv_translate::site::FormKey| fnv_legacy::old_key(&source.world, key, interner);
    let mut admissions = plan
        .admissions
        .iter()
        .map(|admission| {
            let legacy_idle = match &admission.legacy_idle {
                Some(idle) => {
                    idle_rigs.get(&admission.key).map(|binding| &binding.rigs).filter(|rigs| !rigs.is_empty()).ok_or_else(|| {
                        PhaseError::Internal(format!("admitted source IDLE {:06X} has no selecting rig", admission.key.local))
                    })?;
                    Some(crate::run::LegacyIdle {
                        source_kf: idle.source_kf.clone(),
                        previous: idle.previous.map(old_key),
                        behavior_path: idle.behavior_path.clone(),
                        event: idle.event.clone(),
                        dynamic_clip: None,
                        on_command: idle.on_command,
                    })
                }
                None => None,
            };
            Ok(CreatureDependencyAdmission {
                source_form_key: old_key(admission.key),
                source_signature: SigCode(admission.sig),
                owner_family_ids: admission.owner_family_ids.clone(),
                legacy_idle,
            })
        })
        .collect::<Result<Vec<_>, PhaseError>>()?;
    let mut human_registry = Vec::new();
    if !excluded_signatures.contains("IDLE") {
        let idles = stage_legacy_human_idles(ctx, &source, &plan.admissions)?;
        let keys = idles.iter().map(|idle| idle.key).chain(plan.admissions.iter().filter(|admission| admission.sig == *b"IDLE").map(|admission| admission.key)).collect();
        let markers = Family::of(&source.world).filter(|_| !excluded_signatures.contains("IDLM")).map(|family| conv_rules_legacy::translate::idles::idle_markers(&source.world, family, &keys)).unwrap_or_default();
        let admitted: HashSet<_> = plan.admissions.iter().map(|admission| admission.key).collect();
        for marker in markers.into_iter().filter(|marker| !admitted.contains(marker)) {
            human_registry.push(CreatureDependencyAdmissionRegistryEntry {
                source_key: fnv_catalog::StableFormKey::of(&source.world, marker).to_string(),
                signature: "IDLM".into(),
                mechanism: "source_idle_marker".into(),
                owner_family_ids: vec![HUMAN_IDLE_OWNER.into()],
            });
            admissions.push(CreatureDependencyAdmission {
                source_form_key: old_key(marker),
                source_signature: SigCode(*b"IDLM"),
                owner_family_ids: vec![HUMAN_IDLE_OWNER.into()],
                legacy_idle: None,
            });
        }
        for (object, _) in idles.iter().filter(|_| !excluded_signatures.contains("ANIO")).flat_map(|idle| &idle.holds).filter(|(object, _)| !admitted.contains(object)) {
            human_registry.push(CreatureDependencyAdmissionRegistryEntry {
                source_key: fnv_catalog::StableFormKey::of(&source.world, *object).to_string(),
                signature: "ANIO".into(),
                mechanism: "source_human_idle_anim_object".into(),
                owner_family_ids: vec![HUMAN_IDLE_OWNER.into()],
            });
            admissions.push(CreatureDependencyAdmission {
                source_form_key: old_key(*object),
                source_signature: SigCode(*b"ANIO"),
                owner_family_ids: vec![HUMAN_IDLE_OWNER.into()],
                legacy_idle: None,
            });
        }
        for idle in idles {
            human_registry.push(CreatureDependencyAdmissionRegistryEntry {
                source_key: fnv_catalog::StableFormKey::of(&source.world, idle.key).to_string(),
                signature: "IDLE".into(),
                mechanism: "source_human_idle_to_fo4_dynamic_idle".into(),
                owner_family_ids: vec![HUMAN_IDLE_OWNER.into()],
            });
            admissions.push(CreatureDependencyAdmission {
                source_form_key: old_key(idle.key),
                source_signature: SigCode(*b"IDLE"),
                owner_family_ids: vec![HUMAN_IDLE_OWNER.into()],
                legacy_idle: Some(crate::run::LegacyIdle {
                    source_kf: idle.source_kf,
                    previous: None,
                    behavior_path: conv_rules_legacy::translate::idles::HUMAN_IDLE_BEHAVIOR.into(),
                    event: idle.event.into(),
                    dynamic_clip: Some(idle.clip),
                    on_command: idle.on_command,
                }),
            });
        }
        steps.lap("human_idles");
    }
    if matches!(ctx.run.source, Game::Fnv | Game::Fo3) {
        stage_knvse_clips(ctx, &source)?;
        steps.lap("knvse_clips");
    }
    sort_dependency_admissions(&mut admissions, interner)?;
    let primary_creature_sources = plan.primary.iter().copied().map(old_key).collect();
    let ancillary_npc_sources = plan.ancillary.iter().copied().map(old_key).collect();
    Ok((
        CreatureDependencyPhaseRegistry {
            version: 1,
            source_game: ctx.run.source.as_str().to_string(),
            candidate_count: plan.registry.winning_creatures,
            curated_exclusion_count: 0,
            ready_candidate_count: plan.registry.ready_candidates,
            blocked_candidate_count: plan.registry.blocked_candidates,
            dependency_record_count: plan.registry.records.len(),
            admitted_translation_count: admissions.len(),
            blocker_counts: plan.blocker_counts,
            reservation_blockers: Vec::new(),
            admissions: plan
                .registry_admissions
                .into_iter()
                .map(|entry| CreatureDependencyAdmissionRegistryEntry {
                    source_key: entry.source_key,
                    signature: entry.signature,
                    mechanism: entry.mechanism,
                    owner_family_ids: entry.owner_family_ids,
                })
                .chain(human_registry)
                .collect(),
        },
        admissions,
        CreatureReservationPlan::Legacy {
            primary_creature_sources,
            ancillary_npc_sources,
        },
    ))
}

const HUMAN_IDLE_OWNER: &str = "human:characters/_male";

fn stage_legacy_human_idles(
    ctx: &PhaseCtx<'_>,
    source: &LegacySourceRecords,
    creature_admissions: &[conv_rules_legacy::translate::lane_c::Admission],
) -> Result<Vec<HumanIdle>, PhaseError> {
    let Some(family) = Family::of(&source.world) else { return Ok(Vec::new()) };
    let admitted = creature_admissions.iter().map(|admission| admission.key).collect();
    let idles = conv_rules_legacy::translate::idles::human_idles(&source.world, &source.raw, family, &admitted, human_idle_namespace(ctx));
    stage_human_idles(ctx, idles, |idles, roots, target, meshes| super::animations::human_idles::stage_legacy(idles, family, roots, target, meshes))
}

#[allow(clippy::type_complexity)]
fn stage_skyrim_human_idles(ctx: &PhaseCtx<'_>) -> Result<(Vec<(FormKey, String, &'static str)>, Vec<(FormKey, String)>), PhaseError> {
    if excluded_signatures(ctx).contains("IDLE") {
        return Ok(Default::default());
    }
    let world = super::creature_worlds::source_world(ctx.run).map_err(|error| PhaseError::Internal(format!("human idles: {error}")))?;
    let idles = super::animations::skyrim_idles::human_idles(&world, &ctx.source_extracted_dir.join("meshes"), human_idle_namespace(ctx));
    // A user mod's assets may come without the base game's behavior graphs.
    let idles = idles.unwrap_or_else(|error| {
        log_human_idles(ctx, super::LogLevel::Warn, format!("human idles stay unconverted: {error}"));
        Vec::new()
    });
    let staged = stage_human_idles(ctx, idles, super::animations::human_idles::stage_skyrim)?;
    let old_key = |key| fnv_legacy::old_key(&world, key, &ctx.run.interner);
    let held = staged.iter().flat_map(|idle| &idle.holds).map(|(object, name)| (old_key(*object), name.clone())).collect();
    Ok((staged.into_iter().map(|idle| (old_key(idle.key), idle.clip, idle.event)).collect(), held))
}

fn human_idle_namespace<'a>(ctx: &'a PhaseCtx<'_>) -> &'a str {
    crate::run::base_asset_namespace(&ctx.run.config, ctx.run.source, ctx.run.target).unwrap_or(ctx.run.source.as_str())
}

fn log_human_idles(ctx: &PhaseCtx<'_>, level: super::LogLevel, message: String) {
    let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log { phase: "plan_creature_dependencies", level, message });
}

/// The idles whose clip `stage` retargeted to FO4's human skeleton. The admission is fail-closed, so only an idle
/// whose clip was written goes on; the rest keep their receipts.
fn stage_human_idles(
    ctx: &PhaseCtx<'_>,
    idles: Vec<HumanIdle>,
    stage: impl Fn(&[HumanIdle], &[PathBuf], &Path, &Path) -> super::animations::human_idles::Staged + Send + Sync,
) -> Result<Vec<HumanIdle>, PhaseError> {
    let Some(target_root) = ctx.target_extracted_dir else {
        log_human_idles(ctx, super::LogLevel::Warn, "human idles stay unconverted: no extracted Fallout 4 data for the human skeleton".into());
        return Ok(Vec::new());
    };
    let mut source_roots = vec![ctx.source_extracted_dir.to_path_buf()];
    source_roots.extend(ctx.run.config.additional_source_asset_roots.clone());
    let data = ctx.mod_path.join("data");
    let results = crate::worker_pool::install(ctx.run.config.conversion_workers, || stage(&idles, &source_roots, target_root, &data.join("meshes")))
        .map_err(|error| PhaseError::Internal(format!("rayon pool: {error}")))?
        .map_err(|error| PhaseError::Internal(format!("human idle rigs: {error}")))?;
    let mut staged = Vec::new();
    for (idle, result) in idles.into_iter().zip(results) {
        match result {
            Ok(()) => staged.push(idle),
            Err(error) => log_human_idles(ctx, super::LogLevel::Warn, format!("human_idle_unconverted:{}:{error}", idle.editor_id)),
        }
    }
    if let Some(sink) = &ctx.run.output_sink {
        let files: BTreeMap<String, (String, PathBuf)> = staged.iter().map(|idle| {
            let relative = format!("meshes/{}", idle.clip.replace('\\', "/"));
            let absolute = data.join(&relative);
            (relative.to_ascii_lowercase(), (relative, absolute))
        }).collect();
        let batch: Vec<(&str, &Path)> = files.values().map(|(relative, absolute)| (relative.as_str(), absolute.as_path())).collect();
        sink.add_existing_files(&batch).map_err(|error| PhaseError::Internal(error.to_string()))?;
    }
    log_human_idles(ctx, super::LogLevel::Info, format!("human idles: {} converted to FO4 dynamic idles", staged.len()));
    Ok(staged)
}

/// The KFs converted scripts name through kNVSE and those of the mod's `meshes\AnimGroupOverride` folders, retargeted to FO4's human skeleton and listed for
/// FusionFramework's animation bridge in `F4SE/Plugins/FusionFramework/AnimationBridge/kNVSE/<plugin>.json`, with the registrations' scopes.
fn stage_knvse_clips(ctx: &PhaseCtx<'_>, source: &LegacySourceRecords) -> Result<(), PhaseError> {
    use super::animations::knvse_clips;
    let log = |level, message: String| {
        let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log { phase: "plan_creature_dependencies", level, message });
    };
    let texts: Vec<String> = source
        .world
        .source
        .form_ids(b"SCPT")
        .iter()
        .filter_map(|&id| source.world.source.read(id))
        .flat_map(|rec| rec.subs.iter().filter(|s| s.sig == *b"SCTX").map(|s| s.data.iter().map(|&b| b as char).collect::<String>()).collect::<Vec<_>>())
        .collect();
    let named = knvse_clips::script_paths(texts.iter().map(String::as_str));
    // A user mod's own folders first: its KFs at base-game paths replace the base game's.
    let mod_roots = &ctx.run.config.user_mod_asset_roots;
    let mut source_roots = mod_roots.clone();
    for root in std::iter::once(ctx.source_extracted_dir.to_path_buf()).chain(ctx.run.config.additional_source_asset_roots.iter().cloned()) {
        if !source_roots.contains(&root) {
            source_roots.push(root);
        }
    }
    let (mut file_overrides, problems) = knvse_clips::anim_group_overrides(&source_roots);
    for problem in problems {
        log(super::LogLevel::Warn, format!("fnv_knvse_animgroupoverride:{problem}"));
    }
    file_overrides.extend(loose_replacer_overrides(source, mod_roots, &ctx.run.interner, &log));
    let runtime = knvse_clips::scripts_build_paths(texts.iter().map(String::as_str));
    if named.is_empty() && file_overrides.is_empty() && !runtime {
        return Ok(());
    }
    let Some(target_root) = ctx.target_extracted_dir else {
        log(super::LogLevel::Warn, "kNVSE clips: no extracted Fallout 4 data for the human skeletons; kNVSE animation paths stay unconverted".into());
        return Ok(());
    };
    let mut wanted = knvse_clips::expand_folders(named, &source_roots);
    let script_count = wanted.len();
    let mut unsupported: BTreeMap<String, usize> = BTreeMap::new();
    for clip in file_overrides.iter().flat_map(|entry| &entry.sources) {
        match knvse_clips::unsupported(clip) {
            Some(reason) => *unsupported.entry(reason).or_default() += 1,
            None => {
                wanted.insert(clip.clone());
            }
        }
    }
    for (reason, count) in &unsupported {
        log(super::LogLevel::Warn, format!("fnv_knvse_kf_unsupported:{reason}:{count} KFs"));
    }
    let listed = wanted.len();
    if runtime {
        // A path a script builds at run time could name any of the mod's own KFs.
        wanted.extend(knvse_clips::runtime_candidates(&source_roots));
    }
    let runtime_count = wanted.len() - listed;
    let clips: Vec<_> = wanted.into_iter().collect();
    let namespace = crate::run::base_asset_namespace(&ctx.run.config, ctx.run.source, ctx.run.target).unwrap_or(ctx.run.source.as_str());
    let data = ctx.mod_path.join("data");
    let results = crate::worker_pool::install(ctx.run.config.conversion_workers, || {
        knvse_clips::stage_knvse_clips(&clips, namespace, &source_roots, target_root, &data.join("meshes"))
    })
    .map_err(|error| PhaseError::Internal(format!("rayon pool: {error}")))?
    .map_err(|error| PhaseError::Internal(format!("kNVSE clip rigs: {error}")))?;
    let mut rows = Vec::new();
    let mut files = Vec::new();
    let mut staged = BTreeSet::new();
    for (clip, result) in clips.iter().zip(results) {
        match result {
            Ok(row) => {
                let relative = format!("meshes/{}", row["clip"].as_str().unwrap_or_default().replace('\\', "/"));
                files.push((data.join(&relative), relative));
                rows.push(row);
                staged.insert(clip);
            }
            Err(error) => log(super::LogLevel::Warn, format!("fnv_knvse_clip_unconverted:{}:{error}", clip.source)),
        }
    }
    let overrides = knvse_file_overrides(ctx, &source.world, &file_overrides, &staged, &log);
    let plugin = &ctx.run.config.output_plugin_name;
    let table = format!("F4SE/Plugins/FusionFramework/AnimationBridge/kNVSE/{plugin}.json");
    let (count, sets) = (rows.len(), overrides.len());
    write_text_file(&data.join(&table), &knvse_clips::table_json(plugin, rows, overrides))?;
    files.push((data.join(&table), table));
    if let Some(sink) = &ctx.run.output_sink {
        let batch: Vec<(&str, &Path)> = files.iter().map(|(absolute, relative)| (relative.as_str(), absolute.as_path())).collect();
        sink.add_existing_files(&batch).map_err(|error| PhaseError::Internal(error.to_string()))?;
    }
    log(
        super::LogLevel::Info,
        format!("kNVSE clips: {count} of {} KFs converted ({script_count} script-named, {runtime_count} more for paths scripts build), {sets} AnimGroupOverride sets for the animation bridge", clips.len()),
    );
    Ok(())
}

/// A user mod's loose KFs at base-game character paths, as kNVSE-style registrations for each weapon that plays them (its own weapons and its base masters', one form-scoped
/// set per weapon). FNV swaps the file for everyone; on FO4 each weapon's converted set holds its own copy of the base clip, so the bridge swaps it per weapon.
/// A replacer no weapon plays, or one FO4 has no clip for, is logged.
fn loose_replacer_overrides(
    source: &LegacySourceRecords,
    mod_roots: &[PathBuf],
    interner: &StringInterner,
    log: &impl Fn(super::LogLevel, String),
) -> Vec<super::animations::knvse_clips::FileOverride> {
    use super::animations::knvse_clips::{FileOverride, OverrideScope, loose_character_kfs, weapon_replacers};
    let replacers = loose_character_kfs(mod_roots);
    if replacers.is_empty() {
        return Vec::new();
    }
    let plugin = &source.world.source;
    let own = plugin.form_ids(b"WEAP").iter().filter_map(|&raw| {
        let rec = plugin.read(raw)?;
        let owner = plugin.masters.get((raw >> 24) as usize).unwrap_or(&plugin.name);
        Some(fnv_weapon_attacks::raw_source_record(*b"WEAP", owner, raw & 0x00FF_FFFF, &rec.subs, interner))
    });
    let mut used = BTreeSet::new();
    let mut out = Vec::new();
    for weapon in own.collect::<Vec<_>>().iter().chain(&source.retargeted) {
        let Ok(fields) = super::animations::weapon_events::decode_weapon_animation_fields(weapon, interner) else { continue };
        let sources = weapon_replacers(&fields, &replacers);
        let Some(owner) = interner.resolve(weapon.form_key.plugin).filter(|_| !sources.is_empty()) else { continue };
        used.extend(sources.iter().map(|clip| clip.source.clone()));
        out.push(FileOverride {
            scope: OverrideScope::Form { plugin: owner.to_string(), local: weapon.form_key.local },
            requires: None,
            origin: "characters".into(),
            condition: None,
            sources,
        });
    }
    let mut unused: BTreeMap<String, usize> = BTreeMap::new();
    for kf in replacers.iter().filter(|kf| !used.contains(*kf)) {
        let clip = super::animations::knvse_clips::KnvseClip { first_person: kf.contains("\\_1stperson\\"), source: kf.clone() };
        let reason = super::animations::knvse_clips::unsupported(&clip).unwrap_or_else(|| "no weapon plays it".into());
        *unused.entry(reason).or_default() += 1;
    }
    for (reason, count) in unused {
        log(super::LogLevel::Warn, format!("fnv_knvse_loose_kf_unused:{reason}:{count} KFs"));
    }
    out
}

/// The table's AnimGroupOverride registrations, their plugins and forms as the converted load order has them.
fn knvse_file_overrides(
    ctx: &PhaseCtx<'_>,
    world: &conv_translate::world::World,
    file_overrides: &[super::animations::knvse_clips::FileOverride],
    staged: &BTreeSet<&super::animations::knvse_clips::KnvseClip>,
    log: &impl Fn(super::LogLevel, String),
) -> Vec<serde_json::Value> {
    use super::animations::knvse_clips::OverrideScope;
    let interner = &ctx.run.interner;
    let mapper = ctx.run.mapper_state.as_ref();
    let output = ctx.run.config.output_plugin_name.as_str();
    let source_plugin = mapper.map(|state| state.options.source_plugin_name.as_str()).unwrap_or_default();
    let target_name = |source: FormKey, target: FormKey| {
        if target.plugin == source.plugin && interner.resolve(source.plugin).is_some_and(|name| name.eq_ignore_ascii_case(source_plugin)) {
            Some(output.to_string())
        } else {
            interner.resolve(target.plugin).map(str::to_string)
        }
    };
    // A plugin folder stands for the plugin the conversion turned it into: the run's own, or the one most of its forms map to.
    // A user mod's base-game forms, onto its converted base (the seed the translate stage installs later).
    let seeded: HashMap<(String, u32), &(String, u32)> =
        ctx.run.config.mapper_seed.iter().map(|((plugin, local), target)| ((plugin.to_ascii_lowercase(), *local), target)).collect();
    let map_plugin = |name: &str| -> Option<String> {
        if name.eq_ignore_ascii_case(source_plugin) {
            return Some(output.to_string());
        }
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for (source, target) in mapper.iter().flat_map(|state| state.source_to_target.iter()) {
            if interner.resolve(source.plugin).is_some_and(|plugin| plugin.eq_ignore_ascii_case(name)) {
                *counts.entry(target_name(*source, *target)?).or_default() += 1;
            }
        }
        let lower = name.to_ascii_lowercase();
        for ((plugin, _), (target, local)) in &seeded {
            if *plugin == lower && *local != 0 {
                *counts.entry(target.clone()).or_default() += 1;
            }
        }
        counts.into_iter().max_by_key(|(_, count)| *count).map(|(plugin, _)| plugin)
    };
    // The phase runs before translate: a user mod's own forms are not mapped yet and keep their ids when the output is named like the source.
    let keeps_ids = ctx.run.config.preserve_source_ids && world.source.name.eq_ignore_ascii_case(output);
    let resolve = |plugin: &str, local: u32| -> Option<String> {
        let source = FormKey { local, plugin: interner.intern(plugin) };
        if let Some(target) = mapper.and_then(|state| state.source_to_target.get(&source).copied()).filter(|target| target.local != 0) {
            return Some(format!("{:06X}:{}", target.local, target_name(source, target)?));
        }
        if let Some((target_plugin, target_local)) = seeded.get(&(plugin.to_ascii_lowercase(), local)).filter(|(_, target_local)| *target_local != 0) {
            return Some(format!("{target_local:06X}:{target_plugin}"));
        }
        let own = keeps_ids && plugin.eq_ignore_ascii_case(&world.source.name);
        (own && world.source.read(((world.source.masters.len() as u32) << 24) | local).is_some()).then(|| format!("{local:06X}:{output}"))
    };
    let mut out = Vec::new();
    for entry in file_overrides {
        let sources: Vec<_> = entry
            .sources
            .iter()
            .filter(|clip| staged.contains(clip))
            .map(|clip| serde_json::json!({ "source": clip.source, "first_person": clip.first_person }))
            .collect();
        if sources.is_empty() {
            continue;
        }
        let mut row = serde_json::json!({ "origin": entry.origin, "sources": sources });
        let mut weapon = None;
        match &entry.scope {
            OverrideScope::Everyone => row["scope"] = "everyone".into(),
            OverrideScope::Plugin(name) => {
                let Some(plugin) = map_plugin(name) else {
                    log(super::LogLevel::Warn, format!("fnv_knvse_animgroupoverride:{}: plugin {name} is not part of this conversion", entry.origin));
                    continue;
                };
                row["scope"] = "plugin".into();
                row["plugin"] = plugin.into();
            }
            OverrideScope::Form { plugin, local } => {
                let Some(form) = resolve(plugin, *local) else {
                    log(super::LogLevel::Warn, format!("fnv_knvse_animgroupoverride:{}: form {local:06X}:{plugin} has no converted form", entry.origin));
                    continue;
                };
                weapon = Some((plugin.as_str(), *local));
                row["scope"] = "form".into();
                row["form"] = form.into();
            }
        }
        if let Some(required) = &entry.requires {
            row["requires"] = map_plugin(required).unwrap_or_else(|| required.clone()).into();
        }
        if let Some(condition) = &entry.condition {
            row["condition"] = condition.clone().into();
            match knvse_condition(world, condition, weapon, &resolve) {
                Ok(when) => row["when"] = when,
                Err(why) => log(super::LogLevel::Warn, format!("fnv_knvse_animgroupoverride_condition_unconverted:{}:{condition}: {why}", entry.origin)),
            }
        }
        out.push(row);
    }
    let conditional = out.iter().filter(|row| row.get("condition").is_some() && row.get("when").is_none()).count();
    if conditional > 0 {
        log(super::LogLevel::Warn, format!("fnv_knvse_animgroupoverride_condition_unconverted:{conditional} sets stay off in game"));
    }
    out
}

/// A kNVSE AnimGroupOverride condition as the clauses FusionFramework's bridge evaluates (`"when"`): a perk EditorID becomes
/// its converted form, an FNV weapon mod type the mod slots of the entry's weapon (`weapon`: its source plugin and id).
fn knvse_condition(
    world: &conv_translate::world::World,
    text: &str,
    weapon: Option<(&str, u32)>,
    map_form: &impl Fn(&str, u32) -> Option<String>,
) -> Result<serde_json::Value, String> {
    use super::animations::knvse_clips::{ConditionFn, mod_type_slots, parse_condition};
    let plugins = || std::iter::once(&world.source).chain(world.source_masters.iter().rev());
    let mut clauses = Vec::new();
    for clause in parse_condition(text)? {
        let mut row = serde_json::json!({ "op": clause.op, "value": clause.value });
        if clause.player {
            row["player"] = true.into();
        }
        let arg = clause.arg.as_deref().unwrap_or_default();
        row["fn"] = match clause.function {
            ConditionFn::Ammo => "ammo",
            ConditionFn::Random => "random",
            ConditionFn::Health => "health",
            ConditionFn::Creature => "creature",
            ConditionFn::Perk => {
                // the source plugin, then its masters latest first: the record that wins the EditorID
                let found = plugins().find_map(|plugin| {
                    plugin.form_ids(b"PERK").iter().find_map(|&raw| {
                        let rec = plugin.read(raw)?;
                        let editor_id = conv_translate::default::zstring(rec.first(b"EDID")?);
                        editor_id.eq_ignore_ascii_case(arg).then(|| {
                            let owner = plugin.masters.get((raw >> 24) as usize).unwrap_or(&plugin.name);
                            (owner.clone(), raw & 0x00FF_FFFF)
                        })
                    })
                });
                let (plugin, local) = found.ok_or_else(|| format!("no PERK {arg} in the source or its masters"))?;
                row["form"] = map_form(&plugin, local).ok_or_else(|| format!("PERK {arg} ({local:06X}:{plugin}) has no converted form"))?.into();
                "perk"
            }
            ConditionFn::ModType => {
                let mod_type: u32 = arg.parse().map_err(|_| format!("mod type {arg} is not a number"))?;
                let (plugin, local) = weapon.ok_or("a mod type needs the entry's weapon (a form-scoped entry)")?;
                let dnam = plugins()
                    .find(|source| source.name.eq_ignore_ascii_case(plugin))
                    .and_then(|source| source.read(((source.masters.len() as u32) << 24) | local))
                    .filter(|rec| rec.sig == *b"WEAP")
                    .and_then(|rec| rec.first(b"DNAM").map(<[u8]>::to_vec))
                    .ok_or_else(|| format!("{local:06X}:{plugin} is no weapon with DNAM"))?;
                row["slots"] = mod_type_slots(&dnam, mod_type).into();
                "mod_slots"
            }
        }
        .into();
        clauses.push(row);
    }
    Ok(clauses.into())
}

/// A disk error alone ("cannot find the file specified") does not say which file.
pub(super) fn file_error(path: &Path) -> impl FnOnce(std::io::Error) -> PhaseError + '_ {
    move |error| PhaseError::Internal(format!("{}: {error}", path.display()))
}

fn write_text_file(path: &Path, text: &str) -> Result<(), PhaseError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(file_error(parent))?;
    }
    fs::write(path, text).map_err(file_error(path))
}

fn excluded_signatures(ctx: &PhaseCtx<'_>) -> BTreeSet<String> {
    ctx.run.config.skip_record_signatures.iter().map(|signature| signature.trim().to_ascii_uppercase()).collect()
}

fn live_recipe_evidence(
    ctx: &PhaseCtx<'_>,
    source: &LegacySourceRecords,
    registry: &fnv_dependencies::FnvFo3CreatureDependencyRegistry,
    source_data_root: &Path,
) -> Result<fnv_live_builder::FnvFo3LiveRecipeEvidence, ConversionError> {
    fnv_live_builder::build_live_fnv_fo3_creature_recipe_evidence(
        fnv_live_builder::FnvFo3LiveRecipeBuildInput {
            world: &source.world,
            raw_records: &source.raw_sources(),
            winning_records: &source.sources(),
            retargeted_sources: &source.retargeted_sources(),
            dependency_registry: registry,
            source_data_root,
            mod_data_roots: &ctx.run.config.user_mod_asset_roots,
        },
        &ctx.run.interner,
    ).map_err(ConversionError::external)
}

fn load_legacy_source_records(ctx: &PhaseCtx<'_>) -> Result<LegacySourceRecords, PhaseError> {
    let world = super::creature_worlds::source_world(ctx.run)
        .map_err(|error| PhaseError::Internal(format!("legacy creature source unavailable: {error}")))?;
    let game = match Family::of(&world) {
        Some(Family::Fnv) => fnv_catalog::LegacyCreatureGame::Fnv,
        Some(Family::Fo3) => fnv_catalog::LegacyCreatureGame::Fo3,
        Some(Family::Oblivion) => fnv_catalog::LegacyCreatureGame::Oblivion,
        None => {
            return Err(PhaseError::Internal(format!(
                "legacy creature source {} records unsupported game {}",
                world.source.name, world.config.source_game
            )));
        }
    };
    let raw = fnv_plan::source_records(&world).map_err(|error| PhaseError::Internal(error.to_string()))?;
    // The cluster reads only the decoded runtime signatures; the planner's signature-only stubs stay raw. FormIDs are unique across signatures
    // (`source_records` checks), so no lookup can miss one.
    let mut records: Vec<Record> = raw
        .iter()
        .filter(|record| fnv_build::REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES.iter().any(|sig| sig.as_bytes() == record.source_sig))
        .map(|record| fnv_legacy::record(&world, record, &ctx.run.interner))
        .collect();
    records.extend(user_mod_base_settings(&ctx.run.config.user_mod_base_settings, &records, &ctx.run.interner));
    records.extend(user_mod_base_body_parts(&ctx.run.config.user_mod_base_body_parts, &records, &ctx.run.interner));
    let provenance = fnv_catalog::CreatureProvenance { game, source_plugin: world.source.name.clone(), precedence: 0 };
    let retargeted = ctx.run.config.retargeted_source_weapons.iter()
        .map(|((plugin, local), subrecords)| fnv_weapon_attacks::retargeted_weapon_record(plugin, *local, subrecords, &ctx.run.interner))
        .collect();
    Ok(LegacySourceRecords { world, raw, records, retargeted, provenance })
}

/// The base-master settings a user mod's run carries, as records beside the mod's own; a setting the mod sets itself wins, so its base copy is left out.
fn user_mod_base_settings(settings: &[((String, u32), Vec<conv_core::plugin::Sub>)], records: &[Record], interner: &StringInterner) -> Vec<Record> {
    let eid = |record: &Record| record.eid.and_then(|eid| interner.resolve(eid)).map(|eid| eid.to_ascii_lowercase());
    let own: HashSet<String> = records.iter().filter(|record| record.sig.as_str() == "GMST").filter_map(eid).collect();
    settings
        .iter()
        .map(|((plugin, local), subs)| fnv_weapon_attacks::raw_source_record(*b"GMST", plugin, *local, subs, interner))
        .filter(|record| eid(record).is_some_and(|eid| !own.contains(&eid)))
        .collect()
}

/// The base-master body parts a user mod's run carries, as records beside the mod's own, so a creature on a base body-part record projects its parts as a base creature does.
fn user_mod_base_body_parts(parts: &[((String, u32), Vec<conv_core::plugin::Sub>)], records: &[Record], interner: &StringInterner) -> Vec<Record> {
    const STRINGS: [[u8; 4]; 6] = [*b"MODL", *b"BPTN", *b"BPNN", *b"BPNT", *b"NAM1", *b"NAM4"];
    let own: HashSet<(u32, String)> = records.iter()
        .filter_map(|record| Some((record.form_key.local, interner.resolve(record.form_key.plugin)?.to_ascii_lowercase())))
        .collect();
    parts
        .iter()
        .filter(|((plugin, local), _)| !own.contains(&(*local, plugin.to_ascii_lowercase())))
        .map(|((plugin, local), subs)| fnv_weapon_attacks::raw_source_record_with_strings(*b"BPTD", plugin, *local, subs, &STRINGS, interner))
        .collect()
}

fn ready_owner_ids<K: Ord>(
    owners_by_record: &BTreeMap<K, BTreeSet<String>>,
    record_key: &K,
) -> Option<Vec<String>> {
    owners_by_record
        .get(record_key)
        .map(|owners| owners.iter().cloned().collect())
}

fn sort_dependency_admissions(
    admissions: &mut [CreatureDependencyAdmission],
    interner: &StringInterner,
) -> Result<(), PhaseError> {
    let mut keys = admissions
        .iter()
        .map(|admission| admission.source_form_key)
        .collect::<Vec<_>>();
    sort_form_keys(&mut keys, interner)?;
    let order = keys
        .into_iter()
        .enumerate()
        .map(|(index, key)| (key, index))
        .collect::<HashMap<_, _>>();
    admissions.sort_by_key(|admission| order[&admission.source_form_key]);
    Ok(())
}

fn skyrim_lowering_mechanism(kind: skyrim_dependencies::SkyrimRecordLoweringKind) -> &'static str {
    match kind {
        skyrim_dependencies::SkyrimRecordLoweringKind::SourceRigProjection => {
            "source_rig_projection"
        }
        skyrim_dependencies::SkyrimRecordLoweringKind::SkyrimPairHook => "skyrim_pair_hook",
        skyrim_dependencies::SkyrimRecordLoweringKind::SkyrimMagicContract => {
            "skyrim_magic_contract"
        }
        skyrim_dependencies::SkyrimRecordLoweringKind::SkyrimMagicContractUnportedScript => {
            "skyrim_magic_contract_unported_script"
        }
        skyrim_dependencies::SkyrimRecordLoweringKind::SkyrimTargetProjection => {
            "skyrim_target_projection"
        }
        skyrim_dependencies::SkyrimRecordLoweringKind::SchemaIdentical => "schema_identical",
    }
}

fn skyrim_dependency_blocker_code(
    blocker: &skyrim_dependencies::SkyrimCreatureDependencyBlocker,
) -> String {
    match blocker {
        skyrim_dependencies::SkyrimCreatureDependencyBlocker::CuratedNonCreatureRace => {
            "curated_non_creature_race".to_string()
        }
        skyrim_dependencies::SkyrimCreatureDependencyBlocker::CatalogIssue(code) => {
            format!("catalog_issue:{code}")
        }
        skyrim_dependencies::SkyrimCreatureDependencyBlocker::MissingSourceRecord { .. } => {
            "missing_source_record".to_string()
        }
        skyrim_dependencies::SkyrimCreatureDependencyBlocker::TargetRecordUnsupported {
            signature,
        } => format!("target_record_unsupported:{signature}"),
        skyrim_dependencies::SkyrimCreatureDependencyBlocker::TargetFieldUnsupported {
            signature,
            field,
        } => format!("target_field_unsupported:{signature}.{field}"),
        skyrim_dependencies::SkyrimCreatureDependencyBlocker::TargetFieldLayoutMismatch {
            signature,
            field,
        } => format!("target_field_layout_mismatch:{signature}.{field}"),
        skyrim_dependencies::SkyrimCreatureDependencyBlocker::UnsupportedMagicLowering {
            signature,
        } => format!("unsupported_magic_lowering:{signature}"),
        skyrim_dependencies::SkyrimCreatureDependencyBlocker::UnsupportedCreatureWeapon => {
            "unsupported_creature_weapon".to_string()
        }
        skyrim_dependencies::SkyrimCreatureDependencyBlocker::MissingFamily => {
            "missing_family".to_string()
        }
    }
}

fn legacy_dependency_blocker_code(blocker: &fnv_dependencies::CreatureDependencyBlocker) -> String {
    match blocker {
        fnv_dependencies::CreatureDependencyBlocker::MissingSourceRecord { .. } => {
            "missing_source_record".to_string()
        }
        fnv_dependencies::CreatureDependencyBlocker::LoweringUnavailable {
            signature,
            reason_code,
            ..
        } => format!("lowering_unavailable:{signature}:{reason_code}"),
    }
}

impl Phase for DiscoverCreatureCorpusPhase {
    fn name(&self) -> &'static str {
        "discover_creature_corpus"
    }

    fn requires_source_plugin(&self) -> bool {
        true
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        let params: DiscoveryParams = serde_json::from_value(ctx.params.clone())
            .map_err(|error| PhaseError::BadParams(error.to_string()))?;
        let debug_dir = canonical_debug_dir(&params.debug_dir)?;
        let (corpus, native_catalog, live_jobs, preparation) = match params.profile {
            DiscoveryProfile::AllCreaturesV1 => {
                let discovery = discover_live_corpus(ctx, &debug_dir)?;
                (
                    discovery.corpus,
                    discovery.native_catalog,
                    Some(discovery.jobs),
                    Some(discovery.preparation),
                )
            }
            DiscoveryProfile::InjectedFixtureV1 => {
                #[cfg(test)]
                {
                    let fixture = params.fixture.ok_or_else(|| {
                        PhaseError::BadParams(
                            "injected fixture profile requires fixture".to_string(),
                        )
                    })?;
                    let corpus = CreatureCorpusPlan::build(
                        fixture.rig_families,
                        fixture.motion_sets,
                        fixture.candidates,
                    )
                    .map_err(|error| PhaseError::BadParams(error.to_string()))?;
                    let native_catalog = fixture_bridge_registry(&corpus)?;
                    (corpus, native_catalog, None, None)
                }
                #[cfg(not(test))]
                {
                    return Err(PhaseError::BadParams(
                        "injected creature corpus fixtures are test-only".to_string(),
                    ));
                }
            }
        };

        let declarations = match params.profile {
            DiscoveryProfile::AllCreaturesV1 if !params.jobs.is_empty() => {
                return Err(PhaseError::BadParams(
                    "all_creatures_v1 jobs are produced from live pair evidence; injected job declarations are forbidden"
                        .to_string(),
                ));
            }
            DiscoveryProfile::AllCreaturesV1 => BTreeMap::new(),
            DiscoveryProfile::InjectedFixtureV1 => declarations_by_slug(params.jobs)?,
        };
        let roots = SourceRoots::from_ctx(ctx);
        let jobs = match live_jobs {
            Some(jobs) => jobs,
            None => build_jobs(&corpus, &declarations, &roots)?,
        };
        let plan = CreatureCorpusExecutionPlan {
            version: PLAN_VERSION,
            debug_dir: debug_dir.clone(),
            native_catalog,
            corpus,
            jobs,
        };
        let output_dir = ctx.mod_path.join(path_from_canonical(&debug_dir));
        // Blocked families do not stop the run: the preparation registry is their receipt, and only Ready families get jobs.
        let blocked_candidates = preparation.as_ref().map_or(0, |p| p.blocked_candidate_count);
        if let Some(preparation) = preparation {
            write_json(&output_dir.join(LIVE_PREPARATION_REGISTRY_FILE), &preparation)?;
        }
        validate_execution_plan(&plan)?;

        let registry = discovery_registry(&plan);
        write_json(&output_dir.join(PLAN_FILE), &plan)?;
        write_json(&output_dir.join(DISCOVERY_REGISTRY_FILE), &registry)?;

        Ok(PhaseReport {
            warnings: registry.jobs_preflight_failed as u32
                + registry.rejected_count as u32
                + blocked_candidates as u32,
            items_failed: registry.jobs_preflight_failed as u32,
            records_deferred: registry.job_count as u32,
            ..Default::default()
        })
    }
}

impl Phase for ExecuteCreatureCorpusPhase {
    fn name(&self) -> &'static str {
        "execute_creature_corpus"
    }

    fn requires_source_plugin(&self) -> bool {
        false
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        let params: ExecutionParams = serde_json::from_value(ctx.params.clone())
            .map_err(|error| PhaseError::BadParams(error.to_string()))?;
        let plan_rel = canonical_debug_file(&params.plan_path)?;
        let plan_path = ctx.mod_path.join(path_from_canonical(&plan_rel));
        let plan: CreatureCorpusExecutionPlan = read_json(&plan_path)?;
        validate_execution_plan(&plan)?;

        if plan.native_catalog.catalog == "fnv_fo3_creature_catalog"
            && matches!(ctx.run.source, Game::Fnv | Game::Fo3 | Game::Oblivion)
            && plan.jobs.iter().any(|job| job.executable_recipe.is_some()) {
            crate::fnv_legacy_scripting::creature_publication::validate(ctx.mod_path, &ctx.mod_path.join(path_from_canonical(&plan.debug_dir)).join("fnv_scripts.json")).map_err(|error| PhaseError::Internal(error.to_string()))?;
        }
        if plan.native_catalog.catalog == "skyrim_creature_catalog"
            && plan.jobs.iter().any(|job| job.executable_recipe.is_some()) {
            crate::skyrimse_fo4_runtime::creature_attack_scripts::validate_attack_script_publication(
                &ctx.mod_path.join(path_from_canonical(&plan.debug_dir)).join(LIVE_PREPARED_DIR).join("attack_scripts"),
                ctx.mod_path,
            ).map_err(|error| PhaseError::Internal(error.to_string()))?;
        }

        let roots = SourceRoots::from_ctx(ctx);
        let mut steps = Steps::new("execute_creature_corpus");
        let mut registry = if plan.jobs.iter().any(|job| job.executable_recipe.is_some()) {
            let progress = super::progress::ProgressReporter::new(self.name(), plan.jobs.len() as u32, ctx.run.event_tx.clone());
            execute_evidence_bound_batch(&plan, params.mode, ctx.mod_path, &mut ctx.run.legacy_run(), &roots, Some(&progress), &mut steps)?
        } else {
            execute_batch(
                &plan,
                params.mode,
                ctx.mod_path,
                &roots,
                ctx.run.output_sink.as_deref(),
                &FilesystemStager,
            )?
        };
        normalize_execution_registry(&mut registry);
        let registry_path = ctx
            .mod_path
            .join(path_from_canonical(&plan.debug_dir))
            .join(EXECUTION_REGISTRY_FILE);
        write_json(&registry_path, &registry)?;

        let mut assets_written = registry
            .families
            .iter()
            .map(|family| family.assets_published)
            .sum::<usize>();
        let records_deferred = registry
            .families
            .iter()
            .map(|family| family.records_deferred)
            .sum::<usize>();
        let failures = registry
            .jobs
            .iter()
            .filter(|job| job.disposition != TerminalDisposition::Published)
            .count();

        if registry.strict_aborted {
            return Err(PhaseError::Internal(strict_abort_message(&registry, &registry_path)));
        }
        let mut rule_inputs = crate::rules_bridge::RuleInputs::default();
        // The fixups ran before the corpus knew which creature NPCs it would not write; null what still references them. An accounted creature
        // keeps the NPC_ translate wrote. A blocked one loses it: that NPC_ is a generic stand-in, not the creature.
        if plan.native_catalog.catalog == "fnv_fo3_creature_catalog" && !ctx.run.legacy.fnv_blocked_creature_targets.is_empty() {
            let own_index = with_target_items(ctx.run.target_handle_id, |_, own_index| own_index)?;
            let stand_ins = ctx.run.legacy.fnv_blocked_creature_targets.iter().map(|key| (own_index << 24) | key.local).collect();
            let removed = esp_authoring_core::plugin_runtime::plugin_handle_remove_records_native(ctx.run.target_handle_id, stand_ins)
                .map_err(|error| PhaseError::Internal(format!("remove blocked creature stand-ins: {error}")))?;
            rule_inputs.target_changed();
            let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log {
                phase: self.name(),
                level: super::LogLevel::Warn,
                message: format!("creature corpus: removed {removed} translated stand-in NPC_s of {} blocked creatures", ctx.run.legacy.fnv_blocked_creature_targets.len()),
            });
        }
        if plan.native_catalog.catalog == "fnv_fo3_creature_catalog" && !ctx.run.legacy.fnv_skipped_targets.is_empty() {
            let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log {
                phase: self.name(),
                level: super::LogLevel::Info,
                message: format!("creature corpus: nulling references to {} unwritten creatures", ctx.run.legacy.fnv_skipped_targets.len()),
            });
            let unwritten: FxHashSet<u32> = ctx.run.legacy.creature_primary_npc_reservations.iter()
                .filter(|reservation| ctx.run.legacy.fnv_skipped_targets.contains(&reservation.target))
                .map(|reservation| reservation.target.local)
                .collect();
            let placements = with_target_items(ctx.run.target_handle_id, |items, own_index| creature_placements(items, own_index, &unwritten))?;
            ctx.run
                .run_world_rules_with(conv_rules_fo76::sweeps::FIX_INVALID_TARGET_FORMKEYS, &mut rule_inputs)
                .map_err(|error| PhaseError::Internal(format!("null references to unwritten creatures: {error}")))?;
            let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str(ctx.run.target.as_str()).map_err(PhaseError::Internal)?;
            let dangling = with_target_items(ctx.run.target_handle_id, |items, own_index| dangling_creature_refs(items, own_index, &unwritten, &placements, &schema))??;
            // A creature the corpus could not write is dropped with its references: slots the sweep cannot see are nulled here, and a reference still left fails.
            if !dangling.is_empty() {
                let preparation_registry = ctx.mod_path.join(path_from_canonical(&plan.debug_dir)).join(LIVE_PREPARATION_REGISTRY_FILE);
                let referrers = dangling.iter().map(|(referrer, _)| *referrer).collect::<std::collections::HashSet<_>>();
                let targets = dangling.iter().map(|(_, raw)| *raw).collect::<std::collections::HashSet<_>>();
                let nulled = esp_authoring_core::plugin_runtime::plugin_handle_null_form_ids_in_native(ctx.run.target_handle_id, &referrers, &targets)
                    .map_err(|error| PhaseError::Internal(format!("null references to unwritten creatures: {error}")))?;
                rule_inputs.target_changed();
                let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log {
                    phase: self.name(),
                    level: super::LogLevel::Info,
                    message: format!("creature corpus: nulled {nulled} slots the sweep cannot see; {}", dangling_creature_refs_error(ctx.run, &dangling, &placements, &preparation_registry)),
                });
                let left = with_target_items(ctx.run.target_handle_id, |items, own_index| dangling_creature_refs(items, own_index, &unwritten, &placements, &schema))??;
                if !left.is_empty() {
                    return Err(PhaseError::Internal(dangling_creature_refs_error(ctx.run, &left, &placements, &preparation_registry)));
                }
            }
            // The sweep nulls a leveled entry in place; the clean drops it and fixes LLCT.
            ctx.run
                .run_world_rules_with(conv_core::rules::leveled_lists::CLEAN, &mut rule_inputs)
                .map_err(|error| PhaseError::Internal(format!("clean leveled lists after unwritten creatures: {error}")))?;
            steps.lap("null_unwritten_creatures");
        }
        // The rule reads each corpse's NPC_ -> RACE skeleton, which only the corpus writes, so it cannot run among the fixups.
        if plan.native_catalog.catalog == "fnv_fo3_creature_catalog" {
            let anchored = ctx.run
                .run_world_rules_with(conv_rules_legacy::corpse_ragdoll::ANCHOR_CREATURE_CORPSE_RAGDOLLS, &mut rule_inputs)
                .map_err(|error| PhaseError::Internal(format!("anchor creature corpse ragdolls: {error}")))?;
            let detail = anchored.message.and_then(|m| ctx.run.interner.resolve(m)).unwrap_or_default();
            let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log {
                phase: self.name(),
                level: super::LogLevel::Info,
                message: format!("creature corpus: anchored {} corpse ragdolls ({detail})", anchored.records_changed),
            });
            steps.lap("anchor_corpse_ragdolls");
            // These rules run after the corpus writes the creature NPC_s: they count as members, and a creature merchant's ACRE or companion has an NPC_ base only from here on.
            let crime = ctx.run
                .run_world_rules_with(conv_rules_legacy::crime::ASSIGN_CRIME_FACTIONS, &mut rule_inputs)
                .map_err(|error| PhaseError::Internal(format!("assign crime factions: {error}")))?;
            let detail = crime.message.and_then(|m| ctx.run.interner.resolve(m)).unwrap_or_default();
            let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log {
                phase: self.name(),
                level: super::LogLevel::Info,
                message: format!("creature corpus: assigned crime factions ({detail})"),
            });
            steps.lap("assign_crime_factions");
            let vendors = ctx.run
                .run_world_rules_with(conv_rules_legacy::vendors::WIRE_VENDORS, &mut rule_inputs)
                .map_err(|error| PhaseError::Internal(format!("wire vendors: {error}")))?;
            let detail = vendors.message.and_then(|m| ctx.run.interner.resolve(m)).unwrap_or_default();
            let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log {
                phase: self.name(),
                level: super::LogLevel::Info,
                message: format!("creature corpus: wired {} vendor records ({detail})", vendors.records_changed),
            });
            steps.lap("wire_vendors");
            let companions = ctx.run
                .run_world_rules_with(conv_rules_legacy::companions::WIRE_COMPANIONS, &mut rule_inputs)
                .map_err(|error| PhaseError::Internal(format!("wire companions: {error}")))?;
            let detail = companions.message.and_then(|m| ctx.run.interner.resolve(m)).unwrap_or_default();
            let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log {
                phase: self.name(),
                level: super::LogLevel::Info,
                message: format!("creature corpus: wired {} companions ({detail})", companions.records_changed),
            });
            steps.lap("wire_companions");
        }

        if failures == 0 && plan.native_catalog.catalog == "skyrim_creature_catalog"
            && plan.jobs.iter().any(|job| job.executable_recipe.is_some()) {
            super::skyrim_magic_runtime::publish_creature_cast_catalog(
                ctx.run,
                &ctx.mod_path.join(path_from_canonical(&plan.debug_dir))
                    .join(LIVE_PREPARED_DIR).join("creature_casts.json"),
                ctx.mod_path,
            ).map_err(|error| PhaseError::Internal(error.to_string()))?;
            assets_written += 1;
        }
        steps.finish(ctx.run);

        Ok(PhaseReport {
            assets_written: assets_written as u32,
            records_deferred: records_deferred as u32,
            warnings: failures as u32,
            items_failed: failures as u32,
            ..Default::default()
        })
    }
}

fn default_debug_dir() -> String {
    DEFAULT_DEBUG_DIR.to_string()
}

fn default_plan_path() -> String {
    format!("{DEFAULT_DEBUG_DIR}/{PLAN_FILE}")
}

#[derive(Clone, Copy)]
struct SourceRoots<'a> {
    mod_root: &'a Path,
    source_extracted: &'a Path,
    target_extracted: Option<&'a Path>,
    target_data: Option<&'a Path>,
}

impl<'a> SourceRoots<'a> {
    fn from_ctx(ctx: &PhaseCtx<'a>) -> Self {
        Self {
            mod_root: ctx.mod_path,
            source_extracted: ctx.source_extracted_dir,
            target_extracted: ctx.target_extracted_dir,
            target_data: ctx.target_data_dir,
        }
    }

    fn resolve(&self, root: ArtifactSourceRoot, relative: &str) -> Option<PathBuf> {
        let base = match root {
            ArtifactSourceRoot::Mod => Some(self.mod_root),
            ArtifactSourceRoot::SourceExtracted => Some(self.source_extracted),
            ArtifactSourceRoot::TargetExtracted => self.target_extracted,
            ArtifactSourceRoot::TargetData => self.target_data,
        }?;
        Some(base.join(path_from_canonical(relative)))
    }
}

#[derive(Default)]
struct LegacyBridgeAdapters {
    motion_evidence: Vec<fnv_motion::CreatureMotionFamilyEvidence>,
    race_data: BTreeMap<fnv_catalog::RigFamilyKey, Fo4RaceDataTarget>,
    converted_rig_roots: BTreeMap<fnv_catalog::RigFamilyKey, String>,
    converted_body_nifs: BTreeMap<fnv_catalog::BodyVariantKey, String>,
    converted_clips: BTreeMap<String, String>,
    behavior_ready: BTreeSet<fnv_catalog::RigFamilyKey>,
    atomic_records: BTreeMap<fnv_catalog::StableFormKey, LegacyAtomicRecordProjection>,
    race_data_rejections: BTreeMap<fnv_catalog::RigFamilyKey, CreatureRejectionReason>,
}

struct LegacyAtomicRecordProjection {
    display_name: String,
    level: u16,
    health: u16,
    action_points: u16,
}

impl LegacyBridgeAdapters {
    fn from_live_assets(native: &fnv_catalog::CreatureCorpusPlan, mesh_root: &Path) -> Self {
        let motion_evidence = native
            .rig_families
            .iter()
            .map(|family| {
                let source_skeleton = legacy_asset_path(mesh_root, &family.key.skeleton_path);
                let ordered_bone_names =
                    crate::phase::animations::load_ordered_source_skeleton_names(&source_skeleton)
                        .ok();
                let ordered_float_slot_names = Vec::new();
                let kf_evidence = family
                    .recursive_kf_paths
                    .iter()
                    .map(|source_kf| {
                        let source_path = legacy_asset_path(mesh_root, source_kf);
                        if !source_vfs::is_file(&source_path) {
                            return fnv_motion::CreatureKfEvidence {
                                source_game: family.key.game,
                                source_kf: source_kf.clone(),
                                sequence: fnv_motion::KfParseEvidence::MissingAsset,
                                idle_claims: Vec::new(),
                            };
                        }
                        let bytes = match source_vfs::read(&source_path) {
                            Ok(bytes) => bytes,
                            Err(error) => {
                                return fnv_motion::CreatureKfEvidence {
                                    source_game: family.key.game,
                                    source_kf: source_kf.clone(),
                                    sequence: fnv_motion::KfParseEvidence::ParseFailed(
                                        error.to_string(),
                                    ),
                                    idle_claims: Vec::new(),
                                };
                            }
                        };
                        let skeleton_contract = ordered_bone_names.as_deref().map(|names| {
                            fnv_motion::CreatureKfSkeletonContract {
                                skeleton_path: &family.key.skeleton_path,
                                ordered_bone_names: names,
                                ordered_float_slot_names: &ordered_float_slot_names,
                            }
                        });
                        fnv_motion::parse_creature_kf_evidence(
                            &bytes,
                            source_kf,
                            family.key.game,
                            None,
                            skeleton_contract,
                        )
                        .unwrap_or_else(|error| {
                            fnv_motion::CreatureKfEvidence {
                                source_game: family.key.game,
                                source_kf: source_kf.clone(),
                                sequence: fnv_motion::KfParseEvidence::ParseFailed(
                                    error.to_string(),
                                ),
                                idle_claims: Vec::new(),
                            }
                        })
                    })
                    .collect();
                fnv_motion::CreatureMotionFamilyEvidence {
                    rig: family.key.clone(),
                    referenced_kfs: family.recursive_kf_paths.clone(),
                    kf_evidence,
                    weapon_attacks: Vec::new(),
                    creature_traits: Vec::new(),
                    weapon_blocker: None,
                    folded_weapons: Vec::new(),
                }
            })
            .collect();
        Self {
            motion_evidence,
            ..Self::default()
        }
    }

    fn converted_clip(&self, rig: &fnv_catalog::RigFamilyKey, source_kf: &str) -> Option<&str> {
        self.converted_clips
            .get(&legacy_clip_key(rig, source_kf))
            .map(String::as_str)
    }
}

fn apply_legacy_race_data_adapter(
    native: &fnv_catalog::CreatureCorpusPlan,
    roots: fnv_catalog::MeshRoots<'_>,
    sources: &[fnv_legacy::LegacyRecordSource<'_>],
    records: &[Record],
    interner: &StringInterner,
    adapters: &mut LegacyBridgeAdapters,
) -> Result<(), PhaseError> {
    let policy = crate::source_rig::race_data::Fo4RaceDataScalePolicy {
        small_max_stature: 64.0,
        medium_max_stature: 128.0,
        large_max_stature: 256.0,
    };
    let rig_contexts = native
        .rig_families
        .iter()
        .map(|family| fnv_race_data::RigNifMeasurementContext {
            rig: family.key.clone(),
            up_axis: crate::source_rig::race_data::MeasurementAxis::Z,
            geometry_scale_to_fo4: Some(1.0),
        })
        .collect::<Vec<_>>();
    let selections = fnv_race_data::build_family_race_data_selections(native);
    let record_evidence = fnv_race_data::load_creature_record_race_data_evidence(
        native,
        &selections,
        records,
        interner,
    );
    let motion_catalog = fnv_motion::build_creature_motion_catalog(&adapters.motion_evidence)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    let graph_selections = legacy_movement_graph_selections(&motion_catalog);
    let base_settings =
        fnv_race_data::load_legacy_movement_base_settings(native, sources, interner);
    let movement = fnv_race_data::build_legacy_movement_contexts(
        native,
        &selections,
        &graph_selections,
        &base_settings.settings,
        &adapters.motion_evidence,
        records,
        interner,
    );
    let loaded_nifs = fnv_race_data::load_nif_race_data_evidence_with_controllers(
        native,
        roots,
        &rig_contexts,
        &movement.controllers,
    );
    let inputs = fnv_race_data::LegacyRaceDataEvidenceInputs {
        selections: &selections,
        rigs: &loaded_nifs.rigs,
        bodies: &loaded_nifs.bodies,
        controllers: &loaded_nifs.controllers,
        creatures: &record_evidence.creatures,
    };
    let plan = fnv_race_data::build_race_data_adapter(native, inputs, &policy)
    .map_err(|error| PhaseError::Internal(error.to_string()))?;
    if plan.accounting.rig_families != native.rig_families.len()
        || plan.families.len() != native.rig_families.len()
        || plan.accounting.record_dispositions != native.records.len()
    {
        return Err(PhaseError::Internal(
            "FNV/FO3 RACE.DATA adapter accounting drifted from the native corpus".to_string(),
        ));
    }
    for family in plan.families {
        match family.status {
            fnv_race_data::FamilyRaceDataStatus::Ready { derivation, .. } => {
                if let RaceDataMapping::Mapped { target } = derivation.mapping {
                    adapters.race_data.insert(family.rig, target);
                } else {
                    adapters.race_data_rejections.insert(
                        family.rig.clone(),
                        contract_rejection(
                            "source_owned_race_data_incomplete",
                            format!(
                                "ready adapter returned an incomplete mapping for {:?}",
                                family.rig
                            ),
                        ),
                    );
                }
            }
            fnv_race_data::FamilyRaceDataStatus::Missing { fields, issues } => {
                adapters.race_data_rejections.insert(
                    family.rig.clone(),
                    contract_rejection(
                        "source_owned_race_data_missing_evidence",
                        format!("family {:?} is missing {fields:?}: {issues:?}", family.rig),
                    ),
                );
            }
            fnv_race_data::FamilyRaceDataStatus::Invalid { fields, issues } => {
                adapters.race_data_rejections.insert(
                    family.rig.clone(),
                    contract_rejection(
                        "source_owned_race_data_invalid_evidence",
                        format!("family {:?} rejected {fields:?}: {issues:?}", family.rig),
                    ),
                );
            }
        }
    }
    Ok(())
}

fn legacy_movement_graph_selections(
    catalog: &fnv_motion::CreatureMotionCatalog,
) -> Vec<fnv_race_data::LegacyMovementGraphSelection> {
    let mut selections = Vec::new();
    for family in &catalog.families {
        if !matches!(family.readiness, fnv_motion::FamilyMotionReadiness::Ready) {
            continue;
        }
        let has_melee = motion_role(family, fnv_motion::MotionRole::MeleeAttack)
            .is_some_and(|role| !role.candidates.is_empty());
        let has_ranged = [
            fnv_motion::MotionRole::RangedAttack,
            fnv_motion::MotionRole::Fire,
            fnv_motion::MotionRole::Projectile,
        ]
        .into_iter()
        .any(|role| motion_role(family, role).is_some_and(|role| !role.candidates.is_empty()));
        let selection = if let (Some(locomotion), Some(turn)) = (
            ready_motion_candidate(family, fnv_motion::MotionRole::GroundLocomotion, |_| true),
            ready_motion_candidate(family, fnv_motion::MotionRole::Turn, |_| true),
        ) {
            if has_melee == has_ranged {
                None
            } else {
                Some(fnv_race_data::LegacyMovementGraphSelection {
                    rig: family.rig.clone(),
                    graph_template: if has_ranged {
                        CreatureGraphTemplate::GroundRangedProjectile
                    } else {
                        CreatureGraphTemplate::GroundMelee
                    },
                    locomotion_source_kf: Some(locomotion.source_kf.clone()),
                    turn_source_kf: Some(turn.source_kf.clone()),
                    stationary_cycle_source_kf: None,
                    uses_controller_speed: !matches!(
                        locomotion.root_motion,
                        fnv_motion::RootMotionEvidence::Planar { .. }
                    ),
                    aiming_capable: has_ranged,
                    aim_tolerance_degrees: None,
                    orientation_pitch_degrees: None,
                    orientation_roll_degrees: None,
                })
            }
        } else if let Some(stationary) =
            ready_motion_candidate(family, fnv_motion::MotionRole::StationaryOrTurret, |_| true)
        {
            Some(fnv_race_data::LegacyMovementGraphSelection {
                rig: family.rig.clone(),
                graph_template: CreatureGraphTemplate::StationaryTurret,
                locomotion_source_kf: None,
                turn_source_kf: None,
                stationary_cycle_source_kf: Some(stationary.source_kf.clone()),
                uses_controller_speed: false,
                aiming_capable: has_ranged,
                aim_tolerance_degrees: None,
                orientation_pitch_degrees: None,
                orientation_roll_degrees: None,
            })
        } else {
            None
        };
        if let Some(selection) = selection {
            selections.push(selection);
        }
    }
    selections.sort_by(|left, right| left.rig.cmp(&right.rig));
    selections
}

fn legacy_asset_path(mesh_root: &Path, relative: &str) -> PathBuf {
    relative
        .replace('\\', "/")
        .split('/')
        .filter(|component| !component.is_empty())
        .fold(mesh_root.to_path_buf(), |path, component| {
            path.join(component)
        })
}

fn legacy_clip_key(rig: &fnv_catalog::RigFamilyKey, source_kf: &str) -> String {
    format!(
        "{}|{}",
        legacy_family_id(rig),
        source_kf.replace('\\', "/").to_ascii_lowercase()
    )
}

fn build_legacy_motion_bridge(
    adapters: &LegacyBridgeAdapters,
) -> Result<(Vec<MotionSet>, NativeMotionBridgeRegistry), PhaseError> {
    let catalog = fnv_motion::build_creature_motion_catalog(&adapters.motion_evidence)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    let mut motion_sets = Vec::new();
    let mut entries = Vec::with_capacity(catalog.families.len());
    for family in &catalog.families {
        let has_melee = motion_role(family, fnv_motion::MotionRole::MeleeAttack)
            .is_some_and(|role| !role.candidates.is_empty());
        let has_ranged = [
            fnv_motion::MotionRole::RangedAttack,
            fnv_motion::MotionRole::Fire,
            fnv_motion::MotionRole::Projectile,
        ]
        .into_iter()
        .any(|role| motion_role(family, role).is_some_and(|role| !role.candidates.is_empty()));
        let has_overlay = motion_role(family, fnv_motion::MotionRole::Overlay)
            .is_some_and(|role| !role.candidates.is_empty());
        let emitted = if matches!(family.readiness, fnv_motion::FamilyMotionReadiness::Ready)
            && has_melee
            && !has_ranged
            && !has_overlay
        {
            emit_ground_melee_motion_set(family, adapters)
        } else {
            None
        };
        let disposition = motion_disposition(
            family,
            emitted.is_some(),
            has_melee,
            has_ranged,
            has_overlay,
        );
        if let Some(motion_set) = emitted {
            motion_sets.push(motion_set);
        }
        let mut kfs = family
            .kf_accounting
            .iter()
            .map(|entry| NativeMotionKfEntry {
                source_kf: entry.source_kf.clone(),
                disposition: motion_kf_disposition(&entry.disposition),
            })
            .collect::<Vec<_>>();
        kfs.sort_by(|left, right| {
            left.source_kf
                .to_ascii_lowercase()
                .cmp(&right.source_kf.to_ascii_lowercase())
        });
        entries.push(NativeMotionFamilyEntry {
            family_id: legacy_family_id(&family.rig),
            disposition,
            motion_set_emitted: disposition == NativeMotionDisposition::ReadyGroundMelee,
            has_melee,
            has_ranged,
            has_overlay,
            kfs,
        });
    }
    motion_sets.sort_by(|left, right| left.id.cmp(&right.id));
    entries.sort_by(|left, right| left.family_id.cmp(&right.family_id));
    let registry = NativeMotionBridgeRegistry {
        catalog: "fnv_fo3_creature_motion_catalog".to_string(),
        family_count: entries.len(),
        terminal_family_count: entries.len(),
        referenced_kf_count: entries.iter().map(|entry| entry.kfs.len()).sum(),
        emitted_motion_set_count: entries
            .iter()
            .filter(|entry| entry.motion_set_emitted)
            .count(),
        entries_blake3: motion_entries_hash(&entries)?,
        entries,
    };
    validate_motion_bridge(&registry)?;
    if registry.family_count != catalog.accounting.families
        || registry.referenced_kf_count != catalog.accounting.referenced_kfs
    {
        return Err(PhaseError::Internal(
            "FNV/FO3 motion bridge accounting drifted from the native catalog".to_string(),
        ));
    }
    Ok((motion_sets, registry))
}

fn motion_role(
    family: &fnv_motion::CreatureFamilyMotionSet,
    role: fnv_motion::MotionRole,
) -> Option<&fnv_motion::MotionRoleCandidates> {
    family.roles.iter().find(|entry| entry.role == role)
}

fn emit_ground_melee_motion_set(
    family: &fnv_motion::CreatureFamilyMotionSet,
    adapters: &LegacyBridgeAdapters,
) -> Option<MotionSet> {
    if family.kf_accounting.iter().any(|entry| {
        adapters
            .converted_clip(&family.rig, &entry.source_kf)
            .is_none()
    }) {
        return None;
    }
    let idle = ready_motion_candidate(family, fnv_motion::MotionRole::Idle, |_| true)?;
    let forward = ready_motion_candidate(
        family,
        fnv_motion::MotionRole::GroundLocomotion,
        |candidate| motion_candidate_contains(candidate, "forward"),
    )?;
    let turn_left = ready_motion_candidate(family, fnv_motion::MotionRole::Turn, |candidate| {
        motion_candidate_contains(candidate, "left")
    })?;
    let turn_right = ready_motion_candidate(family, fnv_motion::MotionRole::Turn, |candidate| {
        motion_candidate_contains(candidate, "right")
    })?;
    let idle_clip = adapters.converted_clip(&family.rig, &idle.source_kf)?;
    let forward_clip = adapters.converted_clip(&family.rig, &forward.source_kf)?;
    let turn_left_clip = adapters.converted_clip(&family.rig, &turn_left.source_kf)?;
    let turn_right_clip = adapters.converted_clip(&family.rig, &turn_right.source_kf)?;
    let attacks = motion_role(family, fnv_motion::MotionRole::MeleeAttack)?;
    if !matches!(attacks.readiness, fnv_motion::RoleReadiness::Ready) {
        return None;
    }
    let mut emitted_attacks = Vec::new();
    for candidate in &attacks.candidates {
        if !candidate
            .events
            .iter()
            .any(|event| event.kind == fnv_motion::MotionEventKind::Hit)
        {
            continue;
        }
        let clip = adapters.converted_clip(&family.rig, &candidate.source_kf)?;
        let digest = blake3::hash(candidate.source_kf.to_ascii_lowercase().as_bytes())
            .to_hex()
            .to_string();
        emitted_attacks.push(MotionAttack {
            id: format!("attack_{}", &digest[..12]),
            event: format!("melee_{}", &digest[..12]),
            clip: clip.to_string(),
        });
    }
    if emitted_attacks.is_empty() {
        return None;
    }
    let attack_kinds = emitted_attacks
        .iter()
        .map(|attack| (attack.id.clone(), MotionAttackKind::MeleeUnarmed))
        .collect();
    Some(MotionSet {
        id: format!("{}-motion", legacy_family_id(&family.rig)),
        graph_template: CreatureGraphTemplate::GroundMelee,
        idle_clip: idle_clip.to_string(),
        locomotion_clips: BTreeMap::from([
            ("turn_left_90".to_string(), turn_left_clip.to_string()),
            ("turn_right_90".to_string(), turn_right_clip.to_string()),
            ("walk_forward".to_string(), forward_clip.to_string()),
        ]),
        attacks: emitted_attacks,
        attack_kinds,
        required_overlays: Vec::new(),
        overlays: Vec::new(),
        required_rigs: Vec::new(),
        rigs: Vec::new(),
    })
}

fn ready_motion_candidate<'a>(
    family: &'a fnv_motion::CreatureFamilyMotionSet,
    role: fnv_motion::MotionRole,
    predicate: impl Fn(&fnv_motion::MotionCandidate) -> bool,
) -> Option<&'a fnv_motion::MotionCandidate> {
    let role = motion_role(family, role)?;
    if !matches!(role.readiness, fnv_motion::RoleReadiness::Ready) {
        return None;
    }
    let mut candidates = role
        .candidates
        .iter()
        .filter(|candidate| predicate(candidate));
    let candidate = candidates.next()?;
    candidates.next().is_none().then_some(candidate)
}

fn motion_candidate_contains(candidate: &fnv_motion::MotionCandidate, token: &str) -> bool {
    candidate.sequence_name.to_ascii_lowercase().contains(token)
        || candidate.source_kf.to_ascii_lowercase().contains(token)
}

fn motion_disposition(
    family: &fnv_motion::CreatureFamilyMotionSet,
    emitted: bool,
    has_melee: bool,
    has_ranged: bool,
    has_overlay: bool,
) -> NativeMotionDisposition {
    if emitted {
        return NativeMotionDisposition::ReadyGroundMelee;
    }
    if has_overlay {
        return NativeMotionDisposition::UnsupportedOverlay;
    }
    match &family.readiness {
        fnv_motion::FamilyMotionReadiness::Incomplete { .. } => NativeMotionDisposition::Incomplete,
        fnv_motion::FamilyMotionReadiness::Ambiguous { .. } => NativeMotionDisposition::Ambiguous,
        fnv_motion::FamilyMotionReadiness::Unclassified { .. } => {
            NativeMotionDisposition::Unclassified
        }
        fnv_motion::FamilyMotionReadiness::EvidenceIncomplete { .. } => {
            NativeMotionDisposition::EvidenceIncomplete
        }
        fnv_motion::FamilyMotionReadiness::Ready if has_melee && has_ranged => {
            NativeMotionDisposition::ReadyMixedCreature
        }
        fnv_motion::FamilyMotionReadiness::Ready if has_ranged => {
            NativeMotionDisposition::ReadyRangedCreature
        }
        fnv_motion::FamilyMotionReadiness::Ready => NativeMotionDisposition::ConversionIncomplete,
    }
}

fn motion_kf_disposition(disposition: &fnv_motion::KfAccountingDisposition) -> String {
    match disposition {
        fnv_motion::KfAccountingDisposition::Classified(roles) => {
            format!("classified:{roles:?}")
        }
        fnv_motion::KfAccountingDisposition::Ambiguous(roles) => {
            format!("ambiguous:{roles:?}")
        }
        fnv_motion::KfAccountingDisposition::Unclassified => "unclassified".to_string(),
        fnv_motion::KfAccountingDisposition::MissingEvidence => "missing_evidence".to_string(),
        fnv_motion::KfAccountingDisposition::MissingAsset => "missing_asset".to_string(),
        fnv_motion::KfAccountingDisposition::ParseFailed(detail) => {
            format!("parse_failed:{detail}")
        }
        fnv_motion::KfAccountingDisposition::BindingUnverified(roles) => {
            format!("binding_unverified:{roles:?}")
        }
        fnv_motion::KfAccountingDisposition::BindingIncompatible(detail) => {
            format!("binding_incompatible:{detail}")
        }
    }
}

fn build_skyrim_motion_bridge(
    ctx: &PhaseCtx<'_>,
    native: &skyrim_catalog::CreatureCorpusPlan,
) -> Result<
    (
        Vec<MotionSet>,
        NativeMotionBridgeRegistry,
        Vec<skyrim_race_data::DecodedCreatureFamilyEvidence>,
        skyrim_motion::SkyrimCreatureMotionCatalog,
    ),
    PhaseError,
> {
    let mesh_root = extracted_mesh_root(ctx.source_extracted_dir);
    let race_evidence = skyrim_motion::race_motion_evidence_from_creature_plan(native);
    let catalog = skyrim_motion::load_extracted_skyrim_creature_motion_catalog(
        &mesh_root.join("actors"),
        &mesh_root.join("animationdata"),
        &race_evidence,
    )
    .map_err(|error| {
        PhaseError::Internal(format!(
            "load exact Skyrim creature motion catalog from {}: {error}",
            mesh_root.display()
        ))
    })?;
    let mut motion_sets = Vec::new();
    let mut entries = Vec::with_capacity(native.families.len());
    for family in &native.families {
        let matches = catalog
            .families
            .iter()
            .filter(|motion_family| {
                let motion_path = canonical_motion_path(&motion_family.project_path);
                family.key.project_paths.iter().any(|project_path| {
                    let project_path = canonical_motion_path(project_path);
                    project_path == motion_path
                        || project_path.ends_with(&format!("/{motion_path}"))
                })
            })
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            entries.push(NativeMotionFamilyEntry {
                family_id: family.family_id.clone(),
                disposition: if matches.is_empty() {
                    NativeMotionDisposition::AdapterUnavailable
                } else {
                    NativeMotionDisposition::Ambiguous
                },
                motion_set_emitted: false,
                has_melee: false,
                has_ranged: false,
                has_overlay: false,
                kfs: Vec::new(),
            });
            continue;
        }
        let motion_family = matches[0];
        let clips = motion_family
            .clip_ids
            .iter()
            .filter_map(|clip_id| catalog.clip(clip_id))
            .collect::<Vec<_>>();
        let has_melee = clips.iter().any(|clip| {
            matches!(
                &clip.disposition,
                skyrim_motion::SkyrimClipDisposition::Role {
                    role: skyrim_motion::SkyrimCreatureMotionRole::MeleeAttack,
                    ..
                }
            )
        });
        let has_ranged = clips.iter().any(|clip| {
            matches!(
                &clip.disposition,
                skyrim_motion::SkyrimClipDisposition::Role {
                    role: skyrim_motion::SkyrimCreatureMotionRole::RangedAttack
                        | skyrim_motion::SkyrimCreatureMotionRole::ProjectileAttack
                        | skyrim_motion::SkyrimCreatureMotionRole::SpellAttack,
                    ..
                }
            )
        });
        let has_overlay = clips.iter().any(|clip| {
            matches!(
                &clip.disposition,
                skyrim_motion::SkyrimClipDisposition::SharedOverlay { .. }
            )
        });
        let has_ambiguous = clips.iter().any(|clip| {
            matches!(
                &clip.disposition,
                skyrim_motion::SkyrimClipDisposition::Ambiguous { .. }
            )
        });
        let has_unsupported = clips.iter().any(|clip| {
            matches!(
                &clip.disposition,
                skyrim_motion::SkyrimClipDisposition::Unsupported { .. }
            )
        });
        let emitted = if has_melee && !has_ranged && !has_overlay {
            catalog
                .motion_set(&motion_family.family_id)
                .and_then(|mut motion| {
                    let graph = catalog.capability_graph_manifest(&motion_family.family_id)?;
                    if graph.template != motion.graph_template {
                        return Err(
                            skyrim_motion::SkyrimCreatureMotionError::AdapterUnavailable {
                                family_id: motion_family.family_id.clone(),
                                target: "MotionSet",
                                detail: "motion and capability graph templates disagree"
                                    .to_string(),
                            },
                        );
                    }
                    motion.id = format!("{}-motion", family.family_id);
                    Ok(motion)
                })
                .ok()
        } else {
            None
        };
        let source_neutral_ready = emitted.is_some();
        let disposition = if has_ambiguous {
            NativeMotionDisposition::Ambiguous
        } else if has_unsupported {
            NativeMotionDisposition::Unclassified
        } else if has_overlay {
            NativeMotionDisposition::UnsupportedOverlay
        } else if has_melee && has_ranged {
            NativeMotionDisposition::ReadyMixedCreature
        } else if has_ranged {
            NativeMotionDisposition::ReadyRangedCreature
        } else if source_neutral_ready && has_melee {
            NativeMotionDisposition::ReadyGroundMelee
        } else {
            NativeMotionDisposition::ConversionIncomplete
        };
        if let Some(motion) = emitted {
            motion_sets.push(motion);
        }
        let mut kfs = clips
            .iter()
            .map(|clip| NativeMotionKfEntry {
                source_kf: clip.clip_path.clone(),
                disposition: format!("{:?}", clip.disposition),
            })
            .collect::<Vec<_>>();
        kfs.sort_by(|left, right| {
            left.source_kf
                .to_ascii_lowercase()
                .cmp(&right.source_kf.to_ascii_lowercase())
        });
        entries.push(NativeMotionFamilyEntry {
            family_id: family.family_id.clone(),
            disposition,
            motion_set_emitted: source_neutral_ready,
            has_melee,
            has_ranged,
            has_overlay,
            kfs,
        });
    }
    let race_data_evidence = catalog.families.par_iter().filter_map(|motion_family| {
        let (Ok(graph), Some(inventory)) = (
            catalog.capability_graph_manifest(&motion_family.family_id),
            catalog.inventory(&motion_family.family_id),
        ) else {
            return None;
        };
        let motion_path = canonical_motion_path(&motion_family.project_path);
        let matching_families = native.families.iter().filter(|family| {
            family.key.project_paths.iter().any(|project_path| {
                let project_path = canonical_motion_path(project_path);
                project_path == motion_path || project_path.ends_with(&format!("/{motion_path}"))
            })
        });
        let mut source_paths = skyrim_race_data::CreatureFamilySourcePaths {
            project_paths: vec![motion_family.project_path.clone()],
            character_paths: inventory.character_paths.clone(),
            skeleton_paths: Vec::new(),
            body_paths: Vec::new(),
        };
        for family in matching_families {
            source_paths
                .skeleton_paths
                .extend(family.key.skeleton_paths.iter().cloned());
            source_paths
                .body_paths
                .extend(family.key.body_models.iter().cloned());
        }
        Some(load_skyrim_family_race_data_evidence(
            &mesh_root,
            &source_paths,
            inventory,
            graph.template,
        ))
    }).collect::<Vec<_>>();
    entries.sort_by(|left, right| left.family_id.cmp(&right.family_id));
    motion_sets.sort_by(|left, right| left.id.cmp(&right.id));
    let registry = NativeMotionBridgeRegistry {
        catalog: "skyrim_creature_motion_catalog".to_string(),
        family_count: entries.len(),
        terminal_family_count: entries.len(),
        referenced_kf_count: entries.iter().map(|entry| entry.kfs.len()).sum(),
        emitted_motion_set_count: motion_sets.len(),
        entries_blake3: motion_entries_hash(&entries)?,
        entries,
    };
    validate_motion_bridge(&registry)?;
    Ok((motion_sets, registry, race_data_evidence, catalog))
}

fn load_skyrim_family_race_data_evidence(
    mesh_root: &Path,
    source_paths: &skyrim_race_data::CreatureFamilySourcePaths,
    inventory: &skyrim_motion::SkyrimCreatureFamilyInventory,
    template: CreatureGraphTemplate,
) -> skyrim_race_data::DecodedCreatureFamilyEvidence {
    let movement_architecture = match template {
        CreatureGraphTemplate::GroundMelee
        | CreatureGraphTemplate::PassiveGround
        | CreatureGraphTemplate::GroundRangedProjectile
        | CreatureGraphTemplate::GroundMeleeRanged
        | CreatureGraphTemplate::RobotContinuousAttack => {
            crate::source_rig::race_data::MovementArchitecture::Grounded
        }
        CreatureGraphTemplate::GroundSwim => {
            crate::source_rig::race_data::MovementArchitecture::GroundedSwimming
        }
        CreatureGraphTemplate::GroundFly => {
            crate::source_rig::race_data::MovementArchitecture::GroundedFlying
        }
        CreatureGraphTemplate::Swim => crate::source_rig::race_data::MovementArchitecture::Swimming,
        CreatureGraphTemplate::Fly => crate::source_rig::race_data::MovementArchitecture::Flying,
        CreatureGraphTemplate::StationaryTurret => {
            crate::source_rig::race_data::MovementArchitecture::Stationary
        }
    };
    let loaded = skyrim_race_data::load_creature_family_evidence(
        mesh_root,
        source_paths,
        &skyrim_race_data::CreatureFamilyRuntimeSemantics {
            up_axis: crate::source_rig::race_data::MeasurementAxis::Z,
            controller_architecture: skyrim_controller_architecture(inventory),
            geometry_scale_to_fo4: None,
            movement_architecture: Some(movement_architecture),
            max_linear_speed: None,
            max_yaw_speed_degrees_per_second: None,
            pitch_limit_degrees: None,
            roll_limit_degrees: None,
            use_large_actor_pathing: None,
            use_subsegmented_damage: None,
            xp_value: None,
        },
    );
    let airborne = matches!(
        movement_architecture,
        crate::source_rig::race_data::MovementArchitecture::Flying
            | crate::source_rig::race_data::MovementArchitecture::Swimming
    );
    skyrim_race_data::apply_explicit_defaults(
        loaded.evidence,
        &skyrim_race_data::CreatureRaceDataDefaults {
            policy_id: "skyrimse_fo4_creature_v1".to_string(),
            geometry_scale_to_fo4: 1.0,
            movement_architecture,
            max_linear_speed: (!matches!(
                movement_architecture,
                crate::source_rig::race_data::MovementArchitecture::Stationary
            ))
            .then_some(96.0),
            max_yaw_speed_degrees_per_second: 90.0,
            // FO4 races allow 90 degrees of pitch and roll; at 0 the source tilt flags do nothing.
            pitch_limit_degrees: if airborne { 30.0 } else { 90.0 },
            roll_limit_degrees: if airborne { 20.0 } else { 90.0 },
            use_large_actor_pathing: false,
            use_subsegmented_damage: false,
            xp_value: 0,
        },
    )
    .evidence
}

fn skyrim_controller_architecture(
    inventory: &skyrim_motion::SkyrimCreatureFamilyInventory,
) -> Option<crate::source_rig::race_data::ControllerArchitecture> {
    let architectures =
        inventory
            .controllers
            .iter()
            .filter(|controller| {
                controller.disposition
                    == skyrim_motion::SkyrimControllerEvidenceDisposition::Complete
            })
            .filter_map(|controller| match controller.architecture.as_ref() {
                Some(skyrim_motion::SkyrimControllerArchitectureEvidence::InlineRigidBodySetup)
                | Some(
                    skyrim_motion::SkyrimControllerArchitectureEvidence::CharacterRigidBodyCinfo,
                ) => Some(crate::source_rig::race_data::ControllerArchitecture::Standard),
                Some(skyrim_motion::SkyrimControllerArchitectureEvidence::CharacterProxyCinfo) => {
                    Some(crate::source_rig::race_data::ControllerArchitecture::Proxy)
                }
                Some(skyrim_motion::SkyrimControllerArchitectureEvidence::FixedCinfo) => {
                    Some(crate::source_rig::race_data::ControllerArchitecture::Fixed)
                }
                Some(skyrim_motion::SkyrimControllerArchitectureEvidence::CustomCinfo {
                    ..
                }) => None,
                None if controller.legacy_controller_recipe_evidence().is_some() => {
                    Some(crate::source_rig::race_data::ControllerArchitecture::Standard)
                }
                None => None,
            })
            .collect::<BTreeSet<_>>();
    (architectures.len() == 1)
        .then(|| architectures.into_iter().next())
        .flatten()
}

fn canonical_motion_path(path: &str) -> String {
    path.replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

fn discover_live_corpus(
    ctx: &mut PhaseCtx<'_>,
    debug_dir: &str,
) -> Result<LiveCorpusDiscovery, PhaseError> {
    if ctx.run.target != Game::Fo4 {
        return Err(PhaseError::BadParams(
            "all_creatures_v1 requires Fallout 4 as the target".to_string(),
        ));
    }
    match ctx.run.source {
        Game::SkyrimSe => discover_skyrim_corpus(ctx, debug_dir),
        Game::Fnv | Game::Fo3 | Game::Oblivion => discover_legacy_live_corpus(ctx, debug_dir),
        source => Err(PhaseError::BadParams(format!(
            "all_creatures_v1 does not support {} -> fo4",
            source.as_str()
        ))),
    }
}

fn discover_skyrim_corpus(
    ctx: &mut PhaseCtx<'_>,
    debug_dir: &str,
) -> Result<LiveCorpusDiscovery, PhaseError> {
    let records = read_live_records(
        ctx,
        skyrim_dependencies::required_skyrim_creature_dependency_signatures(),
    )?;
    let native = skyrim_catalog::build_creature_corpus_plan(&records, &ctx.run.interner);
    let expected_candidates = native.summary.candidate_races + native.summary.curated_exclusions;
    if native.races.len() != native.summary.candidate_races
        || native.excluded_races.len() != native.summary.curated_exclusions
    {
        return Err(PhaseError::Internal(
            "Skyrim creature catalog race accounting drifted".to_string(),
        ));
    }
    let (motion_sets, motion_bridge, decoded_family_evidence, motion_catalog) =
        build_skyrim_motion_bridge(ctx, &native)?;
    let motion_by_family = motion_bridge
        .entries
        .iter()
        .map(|entry| (entry.family_id.clone(), entry))
        .collect::<BTreeMap<_, _>>();
    let race_data_policy = crate::source_rig::race_data::Fo4RaceDataScalePolicy {
        small_max_stature: 64.0,
        medium_max_stature: 128.0,
        large_max_stature: 256.0,
    };
    let race_data_plan = skyrim_race_data::build_creature_race_data_evidence(
        &native,
        &records,
        &decoded_family_evidence,
        &race_data_policy,
        &ctx.run.interner,
    );
    if race_data_plan.summary.race_count != native.races.len() {
        return Err(PhaseError::Internal(
            "Skyrim RACE.DATA adapter accounting drifted from the creature catalog".to_string(),
        ));
    }
    let race_data_by_race = race_data_plan
        .races
        .iter()
        .map(|entry| (entry.source_race, entry))
        .collect::<HashMap<_, _>>();

    let record_index = records
        .iter()
        .map(|record| (record.form_key, record))
        .collect::<HashMap<_, _>>();
    let race_keys = native
        .races
        .iter()
        .map(|race| race.source_race)
        .collect::<HashSet<_>>();
    let family_by_race = native
        .families
        .iter()
        .flat_map(|family| {
            family
                .races
                .iter()
                .map(move |race| (*race, family.family_id.clone()))
        })
        .collect::<HashMap<_, _>>();

    let mut retained_npcs = HashMap::<FormKey, Vec<FormKey>>::new();
    let mut dependent_entries = Vec::new();
    let mut seen_dependents = HashSet::new();
    for npc in &native.npcs {
        let identity = source_identity("skyrimse", npc.source_npc, &ctx.run.interner)?;
        let resolvable = npc.issues.is_empty()
            && npc.effective_races.len() == 1
            && race_keys.contains(&npc.effective_races[0])
            && npc.family_ids.len() == 1;
        if resolvable {
            retained_npcs
                .entry(npc.effective_races[0])
                .or_default()
                .push(npc.source_npc);
        }
        dependent_entries.push(NativeBridgeEntry {
            source_key: identity.stable_key(),
            subject: if resolvable {
                NativeBridgeSubject::RecordVariant
            } else {
                NativeBridgeSubject::RejectedDependent
            },
            disposition: if resolvable {
                "retained_record_variant".to_string()
            } else {
                "rejected_dependent".to_string()
            },
            reason_codes: npc.issues.iter().map(debug_reason_code).collect::<Vec<_>>(),
        });
        seen_dependents.insert(npc.source_npc);
        for template in &npc.template_records {
            dependent_entries.push(NativeBridgeEntry {
                source_key: stable_form_key_string(*template, &ctx.run.interner)?,
                subject: NativeBridgeSubject::TemplateDependency,
                disposition: if resolvable {
                    "retained_template_dependency".to_string()
                } else {
                    "rejected_template_dependency".to_string()
                },
                reason_codes: npc.issues.iter().map(debug_reason_code).collect::<Vec<_>>(),
            });
        }
    }
    for entry in &native.readiness_registry {
        let skyrim_catalog::CreaturePlanSubject::Npc(form_key) = &entry.subject else {
            continue;
        };
        if seen_dependents.insert(*form_key) {
            dependent_entries.push(NativeBridgeEntry {
                source_key: stable_form_key_string(*form_key, &ctx.run.interner)?,
                subject: NativeBridgeSubject::RejectedDependent,
                disposition: "rejected_dependent".to_string(),
                reason_codes: entry.issues.iter().map(debug_reason_code).collect(),
            });
        }
    }

    let rig_families = native
        .families
        .iter()
        .map(|family| {
            let targets = family
                .races
                .iter()
                .filter_map(|race| race_data_by_race.get(race))
                .filter_map(|entry| entry.derivation.as_ref())
                .filter_map(|derivation| match &derivation.mapping {
                    RaceDataMapping::Mapped { target } => Some(target),
                    RaceDataMapping::Missing { .. } => None,
                })
                .collect::<Vec<_>>();
            let race_data = if !targets.is_empty()
                && targets.len() == family.races.len()
                && targets.windows(2).all(|pair| pair[0] == pair[1])
            {
                RaceDataMapping::Mapped {
                    target: targets[0].clone(),
                }
            } else {
                missing_race_data()
            };
            RigFamily {
                id: family.family_id.clone(),
                root_node: family
                    .key
                    .skeleton_paths
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "missing-root".to_string()),
                race_data,
            }
        })
        .collect::<Vec<_>>();
    let mut candidates = Vec::with_capacity(expected_candidates);
    let mut candidate_entries = Vec::with_capacity(expected_candidates);
    for race in &native.races {
        let identity = source_identity("skyrimse", race.source_race, &ctx.run.interner)?;
        let family_id = family_by_race
            .get(&race.source_race)
            .cloned()
            .unwrap_or_else(|| format!("missing-family-{:06x}", race.source_race.local));
        let body_nif = race.body_models.first().cloned().unwrap_or_default();
        let mut npc_keys = retained_npcs.remove(&race.source_race).unwrap_or_default();
        sort_form_keys(&mut npc_keys, &ctx.run.interner)?;
        let primary_record_identity = npc_keys
            .first()
            .copied()
            .map(|form_key| source_identity("skyrimse", form_key, &ctx.run.interner))
            .transpose()?
            .unwrap_or_else(|| identity.clone());
        let record_variants = npc_keys
            .iter()
            .enumerate()
            .map(|(index, form_key)| {
                let variant_identity = source_identity("skyrimse", *form_key, &ctx.run.interner)?;
                let record = record_index.get(form_key).copied();
                Ok(RecordVariant {
                    source_identity: variant_identity,
                    output_slug: record_slug(record, *form_key, &ctx.run.interner),
                    display_name: record_display_name(record, *form_key, &ctx.run.interner),
                    body_nif: body_nif.clone(),
                    level: 1,
                    health: 1,
                    action_points: 0,
                    primary: index == 0,
                    attack_ids: Vec::new(),
                })
            })
            .collect::<Result<Vec<_>, PhaseError>>()?;
        let mut preflight_rejections = race
            .issues
            .iter()
            .map(|issue| upstream_rejection("skyrim_creature_catalog", issue))
            .collect::<Vec<_>>();
        if let Some(motion) = motion_by_family.get(&family_id) {
            if !motion.motion_set_emitted {
                preflight_rejections.push(motion_contract_rejection(motion));
            }
        } else {
            preflight_rejections.push(contract_rejection(
                "creature_motion_adapter_unavailable",
                format!("no terminal Skyrim motion entry for {family_id}"),
            ));
        }
        match race_data_by_race.get(&race.source_race) {
            Some(result)
                if result.disposition
                    == skyrim_race_data::CreatureRaceDataDisposition::Complete
                    && matches!(
                        result
                            .derivation
                            .as_ref()
                            .map(|derivation| &derivation.mapping),
                        Some(RaceDataMapping::Mapped { .. })
                    ) => {}
            Some(result) => preflight_rejections.push(contract_rejection(
                match result.disposition {
                    skyrim_race_data::CreatureRaceDataDisposition::Complete => {
                        "source_owned_race_data_unmapped"
                    }
                    skyrim_race_data::CreatureRaceDataDisposition::Missing => {
                        "source_owned_race_data_missing_evidence"
                    }
                    skyrim_race_data::CreatureRaceDataDisposition::Invalid => {
                        "source_owned_race_data_invalid_evidence"
                    }
                },
                format!(
                    "Skyrim RACE.DATA evidence for {} is {:?}; missing={:?}; invalid={:?}",
                    identity.stable_key(),
                    result.disposition,
                    result.missing_fields,
                    result.invalid_fields
                ),
            )),
            None => preflight_rejections.push(contract_rejection(
                "source_owned_race_data_adapter_unavailable",
                format!(
                    "no Skyrim RACE.DATA evidence result for {}",
                    identity.stable_key()
                ),
            )),
        }
        for (code, detail) in [
            (
                "source_rig_conversion_unavailable",
                "no verified Skyrim source-rig conversion receipt exists for this family",
            ),
            (
                "source_body_conversion_unavailable",
                "no verified Skyrim source-body NIF conversion receipt exists for this family",
            ),
            (
                "source_rig_behavior_unavailable",
                "no verified packed Skyrim source-rig behavior receipt exists for this family",
            ),
            (
                "atomic_record_projection_unavailable",
                "no prepared Skyrim atomic record-family projection exists for this family",
            ),
        ] {
            preflight_rejections.push(contract_rejection(code, detail.to_string()));
        }
        candidates.push(CreatureCorpusCandidate {
            source_identity: identity.clone(),
            primary_record_identity,
            output_slug: source_slug(race.editor_id.as_deref(), race.source_race),
            rig_family: family_id.clone(),
            motion_set: format!("{family_id}-motion"),
            record_variants,
            preflight_rejections,
        });
        candidate_entries.push(NativeBridgeEntry {
            source_key: identity.stable_key(),
            subject: NativeBridgeSubject::RaceCandidate,
            disposition: if race.issues.is_empty() {
                "catalog_ready".to_string()
            } else {
                "catalog_rejected".to_string()
            },
            reason_codes: race.issues.iter().map(debug_reason_code).collect(),
        });
    }
    for form_key in &native.excluded_races {
        let identity = source_identity("skyrimse", *form_key, &ctx.run.interner)?;
        candidates.push(CreatureCorpusCandidate {
            source_identity: identity.clone(),
            primary_record_identity: identity.clone(),
            output_slug: source_slug(None, *form_key),
            rig_family: format!("curated-exclusion-{:06x}", form_key.local),
            motion_set: format!("curated-exclusion-{:06x}-motion", form_key.local),
            record_variants: Vec::new(),
            preflight_rejections: vec![CreatureRejectionReason::CuratedExclusion {
                policy: "skyrim_non_creature_race".to_string(),
            }],
        });
        candidate_entries.push(NativeBridgeEntry {
            source_key: identity.stable_key(),
            subject: NativeBridgeSubject::RaceCandidate,
            disposition: "curated_exclusion".to_string(),
            reason_codes: vec!["curated_non_creature_race".to_string()],
        });
    }
    if candidates.len() != expected_candidates {
        return Err(PhaseError::Internal(format!(
            "Skyrim bridge produced {} candidates for {expected_candidates} native race winners",
            candidates.len()
        )));
    }

    let corpus = CreatureCorpusPlan::build(rig_families, motion_sets, candidates)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    candidate_entries.extend(dependent_entries);
    let mut bridge = finalize_bridge(
        "skyrim_creature_catalog",
        expected_candidates,
        &corpus,
        candidate_entries,
    )?;
    bridge.motion = motion_bridge;
    validate_native_bridge(&bridge, &corpus)?;
    let (source_plugin, source_masters) = crate::source_read::plugin_context_for_handle(ctx.run.source_handle_id)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    let dependency = skyrim_dependencies::build_skyrim_creature_dependency_registry_with_context(
        &records,
        &native,
        &ctx.run.interner,
        &source_plugin,
        &source_masters,
        &crate::skyrimse_fo4_runtime::translate_lowering::TranslateLowering::for_handle(ctx.run.source_handle_id).map_err(|error| PhaseError::Internal(error.to_string()))?,
        &converted_base_records(ctx.run),
    )
    .map_err(|error| PhaseError::Internal(error.to_string()))?;
    let race_data_policy_receipt =
        skyrim_recipe::build_skyrim_creature_race_data_policy_receipt(race_data_policy)
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
    let (jobs, preparation) = prepare_live_skyrim_jobs(
        ctx,
        debug_dir,
        &corpus,
        &native,
        &records,
        &motion_catalog,
        &decoded_family_evidence,
        &race_data_policy_receipt,
        &dependency,
    )?;
    Ok(LiveCorpusDiscovery {
        corpus,
        native_catalog: bridge,
        jobs,
        preparation,
    })
}

fn prepare_live_skyrim_jobs(
    ctx: &mut PhaseCtx<'_>,
    debug_dir: &str,
    corpus: &CreatureCorpusPlan,
    native_catalog: &skyrim_catalog::CreatureCorpusPlan,
    records: &[Record],
    motion: &skyrim_motion::SkyrimCreatureMotionCatalog,
    decoded_race_data: &[skyrim_race_data::DecodedCreatureFamilyEvidence],
    race_data_policy: &skyrim_recipe::SkyrimRaceDataPolicyReceipt,
    dependency: &skyrim_dependencies::SkyrimCreatureDependencyRegistry,
) -> Result<(Vec<CreatureCorpusJob>, CreatureLivePreparationRegistry), PhaseError> {
    let mut ancillary_requests = skyrim_live::enumerate_skyrim_creature_ancillary_reservation_requests(
        native_catalog,
        motion,
        records,
        &ctx.run.interner,
    )
    .map_err(|error| {
        PhaseError::Internal(format!(
            "enumerate live Skyrim creature ancillary reservations: {error}"
        ))
    })?;
    skyrim_live::retain_reserved_race_requests(
        &mut ancillary_requests,
        ctx.run.skyrim_creature_record_reservations(),
    );
    ctx.run
        .reserve_skyrim_creature_ancillary_records(ancillary_requests)
        .map_err(|error| {
            PhaseError::Internal(format!(
                "reserve live Skyrim creature ancillary records: {error}"
            ))
        })?;
    let evidence = skyrim_live::build_live_skyrim_creature_recipe_evidence(
        skyrim_live::SkyrimCreatureLiveRecipeBuildInput {
            winning_records: records,
            motion,
            decoded_race_data,
            race_data_policy,
            dependency,
            source_data_root: ctx.source_extracted_dir,
        },
        &ctx.run.interner,
    )
    .map_err(|error| PhaseError::Internal(format!("build live Skyrim creature recipe evidence: {error}")))?;
    let actor_action_requests =
        skyrim_live::enumerate_skyrim_creature_actor_action_reservation_requests(&evidence, "B21_")
        .map_err(|error| {
            PhaseError::Internal(format!(
                "enumerate live Skyrim creature Actor Action reservations: {error}"
            ))
        })?;
    ctx.run
        .reserve_creature_actor_action_records(actor_action_requests)
        .map_err(|error| {
            PhaseError::Internal(format!(
                "reserve live Skyrim creature Actor Action records: {error}"
            ))
        })?;
    let mapper_state = ctx.run.mapper_state.as_ref().ok_or_else(|| {
        PhaseError::Internal(
            "live Skyrim creature preparation requires initialized mapper state".to_string(),
        )
    })?;
    let output_dir = ctx.mod_path.join(path_from_canonical(debug_dir));
    let work_root = output_dir.join(LIVE_PREPARED_WORK_DIR);
    reset_live_preparation_work_root(&work_root)?;
    if let Err(error) = prepare_skyrim_attack_scripts(ctx, records, dependency, &work_root) {
        cleanup_live_preparation_work_root(&work_root)?;
        return Err(error);
    }
    let dependency_models = skyrim_dependency_model_paths(ctx, records, dependency)?;
    let result = skyrim_live::build_live_skyrim_creature_families(
        skyrim_live::SkyrimCreatureLivePreparationBuildInput {
            evidence: &evidence,
            winning_records: records,
            motion,
            dependency,
            source_data_root: ctx.source_extracted_dir,
            private_staging_root: &work_root,
            dependency_models: &dependency_models,
            reservations: ctx.run.skyrim_creature_record_reservations(),
            ancillary_reservations: ctx.run.skyrim_creature_ancillary_reservations(),
            actor_action_reservations: ctx.run.creature_actor_action_reservations(),
            mapper_state,
            editor_id_prefix: "B21_",
        },
        &ctx.run.interner,
    );
    let prepared = match result {
        Ok(prepared) => prepared,
        Err(error) => {
            cleanup_live_preparation_work_root(&work_root)?;
            return Err(PhaseError::Internal(format!(
                "build live Skyrim creature families: {error}"
            )));
        }
    };
    let mut preparation = skyrim_live_preparation_registry(&prepared)?;
    // A blocked family with reserved members keeps the RACE/NPC_ translate wrote at the reserved ids; the registry's `fallback_families` is the receipt.
    // A missing one would dangle.
    preparation.fallback_families = reserved_blocked_families(&preparation);
    for line in fallback_family_lines(&preparation, &output_dir.join(LIVE_PREPARATION_REGISTRY_FILE)) {
        let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log { phase: "discover_creature_corpus", level: super::LogLevel::Error, message: line });
    }
    if let Err(error) = verify_skyrim_fallback_records(ctx, &preparation.fallback_families) {
        cleanup_live_preparation_work_root(&work_root)?;
        write_json(&output_dir.join(LIVE_PREPARATION_REGISTRY_FILE), &preparation)?;
        return Err(error);
    }

    if let Err(error) = super::creature_rider::stage(ctx, &prepared, motion, &work_root) {
        cleanup_live_preparation_work_root(&work_root)?;
        return Err(error);
    }
    write_json(&work_root.join("creature_casts.json"), &prepared.casting_catalog)?;

    if let Err(error) = crate::skyrimse_fo4_runtime::creature_attack_scripts::publish_attack_scripts(
        &work_root.join("attack_scripts"), ctx.mod_path,
    ) {
        cleanup_live_preparation_work_root(&work_root)?;
        return Err(PhaseError::Internal(error.to_string()));
    }

    let final_root = output_dir.join(LIVE_PREPARED_DIR);
    let bundles = skyrim_ready_family_bundles(&prepared)?;
    if !prepared.animation_bridge.is_empty() {
        write_json(
            &work_root
                .join(crate::skyrimse_fo4_runtime::animation_bridge::STAGE_DIR)
                .join(crate::skyrimse_fo4_runtime::animation_bridge::STAGE_CATALOG),
            &prepared.animation_bridge,
        )?;
    }
    let jobs =
        match materialize_live_family_jobs(corpus, &bundles, ctx.mod_path, &work_root, &final_root)
        {
            Ok(jobs) => jobs,
            Err(error) => {
                cleanup_live_preparation_work_root(&work_root)?;
                return Err(error);
            }
        };
    if let Err(error) = promote_live_preparation_root(&work_root, &final_root, ctx.run.config.conversion_workers) {
        cleanup_live_preparation_work_root(&work_root)?;
        return Err(error);
    }
    Ok((jobs, preparation))
}

fn skyrim_dependency_model_paths(
    ctx: &PhaseCtx<'_>,
    records: &[Record],
    dependency: &skyrim_dependencies::SkyrimCreatureDependencyRegistry,
) -> Result<HashMap<FormKey, Vec<(String, String)>>, PhaseError> {
    let closure: HashSet<_> = dependency.families.iter().flat_map(|family| family.closure.iter().copied()).collect();
    let mapper = ctx.run.mapper_state.as_ref().ok_or_else(|| PhaseError::Internal("creature dependency models require mapper state".into()))?;
    let output_plugin = crate::source_read::plugin_name_for_handle(ctx.run.target_handle_id).map_err(|error| PhaseError::Internal(error.to_string()))?;
    let mut result = HashMap::new();
    for source in records.iter().filter(|record| closure.contains(&record.form_key) && matches!(record.sig.as_str(), "DEBR" | "EXPL" | "ARTO" | "RFCT")) {
        if crate::skyrimse_fo4_runtime::creature_dependency_models::model_paths(source, &ctx.run.interner).map_err(|error| PhaseError::Internal(error.to_string()))?.is_empty() {
            continue;
        }
        let mut key = *mapper.source_to_target.get(&source.form_key).ok_or_else(|| PhaseError::Internal(format!("creature dependency {} has no target mapping", source.form_key.format(&ctx.run.interner))))?;
        if key.plugin == source.form_key.plugin {
            key.plugin = ctx.run.interner.intern(&output_plugin);
        }
        let target = crate::source_read::read_record_relayout_by_form_key(ctx.run.target_handle_id, &key, &ctx.run.schema_target, &ctx.run.interner, None).map_err(|error| PhaseError::Internal(format!("read creature dependency model target: {error}")))?;
        let paths = crate::skyrimse_fo4_runtime::creature_dependency_models::paired_model_paths(source, &target, &ctx.run.interner).map_err(|error| PhaseError::Internal(error.to_string()))?;
        result.insert(source.form_key, paths);
    }
    Ok(result)
}

fn prepare_skyrim_attack_scripts(
    ctx: &PhaseCtx<'_>,
    records: &[Record],
    dependency: &skyrim_dependencies::SkyrimCreatureDependencyRegistry,
    work_root: &Path,
) -> Result<(), PhaseError> {
    use crate::skyrimse_fo4_runtime::creature_attack_scripts;
    let closure: HashSet<_> = dependency.families.iter().flat_map(|family| family.closure.iter().copied()).collect();
    let mut names = BTreeSet::new();
    for record in records.iter().filter(|record| closure.contains(&record.form_key)) {
        names.extend(creature_attack_scripts::required_attack_scripts(record).map_err(|error| PhaseError::Internal(error.to_string()))?);
    }
    let staging_root = work_root.join("attack_scripts");
    let headers = if names.is_empty() {
        crate::script_headers::HeaderPreparation::default()
    } else {
        crate::script_headers::prepare_headers(
            ctx.target_extracted_dir,
            ctx.target_data_dir,
            &staging_root,
            ctx.params.get("bundled_corpus_root").and_then(serde_json::Value::as_str).map(Path::new),
            ctx.run.target_assets.as_deref(),
            "fo4",
        ).map_err(|error| PhaseError::Internal(error.to_string()))?
    };
    if !names.is_empty() && headers.import_roots.is_empty() {
        return Err(PhaseError::Internal("creature attack script conversion requires the Fallout 4 Papyrus type universe".to_string()));
    }
    let imports = headers.import_roots.iter().map(|path| path.to_string_lossy().into_owned()).collect::<Vec<_>>();
    let flags = headers.flags_file.as_ref().map(|path| path.to_string_lossy().into_owned());
    let (_, failures) = creature_attack_scripts::stage_attack_scripts(&names, ctx.source_extracted_dir, &staging_root, &imports, flags.as_deref(), &|name| creature_attack_scripts::converted_actor_value(ctx.run, name))
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    super::log_unported_scripts(ctx, "discover_creature_corpus", &failures);
    Ok(())
}

fn verify_skyrim_fallback_records(ctx: &PhaseCtx<'_>, families: &[String]) -> Result<(), PhaseError> {
    for reservation in ctx.run.skyrim_creature_record_reservations().iter().filter(|reservation| {
        matches!(reservation.kind, SkyrimCreatureReservedRecordKind::Race | SkyrimCreatureReservedRecordKind::Npc)
            && reservation.owners.iter().all(|owner| families.contains(&owner.motion_family_id))
    }) {
        let present = ctx
            .run
            .read_target_record_if_available(reservation.target)
            .map_err(|error| PhaseError::Internal(error.to_string()))?
            .is_some();
        if !present {
            return Err(PhaseError::Internal(format!(
                "blocked Skyrim creature family fallback: reserved {:?} {} has no translated record at {:06X}",
                reservation.kind,
                stable_form_key_string(reservation.source, &ctx.run.interner)?,
                reservation.target.local
            )));
        }
    }
    Ok(())
}

fn with_target_items<T>(handle: u64, f: impl FnOnce(&[esp_authoring_core::plugin_runtime::ParsedItem], u32) -> T) -> Result<T, PhaseError> {
    let store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref().lock().map_err(|error| PhaseError::Internal(error.to_string()))?;
    let slot = store.get(&handle).ok_or_else(|| PhaseError::Internal(format!("no plugin handle: {handle}")))?;
    Ok(f(&slot.parsed.root_items, slot.parsed.header.masters.len() as u32))
}

fn target_records(items: &[esp_authoring_core::plugin_runtime::ParsedItem]) -> Vec<&esp_authoring_core::plugin_runtime::ParsedRecord> {
    use esp_authoring_core::plugin_runtime::ParsedItem;
    let mut out = Vec::new();
    let mut stack: Vec<&[ParsedItem]> = vec![items];
    while let Some(items) = stack.pop() {
        for item in items {
            match item {
                ParsedItem::Record(record) => out.push(record),
                ParsedItem::Group(group) => stack.push(&group.children),
            }
        }
    }
    out
}

/// Placed ref → its `NAME` base, for every placed ref of an `unwritten` creature NPC (own object ids). Read
/// before the null sweep drops that `NAME`; the save's `null_slot_gate` then deletes the placed ref.
fn creature_placements(items: &[esp_authoring_core::plugin_runtime::ParsedItem], own_index: u32, unwritten: &FxHashSet<u32>) -> FxHashMap<u32, u32> {
    use esp_authoring_core::plugin_runtime::effective_subrecords_for_record;
    target_records(items)
        .into_iter()
        .filter(|record| crate::target_write::null_slot_gate::PLACED.iter().any(|sig| record.signature.as_bytes() == &sig[..]))
        .filter_map(|record| {
            let name = effective_subrecords_for_record(record).iter().find(|sub| sub.signature == "NAME")?.data.get(..4)?.try_into().ok().map(u32::from_le_bytes)?;
            (name >> 24 == own_index && unwritten.contains(&(name & 0x00FF_FFFF))).then_some((record.form_id & 0x00FF_FFFF, name & 0x00FF_FFFF))
        })
        .collect()
}

/// (referrer, raw FormID) of every reference still naming an `unwritten` creature NPC no record took, or one of its `placements`, outside those placements:
/// the slots the null sweep cannot see and every reference to a placed ref the save deletes.
fn dangling_creature_refs(
    items: &[esp_authoring_core::plugin_runtime::ParsedItem],
    own_index: u32,
    unwritten: &FxHashSet<u32>,
    placements: &FxHashMap<u32, u32>,
    schema: &esp_authoring_core::plugin_runtime::CompiledSchema,
) -> Result<Vec<(u32, u32)>, PhaseError> {
    let records = target_records(items);
    let own_id = |raw: u32| (raw >> 24 == own_index).then_some(raw & 0x00FF_FFFF);
    let written: FxHashSet<u32> = records.iter().filter_map(|record| own_id(record.form_id)).collect();
    let gone_placements: FxHashSet<u32> = placements.iter().filter(|(_, base)| !written.contains(base)).map(|(placed, _)| *placed).collect();
    let gone: FxHashSet<u32> = unwritten.iter().filter(|id| !written.contains(id)).chain(&gone_placements).copied().collect();
    if gone.is_empty() {
        return Ok(Vec::new());
    }
    // Only a record whose bytes hold one of the ids can name it; the schema walk (VMAD decodes) is the slow part.
    let holds_gone = |record: &esp_authoring_core::plugin_runtime::ParsedRecord| {
        esp_authoring_core::plugin_runtime::effective_subrecords_for_record(record).iter().any(|sub| {
            sub.data.windows(4).any(|w| u32::from(w[3]) == own_index && gone.contains(&(u32::from_le_bytes([w[0], w[1], w[2], 0]))))
        })
    };
    let found = records
        .par_iter()
        .filter(|record| record.parse_error.is_none() && !own_id(record.form_id).is_some_and(|id| gone_placements.contains(&id)) && holds_gone(record))
        .map(|record| {
            let raws = esp_authoring_core::plugin_runtime::parsed_record_form_ids((*record).clone(), Some(schema), false).map_err(PhaseError::Internal)?;
            Ok(raws.into_iter().filter(|raw| own_id(*raw).is_some_and(|id| gone.contains(&id))).map(|raw| (record.form_id, raw)).collect::<Vec<_>>())
        })
        .collect::<Result<Vec<_>, PhaseError>>()?;
    Ok(found.into_iter().flatten().collect())
}

fn dangling_creature_refs_error(run: &crate::run::ConversionRun, dangling: &[(u32, u32)], placements: &FxHashMap<u32, u32>, preparation_registry: &Path) -> String {
    let mut by_creature = BTreeMap::<u32, Vec<(u32, u32)>>::new();
    for &(referrer, raw) in dangling {
        let id = raw & 0x00FF_FFFF;
        by_creature.entry(placements.get(&id).copied().unwrap_or(id)).or_default().push((referrer, raw));
    }
    let creatures = by_creature
        .iter()
        .map(|(npc, refs)| {
            let source = run.legacy.creature_primary_npc_reservations.iter()
                .find(|reservation| reservation.target.local == *npc)
                .and_then(|reservation| stable_form_key_string(reservation.source, &run.interner).ok())
                .unwrap_or_default();
            let examples = refs.iter().take(3).map(|(referrer, raw)| format!("{referrer:08X}->{raw:08X}")).collect::<Vec<_>>().join(" ");
            format!("NPC_ {npc:06X} (CREA {source}): {} refs, e.g. {examples}", refs.len())
        })
        .collect::<Vec<_>>();
    format!(
        "creature corpus: {} references to {} creatures it did not write (no translated NPC_ to fall back to; blockers in {}): {}",
        dangling.len(),
        by_creature.len(),
        preparation_registry.display(),
        creatures.join("; ")
    )
}

/// One line per family with blocked creatures: what is left out of the plugin (no stand-in) and the first blocker.
fn blocked_creature_family_lines(prepared: &fnv_candidates::FnvFo3PreparationRegistry, registry: &Path) -> Vec<String> {
    let mut families = BTreeMap::<&str, Vec<&fnv_candidates::FnvFo3CandidatePreparation>>::new();
    for candidate in &prepared.candidates {
        if matches!(candidate.disposition, fnv_candidates::FnvFo3CandidateDisposition::Blocked { .. }) {
            families.entry(&candidate.family_id).or_default().push(candidate);
        }
    }
    families
        .into_iter()
        .map(|(family, members)| {
            let blocker = match &members[0].disposition {
                fnv_candidates::FnvFo3CandidateDisposition::Blocked { reasons } => reasons.first().map(ToString::to_string).unwrap_or_default(),
                _ => unreachable!("only blocked candidates are grouped"),
            };
            let records = members.iter().map(|m| format!("{} ({})", m.source, m.output_slug)).collect::<Vec<_>>().join(", ");
            format!(
                "creature corpus: blocked family {family}: {} creatures left out of the plugin with their references (no stand-in): {records}; first blocker: {blocker}; see {}",
                members.len(),
                registry.display()
            )
        })
        .collect()
}

fn reserved_blocked_families(preparation: &CreatureLivePreparationRegistry) -> Vec<String> {
    preparation
        .terminals
        .iter()
        .filter(|family| family.disposition != "ready" && !family.member_source_keys.is_empty())
        .map(|family| family.family_id.clone())
        .collect()
}

/// One line per blocked Skyrim family that keeps its translated stand-in, with the first blocker.
fn fallback_family_lines(preparation: &CreatureLivePreparationRegistry, registry: &Path) -> Vec<String> {
    preparation
        .terminals
        .iter()
        .filter(|family| preparation.fallback_families.contains(&family.family_id))
        .map(|family| {
            format!(
                "creature corpus: blocked family {}: {} creatures keep their translated stand-in; first blocker: {}; see {}",
                family.family_id,
                family.member_source_keys.len(),
                family.blockers.first().map_or("none recorded", |blocker| blocker.detail.as_str()),
                registry.display()
            )
        })
        .collect()
}

fn skyrim_ready_family_bundles(
    prepared: &skyrim_live::SkyrimCreatureLivePreparationRegistry,
) -> Result<Vec<LivePreparedFamilyBundle>, PhaseError> {
    prepared
        .families
        .iter()
        .filter_map(|family| {
            let skyrim_live::SkyrimCreatureLivePreparedFamilyDisposition::Ready {
                asset_recipe,
                candidate_recipes,
                closure,
                closure_staged_data_root,
                converted_artifacts,
                ..
            } = &family.disposition
            else {
                return None;
            };
            Some(Ok(LivePreparedFamilyBundle {
                family_id: family.family_id.clone(),
                member_source_keys: family.member_source_keys.clone(),
                asset_recipe: asset_recipe.clone(),
                candidate_recipes: candidate_recipes.clone(),
                closure: closure.clone(),
                closure_staged_data_root: closure_staged_data_root.clone(),
                converted_artifacts: converted_artifacts
                    .iter()
                    .map(|artifact| LivePreparedConvertedArtifact {
                        runtime_path: artifact.runtime_path.clone(),
                        source_path: artifact.source_path.clone(),
                        source_blake3: None,
                    })
                    .collect(),
            }))
        })
        .collect()
}

fn skyrim_live_preparation_registry(
    prepared: &skyrim_live::SkyrimCreatureLivePreparationRegistry,
) -> Result<CreatureLivePreparationRegistry, PhaseError> {
    let terminals = prepared
        .families
        .iter()
        .map(|family| {
            let (disposition, blockers, warnings) = match &family.disposition {
                skyrim_live::SkyrimCreatureLivePreparedFamilyDisposition::Ready {
                    warnings,
                    ..
                } => ("ready".to_string(), Vec::new(), warnings.clone()),
                skyrim_live::SkyrimCreatureLivePreparedFamilyDisposition::Blocked { blockers } => (
                    "blocked".to_string(),
                    blockers
                        .iter()
                        .map(|blocker| CreatureLivePreparationBlocker {
                            code: blocker.code.clone(),
                            detail: blocker.detail.clone(),
                        })
                        .collect(),
                    Vec::new(),
                ),
            };
            Ok(CreatureLiveFamilyTerminal {
                family_id: family.family_id.clone(),
                member_source_keys: family.member_source_keys.clone(),
                disposition,
                blockers,
                warnings: validate_degradation_receipts(warnings, "Skyrim", &family.family_id)?,
            })
        })
        .collect::<Result<Vec<_>, PhaseError>>()?;
    Ok(CreatureLivePreparationRegistry {
        version: 1,
        source_game: "skyrimse".to_string(),
        candidate_count: prepared.accounting.candidates,
        family_count: prepared.accounting.families,
        ready_candidate_count: prepared.accounting.ready_candidates,
        accounted_candidate_count: 0,
        blocked_candidate_count: prepared.accounting.blocked_candidates,
        ready_family_count: prepared.accounting.ready_families,
        accounted_family_count: 0,
        blocked_family_count: prepared.accounting.blocked_families,
        terminals,
        fallback_families: Vec::new(),
    })
}

#[cfg(test)]
fn blocked_live_preparation(
    source_game: &str,
    corpus: &CreatureCorpusPlan,
    code: &str,
    detail: &str,
) -> CreatureLivePreparationRegistry {
    let mut members_by_family = BTreeMap::<String, Vec<String>>::new();
    for planned in &corpus.planned {
        members_by_family
            .entry(planned.rig_family.id.clone())
            .or_default()
            .push(planned.source_key.clone());
    }
    for rejected in &corpus.rejected {
        members_by_family
            .entry(format!("blocked:{}", rejected.source_key))
            .or_default()
            .push(rejected.source_key.clone());
    }
    let mut terminals = Vec::with_capacity(members_by_family.len());
    for (family_id, mut member_source_keys) in members_by_family {
        member_source_keys.sort_by_key(|value| value.to_ascii_lowercase());
        member_source_keys.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
        terminals.push(CreatureLiveFamilyTerminal {
            family_id,
            member_source_keys,
            disposition: "blocked".to_string(),
            blockers: vec![CreatureLivePreparationBlocker {
                code: code.to_string(),
                detail: detail.to_string(),
            }],
            warnings: Vec::new(),
        });
    }
    let candidate_count = corpus.planned.len() + corpus.rejected.len();
    CreatureLivePreparationRegistry {
        version: 1,
        source_game: source_game.to_string(),
        candidate_count,
        family_count: terminals.len(),
        ready_candidate_count: 0,
        accounted_candidate_count: 0,
        blocked_candidate_count: candidate_count,
        ready_family_count: 0,
        accounted_family_count: 0,
        blocked_family_count: terminals.len(),
        terminals,
        fallback_families: Vec::new(),
    }
}

fn reset_live_preparation_work_root(path: &Path) -> Result<(), PhaseError> {
    if source_vfs::exists(&path) {
        fs::remove_dir_all(path).map_err(|error| {
            PhaseError::Internal(format!(
                "remove stale live creature preparation root {}: {error}",
                path.display()
            ))
        })?;
    }
    fs::create_dir_all(path).map_err(|error| {
        PhaseError::Internal(format!(
            "create live creature preparation root {}: {error}",
            path.display()
        ))
    })
}

fn cleanup_live_preparation_work_root(path: &Path) -> Result<(), PhaseError> {
    if !source_vfs::exists(&path) {
        return Ok(());
    }
    fs::remove_dir_all(path).map_err(|error| {
        PhaseError::Internal(format!(
            "roll back live creature preparation root {}: {error}",
            path.display()
        ))
    })
}

/// `fs::remove_dir_all` with the files deleted across the run's workers: each delete costs milliseconds on Windows under load,
/// and a previous creature tree holds thousands of files.
fn remove_tree_parallel(root: &Path, workers: Option<usize>) -> std::io::Result<()> {
    let files: Vec<PathBuf> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| !entry.file_type().is_dir())
        .map(walkdir::DirEntry::into_path)
        .collect();
    crate::worker_pool::install(workers, || files.par_iter().try_for_each(fs::remove_file)).map_err(std::io::Error::other)??;
    fs::remove_dir_all(root)
}

fn promote_live_preparation_root(work_root: &Path, final_root: &Path, workers: Option<usize>) -> Result<(), PhaseError> {
    let backup_root = final_root.with_extension("previous");
    if source_vfs::exists(&backup_root) {
        return Err(PhaseError::Internal(format!(
            "live creature preparation backup already exists: {}",
            backup_root.display()
        )));
    }
    let had_previous = source_vfs::exists(&final_root);
    if had_previous {
        fs::rename(final_root, &backup_root).map_err(|error| {
            PhaseError::Internal(format!(
                "stage previous live creature preparation {}: {error}",
                final_root.display()
            ))
        })?;
    }
    if let Err(error) = fs::rename(work_root, final_root) {
        if had_previous {
            let _ = fs::rename(&backup_root, final_root);
        }
        return Err(PhaseError::Internal(format!(
            "publish live creature preparation {}: {error}",
            final_root.display()
        )));
    }
    if had_previous {
        remove_tree_parallel(&backup_root, workers).map_err(|error| {
            PhaseError::Internal(format!(
                "remove replaced live creature preparation {}: {error}",
                backup_root.display()
            ))
        })?;
    }
    Ok(())
}

fn recipe_source_root_key(recipe: &crate::source_rig::SourceRigExecutableRecipe) -> Option<String> {
    recipe.bridge_receipt.as_ref().and_then(|receipt| receipt.source_root_identity.as_ref())
        .filter(|root| root.stable_key() != recipe.projection.source_primary_identity.stable_key())
        .map(SourceCreatureIdentity::stable_key)
}

fn materialize_live_family_jobs(
    corpus: &CreatureCorpusPlan,
    prepared: &[LivePreparedFamilyBundle],
    mod_root: &Path,
    work_root: &Path,
    final_root: &Path,
) -> Result<Vec<CreatureCorpusJob>, PhaseError> {
    let output_slugs = corpus_output_slugs(corpus);
    // Each family writes only its own `recipes/<family>` directory; the sort makes the order the pool's own.
    let mut jobs = prepared
        .par_iter()
        .map(|family| materialize_live_family_job(&output_slugs, family, mod_root, work_root, final_root))
        .collect::<Result<Vec<_>, PhaseError>>()?;
    sort_jobs_deterministically(&mut jobs);
    if jobs.len() != prepared.len() {
        return Err(PhaseError::Internal(format!(
            "materialized {} Skyrim family jobs for {} ready families",
            jobs.len(),
            prepared.len()
        )));
    }
    Ok(jobs)
}

fn corpus_output_slugs(corpus: &CreatureCorpusPlan) -> BTreeMap<String, String> {
    corpus
        .planned
        .iter()
        .map(|candidate| {
            (
                candidate.source_key.to_ascii_lowercase(),
                candidate.output_slug.clone(),
            )
        })
        .chain(corpus.rejected.iter().map(|candidate| {
            (
                candidate.source_key.to_ascii_lowercase(),
                candidate.output_slug.clone(),
            )
        }))
        .collect()
}

fn materialize_live_family_job(
    output_slugs: &BTreeMap<String, String>,
    family: &LivePreparedFamilyBundle,
    mod_root: &Path,
    work_root: &Path,
    final_root: &Path,
) -> Result<CreatureCorpusJob, PhaseError> {
    {
        let asset_recipe = &family.asset_recipe;
        let candidate_recipes = &family.candidate_recipes;
        let closure = &family.closure;
        let closure_staged_data_root = &family.closure_staged_data_root;
        let converted_artifacts = &family.converted_artifacts;
        let family_dir_name = stable_family_dir(&family.family_id);
        let work_family_dir = work_root.join("recipes").join(&family_dir_name);
        fs::create_dir_all(&work_family_dir).map_err(file_error(&work_family_dir))?;
        let final_family_dir = final_root.join("recipes").join(&family_dir_name);

        let asset_recipe_path = work_family_dir.join("asset_recipe.json");
        let asset_recipe_hash = write_canonical_recipe(&asset_recipe_path, asset_recipe)?;
        let asset_recipe_final = final_family_dir.join("asset_recipe.json");
        let mut planned_candidates = Vec::with_capacity(candidate_recipes.len());
        let mut candidate_source_keys = Vec::with_capacity(candidate_recipes.len());
        for recipe in candidate_recipes {
            let source_key = recipe.projection.source_primary_identity.stable_key();
            let filename = format!(
                "candidate-{}.json",
                &blake3::hash(source_key.as_bytes()).to_hex().to_string()[..16]
            );
            let recipe_blake3 = write_canonical_recipe(&work_family_dir.join(&filename), recipe)?;
            planned_candidates.push(PlannedCandidateRecipe {
                source_root_key: recipe_source_root_key(recipe),
                source_key: source_key.clone(),
                recipe_source_root: ArtifactSourceRoot::Mod,
                recipe_path: mod_relative_path(mod_root, &final_family_dir.join(&filename))?,
                recipe_blake3,
            });
            candidate_source_keys.push(source_key);
        }
        planned_candidates.sort_by(|left, right| {
            left.source_key
                .to_ascii_lowercase()
                .cmp(&right.source_key.to_ascii_lowercase())
        });
        candidate_source_keys.sort_by_key(|value| value.to_ascii_lowercase());
        candidate_source_keys.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
        let mut member_source_keys = family.member_source_keys.clone();
        member_source_keys.sort_by_key(|value| value.to_ascii_lowercase());
        member_source_keys.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
        if member_source_keys != candidate_source_keys {
            return Err(PhaseError::Internal(format!(
                "live Skyrim family {} candidate recipes do not exactly cover its member registry",
                family.family_id
            )));
        }

        let closure_path = work_family_dir.join("creature_closure.json");
        let closure_json = closure
            .canonical_json()
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        fs::write(&closure_path, closure_json).map_err(file_error(&closure_path))?;
        let closure_final = final_family_dir.join("creature_closure.json");

        let final_closure_root = relocate_live_path(
            closure_staged_data_root,
            work_root,
            final_root,
            "closure staged-data root",
        )?;
        let mut planned_artifacts = converted_artifacts
            .iter()
            .map(|artifact| {
                let final_source = relocate_live_path(
                    &artifact.source_path,
                    work_root,
                    final_root,
                    "converted artifact",
                )?;
                let source_blake3 = match &artifact.source_blake3 {
                    Some(hash) => hash.clone(),
                    None => hash_live_artifact(&artifact.source_path)?,
                };
                Ok(PlannedConvertedArtifact {
                    runtime_path: artifact.runtime_path.clone(),
                    source_root: ArtifactSourceRoot::Mod,
                    source_path: mod_relative_path(mod_root, &final_source)?,
                    source_blake3,
                })
            })
            .collect::<Result<Vec<_>, PhaseError>>()?;
        planned_artifacts.sort_by_key(|artifact| artifact.runtime_path.to_ascii_lowercase());
        let source_key = asset_recipe.projection.source_primary_identity.stable_key();
        let output_slug = output_slugs
            .get(&recipe_source_root_key(asset_recipe).unwrap_or_else(|| source_key.clone()).to_ascii_lowercase())
            .cloned()
            .ok_or_else(|| {
                PhaseError::Internal(format!(
                    "live Skyrim asset recipe source {source_key} is absent from the corpus"
                ))
            })?;
        let publish_root = family_publish_root(asset_recipe);
        let executable_recipe = PlannedExecutableRecipe {
            source_key: source_key.clone(),
            family_id: family.family_id.clone(),
            publish_root: publish_root.clone(),
            recipe_source_root: ArtifactSourceRoot::Mod,
            recipe_path: mod_relative_path(mod_root, &asset_recipe_final)?,
            recipe_blake3: asset_recipe_hash,
            creature_closure_receipt_source_root: ArtifactSourceRoot::Mod,
            creature_closure_receipt_path: mod_relative_path(mod_root, &closure_final)?,
            creature_closure_receipt_blake3: closure.receipt_hash.clone(),
            creature_closure_staged_data_source_root: ArtifactSourceRoot::Mod,
            creature_closure_staged_data_root: mod_relative_path(mod_root, &final_closure_root)?,
            converted_artifacts: planned_artifacts,
        };
        let mut job = CreatureCorpusJob {
            job_id: stable_job_id(&source_key, &family.family_id, &output_slug),
            source_key,
            output_slug,
            family_id: family.family_id.clone(),
            adapter: CreatureAdapterProfile::EvidenceBoundRecipe,
            unsupported_capability: None,
            publish_root,
            graph_paths: Vec::new(),
            artifacts: Vec::new(),
            executable_recipe: Some(executable_recipe),
            member_source_keys,
            candidate_recipes: planned_candidates,
            family_bundle_blake3: None,
            preflight_issues: Vec::new(),
        };
        job.family_bundle_blake3 = Some(stable_family_bundle_hash(&job));
        Ok(job)
    }
}

fn hash_live_artifact(path: &Path) -> Result<String, PhaseError> {
    let bytes = source_vfs::read(path).map_err(|error| {
        PhaseError::Internal(format!("read live converted artifact {}: {error}", path.display()))
    })?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

fn write_canonical_recipe(
    path: &Path,
    recipe: &crate::source_rig::SourceRigExecutableRecipe,
) -> Result<String, PhaseError> {
    let json = recipe
        .canonical_json()
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    fs::write(path, json.as_bytes()).map_err(file_error(path))?;
    Ok(blake3::hash(json.as_bytes()).to_hex().to_string())
}

fn relocate_live_path(
    path: &Path,
    work_root: &Path,
    final_root: &Path,
    label: &str,
) -> Result<PathBuf, PhaseError> {
    let relative = path.strip_prefix(work_root).map_err(|_| {
        PhaseError::Internal(format!(
            "live {label} {} is outside private staging root {}",
            path.display(),
            work_root.display()
        ))
    })?;
    Ok(final_root.join(relative))
}

fn mod_relative_path(mod_root: &Path, path: &Path) -> Result<String, PhaseError> {
    let relative = path.strip_prefix(mod_root).map_err(|_| {
        PhaseError::Internal(format!(
            "live creature path {} is outside mod root {}",
            path.display(),
            mod_root.display()
        ))
    })?;
    canonical_relative(&path_display(relative), "live creature generated path")
}

/// One coarse step of `discover_creature_corpus`, whose steps each run for minutes on a full legacy game.
fn report_discovery_step(ctx: &PhaseCtx<'_>, step: u32, label: &str) {
    const STEPS: u32 = 5;
    let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Progress {
        phase: "discover_creature_corpus",
        current: step,
        total: STEPS,
        item: Some(label.to_string()),
    });
}

fn discover_legacy_live_corpus(
    ctx: &mut PhaseCtx<'_>,
    debug_dir: &str,
) -> Result<LiveCorpusDiscovery, PhaseError> {
    let mut steps = Steps::new("discover_creature_corpus");
    report_discovery_step(ctx, 0, "loading creature source records");
    ctx.run.validate_creature_dependency_publication().map_err(|error| PhaseError::Internal(error.to_string()))?;
    if matches!(ctx.run.source, Game::Fnv | Game::Fo3 | Game::Oblivion) {
        ctx.run.write_fnv_creature_script_publication(ctx.mod_path, &ctx.mod_path.join(path_from_canonical(debug_dir)).join("fnv_scripts.json")).map_err(|error| PhaseError::Internal(error.to_string()))?;
    }
    steps.lap("script_publication");
    let source = load_legacy_source_records(ctx)?;
    let raw_sources = source.raw_sources();
    let sources = source.sources();
    let retargeted_sources = source.retargeted_sources();
    let source_data_root = legacy_source_data_root(ctx);
    steps.lap("load_sources");
    report_discovery_step(ctx, 1, "building the creature catalog");
    let (corpus, native_catalog) =
        discover_legacy_corpus(ctx, &source, &raw_sources, &sources, &source_data_root)?;
    steps.lap("catalog");
    let dependency = fnv_build::build_creature_dependency_registry(
        &source.world,
        &raw_sources,
        &source.load_orders(),
        &excluded_signatures(ctx),
    )
    .map_err(|error| PhaseError::Internal(error.to_string()))?;
    steps.lap("dependency_registry");
    let target_data_root = ctx
        .target_data_dir
        .or(ctx.target_extracted_dir)
        .ok_or_else(|| {
            PhaseError::Internal(
                "live FNV/FO3 ancillary NPC appearance requires an immutable FO4 Data root"
                    .to_string(),
            )
        })?;
    validate_ancillary_npc_appearance(ctx, &source, &dependency)?;
    let destinations = fnv_run::destinations(&dependency);
    report_discovery_step(ctx, 2, "building creature recipe evidence");
    // The evidence depends only on the source plugin, the data root and this registry, so the one planning built is reused when the registries match.
    let actor_action_evidence = match ctx.run.legacy.creature_recipe_evidence.take() {
        Some((planned, evidence)) if planned == dependency => evidence,
        _ => live_recipe_evidence(ctx, &source, &dependency, &source_data_root).map_err(|error| {
            PhaseError::Internal(format!("build live FNV/FO3 Actor Action reservation evidence: {error}"))
        })?,
    };
    steps.lap("evidence");
    let output_dir = ctx.mod_path.join(path_from_canonical(debug_dir));
    write_json(
        &output_dir.join(LIVE_RECIPE_DIAGNOSTICS_FILE),
        &FnvFo3LiveRecipeDiagnostics {
            motion_families: &actor_action_evidence.motion_families,
            motion_sets: &actor_action_evidence.motion_sets,
            movement_issues: &actor_action_evidence.movement_issues,
            graph_contracts: &actor_action_evidence.graph_contracts,
            recipe_registry: &actor_action_evidence.recipe_registry,
        },
    )?;
    let actor_action_requests = fnv_live::fnv_fo3_actor_action_reservation_requests(
        &actor_action_evidence,
        &dependency,
        "B21_",
    )
    .map_err(|error| {
        PhaseError::Internal(format!(
            "enumerate live FNV/FO3 creature Actor Action reservations: {error}"
        ))
    })?;
    ctx.run
        .reserve_creature_actor_action_records(actor_action_requests)
        .map_err(|error| {
            PhaseError::Internal(format!(
                "reserve live FNV/FO3 creature Actor Action records: {error}"
            ))
        })?;
    steps.lap("reserve_actor_actions");
    let mapper_state = ctx.run.mapper_state.as_ref().ok_or_else(|| {
        PhaseError::Internal(
            "live FNV/FO3 creature preparation requires initialized mapper state".to_string(),
        )
    })?;
    let retargeted_records = retargeted_records(ctx.run, &dependency)?;
    let work_root = output_dir.join(LIVE_PREPARED_WORK_DIR);
    reset_live_preparation_work_root(&work_root)?;
    report_discovery_step(ctx, 3, "preparing creature families");
    let mut prepare_laps = Vec::new();
    // Same input as `actor_action_evidence`, so the preparations reuse it instead of re-parsing every creature KF.
    let prepared = match fnv_live::build_live_fnv_fo3_candidate_preparations_with_evidence(
        fnv_live::FnvFo3LivePreparationBuildInput {
            world: &source.world,
            raw_records: &raw_sources,
            winning_records: &sources,
            retargeted_sources: &retargeted_sources,
            dependency_registry: &dependency,
            source_data_root: &source_data_root,
            mod_data_roots: &ctx.run.config.user_mod_asset_roots,
            target_data_root,
            private_staging_root: &work_root,
            mapper_state,
            compiled_script: &|source, target| ctx.run.compiled_fnv_creature_script_attachment(source, target).map_err(ConversionError::external),
            actor_action_reservations: ctx.run.creature_actor_action_reservations(),
            destinations: &destinations,
            editor_id_prefix: "B21_",
            converted_masters: &ctx.run.config.converted_masters,
            retargeted_records: &retargeted_records,
        },
        &actor_action_evidence,
        &ctx.run.interner,
        &mut prepare_laps,
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            cleanup_live_preparation_work_root(&work_root)?;
            return Err(PhaseError::Internal(format!(
                "build live FNV/FO3 creature candidates: {error}"
            )));
        }
    };
    if let Some(state) = ctx.run.mapper_state.as_mut() {
        state.absorb_converter_ids(&prepared.converter_ids).map_err(|error| PhaseError::Internal(format!("live FNV/FO3 creature converter ids: {error}")))?;
    }
    steps.lap("prepare_families");
    for (step, seconds) in prepare_laps {
        steps.rows.push((steps.parent, format!("{}.prepare_families.{step}", steps.parent), seconds));
    }
    let preparation = fnv_live_preparation_registry(&prepared)?;
    // An unprepared creature's NPC is never written: `execute_creature_corpus` nulls references to it.
    for candidate in prepared.candidates.iter().filter(|candidate| !matches!(candidate.disposition, fnv_candidates::FnvFo3CandidateDisposition::Ready { .. })) {
        let source = FormKey { local: candidate.source.local, plugin: ctx.run.interner.intern(&candidate.source.plugin) };
        match ctx.run.legacy.creature_primary_npc_reservations.iter().find(|reservation| reservation.source == source) {
            Some(reservation) => {
                ctx.run.legacy.fnv_skipped_targets.push(reservation.target);
                if matches!(candidate.disposition, fnv_candidates::FnvFo3CandidateDisposition::Blocked { .. }) {
                    ctx.run.legacy.fnv_blocked_creature_targets.push(reservation.target);
                }
            }
            None if ctx.run.source == Game::Oblivion => {
                return Err(PhaseError::Internal(format!("Unprepared Oblivion creature {} has no reservation", candidate.source)));
            }
            None => {}
        }
    }
    for line in blocked_creature_family_lines(&prepared, &output_dir.join(LIVE_PREPARATION_REGISTRY_FILE)) {
        let _ = ctx.run.event_tx.try_send(super::PhaseEvent::Log { phase: "discover_creature_corpus", level: super::LogLevel::Error, message: line });
    }
    if preparation.ready_candidate_count == 0 {
        cleanup_live_preparation_work_root(&work_root)?;
        steps.finish(ctx.run);
        return Ok(LiveCorpusDiscovery {
            corpus,
            native_catalog,
            jobs: Vec::new(),
            preparation,
        });
    }
    let final_root = output_dir.join(LIVE_PREPARED_DIR);
    report_discovery_step(ctx, 4, "materializing creature families");
    let families = fnv_ready_family_candidates(prepared);
    let jobs = match materialize_fnv_family_jobs(&corpus, families, ctx.mod_path, &work_root, &final_root) {
        Ok(jobs) => jobs,
        Err(error) => {
            cleanup_live_preparation_work_root(&work_root)?;
            return Err(error);
        }
    };
    steps.lap("materialize");
    if let Err(error) = promote_live_preparation_root(&work_root, &final_root, ctx.run.config.conversion_workers) {
        cleanup_live_preparation_work_root(&work_root)?;
        return Err(error);
    }
    steps.lap("promote");
    steps.finish(ctx.run);
    Ok(LiveCorpusDiscovery {
        corpus,
        native_catalog,
        jobs,
        preparation,
    })
}

fn legacy_source_data_root(ctx: &PhaseCtx<'_>) -> PathBuf {
    legacy_namespaced_source_data_root(ctx.source_extracted_dir, ctx.run.source)
}

/// The root the creature catalog resolves `<root>/<game alias>/Meshes` against (`game_data_root`): the run's primary extracted dir, or its parent when that parent
/// holds the run's game namespace (`fnv/`, `fo3/`). A plain game data dir works as is.
fn legacy_namespaced_source_data_root(source_root: &Path, game: Game) -> PathBuf {
    let aliases: &[&str] = match game {
        Game::Fnv => &["fnv", "falloutnv"],
        Game::Fo3 => &["fo3", "fallout3"],
        _ => return source_root.to_path_buf(),
    };
    let has_namespace = |root: &Path| aliases.iter().any(|name| source_vfs::is_dir(&root.join(name)));
    if !has_namespace(source_root)
        && let Some(parent) = source_root.parent()
        && has_namespace(parent)
    {
        return parent.to_path_buf();
    }
    source_root.to_path_buf()
}

fn fnv_live_preparation_registry(
    prepared: &fnv_candidates::FnvFo3PreparationRegistry,
) -> Result<CreatureLivePreparationRegistry, PhaseError> {
    let mut terminals_by_family = BTreeMap::<String, CreatureLiveFamilyTerminal>::new();
    for candidate in &prepared.candidates {
        let source_key = legacy_candidate_source_key(candidate);
        let terminal = terminals_by_family
            .entry(candidate.family_id.clone())
            .or_insert_with(|| CreatureLiveFamilyTerminal {
                family_id: candidate.family_id.clone(),
                member_source_keys: Vec::new(),
                disposition: "ready".to_string(),
                blockers: Vec::new(),
                warnings: Vec::new(),
            });
        terminal.member_source_keys.push(source_key.clone());
        terminal.warnings.extend(
            candidate
                .dependency_records
                .iter()
                .flat_map(|record| record.degradations.iter().cloned()),
        );
        match &candidate.disposition {
            fnv_candidates::FnvFo3CandidateDisposition::Ready { bridge_degradations, .. } => {
                terminal.warnings.extend(bridge_degradations.iter().cloned());
            }
            fnv_candidates::FnvFo3CandidateDisposition::Accounted { reason } => {
                terminal.disposition = "accounted".to_string();
                terminal.blockers.push(CreatureLivePreparationBlocker {
                    code: "not_applicable_to_asset_synthesis".to_string(),
                    detail: format!("{}: {reason}", candidate.source),
                });
            }
            fnv_candidates::FnvFo3CandidateDisposition::Blocked { reasons } => {
                terminal.disposition = "blocked".to_string();
                terminal.blockers.extend(reasons.iter().map(|reason| {
                    CreatureLivePreparationBlocker {
                        code: fnv_live_blocker_code(reason),
                        detail: format!("{}: {reason:?}", candidate.source),
                    }
                }));
            }
        }
    }
    for candidate in &prepared.candidates {
        if let fnv_candidates::FnvFo3CandidateDisposition::Ready { additional_branches, .. } = &candidate.disposition {
            for branch in additional_branches {
                let terminal = terminals_by_family.entry(branch.family_id.clone()).or_insert_with(|| CreatureLiveFamilyTerminal {
                    family_id: branch.family_id.clone(), member_source_keys: Vec::new(),
                    disposition: "ready".into(), blockers: Vec::new(), warnings: Vec::new(),
                });
                terminal.member_source_keys.push(legacy_candidate_source_key(candidate));
                terminal.warnings.extend(candidate.dependency_records.iter()
                    .flat_map(|record| record.degradations.iter().cloned()));
            }
        }
    }
    let mut terminals = terminals_by_family.into_values().collect::<Vec<_>>();
    for terminal in &mut terminals {
        terminal
            .member_source_keys
            .sort_by_key(|value| value.to_ascii_lowercase());
        terminal
            .member_source_keys
            .dedup_by(|left, right| left.eq_ignore_ascii_case(right));
        terminal.blockers.sort();
        terminal.blockers.dedup();
        terminal.warnings = validate_degradation_receipts(
            std::mem::take(&mut terminal.warnings),
            "FNV/FO3",
            &terminal.family_id,
        )?;
    }
    let ready_family_count = terminals
        .iter()
        .filter(|terminal| terminal.disposition == "ready")
        .count();
    let accounted_family_count = terminals
        .iter()
        .filter(|terminal| terminal.disposition == "accounted")
        .count();
    let blocked_family_count = terminals
        .iter()
        .filter(|terminal| terminal.disposition == "blocked")
        .count();
    Ok(CreatureLivePreparationRegistry {
        version: 2,
        source_game: {
            let all = |game| prepared.candidates.iter().all(|candidate| candidate.provenance.game == game);
            if all(fnv_catalog::LegacyCreatureGame::Oblivion) { "oblivion" } else if all(fnv_catalog::LegacyCreatureGame::Fo3) { "fo3" } else { "fnv" }
        }
        .to_string(),
        candidate_count: prepared.candidate_count,
        family_count: terminals.len(),
        ready_candidate_count: prepared.ready_count,
        accounted_candidate_count: prepared.accounted_count,
        blocked_candidate_count: prepared.blocked_count,
        ready_family_count,
        accounted_family_count,
        blocked_family_count,
        terminals,
        fallback_families: Vec::new(),
    })
}

fn validate_degradation_receipts(
    mut warnings: Vec<crate::source_rig::CreatureDegradationReceipt>,
    source_label: &str,
    family_id: &str,
) -> Result<Vec<crate::source_rig::CreatureDegradationReceipt>, PhaseError> {
    for warning in &mut warnings {
        warning.canonicalize();
        warning.validate().map_err(|error| {
            PhaseError::Internal(format!(
                "invalid {source_label} creature degradation receipt in family {family_id:?}: {error}"
            ))
        })?;
    }
    warnings.sort();
    warnings.dedup();
    Ok(warnings)
}

fn legacy_candidate_source_key(candidate: &fnv_candidates::FnvFo3CandidatePreparation) -> String {
    SourceCreatureIdentity {
        namespace: match candidate.provenance.game {
            fnv_catalog::LegacyCreatureGame::Fnv => "fnv".to_string(),
            fnv_catalog::LegacyCreatureGame::Fo3 => "fo3".to_string(),
            fnv_catalog::LegacyCreatureGame::Oblivion => "oblivion".to_string(),
        },
        plugin: candidate.source.plugin.clone(),
        local_form_id: candidate.source.local,
    }
    .stable_key()
}

fn fnv_live_blocker_code(reason: &fnv_candidates::FnvFo3CandidateBlocker) -> String {
    match reason {
        fnv_candidates::FnvFo3CandidateBlocker::Dependency(blocker) => {
            legacy_dependency_blocker_code(blocker)
        }
        fnv_candidates::FnvFo3CandidateBlocker::RecordDisposition { .. } => {
            "record_disposition".to_string()
        }
        fnv_candidates::FnvFo3CandidateBlocker::FamilyDisposition { .. } => {
            "family_disposition".to_string()
        }
        fnv_candidates::FnvFo3CandidateBlocker::MissingCandidatePreparation => {
            "missing_candidate_preparation".to_string()
        }
        fnv_candidates::FnvFo3CandidateBlocker::FamilyPreparation { .. } => {
            "family_preparation".to_string()
        }
        fnv_candidates::FnvFo3CandidateBlocker::MissingPrimaryNpcReservation => {
            "missing_primary_npc_reservation".to_string()
        }
        fnv_candidates::FnvFo3CandidateBlocker::InvalidPrimaryNpcReservation { .. } => {
            "invalid_primary_npc_reservation".to_string()
        }
        fnv_candidates::FnvFo3CandidateBlocker::RecordProjection { .. } => {
            "record_projection".to_string()
        }
        fnv_candidates::FnvFo3CandidateBlocker::AssetPreparation { .. } => {
            "asset_preparation".to_string()
        }
    }
}

struct FnvFamilyCandidate {
    source_key: String,
    recipe: crate::source_rig::SourceRigExecutableRecipe,
    closure: nif_core_native::creature_closure::CreatureClosureReceipt,
    closure_staged_data_root: PathBuf,
    converted_artifacts: Vec<fnv_candidates::FnvFo3ConvertedArtifact>,
}

/// The Ready candidates by family, moved out of the registry (nothing is copied).
fn fnv_ready_family_candidates(
    prepared: fnv_candidates::FnvFo3PreparationRegistry,
) -> BTreeMap<String, Vec<FnvFamilyCandidate>> {
    let mut candidates_by_family = BTreeMap::<String, Vec<FnvFamilyCandidate>>::new();
    for candidate in prepared.candidates {
        let source_key = legacy_candidate_source_key(&candidate);
        let fnv_candidates::FnvFo3CandidateDisposition::Ready {
            additional_branches,
            recipe,
            closure,
            closure_staged_data_root,
            converted_artifacts,
            ..
        } = candidate.disposition
        else {
            continue;
        };
        candidates_by_family.entry(candidate.family_id).or_default().push(FnvFamilyCandidate {
            source_key,
            recipe,
            closure,
            closure_staged_data_root,
            converted_artifacts,
        });
        for branch in additional_branches {
            candidates_by_family.entry(branch.family_id).or_default().push(FnvFamilyCandidate {
                source_key: branch.recipe.projection.source_primary_identity.stable_key(),
                recipe: branch.recipe,
                closure: branch.closure,
                closure_staged_data_root: branch.closure_staged_data_root,
                converted_artifacts: branch.converted_artifacts,
            });
        }
    }
    candidates_by_family
}

fn fnv_family_bundle(
    family_id: String,
    mut candidates: Vec<FnvFamilyCandidate>,
) -> Result<LivePreparedFamilyBundle, PhaseError> {
    candidates.sort_by(|left, right| {
        left.source_key
            .to_ascii_lowercase()
            .cmp(&right.source_key.to_ascii_lowercase())
    });
    let first = candidates.first().ok_or_else(|| {
        PhaseError::Internal(format!(
            "ready FNV/FO3 family {family_id} has no candidates"
        ))
    })?;
    if candidates
        .iter()
        .any(|candidate| candidate.closure != first.closure || candidate.closure_staged_data_root != first.closure_staged_data_root)
    {
        return Err(PhaseError::Internal(format!(
            "ready FNV/FO3 family {family_id} candidates disagree on their shared asset closure"
        )));
    }
    let mut asset_recipe = first.recipe.clone();
    if let Some(runtime_model_closure) =
        merge_runtime_model_closures(candidates.iter().map(|candidate| &candidate.recipe))?
    {
        asset_recipe = asset_recipe
            .with_runtime_model_closure(runtime_model_closure)
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
    }
    let converted_artifacts = merge_live_converted_artifacts(
        candidates.iter().flat_map(|candidate| candidate.converted_artifacts.iter()),
    )?;
    let member_source_keys = candidates.iter().map(|candidate| candidate.source_key.clone()).collect();
    let mut candidates = candidates.into_iter();
    let first = candidates.next().expect("checked non-empty above");
    Ok(LivePreparedFamilyBundle {
        family_id,
        member_source_keys,
        asset_recipe,
        closure: first.closure,
        closure_staged_data_root: first.closure_staged_data_root,
        candidate_recipes: std::iter::once(first.recipe).chain(candidates.map(|candidate| candidate.recipe)).collect(),
        converted_artifacts: converted_artifacts
            .into_iter()
            .map(|(artifact, hash)| LivePreparedConvertedArtifact {
                runtime_path: artifact.runtime_path.clone(),
                source_path: artifact.source_path.clone(),
                source_blake3: Some(hash),
            })
            .collect(),
    })
}

/// Bundles and materializes each Ready family on the pool and drops its recipes as soon as its job is written,
/// so the corpus is never held twice. Jobs come out in `materialize_live_family_jobs`' order.
fn materialize_fnv_family_jobs(
    corpus: &CreatureCorpusPlan,
    families: BTreeMap<String, Vec<FnvFamilyCandidate>>,
    mod_root: &Path,
    work_root: &Path,
    final_root: &Path,
) -> Result<Vec<CreatureCorpusJob>, PhaseError> {
    let output_slugs = corpus_output_slugs(corpus);
    let mut jobs = families
        .into_iter()
        .collect::<Vec<_>>()
        .into_par_iter()
        .map(|(family_id, candidates)| {
            let bundle = fnv_family_bundle(family_id, candidates)?;
            materialize_live_family_job(&output_slugs, &bundle, mod_root, work_root, final_root)
        })
        .collect::<Result<Vec<_>, PhaseError>>()?;
    sort_jobs_deterministically(&mut jobs);
    Ok(jobs)
}

fn merge_runtime_model_closures<'a>(
    recipes: impl Iterator<Item = &'a crate::source_rig::SourceRigExecutableRecipe>,
) -> Result<Option<crate::source_rig::SourceRigRuntimeModelClosureReceipt>, PhaseError> {
    let mut rows = BTreeMap::new();
    for receipt in recipes.filter_map(|recipe| recipe.runtime_model_closure.as_ref()) {
        receipt
            .validate_structure()
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        for row in &receipt.rows {
            match rows.get(&row.key) {
                Some(existing) if existing != row => {
                    return Err(PhaseError::Internal(format!(
                        "runtime-model row {:?} has conflicting family receipts",
                        row.key
                    )));
                }
                Some(_) => {}
                None => {
                    rows.insert(row.key.clone(), row.clone());
                }
            }
        }
    }
    if rows.is_empty() {
        return Ok(None);
    }
    let receipt = crate::source_rig::SourceRigRuntimeModelClosureReceipt {
        version: crate::source_rig::SOURCE_RIG_RUNTIME_MODEL_CLOSURE_VERSION,
        rows: rows.into_values().collect(),
    };
    receipt
        .validate_structure()
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    Ok(Some(receipt))
}

fn merge_live_converted_artifacts<'a>(
    artifacts: impl Iterator<Item = &'a fnv_candidates::FnvFo3ConvertedArtifact>,
) -> Result<Vec<(fnv_candidates::FnvFo3ConvertedArtifact, String)>, PhaseError> {
    let mut merged = BTreeMap::<String, (fnv_candidates::FnvFo3ConvertedArtifact, String)>::new();
    // Every candidate of a family lists the same staged files; read each path once.
    let mut hashes = HashMap::<&Path, String>::new();
    for artifact in artifacts {
        let hash = match hashes.get(artifact.source_path.as_path()) {
            Some(hash) => hash.clone(),
            None => {
                let hash = hash_live_artifact(&artifact.source_path)?;
                hashes.insert(&artifact.source_path, hash.clone());
                hash
            }
        };
        let key = artifact.runtime_path.to_ascii_lowercase();
        match merged.get(&key) {
            Some((_, existing_hash)) if existing_hash != &hash => {
                return Err(PhaseError::Internal(format!(
                    "converted runtime path {:?} has conflicting family bytes",
                    artifact.runtime_path
                )));
            }
            Some(_) => {}
            None => {
                merged.insert(key, (artifact.clone(), hash));
            }
        }
    }
    Ok(merged.into_values().collect())
}

fn discover_legacy_corpus(
    ctx: &PhaseCtx<'_>,
    source: &LegacySourceRecords,
    raw_sources: &[fnv_catalog::LegacyRecordSource<'_>],
    sources: &[fnv_legacy::LegacyRecordSource<'_>],
    mesh_root: &Path,
) -> Result<(CreatureCorpusPlan, NativeCatalogBridgeRegistry), PhaseError> {
    let native = fnv_catalog::build_creature_corpus_plan(
        &source.world,
        raw_sources,
        fnv_catalog::CreatureCatalogOptions {
            mesh_root: Some(mesh_root),
            mod_data_roots: &ctx.run.config.user_mod_asset_roots,
        },
    )
    .map_err(|error| PhaseError::Internal(error.to_string()))?;

    if native.records.len() != native.accounting.winning_creatures
        || native.accounting.dispositions != native.accounting.winning_creatures
    {
        return Err(PhaseError::Internal(
            "FNV/FO3 creature catalog accounting drifted".to_string(),
        ));
    }
    let mut adapters = LegacyBridgeAdapters::from_live_assets(&native, mesh_root);
    apply_legacy_race_data_adapter(
        &native,
        fnv_catalog::MeshRoots { base: mesh_root, mods: &ctx.run.config.user_mod_asset_roots },
        sources,
        &source.records,
        &ctx.run.interner,
        &mut adapters,
    )?;
    let (motion_sets, motion_bridge) = build_legacy_motion_bridge(&adapters)?;
    if motion_bridge.family_count != native.rig_families.len() {
        return Err(PhaseError::Internal(format!(
            "FNV/FO3 motion bridge produced {} families for {} rig families",
            motion_bridge.family_count,
            native.rig_families.len()
        )));
    }
    let motion_by_family = motion_bridge
        .entries
        .iter()
        .map(|entry| (entry.family_id.clone(), entry))
        .collect::<BTreeMap<_, _>>();
    let records_by_key = native
        .records
        .iter()
        .map(|record| (record.source.clone(), record))
        .collect::<BTreeMap<_, _>>();
    let native_families = native
        .rig_families
        .iter()
        .map(|family| (family.key.clone(), family))
        .collect::<BTreeMap<_, _>>();
    let native_bodies = native
        .body_variants
        .iter()
        .map(|body| (body.key.clone(), body))
        .collect::<BTreeMap<_, _>>();
    let rig_families = native
        .rig_families
        .iter()
        .map(|family| RigFamily {
            id: legacy_family_id(&family.key),
            root_node: adapters
                .converted_rig_roots
                .get(&family.key)
                .cloned()
                .unwrap_or_default(),
            race_data: adapters
                .race_data
                .get(&family.key)
                .cloned()
                .map(|target| RaceDataMapping::Mapped { target })
                .unwrap_or_else(missing_race_data),
        })
        .collect::<Vec<_>>();

    let mut candidates = Vec::with_capacity(native.records.len());
    let mut entries = Vec::with_capacity(native.records.len());
    for record in &native.records {
        let namespace = match record.provenance.game {
            fnv_catalog::LegacyCreatureGame::Fnv => "fnv",
            fnv_catalog::LegacyCreatureGame::Fo3 => "fo3",
            fnv_catalog::LegacyCreatureGame::Oblivion => "oblivion",
        };
        let identity = SourceCreatureIdentity {
            namespace: namespace.to_string(),
            plugin: record.source.plugin.clone(),
            local_form_id: record.source.local,
        };
        let (rig_key, body_key, mut reasons) = legacy_visual_contract(record, &records_by_key);
        let family_id = rig_key
            .as_ref()
            .map(legacy_family_id)
            .unwrap_or_else(|| format!("unsupported-{:06x}", record.source.local));
        let body_nif = body_key
            .as_ref()
            .and_then(|body| adapters.converted_body_nifs.get(body))
            .cloned()
            .unwrap_or_default();
        if let Some(rig) = rig_key.as_ref().and_then(|key| native_families.get(key))
            && !matches!(rig.readiness, fnv_catalog::AssetReadiness::Ready)
        {
            reasons.push(upstream_rejection(
                "fnv_fo3_creature_catalog",
                &rig.readiness,
            ));
        }
        if let Some(body) = body_key.as_ref().and_then(|key| native_bodies.get(key))
            && !matches!(body.readiness, fnv_catalog::BodyReadiness::Ready)
        {
            reasons.push(upstream_rejection(
                "fnv_fo3_creature_catalog",
                &body.readiness,
            ));
        }
        if let Some(rig_key) = &rig_key {
            if !adapters.converted_rig_roots.contains_key(rig_key) {
                reasons.push(contract_rejection(
                    "source_rig_conversion_unavailable",
                    format!("no converted source-owned rig closure for {family_id}"),
                ));
            }
            if !adapters.race_data.contains_key(rig_key) {
                reasons.push(
                    adapters
                        .race_data_rejections
                        .get(rig_key)
                        .cloned()
                        .unwrap_or_else(|| {
                            contract_rejection(
                                "source_owned_race_data_unavailable",
                                format!("no source-owned FO4 RACE.DATA derivation for {family_id}"),
                            )
                        }),
                );
            }
            if !adapters.behavior_ready.contains(rig_key) {
                reasons.push(contract_rejection(
                    "source_rig_behavior_unavailable",
                    format!("no packed source-rig behavior closure for {family_id}"),
                ));
            }
            if let Some(motion) = motion_by_family.get(&family_id)
                && !motion.motion_set_emitted
            {
                reasons.push(motion_contract_rejection(motion));
            }
        }
        if body_key
            .as_ref()
            .is_none_or(|body| !adapters.converted_body_nifs.contains_key(body))
        {
            reasons.push(contract_rejection(
                "source_body_conversion_unavailable",
                format!("no converted source-owned body NIF for {family_id}"),
            ));
        }
        let atomic_record = adapters.atomic_records.get(&record.source);
        if atomic_record.is_none() {
            reasons.push(contract_rejection(
                "atomic_record_projection_unavailable",
                format!("no atomic FO4 record projection for {}", record.source),
            ));
        }
        let output_slug = source_slug(
            record.editor_id.as_deref(),
            FormKey {
                local: record.source.local,
                plugin: ctx.run.interner.intern(&record.source.plugin),
            },
        );
        candidates.push(CreatureCorpusCandidate {
            source_identity: identity.clone(),
            primary_record_identity: identity.clone(),
            output_slug: output_slug.clone(),
            rig_family: family_id.clone(),
            motion_set: format!("{family_id}-motion"),
            record_variants: vec![RecordVariant {
                source_identity: identity.clone(),
                output_slug: "base".to_string(),
                display_name: atomic_record
                    .map(|projection| projection.display_name.clone())
                    .unwrap_or_default(),
                body_nif,
                level: atomic_record
                    .map(|projection| projection.level)
                    .unwrap_or_default(),
                health: atomic_record
                    .map(|projection| projection.health)
                    .unwrap_or_default(),
                action_points: atomic_record
                    .map(|projection| projection.action_points)
                    .unwrap_or_default(),
                primary: true,
                attack_ids: motion_sets
                    .iter()
                    .find(|motion| motion.id == format!("{family_id}-motion"))
                    .map(|motion| {
                        motion
                            .attacks
                            .iter()
                            .map(|attack| attack.id.clone())
                            .collect()
                    })
                    .unwrap_or_default(),
            }],
            preflight_rejections: reasons.clone(),
        });
        entries.push(NativeBridgeEntry {
            source_key: identity.stable_key(),
            subject: NativeBridgeSubject::CreatureCandidate,
            disposition: if reasons.is_empty() {
                "catalog_ready".to_string()
            } else {
                "catalog_rejected".to_string()
            },
            reason_codes: reasons.iter().map(source_rejection_code).collect(),
        });
    }
    let corpus = CreatureCorpusPlan::build(rig_families, motion_sets, candidates)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    let winner_count = native.accounting.winning_creatures;
    let mut bridge = finalize_bridge("fnv_fo3_creature_catalog", winner_count, &corpus, entries)?;
    bridge.motion = motion_bridge;
    validate_native_bridge(&bridge, &corpus)?;
    Ok((corpus, bridge))
}

fn read_live_records(ctx: &PhaseCtx<'_>, signatures: &[&str]) -> Result<Vec<Record>, PhaseError> {
    read_records_from_handle(
        ctx.run.source_handle_id,
        &ctx.run.schema_source,
        &ctx.run.interner,
        signatures,
    )
}

fn read_records_from_handle(
    handle_id: u64,
    schema: &conv_legacy_model::schema::AuthoringSchema,
    interner: &StringInterner,
    signatures: &[&str],
) -> Result<Vec<Record>, PhaseError> {
    let mut keys = Vec::new();
    for signature in signatures {
        let signature = SigCode::from_str(signature).map_err(|error| PhaseError::Internal(error.to_string()))?;
        keys.extend(
            iter_form_keys_of_sig(handle_id, signature, interner)
                .map_err(|error| PhaseError::Internal(error.to_string()))?,
        );
    }
    sort_form_keys(&mut keys, interner)?;
    keys.dedup();
    let batch = snapshot_records_by_form_keys(handle_id, &keys, interner)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    batch
        .records
        .iter()
        .map(|snapshot| {
            decode_record_from_parsed(
                &snapshot.raw_record,
                &snapshot.form_key,
                schema,
                &batch.masters,
                &batch.plugin_name,
                batch.strings.as_ref(),
                batch.plugin_is_localized,
                interner,
            )
            .map_err(|error| PhaseError::Internal(error.to_string()))
        })
        .collect()
}

/// The ancillary-NPC appearance checks, on the raw appearance functions: the `RACE`s the registry's `NPC_`s name in `RNAM` must be exactly those appearances' races and
/// decode their face assets, and the FO4 `RACE`s they map to must close exactly over `RACE`/`HDPT`/`TXST`/`FLST`. Only pass/fail counts.
fn validate_ancillary_npc_appearance(
    ctx: &mut PhaseCtx<'_>,
    source: &LegacySourceRecords,
    dependency: &fnv_dependencies::FnvFo3CreatureDependencyRegistry,
) -> Result<(), PhaseError> {
    let world = &source.world;
    let game = source.provenance.game;
    let roots = {
        let interner = &ctx.run.interner;
        let name = |key: FormKey| {
            interner
                .resolve(key.plugin)
                .map(str::to_string)
                .ok_or_else(|| PhaseError::Internal(format!("ancillary NPC FormKey {:06X} has an unresolved plugin", key.local)))
        };
        let reservations = ctx
            .run
            .creature_ancillary_npc_reservations()
            .iter()
            .map(|reservation| {
                Ok(npc_appearance::LegacyAncillaryNpcReservation {
                    source: fnv_catalog::StableFormKey { local: reservation.source.local, plugin: name(reservation.source)? },
                    target: crate::source_rig::TargetFormKey::new(reservation.target.local, &name(reservation.target)?),
                })
            })
            .collect::<Result<Vec<_>, PhaseError>>()?;
        let records: npc_appearance::LegacyRecords<'_> =
            source.raw.iter().map(|record| ((game, fnv_catalog::StableFormKey::of(world, record.source)), record)).collect();
        let appearances = npc_appearance::build_legacy_ancillary_npc_appearance_preparations(world, &reservations, &records)
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        let expected = dependency.records.iter().filter(|record| record.signature == "NPC_").count();
        if appearances.len() != expected {
            return Err(PhaseError::Internal(format!(
                "ancillary NPC reservation accounting mismatch: expected={expected} actual={}",
                appearances.len()
            )));
        }
        npc_appearance::build_legacy_ancillary_npc_candidate_requests(dependency).map_err(|error| PhaseError::Internal(error.to_string()))?;
        // A user mod's NPC of a base-game race its converted base lacks has no race to prepare: the registry blocks its creatures, so it drops out of both sides of the accounting.
        let source_races = source
            .raw
            .iter()
            .filter(|record| record.source_sig == *b"RACE")
            .map(|record| fnv_catalog::StableFormKey::of(world, record.source))
            .collect::<BTreeSet<_>>();
        let prepared = appearances
            .iter()
            .filter_map(|preparation| preparation.evidence.as_ref().ok().map(|evidence| (preparation, evidence)))
            .filter(|(_, evidence)| source_races.contains(&evidence.race))
            .collect::<Vec<_>>();
        let races = prepared.iter().map(|(preparation, evidence)| (preparation.game, evidence.race.clone())).collect::<BTreeSet<_>>();
        let npcs = prepared.iter().map(|(preparation, _)| preparation.source.clone()).collect::<BTreeSet<_>>();
        let race_records = ancillary_race_records(world, &source.raw, dependency, &npcs)?;
        let race_sources = race_records
            .iter()
            .map(|record| fnv_catalog::LegacyRecordSource { record, provenance: source.provenance.clone() })
            .collect::<Vec<_>>();
        race_appearance::build_legacy_ancillary_race_face_assets(world, &races, &race_sources).map_err(|error| PhaseError::Internal(error.to_string()))?;
        let mapper_state = ctx.run.mapper_state.as_ref().ok_or_else(|| {
            PhaseError::Internal("ancillary NPC target appearance requires initialized mapper state".to_string())
        })?;
        let mut roots = BTreeSet::new();
        for (_, race) in &races {
            let source_key = FormKey { local: race.local, plugin: interner.intern(&race.plugin) };
            let target = mapper_state.source_to_target.get(&source_key).copied().ok_or_else(|| {
                PhaseError::Internal(format!("ancillary NPC source RACE {race} has no target mapping"))
            })?;
            if target.local == 0 {
                return Err(PhaseError::Internal("ancillary source RACE maps to the null target FormKey".to_string()));
            }
            roots.insert(fnv_catalog::StableFormKey { local: target.local, plugin: name(target)? });
        }
        roots
    };
    // No ancillary NPC with a decodable race: nothing to close over.
    if roots.is_empty() {
        return Ok(());
    }
    super::creature_worlds::with_output_world(ctx.run, &[*b"RACE", *b"HDPT", *b"TXST", *b"FLST"], |out| {
        let records = target_appearance_closure(out, &roots)?;
        race_appearance::validate_legacy_target_appearance_closure(out, &roots, &records).map(drop)
    })
    .map_err(|error| PhaseError::Internal(error.to_string()))
}

fn ancillary_race_records(
    world: &conv_translate::world::World,
    raw: &[conv_translate::driver::Cand],
    dependency: &fnv_dependencies::FnvFo3CreatureDependencyRegistry,
    npcs: &BTreeSet<fnv_catalog::StableFormKey>,
) -> Result<Vec<conv_translate::driver::Cand>, PhaseError> {
    let races = raw
        .iter()
        .filter(|record| record.source_sig == *b"RACE")
        .map(|record| fnv_catalog::StableFormKey::of(world, record.source))
        .collect::<BTreeSet<_>>();
    let mut requested = BTreeSet::new();
    for npc in dependency.records.iter().filter(|record| record.signature == "NPC_" && npcs.contains(&record.source)) {
        for reference in npc.references.iter().filter(|reference| reference.source_locators.iter().any(|value| value == "RNAM[0]")) {
            let signature = match &reference.resolution {
                fnv_dependencies::DependencyReferenceResolution::Followed { signature }
                | fnv_dependencies::DependencyReferenceResolution::OutOfRuntimeScope { signature } => signature,
                // A race a converted master holds (a user mod's NPC of a FNV race): converted there already.
                fnv_dependencies::DependencyReferenceResolution::TargetIntrinsic { .. } => continue,
                resolution => {
                    return Err(PhaseError::Internal(format!(
                        "ancillary NPC {} RNAM target {} has non-record resolution {resolution:?}",
                        npc.source, reference.target
                    )));
                }
            };
            if signature != "RACE" {
                return Err(PhaseError::Internal(format!(
                    "ancillary NPC {} RNAM target {} resolves as {signature}, expected RACE",
                    npc.source, reference.target
                )));
            }
            if !races.contains(&reference.target) {
                return Err(PhaseError::Internal(format!(
                    "ancillary NPC {} RNAM target {} has no winning source provenance",
                    npc.source, reference.target
                )));
            }
            requested.insert(reference.target.clone());
        }
    }
    let decoder = conv_translate::default::Decoder {
        flags: conv_translate::slots::SchemaFlags::of(&world.source_defs),
        relayout: None,
    };
    requested
        .into_iter()
        .map(|key| {
            let index = match world.source.masters.iter().position(|master| master.eq_ignore_ascii_case(&key.plugin)) {
                Some(index) => Some(index as u32),
                None => world.source.name.eq_ignore_ascii_case(&key.plugin).then(|| world.source.own_index()),
            };
            let record = index
                .and_then(|index| world.source.read((index << 24) | key.local))
                .filter(|record| record.sig == *b"RACE")
                .ok_or_else(|| PhaseError::Internal(format!("ancillary RACE {key} was not decoded")))?;
            let decoded = decoder.decode(world, &record);
            Ok(conv_translate::driver::Cand::new(decoded.trec.key, decoded.trec, decoded.kinds))
        })
        .collect()
}

/// The output records of the appearance closure: the mapped `RACE` roots and the `HDPT`/`TXST`/`FLST` they reach through the edges the validator checks.
/// A master's record is renumbered into the target's FormIDs, since the validator reads every FormID in the target's numbering.
fn target_appearance_closure(
    out: &conv_core::world::World<'_>,
    roots: &BTreeSet<fnv_catalog::StableFormKey>,
) -> Result<Vec<conv_core::plugin::Rec>, ConversionError> {
    use conv_core::world::FormKey as OutKey;
    const RACE_EDGES: [[u8; 4]; 7] = [*b"HEAD", *b"FTSM", *b"DFTM", *b"FTSF", *b"DFTF", *b"CNAM", *b"NAM2"];
    const HDPT_EDGES: [[u8; 4]; 3] = [*b"HNAM", *b"TNAM", *b"RNAM"];
    let named = |key: &fnv_catalog::StableFormKey| {
        out.plugin_id(&key.plugin)
            .map(|plugin| OutKey { plugin, local: key.local })
            .ok_or_else(|| ConversionError::InvalidData(format!("mapped ancillary target RACE {key} is unavailable from target record handles")))
    };
    let root_keys = roots.iter().map(named).collect::<Result<HashSet<_>, _>>()?;
    let mut pending = roots.iter().rev().map(named).collect::<Result<Vec<_>, _>>()?;
    let mut visited = HashSet::new();
    let mut records = Vec::new();
    while let Some(key) = pending.pop() {
        if !visited.insert(key) {
            continue;
        }
        let is_root = root_keys.contains(&key);
        let label = || format!("{:06X}:{}", key.local, out.name(key));
        let found = match out.target_raw(key).and_then(|raw| out.target_record(raw)) {
            Some(record) => Some((record, out.target.masters.clone(), out.target.name.clone())),
            None => out
                .masters
                .iter()
                .find(|master| master.name.eq_ignore_ascii_case(out.name(key)))
                .and_then(|master| master.read((master.own_index() << 24) | key.local).map(|record| (record, master.masters.clone(), master.name.clone()))),
        };
        let Some((mut record, file_masters, file_name)) = found else {
            if is_root {
                return Err(ConversionError::InvalidData(format!("mapped ancillary target RACE {} is unavailable from target record handles", label())));
            }
            continue;
        };
        if is_root && record.sig != *b"RACE" {
            return Err(ConversionError::InvalidData(format!("mapped ancillary target RACE {} resolves as {}", label(), String::from_utf8_lossy(&record.sig))));
        }
        if !is_root && !matches!(&record.sig, b"HDPT" | b"TXST" | b"FLST") {
            continue;
        }
        let edges: &[[u8; 4]] = match &record.sig {
            b"RACE" => &RACE_EDGES,
            b"HDPT" => &HDPT_EDGES,
            _ => &[],
        };
        let target_raw = |key: OutKey| out.target_raw(key).ok_or_else(|| ConversionError::InvalidData(format!("ancillary target appearance {:06X}:{} is outside the target's masters", key.local, out.name(key))));
        record.form_id = target_raw(key)?;
        for sub in record.subs.iter_mut().filter(|sub| edges.contains(&sub.sig) && sub.data.len() == 4) {
            let raw = u32::from_le_bytes(sub.data[..4].try_into().unwrap());
            if raw & 0x00FF_FFFF == 0 {
                continue;
            }
            let plugin = file_masters.get((raw >> 24) as usize).unwrap_or(&file_name);
            let reference = OutKey {
                plugin: out.plugin_id(plugin).ok_or_else(|| ConversionError::InvalidData(format!("ancillary target appearance names unknown plugin {plugin}")))?,
                local: raw & 0x00FF_FFFF,
            };
            sub.data = target_raw(reference)?.to_le_bytes().to_vec();
            if !visited.contains(&reference) {
                pending.push(reference);
            }
        }
        records.push(record);
    }
    Ok(records)
}

fn legacy_visual_contract<'a>(
    record: &'a fnv_catalog::RecordVariant,
    records: &'a BTreeMap<fnv_catalog::StableFormKey, &fnv_catalog::RecordVariant>,
) -> (
    Option<fnv_catalog::RigFamilyKey>,
    Option<fnv_catalog::BodyVariantKey>,
    Vec<CreatureRejectionReason>,
) {
    match &record.disposition {
        fnv_catalog::CreatureDisposition::VisualOwner { rig, body } => {
            (Some(rig.clone()), Some(body.clone()), Vec::new())
        }
        fnv_catalog::CreatureDisposition::Proxy {
            terminal_visual_owners,
            readiness,
        } => {
            let mut reasons = Vec::new();
            if !matches!(readiness, fnv_catalog::ProxyReadiness::Ready) {
                reasons.push(upstream_rejection("fnv_fo3_creature_catalog", readiness));
            }
            let visual = terminal_visual_owners
                .first()
                .and_then(|owner| records.get(owner))
                .and_then(|owner| match &owner.disposition {
                    fnv_catalog::CreatureDisposition::VisualOwner { rig, body } => {
                        Some((rig.clone(), body.clone()))
                    }
                    _ => None,
                });
            match visual {
                Some((rig, body)) => (Some(rig), Some(body), reasons),
                None => {
                    reasons.push(CreatureRejectionReason::UpstreamCatalogRejected {
                        catalog: "fnv_fo3_creature_catalog".to_string(),
                        reason_code: "proxy_without_visual_owner".to_string(),
                        detail: format!("{:?}", record.disposition),
                    });
                    (None, None, reasons)
                }
            }
        }
        fnv_catalog::CreatureDisposition::Special { reason } => (
            None,
            None,
            vec![upstream_rejection("fnv_fo3_creature_catalog", reason)],
        ),
    }
}

fn finalize_bridge(
    catalog: &str,
    winner_count: usize,
    corpus: &CreatureCorpusPlan,
    mut entries: Vec<NativeBridgeEntry>,
) -> Result<NativeCatalogBridgeRegistry, PhaseError> {
    for entry in &mut entries {
        entry.reason_codes.sort();
        entry.reason_codes.dedup();
    }
    entries.sort();
    entries.dedup();
    let candidate_count = entries
        .iter()
        .filter(|entry| {
            matches!(
                entry.subject,
                NativeBridgeSubject::RaceCandidate | NativeBridgeSubject::CreatureCandidate
            )
        })
        .count();
    let dependent_count = entries.len() - candidate_count;
    let rejected_dependent_count = entries
        .iter()
        .filter(|entry| {
            matches!(entry.subject, NativeBridgeSubject::RejectedDependent)
                || entry.disposition.starts_with("rejected_")
        })
        .count();
    if candidate_count != winner_count || candidate_count != corpus.candidate_count {
        return Err(PhaseError::Internal(format!(
            "native bridge accounting mismatch: winners={winner_count}, bridge={candidate_count}, corpus={}",
            corpus.candidate_count
        )));
    }
    let entries_blake3 = bridge_entries_hash(&entries)?;
    let registry = NativeCatalogBridgeRegistry {
        catalog: catalog.to_string(),
        winner_count,
        candidate_count,
        dependent_count,
        rejected_dependent_count,
        entries_blake3,
        entries,
        motion: NativeMotionBridgeRegistry::default(),
    };
    validate_native_bridge(&registry, corpus)?;
    Ok(registry)
}

#[cfg(test)]
fn fixture_bridge_registry(
    corpus: &CreatureCorpusPlan,
) -> Result<NativeCatalogBridgeRegistry, PhaseError> {
    let entries = corpus
        .planned
        .iter()
        .map(|entry| (&entry.source_key, "planned"))
        .chain(
            corpus
                .rejected
                .iter()
                .map(|entry| (&entry.source_key, "rejected")),
        )
        .map(|(source_key, disposition)| NativeBridgeEntry {
            source_key: source_key.clone(),
            subject: NativeBridgeSubject::CreatureCandidate,
            disposition: disposition.to_string(),
            reason_codes: Vec::new(),
        })
        .collect();
    finalize_bridge("injected_fixture", corpus.candidate_count, corpus, entries)
}

fn validate_native_bridge(
    bridge: &NativeCatalogBridgeRegistry,
    corpus: &CreatureCorpusPlan,
) -> Result<(), PhaseError> {
    let candidates = bridge
        .entries
        .iter()
        .filter(|entry| {
            matches!(
                entry.subject,
                NativeBridgeSubject::RaceCandidate | NativeBridgeSubject::CreatureCandidate
            )
        })
        .map(|entry| entry.source_key.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let corpus_candidates = corpus
        .planned
        .iter()
        .map(|entry| entry.source_key.to_ascii_lowercase())
        .chain(
            corpus
                .rejected
                .iter()
                .map(|entry| entry.source_key.to_ascii_lowercase()),
        )
        .collect::<BTreeSet<_>>();
    if bridge.winner_count != bridge.candidate_count
        || bridge.candidate_count != corpus.candidate_count
        || candidates != corpus_candidates
    {
        return Err(PhaseError::BadParams(
            "native creature catalog bridge does not cover the source-rig corpus".to_string(),
        ));
    }
    let dependent_count = bridge.entries.len() - bridge.candidate_count;
    if dependent_count != bridge.dependent_count {
        return Err(PhaseError::BadParams(
            "native creature dependent accounting drifted".to_string(),
        ));
    }
    let expected_hash = bridge_entries_hash(&bridge.entries)?;
    if expected_hash != bridge.entries_blake3 {
        return Err(PhaseError::BadParams(
            "native creature catalog hash mismatch".to_string(),
        ));
    }
    validate_motion_bridge(&bridge.motion)?;
    Ok(())
}

fn bridge_entries_hash(entries: &[NativeBridgeEntry]) -> Result<String, PhaseError> {
    let bytes =
        serde_json::to_vec(entries).map_err(|error| PhaseError::Internal(error.to_string()))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

fn validate_motion_bridge(bridge: &NativeMotionBridgeRegistry) -> Result<(), PhaseError> {
    if bridge.family_count != bridge.entries.len()
        || bridge.terminal_family_count != bridge.family_count
        || bridge.referenced_kf_count
            != bridge
                .entries
                .iter()
                .map(|entry| entry.kfs.len())
                .sum::<usize>()
        || bridge.emitted_motion_set_count
            != bridge
                .entries
                .iter()
                .filter(|entry| entry.motion_set_emitted)
                .count()
    {
        return Err(PhaseError::BadParams(
            "native creature motion accounting drifted".to_string(),
        ));
    }
    if bridge
        .entries
        .windows(2)
        .any(|pair| pair[0].family_id >= pair[1].family_id)
    {
        return Err(PhaseError::BadParams(
            "native creature motion families are not uniquely sorted".to_string(),
        ));
    }
    for entry in &bridge.entries {
        if entry.kfs.windows(2).any(|pair| {
            pair[0].source_kf.to_ascii_lowercase() >= pair[1].source_kf.to_ascii_lowercase()
        }) {
            return Err(PhaseError::BadParams(format!(
                "native creature motion KFs are not uniquely sorted for {}",
                entry.family_id
            )));
        }
    }
    let expected_hash = motion_entries_hash(&bridge.entries)?;
    if bridge.entries_blake3 != expected_hash {
        return Err(PhaseError::BadParams(
            "native creature motion hash mismatch".to_string(),
        ));
    }
    Ok(())
}

fn motion_entries_hash(entries: &[NativeMotionFamilyEntry]) -> Result<String, PhaseError> {
    let bytes =
        serde_json::to_vec(entries).map_err(|error| PhaseError::Internal(error.to_string()))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

fn source_identity(
    namespace: &str,
    form_key: FormKey,
    interner: &StringInterner,
) -> Result<SourceCreatureIdentity, PhaseError> {
    Ok(SourceCreatureIdentity {
        namespace: namespace.to_string(),
        plugin: interner
            .resolve(form_key.plugin)
            .ok_or_else(|| PhaseError::Internal("unresolved source plugin".to_string()))?
            .to_string(),
        local_form_id: form_key.local,
    })
}

fn stable_form_key_string(
    form_key: FormKey,
    interner: &StringInterner,
) -> Result<String, PhaseError> {
    Ok(format!(
        "{:06x}@{}",
        form_key.local,
        interner
            .resolve(form_key.plugin)
            .ok_or_else(|| PhaseError::Internal("unresolved source plugin".to_string()))?
            .to_ascii_lowercase()
    ))
}

fn sort_form_keys(
    form_keys: &mut Vec<FormKey>,
    interner: &StringInterner,
) -> Result<(), PhaseError> {
    let mut keyed = form_keys
        .drain(..)
        .map(|form_key| Ok((stable_form_key_string(form_key, interner)?, form_key)))
        .collect::<Result<Vec<_>, PhaseError>>()?;
    keyed.sort_by(|left, right| left.0.cmp(&right.0));
    form_keys.extend(keyed.into_iter().map(|(_, form_key)| form_key));
    Ok(())
}

fn missing_race_data() -> RaceDataMapping {
    RaceDataMapping::Missing {
        fields: vec![
            Fo4RaceDataField::Heights,
            Fo4RaceDataField::DefaultWeights,
            Fo4RaceDataField::MovementFlags,
            Fo4RaceDataField::LinearAcceleration,
            Fo4RaceDataField::AngularAcceleration,
            Fo4RaceDataField::Size,
            Fo4RaceDataField::BodyBipedObject,
            Fo4RaceDataField::InjuredHealthPercent,
        ],
    }
}

fn source_slug(editor_id: Option<&str>, form_key: FormKey) -> String {
    let base = editor_id
        .map(slug_component)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "creature".to_string());
    format!("{base}-{:06x}", form_key.local)
}

fn record_slug(record: Option<&Record>, form_key: FormKey, interner: &StringInterner) -> String {
    source_slug(
        record.and_then(|record| record.eid.and_then(|value| interner.resolve(value))),
        form_key,
    )
}

fn record_display_name(
    record: Option<&Record>,
    form_key: FormKey,
    interner: &StringInterner,
) -> String {
    record
        .and_then(|record| {
            record
                .fields
                .iter()
                .find(|field| field.sig.as_str() == "FULL")
                .and_then(|field| match field.value {
                    FieldValue::String(value) => interner.resolve(value).map(str::to_string),
                    _ => None,
                })
                .or_else(|| {
                    record
                        .eid
                        .and_then(|value| interner.resolve(value).map(str::to_string))
                })
        })
        .unwrap_or_else(|| format!("Creature {:06X}", form_key.local))
}

fn slug_component(value: &str) -> String {
    let mut output = String::new();
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            output.push(character.to_ascii_lowercase());
        } else if !output.ends_with('-') && !output.is_empty() {
            output.push('-');
        }
    }
    output.trim_matches('-').to_string()
}

fn legacy_family_id(key: &fnv_catalog::RigFamilyKey) -> String {
    let game = match key.game {
        fnv_catalog::LegacyCreatureGame::Fnv => "fnv",
        fnv_catalog::LegacyCreatureGame::Fo3 => "fo3",
        fnv_catalog::LegacyCreatureGame::Oblivion => "oblivion",
    };
    let digest = blake3::hash(format!("{game}|{}", key.skeleton_path).as_bytes())
        .to_hex()
        .to_string();
    format!("{game}-rig-{}", &digest[..12])
}

pub(super) fn extracted_mesh_root(root: &Path) -> PathBuf {
    for name in ["Meshes", "meshes"] {
        let candidate = root.join(name);
        if source_vfs::is_dir(&candidate) {
            return candidate;
        }
    }
    root.to_path_buf()
}

fn upstream_rejection(catalog: &str, issue: &impl std::fmt::Debug) -> CreatureRejectionReason {
    CreatureRejectionReason::UpstreamCatalogRejected {
        catalog: catalog.to_string(),
        reason_code: debug_reason_code(issue),
        detail: format!("{issue:?}"),
    }
}

fn contract_rejection(reason_code: &str, detail: String) -> CreatureRejectionReason {
    CreatureRejectionReason::UpstreamCatalogRejected {
        catalog: "source_rig_contract".to_string(),
        reason_code: reason_code.to_string(),
        detail,
    }
}

fn motion_contract_rejection(entry: &NativeMotionFamilyEntry) -> CreatureRejectionReason {
    let reason_code = match entry.disposition {
        NativeMotionDisposition::ReadyRangedCreature => "creature_ranged_behavior_unavailable",
        NativeMotionDisposition::ReadyMixedCreature => "creature_mixed_behavior_unavailable",
        NativeMotionDisposition::UnsupportedOverlay => {
            "creature_weapon_overlay_behavior_unavailable"
        }
        NativeMotionDisposition::Incomplete => "creature_motion_incomplete",
        NativeMotionDisposition::Ambiguous => "creature_motion_ambiguous",
        NativeMotionDisposition::Unclassified => "creature_motion_unclassified",
        NativeMotionDisposition::EvidenceIncomplete => "creature_motion_evidence_incomplete",
        NativeMotionDisposition::ConversionIncomplete => "creature_motion_conversion_incomplete",
        NativeMotionDisposition::AdapterUnavailable => "creature_motion_adapter_unavailable",
        NativeMotionDisposition::ReadyGroundMelee => "creature_motion_ready",
    };
    contract_rejection(
        reason_code,
        format!(
            "family {} has terminal creature-motion disposition {:?}",
            entry.family_id, entry.disposition
        ),
    )
}

fn debug_reason_code(issue: &impl std::fmt::Debug) -> String {
    let debug = format!("{issue:?}");
    let head = debug.split(['{', '(']).next().unwrap_or("unknown");
    slug_component(head).replace('-', "_")
}

fn source_rejection_code(reason: &CreatureRejectionReason) -> String {
    match reason {
        CreatureRejectionReason::UpstreamCatalogRejected { reason_code, .. } => reason_code.clone(),
        CreatureRejectionReason::CuratedExclusion { .. } => "curated_exclusion".to_string(),
        _ => debug_reason_code(reason),
    }
}

fn declarations_by_slug(
    declarations: Vec<JobDeclaration>,
) -> Result<BTreeMap<String, JobDeclaration>, PhaseError> {
    let mut by_slug = BTreeMap::new();
    for declaration in declarations {
        let key = declaration.output_slug.to_ascii_lowercase();
        if by_slug.insert(key.clone(), declaration).is_some() {
            return Err(PhaseError::BadParams(format!(
                "duplicate creature corpus job declaration for {key}"
            )));
        }
    }
    Ok(by_slug)
}

fn build_jobs(
    corpus: &CreatureCorpusPlan,
    declarations: &BTreeMap<String, JobDeclaration>,
    roots: &SourceRoots<'_>,
) -> Result<Vec<CreatureCorpusJob>, PhaseError> {
    let planned_slugs = corpus
        .planned
        .iter()
        .map(|planned| planned.output_slug.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let rejected_by_slug = corpus
        .rejected
        .iter()
        .map(|rejected| (rejected.output_slug.to_ascii_lowercase(), rejected))
        .collect::<BTreeMap<_, _>>();
    if let Some(extra) = declarations
        .keys()
        .find(|slug| !planned_slugs.contains(*slug) && !rejected_by_slug.contains_key(*slug))
    {
        return Err(PhaseError::BadParams(format!(
            "job declaration {extra} has no catalog creature"
        )));
    }

    let mut jobs = Vec::with_capacity(corpus.planned.len());
    for planned in &corpus.planned {
        let declaration = declarations
            .get(&planned.output_slug.to_ascii_lowercase())
            .ok_or_else(|| {
                PhaseError::BadParams(format!(
                    "planned creature {} has no converted artifact/record closure declaration",
                    planned.output_slug
                ))
            })?;
        let adapter = declaration.adapter.unwrap_or_else(|| {
            if declaration.executable_recipe.is_some() {
                CreatureAdapterProfile::EvidenceBoundRecipe
            } else {
                infer_adapter(&planned.source_identity.namespace, &planned.output_slug)
            }
        });
        if adapter == CreatureAdapterProfile::UnsupportedCapability {
            return Err(PhaseError::BadParams(format!(
                "planned creature {} has no executable source-rig adapter",
                planned.output_slug
            )));
        }
        let publish_root = canonical_relative(&declaration.publish_root, "publish_root")?;
        let unsupported_capability = declaration.unsupported_capability.clone().or_else(|| {
            (adapter == CreatureAdapterProfile::UnsupportedCapability)
                .then(|| "creature_adapter".to_string())
        });

        let mut artifacts = declaration
            .artifacts
            .iter()
            .map(|artifact| plan_artifact(artifact, &publish_root, roots))
            .collect::<Result<Vec<_>, _>>()?;
        artifacts.sort_by_key(artifact_key);

        let executable_recipe = declaration
            .executable_recipe
            .as_ref()
            .map(|declaration| plan_executable_recipe(declaration, roots))
            .transpose()?;
        if executable_recipe.is_some()
            && (!artifacts.is_empty()
                || adapter != CreatureAdapterProfile::EvidenceBoundRecipe
                || unsupported_capability.is_some())
        {
            return Err(PhaseError::BadParams(format!(
                "planned creature {} must use only its evidence-bound recipe closure",
                planned.output_slug
            )));
        }
        if executable_recipe
            .as_ref()
            .is_some_and(|recipe| recipe.publish_root != publish_root)
        {
            return Err(PhaseError::BadParams(format!(
                "planned creature {} publish root differs from its executable recipe",
                planned.output_slug
            )));
        }
        // An executable recipe ships no artifacts (checked above), so it declares no graph.
        let mut graph_paths = artifacts
            .iter()
            .filter(|artifact| {
                matches!(
                    artifact.kind,
                    ArtifactKind::CharacterHkx
                        | ArtifactKind::RootBehaviorHkx
                        | ArtifactKind::CoreBehaviorHkx
                )
            })
            .map(|artifact| artifact.target_path.clone())
            .collect::<Vec<_>>();
        graph_paths.sort_by_key(|path| path.to_ascii_lowercase());
        graph_paths.dedup_by(|left, right| left.eq_ignore_ascii_case(right));

        let mut preflight_issues = preflight_artifacts(&artifacts, roots);
        if executable_recipe.is_none() {
            preflight_issues.extend(adapter_contract_issues(adapter, &artifacts));
        }
        if let Some(capability) = unsupported_capability.clone() {
            preflight_issues.push(PreflightIssue::UnsupportedCapability { capability });
        }
        preflight_issues.sort();
        preflight_issues.dedup();
        if (artifacts.is_empty() && executable_recipe.is_none()) || !preflight_issues.is_empty() {
            return Err(PhaseError::BadParams(format!(
                "planned creature {} does not have a complete converted closure: {:?}",
                planned.output_slug, preflight_issues
            )));
        }

        jobs.push(CreatureCorpusJob {
            job_id: stable_job_id(
                &planned.source_key,
                &planned.rig_family.id,
                &planned.output_slug,
            ),
            source_key: planned.source_key.clone(),
            output_slug: planned.output_slug.clone(),
            family_id: planned.rig_family.id.clone(),
            adapter,
            unsupported_capability,
            publish_root,
            graph_paths,
            artifacts,
            executable_recipe,
            member_source_keys: Vec::new(),
            candidate_recipes: Vec::new(),
            family_bundle_blake3: None,
            preflight_issues,
        });
    }
    for (slug, declaration) in declarations {
        if planned_slugs.contains(slug) {
            continue;
        }
        let rejected = rejected_by_slug
            .get(slug)
            .expect("declaration catalog membership checked above");
        if rejected
            .reasons
            .iter()
            .any(|reason| matches!(reason, CreatureRejectionReason::CuratedExclusion { .. }))
        {
            return Err(PhaseError::BadParams(format!(
                "curated creature exclusion {} cannot be promoted",
                rejected.output_slug
            )));
        }
        let recipe_declaration = declaration.executable_recipe.as_ref().ok_or_else(|| {
            PhaseError::BadParams(format!(
                "catalog-rejected creature {} can only be promoted by an evidence-bound executable recipe",
                rejected.output_slug
            ))
        })?;
        if declaration
            .adapter
            .is_some_and(|adapter| adapter != CreatureAdapterProfile::EvidenceBoundRecipe)
            || declaration.unsupported_capability.is_some()
            || !declaration.artifacts.is_empty()
        {
            return Err(PhaseError::BadParams(format!(
                "catalog-rejected creature {} must use only its evidence-bound recipe closure",
                rejected.output_slug
            )));
        }
        let executable_recipe = plan_executable_recipe(recipe_declaration, roots)?;
        if executable_recipe.source_key != rejected.source_key
            || executable_recipe.source_key != rejected.primary_record_identity.stable_key()
        {
            return Err(PhaseError::BadParams(format!(
                "executable recipe source does not match catalog creature {}",
                rejected.output_slug
            )));
        }
        let publish_root = canonical_relative(&declaration.publish_root, "publish_root")?;
        if executable_recipe.publish_root != publish_root {
            return Err(PhaseError::BadParams(format!(
                "catalog-rejected creature {} publish root differs from its executable recipe",
                rejected.output_slug
            )));
        }
        jobs.push(CreatureCorpusJob {
            job_id: stable_job_id(
                &rejected.source_key,
                &executable_recipe.family_id,
                &rejected.output_slug,
            ),
            source_key: rejected.source_key.clone(),
            output_slug: rejected.output_slug.clone(),
            family_id: executable_recipe.family_id.clone(),
            adapter: CreatureAdapterProfile::EvidenceBoundRecipe,
            unsupported_capability: None,
            publish_root,
            graph_paths: Vec::new(),
            artifacts: Vec::new(),
            executable_recipe: Some(executable_recipe),
            member_source_keys: Vec::new(),
            candidate_recipes: Vec::new(),
            family_bundle_blake3: None,
            preflight_issues: Vec::new(),
        });
    }
    sort_jobs_deterministically(&mut jobs);
    Ok(jobs)
}

fn sort_jobs_deterministically(jobs: &mut [CreatureCorpusJob]) {
    jobs.sort_by(|left, right| left.job_id.cmp(&right.job_id));
}

fn plan_artifact(
    declaration: &ArtifactDeclaration,
    publish_root: &str,
    roots: &SourceRoots<'_>,
) -> Result<PlannedArtifact, PhaseError> {
    let source_path = canonical_relative(&declaration.source_path, "artifact source_path")?;
    let target_path = canonical_relative(&declaration.target_path, "artifact target_path")?;
    let skeleton_name = declaration
        .skeleton_name
        .as_ref()
        .map(|name| name.trim().to_string());
    if declaration.source_root == ArtifactSourceRoot::SourceExtracted
        && declaration.kind == ArtifactKind::SkeletonHkx
        && has_extension(&source_path, "nif")
        && skeleton_name.as_deref().is_none_or(str::is_empty)
    {
        return Err(PhaseError::BadParams(format!(
            "source-owned skeleton {source_path} requires an explicit skeleton_name"
        )));
    }
    let mut seen_float_slots = BTreeSet::new();
    if declaration
        .float_slot_names
        .iter()
        .any(|slot| slot.trim().is_empty() || !seen_float_slots.insert(slot.to_ascii_lowercase()))
    {
        return Err(PhaseError::BadParams(format!(
            "source-owned skeleton {source_path} has empty or duplicate float slots"
        )));
    }
    if !declaration.kind.is_record() && !is_descendant(&target_path, publish_root) {
        return Err(PhaseError::BadParams(format!(
            "asset target {target_path} is outside family publish root {publish_root}"
        )));
    }
    validate_artifact_extension(declaration.kind, &target_path)?;
    let record_signature =
        canonical_record_signature(declaration.kind, declaration.record_signature.as_deref())?;
    let mut dependencies = declaration
        .dependencies
        .iter()
        .map(|path| canonical_relative(path, "artifact dependency"))
        .collect::<Result<Vec<_>, _>>()?;
    dependencies.sort_by_key(|value| value.to_ascii_lowercase());
    dependencies.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    let source_blake3 = roots
        .resolve(declaration.source_root, &source_path)
        .and_then(|path| source_vfs::read(path).ok())
        .map(|bytes| blake3::hash(&bytes).to_hex().to_string());
    Ok(PlannedArtifact {
        source_root: declaration.source_root,
        source_path,
        target_path,
        kind: declaration.kind,
        record_signature,
        dependencies,
        root: declaration.root,
        source_blake3,
        skeleton_name,
        float_slot_names: declaration.float_slot_names.clone(),
        sequence_index: declaration.sequence_index,
        event_map: declaration.event_map.clone(),
        target_sample_rate_hz: declaration.target_sample_rate_hz,
    })
}

fn plan_executable_recipe(
    declaration: &ExecutableRecipeDeclaration,
    roots: &SourceRoots<'_>,
) -> Result<PlannedExecutableRecipe, PhaseError> {
    use crate::source_rig::SourceRigExecutableRecipe;

    let recipe_path = canonical_relative(&declaration.recipe_path, "recipe_path")?;
    let closure_receipt_path = canonical_relative(
        &declaration.creature_closure_receipt_path,
        "creature_closure_receipt_path",
    )?;
    let closure_staged_data_root = canonical_relative(
        &declaration.creature_closure_staged_data_root,
        "creature_closure_staged_data_root",
    )?;
    let recipe_file = roots
        .resolve(declaration.recipe_source_root, &recipe_path)
        .ok_or_else(|| PhaseError::BadParams("recipe source root is unavailable".to_string()))?;
    let recipe_json = source_vfs::read_to_string(&recipe_file).map_err(|error| {
        PhaseError::BadParams(format!(
            "read executable recipe {}: {error}",
            recipe_file.display()
        ))
    })?;
    let recipe = SourceRigExecutableRecipe::from_json(&recipe_json)
        .map_err(|error| PhaseError::BadParams(format!("invalid executable recipe: {error}")))?;
    let canonical_recipe = recipe
        .canonical_json()
        .map_err(|error| PhaseError::BadParams(error.to_string()))?;
    if recipe_json != canonical_recipe {
        return Err(PhaseError::BadParams(format!(
            "executable recipe is not canonical JSON: {}",
            recipe_file.display()
        )));
    }
    let recipe_blake3 = recipe
        .stable_hash_blake3()
        .map_err(|error| PhaseError::BadParams(error.to_string()))?;
    let publish_root = family_publish_root(&recipe);

    let closure_file = roots
        .resolve(
            declaration.creature_closure_receipt_source_root,
            &closure_receipt_path,
        )
        .ok_or_else(|| {
            PhaseError::BadParams("creature closure receipt source root is unavailable".to_string())
        })?;
    let closure_json = source_vfs::read_to_string(&closure_file).map_err(|error| {
        PhaseError::BadParams(format!(
            "read creature closure receipt {}: {error}",
            closure_file.display()
        ))
    })?;
    let closure = nif_core_native::creature_closure::CreatureClosureReceipt::parse_and_validate(
        &closure_json,
    )
    .map_err(|error| PhaseError::BadParams(format!("invalid creature closure receipt: {error}")))?;
    let bridge = recipe.bridge_receipt.as_ref().ok_or_else(|| {
        PhaseError::BadParams("executable recipe has no pair-evidence bridge receipt".to_string())
    })?;
    if bridge.creature_closure_receipt_blake3 != closure.receipt_hash {
        return Err(PhaseError::BadParams(
            "executable recipe and creature closure receipt hashes differ".to_string(),
        ));
    }
    let staged_data_root = roots
        .resolve(
            declaration.creature_closure_staged_data_source_root,
            &closure_staged_data_root,
        )
        .ok_or_else(|| {
            PhaseError::BadParams("creature closure staged-data root is unavailable".to_string())
        })?;
    if !source_vfs::is_dir(&staged_data_root) {
        return Err(PhaseError::BadParams(format!(
            "creature closure staged-data root is not a directory: {}",
            staged_data_root.display()
        )));
    }

    let expected = bridge
        .artifact_receipts
        .iter()
        .map(|receipt| (receipt.runtime_path.to_ascii_lowercase(), receipt))
        .collect::<BTreeMap<_, _>>();
    let mut converted_artifacts = Vec::with_capacity(declaration.converted_artifacts.len());
    let mut seen = BTreeSet::new();
    for artifact in &declaration.converted_artifacts {
        canonical_relative(&artifact.runtime_path, "converted artifact runtime_path")?;
        let key = artifact
            .runtime_path
            .replace('/', "\\")
            .to_ascii_lowercase();
        if !seen.insert(key.clone()) {
            return Err(PhaseError::BadParams(format!(
                "duplicate converted artifact runtime path {}",
                artifact.runtime_path
            )));
        }
        let receipt = expected.get(&key).ok_or_else(|| {
            PhaseError::BadParams(format!(
                "converted artifact {} is not required by the executable recipe",
                artifact.runtime_path
            ))
        })?;
        let source_path = canonical_relative(&artifact.source_path, "converted artifact source")?;
        let source = roots
            .resolve(artifact.source_root, &source_path)
            .ok_or_else(|| {
                PhaseError::BadParams(format!("source root unavailable for {source_path}"))
            })?;
        let bytes = source_vfs::read(&source).map_err(|error| {
            PhaseError::BadParams(format!(
                "read converted artifact {}: {error}",
                source.display()
            ))
        })?;
        let source_blake3 = blake3::hash(&bytes).to_hex().to_string();
        if receipt.byte_len != bytes.len() as u64 || receipt.blake3 != source_blake3 {
            return Err(PhaseError::BadParams(format!(
                "converted artifact {} differs from its recipe receipt",
                artifact.runtime_path
            )));
        }
        converted_artifacts.push(PlannedConvertedArtifact {
            runtime_path: receipt.runtime_path.clone(),
            source_root: artifact.source_root,
            source_path,
            source_blake3,
        });
    }
    if seen.len() != expected.len() {
        return Err(PhaseError::BadParams(
            "converted artifact declarations do not exactly close the executable recipe"
                .to_string(),
        ));
    }
    converted_artifacts.sort_by_key(|artifact| artifact.runtime_path.to_ascii_lowercase());

    Ok(PlannedExecutableRecipe {
        source_key: recipe.projection.source_primary_identity.stable_key(),
        family_id: recipe.batch_intent.family_id.clone(),
        publish_root,
        recipe_source_root: declaration.recipe_source_root,
        recipe_path,
        recipe_blake3,
        creature_closure_receipt_source_root: declaration.creature_closure_receipt_source_root,
        creature_closure_receipt_path: closure_receipt_path,
        creature_closure_receipt_blake3: closure.receipt_hash,
        creature_closure_staged_data_source_root: declaration
            .creature_closure_staged_data_source_root,
        creature_closure_staged_data_root: closure_staged_data_root,
        converted_artifacts,
    })
}

fn preflight_artifacts(
    artifacts: &[PlannedArtifact],
    roots: &SourceRoots<'_>,
) -> Vec<PreflightIssue> {
    let mut issues = Vec::new();
    for artifact in artifacts {
        let Some(path) = roots.resolve(artifact.source_root, &artifact.source_path) else {
            issues.push(PreflightIssue::MissingSourceRoot {
                root: artifact.source_root,
            });
            continue;
        };
        if !source_vfs::exists(&path) {
            issues.push(PreflightIssue::MissingSourceArtifact {
                path: artifact.source_path.clone(),
            });
        } else if !source_vfs::is_file(&path) {
            issues.push(PreflightIssue::SourceArtifactNotFile {
                path: artifact.source_path.clone(),
            });
        } else if let Err(error) = source_vfs::read(&path) {
            issues.push(PreflightIssue::SourceArtifactRead {
                path: artifact.source_path.clone(),
                message: error.to_string(),
            });
        }
    }
    issues
}

fn adapter_contract_issues(
    adapter: CreatureAdapterProfile,
    artifacts: &[PlannedArtifact],
) -> Vec<PreflightIssue> {
    let mut issues = artifacts
        .iter()
        .filter(|artifact| {
            artifact.source_root != ArtifactSourceRoot::Mod
                && !is_source_rig_nif_conversion(artifact)
                && !is_source_rig_skeleton_conversion(artifact)
                && !is_fnv_kf_conversion(artifact)
                && !artifact.kind.is_record()
                && (artifact.kind.is_hkx()
                    || artifact.kind.is_nif()
                    || matches!(
                        artifact.kind,
                        ArtifactKind::Material | ArtifactKind::Texture | ArtifactKind::Asset
                    )
                    || has_extension(&artifact.source_path, "hkx")
                    || has_extension(&artifact.source_path, "nif")
                    || has_extension(&artifact.source_path, "kf")
                    || has_extension(&artifact.target_path, "hkx")
                    || has_extension(&artifact.target_path, "nif"))
        })
        .map(|artifact| PreflightIssue::UnconvertedSourceArtifact {
            path: artifact.source_path.clone(),
            kind: artifact.kind,
        })
        .collect::<Vec<_>>();
    if matches!(
        adapter,
        CreatureAdapterProfile::UnsupportedCapability | CreatureAdapterProfile::EvidenceBoundRecipe
    ) {
        return issues;
    }
    for kind in [
        ArtifactKind::ProjectHkx,
        ArtifactKind::CharacterHkx,
        ArtifactKind::RootBehaviorHkx,
        ArtifactKind::CoreBehaviorHkx,
        ArtifactKind::SkeletonHkx,
        ArtifactKind::IdleHkx,
        ArtifactKind::LocomotionHkx,
        ArtifactKind::MeleeHkx,
        ArtifactKind::SkeletonNif,
        ArtifactKind::VisualNif,
        ArtifactKind::Material,
        ArtifactKind::Texture,
    ] {
        if !artifacts.iter().any(|artifact| artifact.kind == kind) {
            issues.push(PreflightIssue::MissingAdapterArtifact { kind });
        }
    }
    for signature in ["RACE", "NPC_", "ARMO", "ARMA", "BPTD", "WEAP"] {
        if !artifacts.iter().any(|artifact| {
            artifact.kind == ArtifactKind::Record
                && artifact.record_signature.as_deref() == Some(signature)
        }) {
            issues.push(PreflightIssue::MissingRecordSignature {
                signature: signature.to_string(),
            });
        }
    }

    match adapter {
        CreatureAdapterProfile::EvidenceBoundRecipe => {}
        CreatureAdapterProfile::SkyrimWolf => {
            let (rig, _, _) = canonical_skyrim_wolf_runtime_contract();
            let expected = [
                rig.paths.project,
                rig.paths.character,
                rig.paths.root_behavior,
                rig.paths.core_behavior,
                rig.animation_skeleton.path,
                rig.visual_skeleton_nif,
            ]
            .into_iter()
            .chain(rig.clips.into_iter().map(|clip| clip.path))
            .map(|path| canonical_mesh_target(&path));
            for path in expected {
                if !artifacts
                    .iter()
                    .any(|artifact| artifact.target_path.eq_ignore_ascii_case(&path))
                {
                    issues.push(PreflightIssue::CanonicalAdapterPathMissing { path });
                }
            }
        }
        CreatureAdapterProfile::FnvGecko => {
            let evidence = canonical_gecko_asset_evidence();
            let clip_count = artifacts
                .iter()
                .filter(|artifact| {
                    matches!(
                        artifact.kind,
                        ArtifactKind::IdleHkx
                            | ArtifactKind::LocomotionHkx
                            | ArtifactKind::MeleeHkx
                    )
                })
                .count();
            if clip_count < evidence.clips.len() {
                issues.push(PreflightIssue::MissingAdapterArtifact {
                    kind: ArtifactKind::LocomotionHkx,
                });
            }
        }
        CreatureAdapterProfile::UnsupportedCapability => {}
    }
    issues
}

fn infer_adapter(namespace: &str, output_slug: &str) -> CreatureAdapterProfile {
    let namespace = namespace.to_ascii_lowercase();
    let slug = output_slug.to_ascii_lowercase();
    if namespace.contains("skyrim") && slug.contains("wolf") {
        CreatureAdapterProfile::SkyrimWolf
    } else if namespace.contains("fnv") && slug.contains("gecko") {
        CreatureAdapterProfile::FnvGecko
    } else {
        CreatureAdapterProfile::UnsupportedCapability
    }
}

fn effective_bundle_members(job: &CreatureCorpusJob) -> Vec<String> {
    if job.member_source_keys.is_empty() {
        vec![job.source_key.clone()]
    } else {
        job.member_source_keys.clone()
    }
}

fn effective_candidate_recipes(job: &CreatureCorpusJob) -> Vec<PlannedCandidateRecipe> {
    if job.candidate_recipes.is_empty() {
        job.executable_recipe
            .as_ref()
            .map(PlannedCandidateRecipe::from_asset_recipe)
            .into_iter()
            .collect()
    } else {
        job.candidate_recipes.clone()
    }
}

fn stable_family_bundle_hash(job: &CreatureCorpusJob) -> String {
    fn update(hasher: &mut blake3::Hasher, value: &str) {
        hasher.update(&(value.len() as u64).to_le_bytes());
        hasher.update(value.as_bytes());
    }

    let mut hasher = blake3::Hasher::new();
    update(&mut hasher, &job.family_id);
    update(&mut hasher, &job.publish_root);
    let asset = job
        .executable_recipe
        .as_ref()
        .expect("family bundle has an asset recipe");
    update(&mut hasher, &asset.source_key);
    update(&mut hasher, &asset.recipe_path);
    update(&mut hasher, &asset.recipe_blake3);
    update(&mut hasher, &asset.creature_closure_receipt_blake3);
    update(&mut hasher, &asset.creature_closure_staged_data_root);
    for artifact in &asset.converted_artifacts {
        update(&mut hasher, &artifact.runtime_path);
        update(&mut hasher, &artifact.source_path);
        update(&mut hasher, &artifact.source_blake3);
    }
    for source in effective_bundle_members(job) {
        update(&mut hasher, &source);
    }
    for recipe in effective_candidate_recipes(job) {
        update(&mut hasher, &recipe.source_key);
        if let Some(root) = &recipe.source_root_key { update(&mut hasher, root); }
        update(&mut hasher, &recipe.recipe_path);
        update(&mut hasher, &recipe.recipe_blake3);
    }
    hasher.finalize().to_hex().to_string()
}

fn validate_execution_plan(plan: &CreatureCorpusExecutionPlan) -> Result<(), PhaseError> {
    if plan.version != PLAN_VERSION {
        return Err(PhaseError::BadParams(format!(
            "unsupported creature corpus phase plan version {}",
            plan.version
        )));
    }
    plan.corpus
        .validate()
        .map_err(|error| PhaseError::BadParams(error.to_string()))?;
    let debug_dir = canonical_debug_dir(&plan.debug_dir)?;
    if debug_dir != plan.debug_dir {
        return Err(PhaseError::BadParams(
            "creature corpus debug_dir is not canonical".to_string(),
        ));
    }
    let executable_jobs = plan
        .jobs
        .iter()
        .filter(|job| job.executable_recipe.is_some())
        .count();
    if executable_jobs != 0 && executable_jobs != plan.jobs.len() {
        return Err(PhaseError::BadParams(
            "creature corpus plan cannot mix legacy and evidence-bound jobs".to_string(),
        ));
    }
    if executable_jobs != 0 {
        let mut families = BTreeSet::new();
        if plan
            .jobs
            .iter()
            .any(|job| !families.insert(job.family_id.to_ascii_lowercase()))
        {
            return Err(PhaseError::BadParams(
                "evidence-bound plan requires exactly one recipe job per family".to_string(),
            ));
        }
    }
    let family_bundle_plan = executable_jobs != 0
        && plan.jobs.iter().any(|job| {
            !job.member_source_keys.is_empty()
                || !job.candidate_recipes.is_empty()
                || job.family_bundle_blake3.is_some()
        });

    let planned_by_source = plan
        .corpus
        .planned
        .iter()
        .map(|planned| (planned.source_key.to_ascii_lowercase(), planned))
        .collect::<BTreeMap<_, _>>();
    let rejected_by_source = plan
        .corpus
        .rejected
        .iter()
        .map(|rejected| (rejected.source_key.to_ascii_lowercase(), rejected))
        .collect::<BTreeMap<_, _>>();
    let mut job_ids = BTreeSet::new();
    let mut job_sources = BTreeSet::new();
    let mut candidate_recipe_sources = BTreeSet::new();
    let mut member_sources = BTreeSet::new();
    let mut family_roots = BTreeMap::<String, String>::new();
    let mut family_targets = BTreeMap::<String, BTreeSet<String>>::new();
    for job in &plan.jobs {
        if !job_ids.insert(job.job_id.to_ascii_lowercase()) {
            return Err(PhaseError::BadParams(format!(
                "duplicate creature corpus job id {}",
                job.job_id
            )));
        }
        if !job_sources.insert(job.source_key.to_ascii_lowercase()) {
            return Err(PhaseError::BadParams(format!(
                "duplicate creature corpus job source {}",
                job.source_key
            )));
        }
        let candidate_recipes = effective_candidate_recipes(job);
        let source_key = candidate_recipes.iter().find(|recipe| recipe.source_key.eq_ignore_ascii_case(&job.source_key))
            .map(PlannedCandidateRecipe::corpus_source_key).transpose()?.unwrap_or(&job.source_key).to_ascii_lowercase();
        if let Some(planned) = planned_by_source.get(&source_key) {
            if planned.output_slug != job.output_slug
                || (!family_bundle_plan && planned.rig_family.id != job.family_id)
            {
                return Err(PhaseError::BadParams(format!(
                    "job {} identity does not match corpus plan",
                    job.job_id
                )));
            }
        } else if let Some(rejected) = rejected_by_source.get(&source_key) {
            if rejected
                .reasons
                .iter()
                .any(|reason| matches!(reason, CreatureRejectionReason::CuratedExclusion { .. }))
            {
                return Err(PhaseError::BadParams(format!(
                    "job {} attempts to promote a curated creature exclusion",
                    job.job_id
                )));
            }
            let executable = job.executable_recipe.as_ref().ok_or_else(|| {
                PhaseError::BadParams(format!(
                    "catalog-rejected source {} cannot be promoted without an evidence-bound recipe",
                    job.source_key
                ))
            })?;
            if rejected.output_slug != job.output_slug
                || (!family_bundle_plan && executable.source_key != rejected.source_key)
                || (!family_bundle_plan
                    && executable.source_key != rejected.primary_record_identity.stable_key())
                || executable.family_id != job.family_id
            {
                return Err(PhaseError::BadParams(format!(
                    "job {} evidence-bound identity does not match rejected catalog source",
                    job.job_id
                )));
            }
        } else {
            return Err(PhaseError::BadParams(format!(
                "job {} references unknown corpus source {}",
                job.job_id, job.source_key
            )));
        }
        validate_job(job)?;
        if family_bundle_plan {
            let local_members = effective_bundle_members(job)
                .into_iter()
                .map(|source| source.to_ascii_lowercase())
                .collect::<BTreeSet<_>>();
            for source in &local_members {
                let origin = candidate_recipes.iter().find(|recipe| recipe.source_key.eq_ignore_ascii_case(source))
                    .map(PlannedCandidateRecipe::corpus_source_key).transpose()?.unwrap_or(source).to_ascii_lowercase();
                let known = planned_by_source.contains_key(&origin)
                    || rejected_by_source.get(&origin).is_some_and(|rejected| {
                        !rejected.reasons.iter().any(|reason| {
                            matches!(reason, CreatureRejectionReason::CuratedExclusion { .. })
                        })
                    });
                if !known {
                    return Err(PhaseError::BadParams(format!(
                        "family {} has unknown or curated member source {}",
                        job.family_id, source
                    )));
                }
                member_sources.insert(source.clone());
            }
            for recipe in effective_candidate_recipes(job) {
                let source = recipe.source_key.to_ascii_lowercase();
                if !local_members.contains(&source) {
                    return Err(PhaseError::BadParams(format!(
                        "family {} owns candidate recipe {} outside its member set",
                        job.family_id, recipe.source_key
                    )));
                }
                if !candidate_recipe_sources.insert(source.clone()) {
                    return Err(PhaseError::BadParams(format!(
                        "candidate recipe {} is owned by more than one family bundle",
                        recipe.source_key
                    )));
                }
            }
        }
        if (job.artifacts.is_empty() && job.executable_recipe.is_none())
            || !job.preflight_issues.is_empty()
        {
            return Err(PhaseError::BadParams(format!(
                "planned job {} does not have a complete executable closure",
                job.job_id
            )));
        }
        let required_adapter_issues = adapter_contract_issues(job.adapter, &job.artifacts);
        if let Some(missing) = required_adapter_issues
            .iter()
            .find(|issue| !job.preflight_issues.contains(issue))
        {
            return Err(PhaseError::BadParams(format!(
                "job {} omits adapter preflight issue {missing:?}",
                job.job_id
            )));
        }
        match family_roots.get(&job.family_id) {
            Some(root) if root != &job.publish_root => {
                return Err(PhaseError::BadParams(format!(
                    "family {} has conflicting publish roots {} and {}",
                    job.family_id, root, job.publish_root
                )));
            }
            None => {
                family_roots.insert(job.family_id.clone(), job.publish_root.clone());
            }
            _ => {}
        }
        let targets = family_targets.entry(job.family_id.clone()).or_default();
        for artifact in &job.artifacts {
            if !targets.insert(artifact.target_path.to_ascii_lowercase()) {
                return Err(PhaseError::BadParams(format!(
                    "family {} has duplicate artifact target {}",
                    job.family_id, artifact.target_path
                )));
            }
        }
    }
    let covered_sources = if family_bundle_plan {
        &candidate_recipe_sources
    } else {
        &job_sources
    };
    if let Some(missing) = plan
        .corpus
        .planned
        .iter()
        .find(|planned| !covered_sources.contains(&planned.source_key.to_ascii_lowercase()))
    {
        return Err(PhaseError::BadParams(format!(
            "planned creature {} has no executable job",
            missing.output_slug
        )));
    }
    if plan
        .jobs
        .windows(2)
        .any(|pair| pair[0].job_id > pair[1].job_id)
    {
        return Err(PhaseError::BadParams(
            "creature corpus jobs are not in deterministic order".to_string(),
        ));
    }
    if family_bundle_plan {
        if let Some(unowned) = member_sources
            .iter()
            .find(|source| !candidate_recipe_sources.contains(*source))
        {
            return Err(PhaseError::BadParams(format!(
                "family membership {unowned} has no distinct candidate recipe owner"
            )));
        }
        if let Some(unattached) = candidate_recipe_sources
            .iter()
            .find(|source| !member_sources.contains(*source))
        {
            return Err(PhaseError::BadParams(format!(
                "candidate recipe {unattached} has no family membership"
            )));
        }
    }
    let family_roots = family_roots.into_iter().collect::<Vec<_>>();
    for (index, (left_family, left_root)) in family_roots.iter().enumerate() {
        for (right_family, right_root) in family_roots.iter().skip(index + 1) {
            if left_root.eq_ignore_ascii_case(right_root)
                || is_descendant(left_root, right_root)
                || is_descendant(right_root, left_root)
            {
                return Err(PhaseError::BadParams(format!(
                    "family publish roots overlap: {left_family}={left_root}, {right_family}={right_root}"
                )));
            }
        }
    }
    Ok(())
}

fn validate_job(job: &CreatureCorpusJob) -> Result<(), PhaseError> {
    if stable_job_id(&job.source_key, &job.family_id, &job.output_slug) != job.job_id {
        return Err(PhaseError::BadParams(format!(
            "job {} does not have its canonical stable id",
            job.job_id
        )));
    }
    if canonical_relative(&job.publish_root, "publish_root")? != job.publish_root {
        return Err(PhaseError::BadParams(format!(
            "job {} publish_root is not canonical",
            job.job_id
        )));
    }
    if job.adapter == CreatureAdapterProfile::UnsupportedCapability
        && job.unsupported_capability.is_none()
    {
        return Err(PhaseError::BadParams(format!(
            "unsupported job {} has no typed capability",
            job.job_id
        )));
    }
    if job.adapter == CreatureAdapterProfile::EvidenceBoundRecipe && job.executable_recipe.is_none()
    {
        return Err(PhaseError::BadParams(format!(
            "evidence-bound job {} has no executable recipe",
            job.job_id
        )));
    }
    let has_bundle_fields = !job.member_source_keys.is_empty()
        || !job.candidate_recipes.is_empty()
        || job.family_bundle_blake3.is_some();
    if has_bundle_fields {
        if job.executable_recipe.is_none()
            || job.member_source_keys.is_empty()
            || job.candidate_recipes.is_empty()
        {
            return Err(PhaseError::BadParams(format!(
                "family bundle {} requires one asset recipe, members, and candidate recipes",
                job.job_id
            )));
        }
        if job
            .member_source_keys
            .iter()
            .any(|source| source.trim().is_empty())
            || job
                .member_source_keys
                .windows(2)
                .any(|pair| pair[0].to_ascii_lowercase() >= pair[1].to_ascii_lowercase())
            || job.candidate_recipes.windows(2).any(|pair| {
                pair[0].source_key.to_ascii_lowercase() >= pair[1].source_key.to_ascii_lowercase()
            })
        {
            return Err(PhaseError::BadParams(format!(
                "family bundle {} members or candidate recipes are not strictly ordered",
                job.job_id
            )));
        }
        let member_sources = job
            .member_source_keys
            .iter()
            .map(|source| source.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        for recipe in &job.candidate_recipes {
            canonical_relative(&recipe.recipe_path, "candidate recipe_path")?;
            if recipe.source_key.trim().is_empty()
                || !member_sources.contains(&recipe.source_key.to_ascii_lowercase())
                || !is_blake3_hex(&recipe.recipe_blake3)
            {
                return Err(PhaseError::BadParams(format!(
                    "family bundle {} has an invalid candidate recipe commitment",
                    job.job_id
                )));
            }
        }
        if job
            .family_bundle_blake3
            .as_deref()
            .is_none_or(|hash| hash != stable_family_bundle_hash(job))
        {
            return Err(PhaseError::BadParams(format!(
                "family bundle {} has a missing or stale stable hash",
                job.job_id
            )));
        }
    }
    if let Some(executable) = &job.executable_recipe {
        if !job.artifacts.is_empty()
            || executable.source_key != job.source_key
            || executable.family_id != job.family_id
            || executable.publish_root != job.publish_root
        {
            return Err(PhaseError::BadParams(format!(
                "job {} mixes or mismatches its evidence-bound recipe identity",
                job.job_id
            )));
        }
        // AnimationBridge plays evidence-bound families from their source clips: they ship no graph.
        if !job.graph_paths.is_empty() {
            return Err(PhaseError::BadParams(format!(
                "job {} declares graph paths for a graphless evidence-bound family",
                job.job_id
            )));
        }
        if job.adapter != CreatureAdapterProfile::EvidenceBoundRecipe {
            return Err(PhaseError::BadParams(format!(
                "job {} declares an executable recipe under a legacy adapter",
                job.job_id
            )));
        }
        canonical_relative(&executable.recipe_path, "recipe_path")?;
        canonical_relative(
            &executable.creature_closure_receipt_path,
            "creature_closure_receipt_path",
        )?;
        canonical_relative(
            &executable.creature_closure_staged_data_root,
            "creature_closure_staged_data_root",
        )?;
        if !is_blake3_hex(&executable.recipe_blake3)
            || !is_blake3_hex(&executable.creature_closure_receipt_blake3)
            || executable.converted_artifacts.is_empty()
        {
            return Err(PhaseError::BadParams(format!(
                "job {} has an incomplete executable recipe commitment",
                job.job_id
            )));
        }
        let mut runtime_paths = BTreeSet::new();
        for artifact in &executable.converted_artifacts {
            canonical_relative(&artifact.runtime_path, "converted artifact runtime_path")?;
            canonical_relative(&artifact.source_path, "converted artifact source_path")?;
            if !is_blake3_hex(&artifact.source_blake3)
                || !runtime_paths.insert(artifact.runtime_path.to_ascii_lowercase())
            {
                return Err(PhaseError::BadParams(format!(
                    "job {} has an invalid converted artifact commitment",
                    job.job_id
                )));
            }
        }
    }

    let mut targets = BTreeSet::new();
    let mut roots = BTreeSet::new();
    for artifact in &job.artifacts {
        if canonical_relative(&artifact.source_path, "artifact source_path")?
            != artifact.source_path
            || canonical_relative(&artifact.target_path, "artifact target_path")?
                != artifact.target_path
        {
            return Err(PhaseError::BadParams(format!(
                "job {} has a non-canonical artifact path",
                job.job_id
            )));
        }
        if !artifact.kind.is_record() && !is_descendant(&artifact.target_path, &job.publish_root) {
            return Err(PhaseError::BadParams(format!(
                "job {} asset {} escapes publish root {}",
                job.job_id, artifact.target_path, job.publish_root
            )));
        }
        validate_artifact_extension(artifact.kind, &artifact.target_path)?;
        canonical_record_signature(artifact.kind, artifact.record_signature.as_deref())?;
        if is_source_rig_skeleton_conversion(artifact)
            && artifact
                .skeleton_name
                .as_deref()
                .is_none_or(|name| name.trim().is_empty())
        {
            return Err(PhaseError::BadParams(format!(
                "job {} source-owned skeleton {} has no skeleton_name",
                job.job_id, artifact.source_path
            )));
        }
        let mut float_slots = BTreeSet::new();
        if artifact
            .float_slot_names
            .iter()
            .any(|slot| slot.trim().is_empty() || !float_slots.insert(slot.to_ascii_lowercase()))
        {
            return Err(PhaseError::BadParams(format!(
                "job {} source-owned skeleton {} has invalid float slots",
                job.job_id, artifact.source_path
            )));
        }
        if is_fnv_kf_conversion(artifact) {
            if artifact.sequence_index.is_none() {
                return Err(PhaseError::BadParams(format!(
                    "job {} source KF {} has no selected sequence_index",
                    job.job_id, artifact.source_path
                )));
            }
            if artifact
                .target_sample_rate_hz
                .is_some_and(|rate| !rate.is_finite() || rate <= 0.0)
            {
                return Err(PhaseError::BadParams(format!(
                    "job {} source KF {} has an invalid target sample rate",
                    job.job_id, artifact.source_path
                )));
            }
            if artifact
                .event_map
                .iter()
                .any(|(source, target)| source.trim().is_empty() || target.trim().is_empty())
            {
                return Err(PhaseError::BadParams(format!(
                    "job {} source KF {} has an empty event mapping",
                    job.job_id, artifact.source_path
                )));
            }
            if artifact.kind == ArtifactKind::MeleeHkx
                && !artifact
                    .event_map
                    .values()
                    .any(|event| event.eq_ignore_ascii_case("HitFrame"))
            {
                return Err(PhaseError::BadParams(format!(
                    "job {} melee KF {} has no explicit HitFrame mapping",
                    job.job_id, artifact.source_path
                )));
            }
        }
        let key = artifact.target_path.to_ascii_lowercase();
        if !targets.insert(key.clone()) {
            return Err(PhaseError::BadParams(format!(
                "job {} has duplicate artifact target {}",
                job.job_id, artifact.target_path
            )));
        }
        if artifact.root {
            roots.insert(key);
        }
    }
    if !job.artifacts.is_empty() && roots.is_empty() {
        return Err(PhaseError::BadParams(format!(
            "job {} artifact closure has no root",
            job.job_id
        )));
    }
    for artifact in &job.artifacts {
        for dependency in &artifact.dependencies {
            if !targets.contains(&dependency.to_ascii_lowercase()) {
                return Err(PhaseError::BadParams(format!(
                    "job {} artifact {} references missing dependency {}",
                    job.job_id, artifact.target_path, dependency
                )));
            }
        }
    }
    let reachable = reachable_targets(&job.artifacts, &roots);
    if reachable != targets {
        let orphan = targets
            .difference(&reachable)
            .next()
            .cloned()
            .unwrap_or_default();
        return Err(PhaseError::BadParams(format!(
            "job {} artifact closure has unreachable target {}",
            job.job_id, orphan
        )));
    }
    Ok(())
}

fn reachable_targets(
    artifacts: &[PlannedArtifact],
    closure_roots: &BTreeSet<String>,
) -> BTreeSet<String> {
    let dependencies = artifacts
        .iter()
        .map(|artifact| {
            (
                artifact.target_path.to_ascii_lowercase(),
                artifact
                    .dependencies
                    .iter()
                    .map(|dependency| dependency.to_ascii_lowercase())
                    .collect::<Vec<_>>(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut reachable = BTreeSet::new();
    let mut pending = closure_roots.iter().cloned().collect::<Vec<_>>();
    while let Some(target) = pending.pop() {
        if !reachable.insert(target.clone()) {
            continue;
        }
        if let Some(children) = dependencies.get(&target) {
            pending.extend(children.iter().cloned());
        }
    }
    reachable
}

fn discovery_registry(plan: &CreatureCorpusExecutionPlan) -> DiscoveryRegistry {
    let mut capability_available = BTreeMap::new();
    let mut capability_missing = BTreeMap::new();
    for capabilities in plan
        .corpus
        .planned
        .iter()
        .map(|planned| &planned.capabilities)
        .chain(
            plan.corpus
                .rejected
                .iter()
                .map(|rejected| &rejected.capabilities),
        )
    {
        for capability in &capabilities.available {
            increment(&mut capability_available, capability_name(*capability));
        }
        for capability in &capabilities.missing {
            increment(&mut capability_missing, capability_name(*capability));
        }
    }
    let mut rejection_reason_counts = BTreeMap::new();
    for rejected in &plan.corpus.rejected {
        for reason in &rejected.reasons {
            let value = serde_json::to_value(reason).unwrap_or_default();
            let code = value
                .get("code")
                .and_then(|value| value.as_str())
                .unwrap_or("unknown")
                .to_string();
            increment(&mut rejection_reason_counts, code);
        }
    }
    let mut preflight_issue_counts = BTreeMap::new();
    for job in &plan.jobs {
        for issue in &job.preflight_issues {
            let value = serde_json::to_value(issue).unwrap_or_default();
            let code = value
                .get("code")
                .and_then(|value| value.as_str())
                .unwrap_or("unknown")
                .to_string();
            increment(&mut preflight_issue_counts, code);
        }
    }
    let jobs_preflight_failed = plan
        .jobs
        .iter()
        .filter(|job| !job.preflight_issues.is_empty())
        .count();
    DiscoveryRegistry {
        version: PLAN_VERSION,
        candidate_count: plan.corpus.candidate_count,
        planned_count: plan.corpus.planned.len(),
        rejected_count: plan.corpus.rejected.len(),
        job_count: plan.jobs.len(),
        jobs_preflight_ready: plan.jobs.len() - jobs_preflight_failed,
        jobs_preflight_failed,
        native_catalog: plan.native_catalog.catalog.clone(),
        native_winner_count: plan.native_catalog.winner_count,
        native_dependent_count: plan.native_catalog.dependent_count,
        native_rejected_dependent_count: plan.native_catalog.rejected_dependent_count,
        native_entries_blake3: plan.native_catalog.entries_blake3.clone(),
        native_motion_family_count: plan.native_catalog.motion.family_count,
        native_motion_referenced_kf_count: plan.native_catalog.motion.referenced_kf_count,
        native_motion_emitted_set_count: plan.native_catalog.motion.emitted_motion_set_count,
        native_motion_entries_blake3: plan.native_catalog.motion.entries_blake3.clone(),
        capability_available,
        capability_missing,
        rejection_reason_counts,
        preflight_issue_counts,
    }
}

trait ArtifactStager {
    fn stage(&self, source: &Path, destination: &Path) -> Result<(), ConversionError>;
}

struct FilesystemStager;

impl ArtifactStager for FilesystemStager {
    fn stage(&self, source: &Path, destination: &Path) -> Result<(), ConversionError> {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("{}: {error}", parent.display()), error))?;
        }
        source_vfs::copy(source, destination)
            .map(|_| ())
            .map_err(|error| ConversionError::context(format!("copy {} to {}: {error}", source.display(), destination.display()), error))
    }
}

struct EvidenceBoundPreparedFamily {
    family_id: String,
    job_id: String,
    publish_root: String,
    candidate_recipes: Vec<crate::source_rig::SourceRigExecutableRecipe>,
    execution: crate::source_rig::PreparedSourceRigExecution,
    data_files: Vec<(String, PathBuf)>,
}

fn parallel_prepare_ordered<T, R, E>(
    inputs: &[T],
    prepare: impl Fn(&T) -> Result<R, E> + Sync + Send,
) -> Vec<Result<R, E>>
where
    T: Sync,
    R: Send,
    E: Send,
{
    inputs.par_iter().map(prepare).collect()
}

fn execute_evidence_bound_batch(
    plan: &CreatureCorpusExecutionPlan,
    mode: ExecutionMode,
    mod_root: &Path,
    run: &mut crate::legacy_pair::LegacyRun<'_>,
    roots: &SourceRoots<'_>,
    progress: Option<&super::progress::ProgressReporter>,
    steps: &mut Steps,
) -> Result<BatchExecutionRegistry, PhaseError> {
    if mode != ExecutionMode::Strict {
        return Err(PhaseError::BadParams(
            "evidence-bound creature recipes require strict execution".to_string(),
        ));
    }
    let staging_parent = mod_root
        .join(path_from_canonical(&plan.debug_dir))
        .join("recipe_staging")
        .join(stable_batch_id(plan));
    if source_vfs::exists(&staging_parent) {
        fs::remove_dir_all(&staging_parent).map_err(file_error(&staging_parent))?;
    }
    fs::create_dir_all(&staging_parent).map_err(file_error(&staging_parent))?;

    let results = parallel_prepare_ordered(&plan.jobs, |job| {
        let prepared = prepare_evidence_bound_family(job, &staging_parent, roots, &run.interner)
            .map(|mut family| {
                // The tail rebuilds the record batches from the candidate recipes; this copy is never read.
                family.execution.record_batch.closures = Vec::new();
                family
            })
            .map_err(|message| (job.family_id.clone(), message));
        if let Some(progress) = progress {
            progress.set_item(job.family_id.to_string());
            progress.inc(1);
        }
        prepared
    });
    steps.lap("prepare_families");
    let log = |message: String| {
        if let Some(progress) = progress {
            progress.log(message);
        }
    };
    let mut prepared = Vec::with_capacity(results.len());
    for result in results {
        match result {
            Ok(family) => prepared.push(family),
            Err((family_id, message)) => {
                return Ok(failed_evidence_bound_registry_with_cleanup(
                    plan,
                    &family_id,
                    message.to_string(),
                    &staging_parent,
                ));
            }
        }
    }
    if prepared.is_empty() {
        fs::remove_dir_all(&staging_parent).map_err(file_error(&staging_parent))?;
        return Ok(BatchExecutionRegistry {
            version: PLAN_VERSION,
            mode,
            source_rejected_count: plan.corpus.rejected.len(),
            strict_aborted: false,
            candidate_disposition_counts: BTreeMap::new(),
            job_disposition_counts: BTreeMap::new(),
            family_disposition_counts: BTreeMap::new(),
            candidates: Vec::new(),
            jobs: Vec::new(),
            families: Vec::new(),
        });
    }

    let rider_staged = if run.source == Game::SkyrimSe {
        super::creature_rider::read_staged(mod_root, &plan.debug_dir)?
    } else {
        None
    };
    if run.source == Game::SkyrimSe && prepared.iter().any(|family| family.family_id == "horse") && rider_staged.is_none() {
        return Err(PhaseError::Internal("validated horse family has no staged rider assets".into()));
    }
    log(format!("creature corpus: registering data files of {} families", prepared.len()));
    let mut registrations = BTreeMap::new();
    for family in &prepared {
        for (relative, staged) in &family.data_files {
            let destination = mod_root.join("data").join(path_from_canonical(relative));
            if let Err(message) = register_prepared_data_file(
                &mut registrations,
                relative.clone(),
                staged.clone(),
                destination,
                run.config.overwrite_existing,
            ) {
                return Ok(failed_evidence_bound_registry_with_cleanup(
                    plan,
                    &family.family_id,
                    message.to_string(),
                    &staging_parent,
                ));
            }
        }
    }
    if let Some((_, files)) = &rider_staged {
        for (relative, staged) in files {
            register_prepared_data_file(
                &mut registrations,
                relative.clone(),
                staged.clone(),
                mod_root.join("data").join(relative),
                run.config.overwrite_existing,
            ).map_err(|error| PhaseError::Internal(error.to_string()))?;
        }
    }
    let registrations = registrations.into_values().collect::<Vec<_>>();
    steps.lap("register_files");
    log(format!("creature corpus: preparing asset sink for {} data files", registrations.len()));

    // Read before the session takes the plugin store lock.
    let target_plugin = crate::source_read::plugin_name_for_handle(run.target_handle_id)
        .map_err(|error| PhaseError::Internal(format!("read output plugin name: {error}")))?;
    let mut session = crate::session::open_session(run.target_handle_id, None)
        .map_err(|error| PhaseError::Internal(format!("open creature record session: {error}")))?;
    let rider_registration = if rider_staged.is_some() {
        Some(super::creature_rider::prepare_records(run, &mut session, roots.target_extracted)?)
    } else {
        None
    };
    let prepared_sink = if let Some(sink) = run.output_sink {
        let borrowed = registrations
            .iter()
            .map(|(relative, staged, _)| (relative.as_str(), staged.as_path()))
            .collect::<Vec<_>>();
        match sink.prepare_existing_files_batch(&borrowed) {
            Ok(prepared) => Some(prepared),
            Err(message) => {
                return Ok(failed_evidence_bound_registry_with_cleanup(
                    plan,
                    &prepared[0].family_id,
                    format!("prepare creature asset sink: {message}"),
                    &staging_parent,
                ));
            }
        }
    } else {
        None
    };
    steps.lap("sink_prepare");

    let mapper_state = run.mapper_state.as_mut().ok_or_else(|| {
        PhaseError::Internal(
            "evidence-bound creature execution requires initialized mapper state".to_string(),
        )
    })?;
    // Moved, not copied: nothing reads a family's candidate recipes after this.
    let mut recipes = prepared
        .iter_mut()
        .flat_map(|family| std::mem::take(&mut family.candidate_recipes))
        .collect::<Vec<_>>();
    recipes.sort_by_key(|recipe| {
        recipe
            .projection
            .source_primary_identity
            .stable_key()
            .to_ascii_lowercase()
    });
    if let Err(error) = validate_family_actor_action_ownership(&recipes) {
        return Ok(failed_evidence_bound_registry_with_cleanup(
            plan,
            &prepared[0].family_id,
            error.to_string(),
            &staging_parent,
        ));
    }
    log(format!("creature corpus: rebuilding record batches from {} recipes", recipes.len()));
    let interner = &run.interner;
    let record_families = match recipes
        .par_iter()
        .map(|recipe| recipe.rebuild_record_family_batch(interner))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())
        .and_then(|families| {
            crate::source_rig::merge_creature_record_family_batches(families)
                .map(|mut families| {
                    crate::source_rig::consolidate_legacy_creature_races(&mut families, &run.interner);
                    families
                })
                .map_err(|error| error.to_string())
        }) {
        Ok(families) => families,
        Err(error) => {
            return Ok(failed_evidence_bound_registry_with_cleanup(
                plan,
                &prepared[0].family_id,
                format!("merge creature candidate record batches: {error}"),
                &staging_parent,
            ));
        }
    };
    steps.lap("rebuild_record_batches");
    log(format!("creature corpus: preparing records of {} families", record_families.len()));
    let prepared_records = match crate::source_rig::prepare_creature_record_families_batch(
        &mut session,
        mapper_state,
        record_families,
        &run.schema_target,
        &run.interner,
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            return Ok(failed_evidence_bound_registry_with_cleanup(
                plan,
                &prepared[0].family_id,
                format!("prepare creature record batch: {error}"),
                &staging_parent,
            ));
        }
    };
    steps.lap("prepare_record_batch");
    log(format!("creature corpus: verifying {} prepared records against {} recipes", prepared_records.receipt().record_count, recipes.len()));
    let prepared_records = match crate::source_rig::prepare_creature_record_commit_batch(
        prepared_records,
        target_plugin,
        run.target.as_str(),
        &recipes,
        &run.schema_target,
        &run.interner,
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            return Ok(failed_evidence_bound_registry_with_cleanup(
                plan,
                &prepared[0].family_id,
                format!("bind creature record batch to recipes: {error}"),
                &staging_parent,
            ));
        }
    };
    steps.lap("bind_record_batch");
    log(format!("creature corpus: promoting {} data files", registrations.len()));

    let bow_stagger_races = if run.source == Game::SkyrimSe {
        match prepare_bow_stagger_rows(&recipes, &run.legacy.skyrim_bow_stagger_races, prepared_records.receipt()) {
            Ok(rows) => Some(rows),
            Err(error) => return Ok(failed_evidence_bound_registry_with_cleanup(
                plan, &prepared[0].family_id, format!("prepare creature BowStagger runtime data: {error}"), &staging_parent,
            )),
        }
    } else { None };

    let mut promoted = Vec::new();
    for (relative, staged, destination) in &registrations {
        if let Some(parent) = destination.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            rollback_replaced_recipe_files(&promoted);
            return Ok(failed_evidence_bound_registry_with_cleanup(
                plan,
                &prepared[0].family_id,
                format!(
                    "create creature output directory {}: {error}",
                    parent.display()
                ),
                &staging_parent,
            ));
        }
        let backup = if source_vfs::exists(&destination) {
            let backup = staging_parent
                .join("replaced")
                .join(path_from_canonical(relative));
            if let Some(parent) = backup.parent()
                && let Err(error) = fs::create_dir_all(parent)
            {
                rollback_replaced_recipe_files(&promoted);
                return Ok(failed_evidence_bound_registry_with_cleanup(
                    plan,
                    &prepared[0].family_id,
                    format!(
                        "create creature asset backup directory {}: {error}",
                        parent.display()
                    ),
                    &staging_parent,
                ));
            }
            if let Err(error) = fs::rename(destination, &backup) {
                rollback_replaced_recipe_files(&promoted);
                return Ok(failed_evidence_bound_registry_with_cleanup(
                    plan,
                    &prepared[0].family_id,
                    format!(
                        "back up existing creature asset {} to {}: {error}",
                        destination.display(),
                        backup.display()
                    ),
                    &staging_parent,
                ));
            }
            Some(backup)
        } else {
            None
        };
        if let Err(error) = fs::rename(staged, destination) {
            let mut rollback = rollback_replaced_recipe_files(&promoted);
            if let Some(backup) = backup.as_ref()
                && let Err(restore_error) = fs::rename(backup, destination)
            {
                rollback.push(format!(
                    "restore {} to {}: {restore_error}",
                    backup.display(),
                    destination.display()
                ));
            }
            return Ok(failed_evidence_bound_registry_with_cleanup(
                plan,
                &prepared[0].family_id,
                append_rollback_errors(
                    format!(
                        "promote creature asset {} to {}: {error}",
                        staged.display(),
                        destination.display()
                    ),
                    rollback,
                ),
                &staging_parent,
            ));
        }
        promoted.push((destination.clone(), staged.clone(), backup));
    }
    steps.lap("promote_files");
    log("creature corpus: committing asset sink".to_string());
    if let Some(prepared_sink) = prepared_sink
        && let Err(error) = prepared_sink.commit()
    {
        let rollback = rollback_replaced_recipe_files(&promoted);
        return Ok(failed_evidence_bound_registry_with_cleanup(
            plan,
            &prepared[0].family_id,
            append_rollback_errors(format!("commit creature asset sink: {error}"), rollback),
            &staging_parent,
        ));
    }

    steps.lap("sink_commit");
    log(format!("creature corpus: committing {} records", prepared_records.receipt().record_count));
    let committed = prepared_records.commit();
    steps.lap("commit_records");
    log(format!("creature corpus: writing commit registry and {} family receipts", prepared.len()));
    if let Some(rows) = bow_stagger_races {
        run.legacy.skyrim_bow_stagger_races = rows;
    }
    if let (Some(registration), Some((stage, _))) = (rider_registration, rider_staged) {
        super::creature_rider::commit_records(run, &mut session, registration, stage, mod_root)?;
    } else {
        // A receipt from an earlier run would make the magic runtime publish a rider this run lacks.
        match std::fs::remove_file(mod_root.join(super::creature_rider::REGISTRATION_RECEIPT)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(PhaseError::Internal(format!("removing stale rider receipt: {error}")));
            }
            _ => {}
        }
    }
    drop(session);
    if let Err(error) = crate::source_rig::stage_creature_record_commit_registry(
        mod_root,
        &committed,
        run.config.overwrite_existing,
    ) {
        return Err(PhaseError::Internal(format!(
            "creature target records committed but registry persistence failed: {error}"
        )));
    }
    let receipt_dir = mod_root
        .join(path_from_canonical(&plan.debug_dir))
        .join("prepared_execution");
    for family in &prepared {
        write_json(
            &receipt_dir.join(format!("{}.json", stable_family_dir(&family.family_id))),
            &family.execution.receipt,
        )?;
    }
    let _ = fs::remove_dir_all(&staging_parent);
    steps.lap("commit_registries");

    let families = prepared
        .iter()
        .map(|family| FamilyExecutionRegistry {
            family_id: family.family_id.clone(),
            staging_dir: path_display(&family.execution.staging_root),
            publish_root: family.publish_root.clone(),
            disposition: TerminalDisposition::Published,
            job_ids: vec![family.job_id.clone()],
            assets_published: family.data_files.len(),
            records_deferred: 0,
            message: None,
        })
        .collect::<Vec<_>>();
    let jobs = prepared
        .iter()
        .map(|family| JobExecutionRegistry {
            job_id: family.job_id.clone(),
            family_id: family.family_id.clone(),
            disposition: TerminalDisposition::Published,
            assets_published: family.data_files.len(),
            records_deferred: 0,
            message: None,
        })
        .collect();
    let candidates = candidate_execution_registries(plan, &families);
    Ok(BatchExecutionRegistry {
        version: PLAN_VERSION,
        mode,
        source_rejected_count: plan.corpus.rejected.len(),
        strict_aborted: false,
        candidate_disposition_counts: BTreeMap::new(),
        job_disposition_counts: BTreeMap::new(),
        family_disposition_counts: BTreeMap::new(),
        candidates,
        jobs,
        families,
    })
}

/// The signature of each record the registry reaches through the mapper seed, read from its converted master. A user mod's seed holds every
/// base record, so only the referenced ones are read.
fn retargeted_records(
    run: &crate::run::ConversionRun,
    registry: &fnv_dependencies::FnvFo3CreatureDependencyRegistry,
) -> Result<BTreeMap<fnv_catalog::StableFormKey, fnv_live::RetargetedRecord>, PhaseError> {
    let mut records = BTreeMap::new();
    for reference in registry.records.iter().flat_map(|record| &record.references) {
        let fnv_dependencies::DependencyReferenceResolution::TargetIntrinsic { signature, mapped_target } = &reference.resolution else { continue };
        let (plugin, local) = (&mapped_target.plugin, mapped_target.local);
        if signature != "retargeted" || records.contains_key(mapped_target) {
            continue;
        }
        let key = FormKey { local, plugin: run.interner.intern(plugin) };
        let record = run
            .read_target_record_if_available(key)
            .map_err(|error| PhaseError::Internal(format!("read retargeted {local:06X}@{plugin}: {error}")))?;
        // A converted master must hold its retargets; a vanilla substitute (a Fallout4.esm record) is read when the run loads it.
        let record = match record {
            Some(record) => record,
            None if run.config.converted_masters.iter().any(|master| master.eq_ignore_ascii_case(plugin)) => {
                return Err(PhaseError::Internal(format!("retargeted record {local:06X}@{plugin} is missing")));
            }
            None => continue,
        };
        records.insert(mapped_target.clone(), fnv_live::RetargetedRecord {
            signature: record.sig.as_str().to_string(),
            ranged_weapon: is_ranged_fo4_weapon(&record),
            equip_slot: record.fields.iter().find(|field| field.sig.as_str() == "ETYP").and_then(|field| match &field.value {
                FieldValue::FormKey(slot) => Some(conv_rigs::TargetFormKey::new(slot.local, run.interner.resolve(slot.plugin)?)),
                _ => None,
            }),
        });
    }
    Ok(records)
}

/// FO4 WEAP `DNAM` animation types 0-6 are melee (hand-to-hand through two-hand axe); 7+ fire or are thrown.
/// The target read keeps `struct:` subrecords as raw bytes; the animation type is the byte after Capacity.
fn is_ranged_fo4_weapon(record: &Record) -> bool {
    const FO4_WEAP_DNAM_ANIMATION_TYPE_OFFSET: usize = 54;
    let animation_type = record.fields.iter().find(|field| field.sig.as_str() == "DNAM").and_then(|field| match &field.value {
        FieldValue::Bytes(bytes) => bytes.get(FO4_WEAP_DNAM_ANIMATION_TYPE_OFFSET).copied(),
        _ => None,
    });
    record.sig.as_str() == "WEAP" && animation_type.is_some_and(|kind| kind > 6)
}

fn validate_family_actor_action_ownership(
    recipes: &[crate::source_rig::SourceRigExecutableRecipe],
) -> Result<(), ConversionError> {
    let mut by_family =
        BTreeMap::<String, Vec<&crate::source_rig::SourceRigExecutableRecipe>>::new();
    for recipe in recipes {
        by_family
            .entry(recipe.batch_intent.family_id.to_ascii_lowercase())
            .or_default()
            .push(recipe);
    }
    let mut target_keys = BTreeSet::new();
    for family in by_family.values() {
        let owners = family
            .iter()
            .copied()
            .filter(|recipe| !recipe.actor_action_records.is_empty())
            .collect::<Vec<_>>();
        let [owner] = owners.as_slice() else {
            return Err(ConversionError::InvalidData(format!(
                "creature family {:?} must have exactly one Actor Action record owner, found {}",
                family[0].batch_intent.family_id,
                owners.len()
            )));
        };
        let owner_requirements = owner
            .actor_action_records
            .iter()
            .map(|record| record.requirement.clone())
            .collect::<BTreeSet<_>>();
        for recipe in family {
            let expected = crate::source_rig::required_actor_action_records(
                &recipe.graph,
                &recipe.rig.paths.root_behavior,
            )
            .into_iter()
            .collect::<BTreeSet<_>>();
            if expected != owner_requirements {
                return Err(ConversionError::InvalidData(format!(
                    "creature family {:?} candidate {} disagrees with its Actor Action owner",
                    recipe.batch_intent.family_id,
                    recipe.projection.source_primary_identity.stable_key()
                )));
            }
        }
        for record in &owner.actor_action_records {
            let key = (
                record.form_key.plugin.to_ascii_lowercase(),
                record.form_key.local,
            );
            if !target_keys.insert(key) {
                return Err(ConversionError::InvalidData(format!(
                    "generated Actor Action IDLE {:06X}@{} is owned by more than one creature family",
                    record.form_key.local, record.form_key.plugin
                )));
            }
        }
    }
    Ok(())
}

fn prepare_evidence_bound_family(
    job: &CreatureCorpusJob,
    staging_parent: &Path,
    roots: &SourceRoots<'_>,
    interner: &StringInterner,
) -> Result<EvidenceBoundPreparedFamily, ConversionError> {
    let planned = job
        .executable_recipe
        .as_ref()
        .ok_or_else(|| ConversionError::InvalidData("job has no executable recipe".to_string()))?;
    let recipe_path = roots
        .resolve(planned.recipe_source_root, &planned.recipe_path)
        .ok_or_else(|| ConversionError::InvalidData("recipe source root is unavailable".to_string()))?;
    let recipe_json = source_vfs::read_to_string(&recipe_path)
        .map_err(|error| ConversionError::context(format!("read executable recipe {}: {error}", recipe_path.display()), error))?;
    let recipe = crate::source_rig::SourceRigExecutableRecipe::from_json(&recipe_json)
        .map_err(|error| ConversionError::context(format!("validate executable recipe: {error}"), error))?;
    let recipe_hash = recipe
        .stable_hash_blake3().map_err(ConversionError::external)?;
    if recipe_hash != planned.recipe_blake3 || recipe.batch_intent.family_id != job.family_id {
        return Err(ConversionError::InvalidData("executable recipe identity changed after discovery".to_string()));
    }
    let closure_path = roots
        .resolve(
            planned.creature_closure_receipt_source_root,
            &planned.creature_closure_receipt_path,
        )
        .ok_or_else(|| ConversionError::InvalidData("creature closure receipt source root is unavailable".to_string()))?;
    let closure_json = source_vfs::read_to_string(&closure_path).map_err(|error| {
        format!(
            "read creature closure receipt {}: {error}",
            closure_path.display()
        )
    })?;
    let closure = nif_core_native::creature_closure::CreatureClosureReceipt::parse_and_validate(
        &closure_json,
    ).map_err(ConversionError::external)?;
    if closure.receipt_hash != planned.creature_closure_receipt_blake3 {
        return Err(ConversionError::InvalidData("creature closure receipt changed after discovery".to_string()));
    }
    let closure_root = roots
        .resolve(
            planned.creature_closure_staged_data_source_root,
            &planned.creature_closure_staged_data_root,
        )
        .ok_or_else(|| ConversionError::InvalidData("creature closure staged-data root is unavailable".to_string()))?;
    let bridge = recipe
        .bridge_receipt
        .as_ref()
        .ok_or_else(|| ConversionError::InvalidData("executable recipe has no bridge receipt".to_string()))?;
    let receipts = bridge
        .artifact_receipts
        .iter()
        .map(|receipt| (receipt.runtime_path.to_ascii_lowercase(), receipt.clone()))
        .collect::<BTreeMap<_, _>>();
    let runtime_model_receipts = recipe
        .runtime_model_closure
        .as_ref()
        .map(|receipt| receipt.canonical_target_artifacts())
        .transpose().map_err(ConversionError::external)?
        .unwrap_or_default()
        .into_iter()
        .map(|receipt| (receipt.target_data_path.to_ascii_lowercase(), receipt))
        .collect::<BTreeMap<_, _>>();
    let mut artifacts = Vec::new();
    let mut runtime_model_artifacts = Vec::new();
    for artifact in &planned.converted_artifacts {
        let path = roots
            .resolve(artifact.source_root, &artifact.source_path)
            .ok_or_else(|| ConversionError::InvalidData(format!("source root unavailable for {}", artifact.source_path)))?;
        let bytes = source_vfs::read(&path)
            .map_err(|error| ConversionError::context(format!("read converted artifact {}: {error}", path.display()), error))?;
        if blake3::hash(&bytes).to_hex().to_string() != artifact.source_blake3 {
            return Err(ConversionError::InvalidData(format!(
                "converted artifact changed after discovery: {}",
                path.display()
            )));
        }
        let key = artifact.runtime_path.to_ascii_lowercase();
        match (receipts.get(&key), runtime_model_receipts.get(&key)) {
            (Some(receipt), None) => artifacts.push(crate::source_rig::SourceRigArtifactInput {
                path,
                receipt: receipt.clone(),
            }),
            (None, Some(receipt)) => runtime_model_artifacts.push(
                crate::source_rig::SourceRigRuntimeModelArtifactInput {
                    path,
                    receipt: receipt.clone(),
                },
            ),
            (Some(_), Some(_)) => {
                return Err(ConversionError::InvalidData(format!(
                    "converted artifact {} is assigned to both source-rig and runtime-model closures",
                    artifact.runtime_path
                )));
            }
            (None, None) => {
                return Err(ConversionError::InvalidData(format!(
                    "recipe no longer requires converted artifact {}",
                    artifact.runtime_path
                )));
            }
        }
    }
    let staging_root = staging_parent.join(stable_family_dir(&job.family_id));
    let execution = crate::source_rig::prepare_source_rig_execution_with_runtime_models(
        &recipe_path,
        &artifacts,
        &runtime_model_artifacts,
        &crate::source_rig::SourceRigCreatureClosureInput {
            receipt_json: closure_json,
            staged_data_root: closure_root,
        },
        &staging_root,
        interner,
    ).map_err(ConversionError::external)?;
    let mut data_files = prepared_execution_data_files(&execution, &closure)?;
    // The bridge plays `.b21clip` copies; no converted HKX ships.
    data_files.retain(|(relative, _)| !has_extension(relative, "hkx"));
    let candidate_recipes = if job.candidate_recipes.is_empty() {
        vec![recipe.clone()]
    } else {
        job.candidate_recipes
            .iter()
            .map(|candidate| {
                if candidate.recipe_source_root == planned.recipe_source_root
                    && candidate.recipe_path == planned.recipe_path
                    && candidate.recipe_blake3 == planned.recipe_blake3
                    && candidate
                        .source_key
                        .eq_ignore_ascii_case(&planned.source_key)
                {
                    Ok(recipe.clone())
                } else {
                    load_candidate_recipe(candidate, roots)
                }
            })
            .collect::<Result<Vec<_>, ConversionError>>()?
    };
    if candidate_recipes
        .iter()
        .any(|candidate| candidate.batch_intent.family_id != job.family_id)
    {
        return Err(ConversionError::InvalidData("candidate recipe record family differs from its owning bundle".to_string()));
    }
    Ok(EvidenceBoundPreparedFamily {
        family_id: job.family_id.clone(),
        job_id: job.job_id.clone(),
        publish_root: family_publish_root(&recipe),
        candidate_recipes,
        execution,
        data_files,
    })
}

fn load_candidate_recipe(
    planned: &PlannedCandidateRecipe,
    roots: &SourceRoots<'_>,
) -> Result<crate::source_rig::SourceRigExecutableRecipe, ConversionError> {
    let path = roots
        .resolve(planned.recipe_source_root, &planned.recipe_path)
        .ok_or_else(|| ConversionError::InvalidData("candidate recipe source root is unavailable".to_string()))?;
    let json = source_vfs::read_to_string(&path)
        .map_err(|error| ConversionError::context(format!("read candidate recipe {}: {error}", path.display()), error))?;
    let recipe = crate::source_rig::SourceRigExecutableRecipe::from_json(&json)
        .map_err(|error| ConversionError::context(format!("validate candidate recipe: {error}"), error))?;
    let hash = recipe
        .stable_hash_blake3().map_err(ConversionError::external)?;
    if hash != planned.recipe_blake3
        || recipe_source_root_key(&recipe) != planned.source_root_key
        || !recipe
            .projection
            .source_primary_identity
            .stable_key()
            .eq_ignore_ascii_case(&planned.source_key)
    {
        return Err(ConversionError::InvalidData(format!(
            "candidate recipe {} identity changed after discovery",
            planned.source_key
        )));
    }
    Ok(recipe)
}

fn prepared_execution_data_files(
    execution: &crate::source_rig::PreparedSourceRigExecution,
    closure: &nif_core_native::creature_closure::CreatureClosureReceipt,
) -> Result<Vec<(String, PathBuf)>, ConversionError> {
    let mut files = BTreeMap::new();
    for artifact in &execution.receipt.source_artifacts {
        insert_prepared_data_file(
            &mut files,
            format!("Meshes/{}", artifact.runtime_path.replace('\\', "/")),
            execution
                .staging_root
                .join(path_from_runtime(&artifact.runtime_path)),
        )?;
    }
    for artifact in &execution.receipt.runtime_model_artifacts {
        insert_prepared_data_file(
            &mut files,
            artifact.target_data_path.replace('\\', "/"),
            execution
                .staging_root
                .join(path_from_runtime(&artifact.target_data_path)),
        )?;
    }
    for artifact in &closure.artifacts {
        let relative = canonical_relative(
            &artifact.target_data_relative_path,
            "creature closure target",
        ).map_err(ConversionError::external)?;
        let runtime = relative
            .strip_prefix("meshes/")
            .or_else(|| relative.strip_prefix("Meshes/"))
            .unwrap_or(&relative)
            .to_string();
        insert_prepared_data_file(
            &mut files,
            relative,
            execution.staging_root.join(path_from_canonical(&runtime)),
        )?;
    }
    for (relative, path) in files.values() {
        let metadata = fs::metadata(path)
            .map_err(|error| ConversionError::context(format!("prepared asset {} is missing: {error}", path.display()), error))?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(ConversionError::InvalidData(format!("prepared asset is empty: {}", path.display())));
        }
        if relative.trim().is_empty() {
            return Err(ConversionError::InvalidData("prepared asset has an empty data path".to_string()));
        }
    }
    Ok(files.into_values().collect())
}

fn insert_prepared_data_file(
    files: &mut BTreeMap<String, (String, PathBuf)>,
    relative: String,
    path: PathBuf,
) -> Result<(), ConversionError> {
    let relative =
        canonical_relative(&relative, "prepared data target").map_err(ConversionError::external)?;
    let key = relative.to_ascii_lowercase();
    if files.insert(key, (relative.clone(), path)).is_some() {
        return Err(ConversionError::Conflict(format!("duplicate prepared data target {relative}")));
    }
    Ok(())
}

fn register_prepared_data_file(
    registrations: &mut BTreeMap<String, (String, PathBuf, PathBuf)>,
    relative: String,
    staged: PathBuf,
    destination: PathBuf,
    overwrite_existing: bool,
) -> Result<(), ConversionError> {
    let key = relative.to_ascii_lowercase();
    if let Some((_, existing_staged, _)) = registrations.get(&key) {
        let existing_bytes = source_vfs::read(existing_staged).map_err(|error| {
            format!(
                "read shared prepared data target {}: {error}",
                existing_staged.display()
            )
        })?;
        let staged_bytes = source_vfs::read(&staged).map_err(|error| {
            format!(
                "read shared prepared data target {}: {error}",
                staged.display()
            )
        })?;
        if existing_bytes == staged_bytes {
            return Ok(());
        }
        return Err(ConversionError::Conflict(format!("conflicting prepared data target {relative}")));
    }
    if source_vfs::exists(&destination) && !overwrite_existing {
        return Err(ConversionError::Conflict(format!(
            "prepared data target already exists: {}",
            destination.display()
        )));
    }
    registrations.insert(key, (relative, staged, destination));
    Ok(())
}

fn path_from_runtime(value: &str) -> PathBuf {
    value.replace('/', "\\").split('\\').collect()
}

fn family_publish_root(recipe: &crate::source_rig::SourceRigExecutableRecipe) -> String {
    let project = recipe.rig.paths.project.replace('\\', "/");
    let parent = project
        .rsplit_once('/')
        .map(|(parent, _)| parent)
        .unwrap_or("");
    format!("Meshes/{parent}")
}

fn rollback_replaced_recipe_files(promoted: &[(PathBuf, PathBuf, Option<PathBuf>)]) -> Vec<String> {
    let mut errors = Vec::new();
    for (destination, staged, backup) in promoted.iter().rev() {
        if let Some(parent) = staged.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(error) = fs::rename(destination, staged) {
            errors.push(format!(
                "rollback {} to {}: {error}",
                destination.display(),
                staged.display()
            ));
        }
        if let Some(backup) = backup
            && let Err(error) = fs::rename(backup, destination)
        {
            errors.push(format!(
                "restore {} to {}: {error}",
                backup.display(),
                destination.display()
            ));
        }
    }
    errors
}

pub(crate) fn project_recipe_stagger(
    recipe: &crate::source_rig::SourceRigExecutableRecipe,
) -> Result<crate::skyrimse_fo4_runtime::bow_stagger::ProjectedRaceStagger, ConversionError> {
    use crate::skyrimse_fo4_runtime::bow_stagger::{ProjectedAttackStagger, ProjectedRaceStagger};
    if !recipe.projection.source_primary_identity.namespace.eq_ignore_ascii_case("skyrimse") {
        return Err(ConversionError::InvalidData("BowStagger source creature is not Skyrim".into()));
    }
    let race = recipe.projection.base.form_keys.race.clone();
    if !race.plugin.eq_ignore_ascii_case(&recipe.projection.base.target_plugin) {
        return Err(ConversionError::InvalidData("BowStagger race is outside the converted output plugin".into()));
    }
    let mut attacks = Vec::new();
    let mut events = BTreeSet::new();
    for attack in &recipe.projection.attacks {
        let Some(source) = &attack.target_data.source_atkd else { continue };
        let stagger = f32::from_bits(source.stagger_bits);
        if source.schema_id != "skyrimse-race-atkd-v1" || !stagger.is_finite()
            || attack.event.is_empty() || source.event.is_empty() || !events.insert(attack.event.to_ascii_lowercase()) {
            return Err(ConversionError::Conflict("BowStagger attack has invalid source ATKD evidence or duplicate target event".into()));
        }
        attacks.push(ProjectedAttackStagger { event: attack.event.clone(), source_event: source.event.clone(), stagger });
    }
    attacks.sort_by_key(|attack| attack.event.to_ascii_lowercase());
    Ok(ProjectedRaceStagger { race, attacks })
}

pub(crate) fn prepare_bow_stagger_rows(
    recipes: &[crate::source_rig::SourceRigExecutableRecipe],
    current: &[crate::skyrimse_fo4_runtime::bow_stagger::ProjectedRaceStagger],
    receipt: &crate::source_rig::CreatureRecordBatchReceipt,
) -> Result<Vec<crate::skyrimse_fo4_runtime::bow_stagger::ProjectedRaceStagger>, ConversionError> {
    let mut rows = BTreeMap::new();
    for row in current.iter().cloned().chain(recipes.iter().map(project_recipe_stagger).collect::<Result<Vec<_>, _>>()?) {
        let key = (row.race.plugin.to_ascii_lowercase(), row.race.local);
        if let Some(previous) = rows.insert(key, row.clone()) {
            if previous != row { return Err(ConversionError::Conflict("conflicting BowStagger source attacks for one target race".into())); }
        }
    }
    for recipe in recipes {
        let row = &rows[&(recipe.projection.base.form_keys.race.plugin.to_ascii_lowercase(), recipe.projection.base.form_keys.race.local)];
        let race = receipt.families.iter().flat_map(|family| &family.races).find(|race|
            race.form_key.local == row.race.local && race.form_key.plugin.eq_ignore_ascii_case(&row.race.plugin))
            .ok_or(ConversionError::InvalidData("BowStagger race is absent from the atomic creature record batch".into()))?;
        if row.attacks.iter().any(|attack| !race.attack_events.iter().any(|event| event.eq_ignore_ascii_case(&attack.event))) {
            return Err(ConversionError::InvalidData("BowStagger target attack event is absent from the emitted RACE".into()));
        }
    }
    Ok(rows.into_values().collect())
}

fn candidate_execution_registries(
    plan: &CreatureCorpusExecutionPlan,
    families: &[FamilyExecutionRegistry],
) -> Vec<CandidateExecutionRegistry> {
    let dispositions = families
        .iter()
        .map(|family| (family.family_id.to_ascii_lowercase(), family))
        .collect::<BTreeMap<_, _>>();
    let mut candidates = BTreeMap::<String, CandidateExecutionRegistry>::new();
    for job in &plan.jobs {
        let family = dispositions
            .get(&job.family_id.to_ascii_lowercase())
            .expect("validated job family has an execution disposition");
        let source_keys = if job.executable_recipe.is_some() {
            effective_candidate_recipes(job)
                .into_iter()
                .map(|recipe| recipe.source_root_key.unwrap_or(recipe.source_key))
                .collect::<Vec<_>>()
        } else {
            vec![job.source_key.clone()]
        };
        for source_key in source_keys {
            let candidate = CandidateExecutionRegistry {
                source_key: source_key.clone(), owner_family_id: job.family_id.clone(),
                disposition: family.disposition, message: family.message.clone(),
            };
            let entry = candidates.entry(source_key.to_ascii_lowercase()).or_insert_with(|| candidate.clone());
            let severity = |disposition| match disposition {
                TerminalDisposition::Published => 0, TerminalDisposition::AbortedStrict => 1,
                TerminalDisposition::UnsupportedCapability => 2, TerminalDisposition::Failed => 3,
            };
            if severity(candidate.disposition) > severity(entry.disposition) { *entry = candidate; }
        }
    }
    candidates.into_values().collect()
}

/// Players see only this line, so it carries the family's own message: it names the file.
fn strict_abort_message(registry: &BatchExecutionRegistry, registry_path: &Path) -> String {
    let failed = registry.families.iter().find(|family| family.disposition != TerminalDisposition::AbortedStrict);
    let (family, message) = failed.map_or(("?", "no message"), |family| (family.family_id.as_str(), family.message.as_deref().unwrap_or("no message")));
    format!("creature {family}: {message} (details: {})", registry_path.display())
}

fn failed_evidence_bound_registry(
    plan: &CreatureCorpusExecutionPlan,
    failed_family: &str,
    message: String,
) -> BatchExecutionRegistry {
    let families = plan
        .jobs
        .iter()
        .map(|job| {
            let failed = job.family_id == failed_family;
            FamilyExecutionRegistry {
                family_id: job.family_id.clone(),
                staging_dir: String::new(),
                publish_root: job.publish_root.clone(),
                disposition: if failed {
                    TerminalDisposition::Failed
                } else {
                    TerminalDisposition::AbortedStrict
                },
                job_ids: vec![job.job_id.clone()],
                assets_published: 0,
                records_deferred: 0,
                message: Some(if failed {
                    message.clone()
                } else {
                    format!("strict creature batch aborted after {failed_family}: {message}")
                }),
            }
        })
        .collect::<Vec<_>>();
    let jobs = families
        .iter()
        .map(|family| JobExecutionRegistry {
            job_id: family.job_ids[0].clone(),
            family_id: family.family_id.clone(),
            disposition: family.disposition,
            assets_published: 0,
            records_deferred: 0,
            message: family.message.clone(),
        })
        .collect();
    let candidates = candidate_execution_registries(plan, &families);
    BatchExecutionRegistry {
        version: PLAN_VERSION,
        mode: ExecutionMode::Strict,
        source_rejected_count: plan.corpus.rejected.len(),
        strict_aborted: true,
        candidate_disposition_counts: BTreeMap::new(),
        job_disposition_counts: BTreeMap::new(),
        family_disposition_counts: BTreeMap::new(),
        candidates,
        jobs,
        families,
    }
}

fn failed_evidence_bound_registry_with_cleanup(
    plan: &CreatureCorpusExecutionPlan,
    failed_family: &str,
    message: String,
    staging_parent: &Path,
) -> BatchExecutionRegistry {
    let message = match fs::remove_dir_all(staging_parent) {
        Ok(()) => message,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => message,
        Err(error) => format!(
            "{message}; remove failed creature staging {}: {error}",
            staging_parent.display()
        ),
    };
    failed_evidence_bound_registry(plan, failed_family, message)
}

fn execute_batch(
    plan: &CreatureCorpusExecutionPlan,
    mode: ExecutionMode,
    mod_root: &Path,
    roots: &SourceRoots<'_>,
    sink: Option<&crate::sinks::SinkSet>,
    stager: &dyn ArtifactStager,
) -> Result<BatchExecutionRegistry, PhaseError> {
    let staging_root = mod_root
        .join(path_from_canonical(&plan.debug_dir))
        .join("staging")
        .join(stable_batch_id(plan));
    fs::create_dir_all(&staging_root).map_err(file_error(&staging_root))?;

    let mut grouped = BTreeMap::<String, Vec<&CreatureCorpusJob>>::new();
    for job in &plan.jobs {
        grouped.entry(job.family_id.clone()).or_default().push(job);
    }

    let mut staged = Vec::new();
    for (family_id, jobs) in grouped {
        let staging_dir = staging_root.join(stable_family_dir(&family_id));
        let result = stage_family(&family_id, &jobs, &staging_dir, roots, stager);
        staged.push((family_id, jobs, staging_dir, result));
    }

    let has_failure = staged.iter().any(|(_, _, _, result)| result.is_err());
    let mut strict_aborted = mode == ExecutionMode::Strict && has_failure;
    let mut strict_publish_failure = None;
    if mode == ExecutionMode::Strict && !has_failure {
        let ready = staged
            .iter()
            .filter_map(|(family_id, _, _, result)| {
                result
                    .as_ref()
                    .ok()
                    .map(|staged| (family_id.as_str(), staged))
            })
            .collect::<Vec<_>>();
        if let Err(failure) = publish_strict_batch(&ready, mod_root, sink) {
            strict_aborted = true;
            strict_publish_failure = Some(failure);
        }
    }
    let mut families = Vec::new();
    let mut jobs_registry = Vec::new();

    for (family_id, jobs, staging_dir, result) in staged {
        let job_ids = jobs
            .iter()
            .map(|job| job.job_id.clone())
            .collect::<Vec<_>>();
        let publish_root = jobs
            .first()
            .map(|job| job.publish_root.clone())
            .unwrap_or_default();
        let records_deferred = jobs
            .iter()
            .flat_map(|job| &job.artifacts)
            .filter(|artifact| artifact.kind.is_record())
            .count();

        let (disposition, assets_published, message) = match result {
            Err(failure) => (failure.disposition, 0, Some(failure.message)),
            Ok(staged_family) if mode == ExecutionMode::Strict => {
                if let Some(failure) = &strict_publish_failure {
                    let disposition = if failure.family_id == family_id {
                        TerminalDisposition::Failed
                    } else {
                        TerminalDisposition::AbortedStrict
                    };
                    (disposition, 0, Some(failure.message.clone()))
                } else if strict_aborted {
                    (
                        TerminalDisposition::AbortedStrict,
                        0,
                        Some("another family failed in strict mode".to_string()),
                    )
                } else {
                    (
                        TerminalDisposition::Published,
                        staged_family.assets.len(),
                        None,
                    )
                }
            }
            Ok(staged_family) => match publish_family(&staged_family, mod_root, sink) {
                Ok(count) => (TerminalDisposition::Published, count, None),
                Err(message) => (TerminalDisposition::Failed, 0, Some(message.to_string())),
            },
        };

        for job in jobs {
            let job_assets = if disposition == TerminalDisposition::Published {
                job.artifacts
                    .iter()
                    .filter(|artifact| !artifact.kind.is_record())
                    .count()
            } else {
                0
            };
            let job_records = if disposition == TerminalDisposition::Published {
                job.artifacts
                    .iter()
                    .filter(|artifact| artifact.kind.is_record())
                    .count()
            } else {
                0
            };
            jobs_registry.push(JobExecutionRegistry {
                job_id: job.job_id.clone(),
                family_id: family_id.clone(),
                disposition,
                assets_published: job_assets,
                records_deferred: job_records,
                message: message.clone(),
            });
        }
        families.push(FamilyExecutionRegistry {
            family_id,
            staging_dir: path_display(&staging_dir),
            publish_root,
            disposition,
            job_ids,
            assets_published,
            records_deferred: if disposition == TerminalDisposition::Published {
                records_deferred
            } else {
                0
            },
            message,
        });
    }

    let candidates = candidate_execution_registries(plan, &families);
    Ok(BatchExecutionRegistry {
        version: PLAN_VERSION,
        mode,
        source_rejected_count: plan.corpus.rejected.len(),
        strict_aborted,
        candidate_disposition_counts: BTreeMap::new(),
        job_disposition_counts: BTreeMap::new(),
        family_disposition_counts: BTreeMap::new(),
        candidates,
        jobs: jobs_registry,
        families,
    })
}

struct StagedFamily {
    publish_root: String,
    staged_publish_root: PathBuf,
    assets: Vec<String>,
}

#[derive(Debug)]
struct FamilyFailure {
    disposition: TerminalDisposition,
    message: String,
}

struct StrictPublishFailure {
    family_id: String,
    message: String,
}

fn stage_family(
    family_id: &str,
    jobs: &[&CreatureCorpusJob],
    staging_dir: &Path,
    roots: &SourceRoots<'_>,
    stager: &dyn ArtifactStager,
) -> Result<StagedFamily, FamilyFailure> {
    let publish_roots = jobs
        .iter()
        .map(|job| job.publish_root.as_str())
        .collect::<BTreeSet<_>>();
    if publish_roots.len() != 1 {
        return Err(FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!("family {family_id} has multiple publish roots"),
        });
    }
    if let Some(job) = jobs
        .iter()
        .find(|job| job.adapter == CreatureAdapterProfile::UnsupportedCapability)
    {
        return Err(FamilyFailure {
            disposition: TerminalDisposition::UnsupportedCapability,
            message: format!(
                "job {} requires unsupported capability {}",
                job.job_id,
                job.unsupported_capability
                    .as_deref()
                    .unwrap_or("creature_adapter")
            ),
        });
    }
    if let Some((job, issue)) = jobs
        .iter()
        .find_map(|job| job.preflight_issues.first().map(|issue| (*job, issue)))
    {
        return Err(FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!("job {} failed preflight: {issue:?}", job.job_id),
        });
    }

    let publish_root = (*publish_roots.iter().next().expect("one publish root")).to_string();
    let publish_tree = staging_dir.join("publish");
    let records_tree = staging_dir.join("records");
    let mut assets = Vec::new();

    let mut skeleton_receipt = None;
    for job in jobs {
        for artifact in job
            .artifacts
            .iter()
            .filter(|artifact| is_source_rig_skeleton_conversion(artifact))
        {
            if skeleton_receipt.is_some() {
                return Err(FamilyFailure {
                    disposition: TerminalDisposition::Failed,
                    message: format!(
                        "family {family_id} declares more than one source-owned animation skeleton"
                    ),
                });
            }
            let (source, _) = read_planned_source(artifact, roots)?;
            assets.push(artifact.target_path.clone());
            let destination = publish_tree.join(path_from_canonical(&artifact.target_path));
            skeleton_receipt = Some(stage_source_rig_skeleton(artifact, &source, &destination)?);
        }
    }

    for job in jobs {
        for artifact in &job.artifacts {
            if is_source_rig_skeleton_conversion(artifact) {
                continue;
            }
            let (source, bytes) = read_planned_source(artifact, roots)?;
            let destination = if artifact.kind.is_record() {
                records_tree.join(path_from_canonical(&artifact.target_path))
            } else {
                assets.push(artifact.target_path.clone());
                publish_tree.join(path_from_canonical(&artifact.target_path))
            };
            if is_source_rig_nif_conversion(artifact) {
                stage_source_rig_nif(job, artifact, &source, &destination)?;
            } else if is_fnv_kf_conversion(artifact) {
                let skeleton = skeleton_receipt.as_ref().ok_or_else(|| FamilyFailure {
                    disposition: TerminalDisposition::Failed,
                    message: format!(
                        "family {family_id} cannot convert KF {} without its staged source-owned skeleton receipt",
                        artifact.source_path
                    ),
                })?;
                stage_fnv_kf(job, artifact, &bytes, skeleton, &destination)?;
            } else {
                stager
                    .stage(&source, &destination)
                    .map_err(|message| FamilyFailure {
                        disposition: TerminalDisposition::Failed,
                        message: format!("stage {}: {message}", artifact.target_path),
                    })?;
            }
        }
    }
    audit_staged_family(jobs, &publish_tree, &records_tree).map_err(|message| FamilyFailure {
        disposition: TerminalDisposition::Failed,
        message: message.to_string(),
    })?;
    if jobs
        .iter()
        .flat_map(|job| &job.artifacts)
        .any(|artifact| artifact.kind.is_record())
    {
        return Err(FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: "atomic creature record batch was staged but has no committed CreatureRecordBatchReceipt/record_commit_registry.json"
                .to_string(),
        });
    }
    Ok(StagedFamily {
        staged_publish_root: publish_tree.join(path_from_canonical(&publish_root)),
        publish_root,
        assets,
    })
}

fn read_planned_source(
    artifact: &PlannedArtifact,
    roots: &SourceRoots<'_>,
) -> Result<(PathBuf, Vec<u8>), FamilyFailure> {
    let source = roots
        .resolve(artifact.source_root, &artifact.source_path)
        .ok_or_else(|| FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!("source root unavailable for {}", artifact.source_path),
        })?;
    let bytes = source_vfs::read(&source).map_err(|error| FamilyFailure {
        disposition: TerminalDisposition::Failed,
        message: format!("read {}: {error}", source.display()),
    })?;
    if bytes.is_empty() {
        return Err(FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!("empty source artifact {}", source.display()),
        });
    }
    if let Some(expected) = &artifact.source_blake3 {
        let actual = blake3::hash(&bytes).to_hex().to_string();
        if &actual != expected {
            return Err(FamilyFailure {
                disposition: TerminalDisposition::Failed,
                message: format!(
                    "source artifact changed after preflight: {}",
                    source.display()
                ),
            });
        }
    }
    Ok((source, bytes))
}

fn is_source_rig_nif_conversion(artifact: &PlannedArtifact) -> bool {
    artifact.source_root == ArtifactSourceRoot::SourceExtracted
        && artifact.kind.is_nif()
        && has_extension(&artifact.source_path, "nif")
}

fn is_source_rig_skeleton_conversion(artifact: &PlannedArtifact) -> bool {
    artifact.source_root == ArtifactSourceRoot::SourceExtracted
        && artifact.kind == ArtifactKind::SkeletonHkx
        && has_extension(&artifact.source_path, "nif")
}

fn is_fnv_kf_conversion(artifact: &PlannedArtifact) -> bool {
    artifact.source_root == ArtifactSourceRoot::SourceExtracted
        && matches!(
            artifact.kind,
            ArtifactKind::IdleHkx | ArtifactKind::LocomotionHkx | ArtifactKind::MeleeHkx
        )
        && has_extension(&artifact.source_path, "kf")
}

fn stage_source_rig_nif(
    job: &CreatureCorpusJob,
    artifact: &PlannedArtifact,
    source: &Path,
    destination: &Path,
) -> Result<(), FamilyFailure> {
    let source_game = job
        .source_key
        .split('|')
        .next()
        .filter(|value| matches!(*value, "skyrimse" | "fnv" | "fo3" | "oblivion"))
        .ok_or_else(|| FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!(
                "job {} has no supported source game in {}",
                job.job_id, job.source_key
            ),
        })?;
    let kind = match artifact.kind {
        ArtifactKind::SkeletonNif => nif_core_native::convert_file::SourceRigNifKind::Skeleton,
        ArtifactKind::VisualNif => nif_core_native::convert_file::SourceRigNifKind::Body,
        _ => {
            return Err(FamilyFailure {
                disposition: TerminalDisposition::Failed,
                message: format!(
                    "artifact {} is not a source-rig NIF conversion",
                    artifact.target_path
                ),
            });
        }
    };
    let receipt = nif_core_native::convert_file::stage_preserve_source_rig_nif(
        kind,
        source,
        destination,
        &artifact.target_path,
        source_game,
        None,
        &nif_core_native::convert_file::ConvertFileOptions::default(),
    )
    .map_err(|error| FamilyFailure {
        disposition: TerminalDisposition::Failed,
        message: format!("convert source-rig NIF {}: {error}", source.display()),
    })?;
    if receipt.output_provenance
        != nif_core_native::convert_file::SourceRigNifOutputProvenance::PreserveSourceRigConversion
        || receipt.output_len == 0
        || !receipt.staged_target_path.as_path().eq(destination)
    {
        return Err(FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!(
                "source-rig NIF receipt did not close {}",
                artifact.target_path
            ),
        });
    }
    Ok(())
}

fn stage_source_rig_skeleton(
    artifact: &PlannedArtifact,
    source: &Path,
    destination: &Path,
) -> Result<crate::phase::skeleton::SourceRigSkeletonArtifactReceipt, FamilyFailure> {
    let skeleton_name = artifact
        .skeleton_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!(
                "source-rig skeleton {} has no explicit skeleton_name",
                artifact.target_path
            ),
        })?;
    let output_path = artifact
        .target_path
        .strip_prefix("Meshes/")
        .or_else(|| artifact.target_path.strip_prefix("meshes/"))
        .ok_or_else(|| FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!(
                "source-rig skeleton target is not data-relative under Meshes/: {}",
                artifact.target_path
            ),
        })?;
    let receipt = crate::phase::skeleton::convert_source_owned_skeleton_artifact(
        source,
        output_path,
        skeleton_name,
        &artifact.float_slot_names,
    )
    .map_err(|error| FamilyFailure {
        disposition: TerminalDisposition::Failed,
        message: format!(
            "convert source-owned skeleton {}: {error}",
            source.display()
        ),
    })?;
    if !receipt
        .data_relative_path
        .eq_ignore_ascii_case(&artifact.target_path)
        || receipt.hkx_bytes.is_empty()
        || receipt.hkx_blake3 != blake3::hash(&receipt.hkx_bytes).to_hex().to_string()
    {
        return Err(FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!(
                "source-rig skeleton receipt did not close {}",
                artifact.target_path
            ),
        });
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!("create skeleton staging directory: {error}"),
        })?;
    }
    fs::write(destination, &receipt.hkx_bytes).map_err(|error| FamilyFailure {
        disposition: TerminalDisposition::Failed,
        message: format!("write staged skeleton {}: {error}", destination.display()),
    })?;
    Ok(receipt)
}

fn stage_fnv_kf(
    job: &CreatureCorpusJob,
    artifact: &PlannedArtifact,
    kf_bytes: &[u8],
    skeleton: &crate::phase::skeleton::SourceRigSkeletonArtifactReceipt,
    destination: &Path,
) -> Result<(), FamilyFailure> {
    let source_game = match job.source_key.split('|').next() {
        Some("fnv") => fnv_catalog::LegacyCreatureGame::Fnv,
        Some("fo3") => fnv_catalog::LegacyCreatureGame::Fo3,
        Some("oblivion") => fnv_catalog::LegacyCreatureGame::Oblivion,
        _ => {
            return Err(FamilyFailure {
                disposition: TerminalDisposition::Failed,
                message: format!(
                    "job {} is not an FNV/FO3 source for KF {}",
                    job.job_id, artifact.source_path
                ),
            });
        }
    };
    let selected_sequence_index = artifact.sequence_index.ok_or_else(|| FamilyFailure {
        disposition: TerminalDisposition::Failed,
        message: format!("KF {} has no selected sequence index", artifact.source_path),
    })?;
    let evidence = fnv_motion::parse_creature_kf_evidence(
        kf_bytes,
        &artifact.source_path,
        source_game,
        Some(selected_sequence_index),
        Some(fnv_motion::CreatureKfSkeletonContract {
            skeleton_path: &skeleton.runtime_path,
            ordered_bone_names: &skeleton.ordered_bone_names,
            ordered_float_slot_names: &skeleton.float_slot_names,
        }),
    )
    .map_err(|error| FamilyFailure {
        disposition: TerminalDisposition::Failed,
        message: format!("parse source KF {}: {error}", artifact.source_path),
    })?;
    let sequence = match &evidence.sequence {
        fnv_motion::KfParseEvidence::Parsed(sequence) => sequence,
        other => {
            return Err(FamilyFailure {
                disposition: TerminalDisposition::Failed,
                message: format!(
                    "source KF {} did not produce parsed evidence: {other:?}",
                    artifact.source_path
                ),
            });
        }
    };
    if sequence.binding.compatibility != fnv_motion::BindingCompatibility::Verified {
        return Err(FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!(
                "source KF {} binding is not verified: {:?}",
                artifact.source_path, sequence.binding.compatibility_detail
            ),
        });
    }
    let extracted_motion_policy = match &sequence.root_motion {
        fnv_motion::RootMotionEvidence::None | fnv_motion::RootMotionEvidence::Stationary { .. } | fnv_motion::RootMotionEvidence::Planar { .. }
            if source_game == fnv_catalog::LegacyCreatureGame::Oblivion => crate::phase::animations::FnvExtractedMotionPolicy::ExtractPlanarActorMotion,
        fnv_motion::RootMotionEvidence::None
        | fnv_motion::RootMotionEvidence::Stationary { .. } => {
            crate::phase::animations::FnvExtractedMotionPolicy::RejectNonzero
        }
        fnv_motion::RootMotionEvidence::Planar { .. } => {
            crate::phase::animations::FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame
        }
        fnv_motion::RootMotionEvidence::Unknown => {
            return Err(FamilyFailure {
                disposition: TerminalDisposition::Failed,
                message: format!("source KF {} has unknown root motion", artifact.source_path),
            });
        }
        fnv_motion::RootMotionEvidence::Unsupported { detail, .. } => {
            return Err(FamilyFailure {
                disposition: TerminalDisposition::Failed,
                message: format!(
                    "source KF {} has unsupported root motion: {detail}",
                    artifact.source_path
                ),
            });
        }
    };
    let output_clip_path = artifact
        .target_path
        .strip_prefix("Meshes/")
        .or_else(|| artifact.target_path.strip_prefix("meshes/"))
        .ok_or_else(|| FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!(
                "KF target is not data-relative under Meshes/: {}",
                artifact.target_path
            ),
        })?
        .replace('\\', "/");
    let event_map = artifact
        .event_map
        .iter()
        .map(|(source, target)| (source.clone(), target.clone()))
        .collect::<HashMap<_, _>>();
    let staged = crate::phase::animations::stage_fnv_creature_kf(
        kf_bytes,
        crate::phase::animations::FnvKfStageRequest {
            source_kf: &artifact.source_path,
            output_clip_path: &output_clip_path,
            sequence_index: Some(selected_sequence_index),
            skeleton: crate::phase::animations::FnvKfSkeletonContract {
                skeleton_path: &skeleton.runtime_path,
                ordered_bone_names: &skeleton.ordered_bone_names,
                ordered_float_slot_names: &skeleton.float_slot_names,
            },
            reference_skeleton_hkx: &skeleton.hkx_bytes,
            original_skeleton_name: &skeleton.skeleton_name,
            event_map: &event_map,
            target_sample_rate_hz: artifact.target_sample_rate_hz,
            extracted_motion_policy,
            attack_kind: None,
            automatic_attack: None,
            attack_playback_speed: None,
            equipment_index: None,
            omit_unbound_overlay_tracks: false,
        },
    )
    .map_err(|error| FamilyFailure {
        disposition: TerminalDisposition::Failed,
        message: format!("convert source KF {}: {error}", artifact.source_path),
    })?;
    if staged.hkx_bytes.is_empty()
        || staged.receipt.sequence_index != selected_sequence_index
        || !staged
            .receipt
            .output_clip_path
            .replace('\\', "/")
            .eq_ignore_ascii_case(&output_clip_path)
        || staged.receipt.runtime_skeleton_path != skeleton.runtime_path
        || staged.receipt.original_skeleton_name != skeleton.skeleton_name
    {
        return Err(FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!(
                "KF conversion receipt did not close {}",
                artifact.target_path
            ),
        });
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| FamilyFailure {
            disposition: TerminalDisposition::Failed,
            message: format!("create KF staging directory: {error}"),
        })?;
    }
    fs::write(destination, &staged.hkx_bytes).map_err(|error| FamilyFailure {
        disposition: TerminalDisposition::Failed,
        message: format!("write staged KF {}: {error}", destination.display()),
    })
}

fn audit_staged_family(
    jobs: &[&CreatureCorpusJob],
    publish_tree: &Path,
    records_tree: &Path,
) -> Result<(), ConversionError> {
    let mut expected_assets = BTreeSet::new();
    let mut expected_records = BTreeSet::new();
    for artifact in jobs.iter().flat_map(|job| &job.artifacts) {
        let destination = if artifact.kind.is_record() {
            expected_records.insert(artifact.target_path.to_ascii_lowercase());
            records_tree.join(path_from_canonical(&artifact.target_path))
        } else {
            expected_assets.insert(artifact.target_path.to_ascii_lowercase());
            publish_tree.join(path_from_canonical(&artifact.target_path))
        };
        let metadata = fs::metadata(&destination)
            .map_err(|error| ConversionError::context(format!("closure missing {}: {error}", destination.display()), error))?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(ConversionError::InvalidData(format!(
                "closure artifact is not a non-empty file: {}",
                destination.display()
            )));
        }
        if artifact.kind.is_hkx() && !has_extension(&artifact.target_path, "hkx") {
            return Err(ConversionError::InvalidData(format!(
                "HKX closure has wrong extension: {}",
                artifact.target_path
            )));
        }
        if artifact.kind.is_nif() && !has_extension(&artifact.target_path, "nif") {
            return Err(ConversionError::InvalidData(format!(
                "NIF closure has wrong extension: {}",
                artifact.target_path
            )));
        }
        if artifact.kind.is_record() && artifact.record_signature.is_none() {
            return Err(ConversionError::InvalidData(format!(
                "record closure has no signature: {}",
                artifact.target_path
            )));
        }
    }
    let actual_assets = recursive_relative_files(publish_tree)?;
    let actual_records = recursive_relative_files(records_tree)?;
    if actual_assets != expected_assets {
        return Err(ConversionError::InvalidData(format!(
            "asset closure mismatch: expected {expected_assets:?}, got {actual_assets:?}"
        )));
    }
    if actual_records != expected_records {
        return Err(ConversionError::InvalidData(format!(
            "record closure mismatch: expected {expected_records:?}, got {actual_records:?}"
        )));
    }
    Ok(())
}

fn publish_family(
    staged: &StagedFamily,
    mod_root: &Path,
    sink: Option<&crate::sinks::SinkSet>,
) -> Result<usize, ConversionError> {
    let destination = family_destination(staged, mod_root);
    if source_vfs::exists(&destination) {
        return Err(ConversionError::Conflict(format!(
            "family publish root already exists: {}",
            destination.display()
        )));
    }
    let parent = destination
        .parent()
        .ok_or_else(|| ConversionError::InvalidData("family publish root has no parent".to_string()))?;
    let prepared_sink = if let Some(sink) = sink {
        let registrations = staged_sink_registrations(staged)?;
        let borrowed = registrations
            .iter()
            .map(|(relative, path)| (relative.as_str(), path.as_path()))
            .collect::<Vec<_>>();
        Some(sink.prepare_existing_files_batch(&borrowed)?)
    } else {
        None
    };
    fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("{}: {error}", parent.display()), error))?;
    fs::rename(&staged.staged_publish_root, &destination).map_err(|error| {
        format!(
            "promote {} to {}: {error}",
            staged.staged_publish_root.display(),
            destination.display()
        )
    })?;

    if let Some(prepared_sink) = prepared_sink {
        if let Err(error) = prepared_sink.commit() {
            let rollback = fs::rename(&destination, &staged.staged_publish_root);
            return Err((match rollback {
                Ok(()) => format!("commit prepared sink batch: {error}"),
                Err(rollback_error) => format!(
                    "commit prepared sink batch: {error}; rollback {} to {} failed: {rollback_error}",
                    destination.display(),
                    staged.staged_publish_root.display()
                ),
            }).into());
        }
    }
    Ok(staged.assets.len())
}

fn publish_strict_batch(
    staged: &[(&str, &StagedFamily)],
    mod_root: &Path,
    sink: Option<&crate::sinks::SinkSet>,
) -> Result<(), StrictPublishFailure> {
    let first_family = staged
        .first()
        .map(|(family_id, _)| (*family_id).to_string())
        .unwrap_or_else(|| "empty-batch".to_string());
    let mut destinations = BTreeSet::new();
    for (family_id, family) in staged {
        let destination = family_destination(family, mod_root);
        let normalized = path_display(&destination).to_ascii_lowercase();
        if !destinations.insert(normalized) {
            return Err(StrictPublishFailure {
                family_id: (*family_id).to_string(),
                message: format!(
                    "strict batch contains duplicate publish root {}",
                    destination.display()
                ),
            });
        }
        if source_vfs::exists(&destination) {
            return Err(StrictPublishFailure {
                family_id: (*family_id).to_string(),
                message: format!(
                    "family publish root already exists: {}",
                    destination.display()
                ),
            });
        }
    }

    let prepared_sink = if let Some(sink) = sink {
        let mut registrations = Vec::new();
        for (_, family) in staged {
            registrations.extend(staged_sink_registrations(family).map_err(|message| {
                StrictPublishFailure {
                    family_id: first_family.clone(),
                    message: message.to_string(),
                }
            })?);
        }
        let borrowed = registrations
            .iter()
            .map(|(relative, path)| (relative.as_str(), path.as_path()))
            .collect::<Vec<_>>();
        Some(
            sink.prepare_existing_files_batch(&borrowed)
                .map_err(|message| StrictPublishFailure {
                    family_id: first_family.clone(),
                    message: format!("prepare sink batch: {message}"),
                })?,
        )
    } else {
        None
    };

    let mut promoted = Vec::<(&str, &StagedFamily, PathBuf)>::new();
    for (family_id, family) in staged {
        let destination = family_destination(family, mod_root);
        let result = destination
            .parent()
            .ok_or_else(|| "family publish root has no parent".to_string())
            .and_then(|parent| fs::create_dir_all(parent).map_err(|error| error.to_string()))
            .and_then(|_| {
                fs::rename(&family.staged_publish_root, &destination).map_err(|error| {
                    format!(
                        "promote {} to {}: {error}",
                        family.staged_publish_root.display(),
                        destination.display()
                    )
                })
            });
        if let Err(message) = result {
            let rollback_errors = rollback_promoted(&promoted);
            return Err(StrictPublishFailure {
                family_id: (*family_id).to_string(),
                message: append_rollback_errors(message, rollback_errors),
            });
        }
        promoted.push((family_id, family, destination));
    }

    if let Some(prepared_sink) = prepared_sink {
        if let Err(error) = prepared_sink.commit() {
            let rollback_errors = rollback_promoted(&promoted);
            return Err(StrictPublishFailure {
                family_id: first_family,
                message: append_rollback_errors(
                    format!("commit prepared sink batch: {error}"),
                    rollback_errors,
                ),
            });
        }
    }
    Ok(())
}

fn rollback_promoted(promoted: &[(&str, &StagedFamily, PathBuf)]) -> Vec<String> {
    let mut errors = Vec::new();
    for (_, family, destination) in promoted.iter().rev() {
        if let Err(error) = fs::rename(destination, &family.staged_publish_root) {
            errors.push(format!(
                "rollback {} to {}: {error}",
                destination.display(),
                family.staged_publish_root.display()
            ));
        }
    }
    errors
}

fn append_rollback_errors(message: String, rollback_errors: Vec<String>) -> String {
    if rollback_errors.is_empty() {
        message
    } else {
        format!("{message}; {}", rollback_errors.join("; "))
    }
}

fn family_destination(staged: &StagedFamily, mod_root: &Path) -> PathBuf {
    mod_root
        .join("data")
        .join(path_from_canonical(&staged.publish_root))
}

fn staged_sink_registrations(staged: &StagedFamily) -> Result<Vec<(String, PathBuf)>, ConversionError> {
    let publish_prefix = format!("{}/", staged.publish_root.trim_end_matches('/'));
    let mut registrations = Vec::with_capacity(staged.assets.len());
    for relative in &staged.assets {
        let suffix = relative.strip_prefix(&publish_prefix).ok_or_else(|| {
            ConversionError::InvalidData(format!(
                "asset {relative} is outside staged family root {}",
                staged.publish_root
            ))
        })?;
        registrations.push((
            relative.clone(),
            staged.staged_publish_root.join(path_from_canonical(suffix)),
        ));
    }
    Ok(registrations)
}

fn recursive_relative_files(root: &Path) -> Result<BTreeSet<String>, ConversionError> {
    if !source_vfs::exists(&root) {
        return Ok(BTreeSet::new());
    }
    let mut files = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let in_directory = |error: std::io::Error| ConversionError::context(format!("{}: {error}", directory.display()), error);
        for entry in fs::read_dir(&directory).map_err(in_directory)? {
            let entry = entry.map_err(in_directory)?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(in_directory)?;
            if file_type.is_dir() {
                pending.push(path);
            } else if file_type.is_file() {
                let relative = path.strip_prefix(root).map_err(ConversionError::external)?;
                files.insert(path_display(relative).to_ascii_lowercase());
            } else {
                return Err(ConversionError::InvalidData(format!(
                    "closure contains non-file entry: {}",
                    path.display()
                )));
            }
        }
    }
    Ok(files)
}

fn normalize_execution_registry(registry: &mut BatchExecutionRegistry) {
    registry
        .candidates
        .sort_by_key(|candidate| candidate.source_key.to_ascii_lowercase());
    registry
        .jobs
        .sort_by(|left, right| left.job_id.cmp(&right.job_id));
    registry
        .families
        .sort_by(|left, right| left.family_id.cmp(&right.family_id));
    registry.candidate_disposition_counts.clear();
    registry.job_disposition_counts.clear();
    registry.family_disposition_counts.clear();
    for candidate in &registry.candidates {
        increment(
            &mut registry.candidate_disposition_counts,
            disposition_name(candidate.disposition),
        );
    }
    for job in &registry.jobs {
        increment(
            &mut registry.job_disposition_counts,
            disposition_name(job.disposition),
        );
    }
    for family in &registry.families {
        increment(
            &mut registry.family_disposition_counts,
            disposition_name(family.disposition),
        );
    }
}

fn canonical_debug_dir(value: &str) -> Result<String, PhaseError> {
    let value = canonical_relative(value, "debug_dir")?;
    if value != "debug" && !value.starts_with("debug/") {
        return Err(PhaseError::BadParams(format!(
            "creature corpus output must be under debug/: {value}"
        )));
    }
    Ok(value)
}

fn canonical_debug_file(value: &str) -> Result<String, PhaseError> {
    let value = canonical_relative(value, "plan_path")?;
    if !value.starts_with("debug/") {
        return Err(PhaseError::BadParams(format!(
            "creature corpus plan must be under debug/: {value}"
        )));
    }
    Ok(value)
}

fn canonical_relative(value: &str, field: &str) -> Result<String, PhaseError> {
    if value.trim() != value || value.is_empty() || value.contains('\0') {
        return Err(PhaseError::BadParams(format!("invalid {field}: {value:?}")));
    }
    let normalized = value.replace('\\', "/");
    let path = Path::new(&normalized);
    if path.is_absolute()
        || path.components().any(|component| {
            !matches!(component, Component::Normal(_))
                || matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
        })
    {
        return Err(PhaseError::BadParams(format!(
            "{field} must be a safe relative path: {value:?}"
        )));
    }
    let components = normalized
        .split('/')
        .filter(|component| !component.is_empty())
        .collect::<Vec<_>>();
    if components.is_empty()
        || components
            .iter()
            .any(|component| *component == "." || *component == "..")
    {
        return Err(PhaseError::BadParams(format!(
            "{field} must be a canonical relative path: {value:?}"
        )));
    }
    Ok(components.join("/"))
}

fn canonical_record_signature(
    kind: ArtifactKind,
    signature: Option<&str>,
) -> Result<Option<String>, PhaseError> {
    if kind != ArtifactKind::Record {
        if signature.is_some() {
            return Err(PhaseError::BadParams(
                "only record artifacts may declare record_signature".to_string(),
            ));
        }
        return Ok(None);
    }
    let signature = signature
        .ok_or_else(|| PhaseError::BadParams("record artifact has no signature".to_string()))?
        .to_ascii_uppercase();
    if signature.len() != 4
        || !signature
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(PhaseError::BadParams(format!(
            "invalid record signature {signature:?}"
        )));
    }
    Ok(Some(signature))
}

fn validate_artifact_extension(kind: ArtifactKind, path: &str) -> Result<(), PhaseError> {
    if kind.is_hkx() && !has_extension(path, "hkx") {
        return Err(PhaseError::BadParams(format!(
            "{kind:?} artifact must end in .hkx: {path}"
        )));
    }
    if kind.is_nif() && !has_extension(path, "nif") {
        return Err(PhaseError::BadParams(format!(
            "{kind:?} artifact must end in .nif: {path}"
        )));
    }
    if kind == ArtifactKind::Texture && !has_extension(path, "dds") {
        return Err(PhaseError::BadParams(format!(
            "Texture artifact must end in .dds: {path}"
        )));
    }
    if kind == ArtifactKind::Material
        && !has_extension(path, "bgsm")
        && !has_extension(path, "bgem")
    {
        return Err(PhaseError::BadParams(format!(
            "Material artifact must end in .bgsm or .bgem: {path}"
        )));
    }
    Ok(())
}

fn stable_job_id(source_key: &str, family_id: &str, output_slug: &str) -> String {
    let digest = blake3::hash(format!("{source_key}|{family_id}|{output_slug}").as_bytes())
        .to_hex()
        .to_string();
    format!("{}-{}", safe_name(output_slug), &digest[..12])
}

fn stable_family_dir(family_id: &str) -> String {
    let digest = blake3::hash(family_id.as_bytes()).to_hex().to_string();
    format!("{}-{}", safe_name(family_id), &digest[..12])
}

fn stable_batch_id(plan: &CreatureCorpusExecutionPlan) -> String {
    let bytes = serde_json::to_vec(plan).unwrap_or_default();
    format!("batch-{}", &blake3::hash(&bytes).to_hex().to_string()[..16])
}

fn safe_name(value: &str) -> String {
    let value = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>();
    value.trim_matches('-').to_string()
}

fn canonical_mesh_target(path: &str) -> String {
    format!("Meshes/{}", path.replace('\\', "/"))
}

fn artifact_key(artifact: &PlannedArtifact) -> String {
    artifact.target_path.to_ascii_lowercase()
}

fn is_descendant(path: &str, root: &str) -> bool {
    path.len() > root.len()
        && path
            .get(..root.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(root))
        && path.as_bytes().get(root.len()) == Some(&b'/')
}

fn has_extension(path: &str, extension: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(extension))
}

pub(crate) use crate::source_rig::is_blake3_hex;

fn path_from_canonical(value: &str) -> PathBuf {
    value.split('/').collect()
}

fn path_display(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn capability_name(capability: CreatureCapability) -> String {
    serde_json::to_value(capability)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{capability:?}").to_ascii_lowercase())
}

fn disposition_name(disposition: TerminalDisposition) -> String {
    serde_json::to_value(disposition)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{disposition:?}").to_ascii_lowercase())
}

fn increment(counts: &mut BTreeMap<String, usize>, key: String) {
    *counts.entry(key).or_default() += 1;
}

pub(super) fn write_json(path: &Path, value: &impl Serialize) -> Result<(), PhaseError> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(file_error(parent))?;
    }
    fs::write(path, bytes).map_err(file_error(path))
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, PhaseError> {
    let bytes = source_vfs::read(path).map_err(|error| {
        PhaseError::BadParams(format!(
            "read creature corpus plan {}: {error}",
            path.display()
        ))
    })?;
    serde_json::from_slice(&bytes).map_err(|error| {
        PhaseError::BadParams(format!(
            "parse creature corpus plan {}: {error}",
            path.display()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    #[test]
    fn user_mod_base_settings_join_the_mods_records_unless_it_sets_them() {
        let interner = StringInterner::new();
        let sub = |sig: &[u8; 4], data: &[u8]| conv_core::plugin::Sub { sig: *sig, data: data.to_vec() };
        let setting = |local: u32, eid: &str, value: f32| {
            (("FalloutNV.esm".to_string(), local), vec![sub(b"EDID", format!("{eid}\0").as_bytes()), sub(b"DATA", &value.to_le_bytes())])
        };
        let settings = [setting(0x14B91, "fMoveBaseSpeed", 77.0), setting(0x14E37, "fMoveRunMult", 4.0)];
        let own = fnv_weapon_attacks::raw_source_record(*b"GMST", "Mod.esp", 0x800, &settings[1].1, &interner);
        let added = user_mod_base_settings(&settings, &[own], &interner);
        assert_eq!(added.len(), 1);
        assert_eq!(interner.resolve(added[0].eid.unwrap()).as_deref(), Some("fMoveBaseSpeed"));
        assert_eq!(fnv_race_data::scalar_f32(&added[0], "DATA", "float_float", &interner), Some(77.0));
        assert_eq!(interner.resolve(added[0].form_key.plugin).as_deref(), Some("FalloutNV.esm"));
    }

    #[test]
    fn retargeted_fnv_weapons_are_ranged_by_their_raw_fo4_dnam() {
        let interner = StringInterner::new();
        let weapon = |hex: &str| {
            let mut record = Record::new(
                SigCode::from_str("WEAP").unwrap(),
                FormKey { local: 0x00433F, plugin: interner.intern("FNV.esm") },
            );
            record.fields.push(conv_legacy_model::record::FieldEntry {
                sig: conv_legacy_model::ids::SubrecordSig(*b"DNAM"),
                value: FieldValue::Bytes((0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap()).collect()),
            });
            is_ranged_fo4_weapon(&record)
        };
        let minigun = "6cf601000000803f0000803f0000803f0000c0430000a04400000000000000000000003f00000000000000000000000000830400f000090000c0400000c8417c1500000c000000000000000000000000000000000080ea010000000000839c0508849c0508000000002d0000803f00000000f04100000000000000000100000000000000";
        let missile_launcher = "a3ab0c000000803f0000803f0000803f000000440000c0442222223f000000000000003f000000000000000000000000000100000100090000c0400000a0413c0f00007d000100000000000000000000000000000080ea010000000000d3cc010840d50108000000002dabaa2a3f000000005c4200000000000000000100000000000000";
        let frag_grenade = "000000000000803f0000803f0000803f0000fa430000804400000000000000000000003f030000000000000000000000020000000c000a000000000000003f960000000100020000000000000000000000000000000000000000000000033a0008043a000800000000320000000000000000c04100000000000000000000000000000000";
        let sledgehammer = "000000000000803f0000803fcdcc4c3f00000000000020410000000000000000000080bf01000000000000000000000010010000000005000000000000404182000000180004000000074309000000000000000000000000009f982400cf060c00ac26150000000000006bcee13f00000000a041000000000000000002000000ffff7f7f";
        assert!(weapon(minigun));
        assert!(weapon(missile_launcher));
        assert!(weapon(frag_grenade));
        assert!(!weapon(sledgehammer));
    }

    #[test]
    fn references_to_unwritten_creatures_and_their_placements_are_found() {
        use esp_authoring_core::plugin_runtime::{ParsedItem, ParsedRecord, ParsedSubrecord, compiled_schema_for_game_str};
        let record = |sig: &str, form_id: u32, subs: Vec<(&str, Vec<u8>)>| ParsedItem::Record(ParsedRecord {
            signature: sig.into(),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: None,
            subrecords: subs.into_iter().map(|(s, d)| ParsedSubrecord { signature: s.into(), data: d.into(), semantic_type: None }).collect(),
            raw_payload: None,
            parse_error: None,
        });
        let get_is_id = |npc: u32| {
            let mut ctda = vec![0u8; 4];
            ctda.extend(1f32.to_le_bytes());
            ctda.extend(72u16.to_le_bytes());
            ctda.extend([0, 0]);
            ctda.extend(npc.to_le_bytes());
            ctda.extend([0u8; 12]);
            ctda.extend((-1i32).to_le_bytes());
            ctda
        };
        let object_property = |target: u32| {
            let mut vmad = [6i16.to_le_bytes(), 2i16.to_le_bytes(), 1u16.to_le_bytes()].concat();
            vmad.extend(4u16.to_le_bytes());
            vmad.extend(b"Gate");
            vmad.push(0);
            vmad.extend(1u16.to_le_bytes());
            vmad.extend(3u16.to_le_bytes());
            vmad.extend(b"Bot");
            vmad.extend([1, 1]);
            vmad.extend([0u16.to_le_bytes(), (-1i16).to_le_bytes()].concat());
            vmad.extend(target.to_le_bytes());
            vmad
        };
        let own = 0x0200_0000;
        let (written, blocked, placed) = (own | 0x900, own | 0x901, own | 0xB00);
        let items = vec![
            record("NPC_", written, vec![]),
            record("ACHR", placed, vec![("NAME", blocked.to_le_bytes().to_vec())]),
            record("INFO", own | 0xA00, vec![("CTDA", get_is_id(blocked))]),
            record("INFO", own | 0xA01, vec![("CTDA", get_is_id(written))]),
            record("ACTI", own | 0xC00, vec![("VMAD", object_property(placed))]),
        ];
        let unwritten = FxHashSet::from_iter([0x901, 0x900]);
        let placements = creature_placements(&items, 2, &unwritten);
        assert_eq!(placements, FxHashMap::from_iter([(0xB00, 0x901)]));
        let schema = compiled_schema_for_game_str("fo4").unwrap();
        let mut dangling = dangling_creature_refs(&items, 2, &unwritten, &placements, &schema).unwrap();
        dangling.sort();
        assert_eq!(dangling, vec![(own | 0xA00, blocked), (own | 0xC00, placed)]);

        let handle = esp_authoring_core::plugin_runtime::plugin_handle_new_no_py("Mod.esp", Some("fo4"));
        {
            let mut store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle).unwrap();
            slot.parsed.header.masters = vec!["Fallout4.esm".into(), "FNV.esm".into()];
            slot.parsed.root_items = items;
        }
        let referrers = dangling.iter().map(|(referrer, _)| *referrer).collect();
        let targets = dangling.iter().map(|(_, raw)| *raw).collect();
        assert_eq!(esp_authoring_core::plugin_runtime::plugin_handle_null_form_ids_in_native(handle, &referrers, &targets).unwrap(), 2);
        let left = with_target_items(handle, |items, own_index| dangling_creature_refs(items, own_index, &unwritten, &placements, &schema)).unwrap().unwrap();
        assert!(left.is_empty(), "{left:?}");
        let written_condition = with_target_items(handle, |items, _| target_records(items).into_iter()
            .find(|record| record.form_id == own | 0xA01).map(|record| record.subrecords[0].data.to_vec())).unwrap();
        assert_eq!(written_condition, Some(get_is_id(written)));
    }

    #[test]
    fn only_blocked_families_with_reserved_members_are_skyrim_fallbacks() {
        let terminal = |family_id: &str, members: &[&str], disposition: &str| CreatureLiveFamilyTerminal {
            family_id: family_id.to_string(),
            member_source_keys: members.iter().map(|key| key.to_string()).collect(),
            disposition: disposition.to_string(),
            blockers: Vec::new(),
            warnings: Vec::new(),
        };
        let mut registry = CreatureLivePreparationRegistry {
            version: 1,
            source_game: "skyrimse".to_string(),
            candidate_count: 0,
            family_count: 0,
            ready_candidate_count: 0,
            accounted_candidate_count: 0,
            blocked_candidate_count: 0,
            ready_family_count: 0,
            accounted_family_count: 0,
            blocked_family_count: 0,
            terminals: vec![
                terminal("wolf", &["0x13@Skyrim.esm"], "ready"),
                terminal("atronach_storm", &[], "blocked"),
            ],
            fallback_families: Vec::new(),
        };
        assert!(reserved_blocked_families(&registry).is_empty());

        registry.terminals.push(terminal("bear", &["0x14@Skyrim.esm"], "blocked"));
        assert_eq!(reserved_blocked_families(&registry), vec!["bear".to_string()]);

        registry.terminals[2].blockers.push(CreatureLivePreparationBlocker { code: "candidate_recipe_not_ready".into(), detail: "no paired clip".into() });
        registry.fallback_families = reserved_blocked_families(&registry);
        let lines = fallback_family_lines(&registry, Path::new("registry.json"));
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("family bear: 1 creatures") && lines[0].contains("no paired clip"), "{}", lines[0]);
    }

    #[test]
    fn family_jobs_sort_by_job_id_and_reject_orphan_closures() {
        let mut jobs = vec![
            fixture_job("family-a", "A", "Meshes/Actors/A", Vec::new()),
            fixture_job("family-z", "Z", "Meshes/Actors/Z", Vec::new()),
        ];
        jobs[0].job_id = "z-job".to_string();
        jobs[1].job_id = "a-job".to_string();

        sort_jobs_deterministically(&mut jobs);

        assert_eq!(jobs[0].job_id, "a-job");
        assert_eq!(jobs[1].job_id, "z-job");

        let mut artifacts = vec![fixture_artifact("a.hkx", "Meshes/Actors/A/a.hkx")];
        artifacts.push(fixture_artifact("b.hkx", "Meshes/Actors/A/b.hkx"));
        artifacts[0].root = true;
        let job = fixture_job("family-a", "A", "Meshes/Actors/A", artifacts);
        let error = validate_job(&job).expect_err("orphan must fail");
        assert!(error.to_string().contains("unreachable target"));
    }

    #[test]
    fn shared_prepared_targets_coalesce_only_when_bytes_match_and_never_overwrite_implicitly() {
        let temp = tempfile::tempdir().expect("tempdir");
        let first = temp.path().join("first.nif");
        let identical = temp.path().join("identical.nif");
        let conflicting = temp.path().join("conflicting.nif");
        fs::write(&first, b"shared debris").expect("first");
        fs::write(&identical, b"shared debris").expect("identical");
        fs::write(&conflicting, b"different debris").expect("conflicting");
        let destination = temp.path().join("data/Meshes/Shared/Debris.nif");
        let mut registrations = BTreeMap::new();

        register_prepared_data_file(
            &mut registrations,
            "Meshes/Shared/Debris.nif".to_string(),
            first.clone(),
            destination.clone(),
            false,
        )
        .expect("first registration");
        register_prepared_data_file(
            &mut registrations,
            "meshes/shared/debris.NIF".to_string(),
            identical,
            destination.clone(),
            false,
        )
        .expect("identical shared registration");

        assert_eq!(registrations.len(), 1);
        assert_eq!(
            registrations.values().next().expect("registration").1,
            first
        );
        assert_eq!((register_prepared_data_file(
                &mut registrations,
                "Meshes/Shared/Debris.nif".to_string(),
                conflicting,
                destination,
                false,
            )
            .expect_err("conflicting shared registration")).to_string(), "conflicting prepared data target Meshes/Shared/Debris.nif");

        let temp = tempfile::tempdir().expect("tempdir");
        let staged = temp.path().join("staged.hkx");
        let destination = temp.path().join("data/Meshes/Actors/Test/idle.hkx");
        fs::create_dir_all(destination.parent().unwrap()).expect("destination parent");
        fs::write(&staged, b"new animation").expect("staged");
        fs::write(&destination, b"old animation").expect("destination");

        let mut registrations = BTreeMap::new();
        let error = register_prepared_data_file(
            &mut registrations,
            "Meshes/Actors/Test/idle.hkx".to_string(),
            staged.clone(),
            destination.clone(),
            false,
        )
        .expect_err("overwrite must be explicit");
        assert!(error.to_string().contains("prepared data target already exists"));

        register_prepared_data_file(
            &mut registrations,
            "Meshes/Actors/Test/idle.hkx".to_string(),
            staged,
            destination,
            true,
        )
        .expect("explicit overwrite registration");
        assert_eq!(registrations.len(), 1);
    }

    #[test]
    fn legacy_record_loader_does_not_read_fo4_target_masters() {
        use crate::run::{
            OwnedPluginHandle, RunConfig, RunError, RunParams, create_run, };

        let source = OwnedPluginHandle::new("FalloutNV.esm", "fnv");
        let target = OwnedPluginHandle::new("Converted.esm", "fo4");
        let target_master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        let source_id = source.id();
        let owned = create_run(RunParams {
            source: Game::Fnv,
            target: Game::Fo4,
            source_handle_id: source_id,
            target_handle_id: target.id(),
            master_handle_ids: vec![target_master.id()],
            config: RunConfig {
                output_plugin_name: "Converted.esm".to_string(),
                ..Default::default()
            },
        })
        .expect("create legacy conversion run");
        let temp = tempfile::tempdir().expect("temporary phase root");
        let params = serde_json::json!({});
        let cancel = AtomicBool::new(false);

        owned.with(|run| {
            let ctx = PhaseCtx {
                run,
                mod_path: temp.path(),
                source_extracted_dir: temp.path(),
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            let world = super::super::creature_worlds::source_world(ctx.run).expect("load only the FNV conversion source");
            assert_eq!(world.source.name, "FalloutNV.esm");
            assert!(world.source.masters.is_empty());
            assert!(world.masters.is_empty());
            Ok::<_, RunError>(())
        })
        .expect("inspect legacy source handles");

        drop(owned);
    }

    #[test]
    fn post_creature_rules_share_inputs_without_stale_target_records() {
        use crate::run::{CreaturePrimaryNpcReservation, OwnedPluginHandle, RunConfig, RunError, RunParams, create_run};
        use esp_authoring_core::plugin_runtime::{ParsedGroup, ParsedItem, ParsedRecord, ParsedSubrecord, plugin_handle_store_ref};

        let execute = |shared: bool, with_list: bool| {
            let temp = tempfile::tempdir().unwrap();
            let source = OwnedPluginHandle::new("FalloutNV.esm", "fnv");
            let target = OwnedPluginHandle::new("Converted.esm", "fo4");
            let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
            let blocked = 0x0100_0901u32;
            let mut condition = vec![0u8; 32];
            condition[4..8].copy_from_slice(&1f32.to_le_bytes());
            condition[8..10].copy_from_slice(&72u16.to_le_bytes());
            condition[12..16].copy_from_slice(&blocked.to_le_bytes());
            condition[28..32].copy_from_slice(&(-1i32).to_le_bytes());
            let group = |sig: &str, local: u32, subs: Vec<(&str, Vec<u8>)>| ParsedItem::Group(ParsedGroup {
                group_type: 0, label: sig.as_bytes().try_into().unwrap(), tail: vec![0u8; 8].into(),
                children: vec![ParsedItem::Record(ParsedRecord {
                    signature: sig.into(), form_id: 0x0100_0000 | local, flags: 0, version_control: 0,
                    form_version: Some(131), version2: None, raw_payload: None, parse_error: None,
                    subrecords: subs.into_iter().map(|(sig, data)| ParsedSubrecord {
                        signature: sig.into(), data: data.into(), semantic_type: None,
                    }).collect(),
                })],
            });
            {
                let mut store = plugin_handle_store_ref().lock().unwrap();
                let slot = store.get_mut(&target.id()).unwrap();
                slot.parsed.header.masters = vec!["Fallout4.esm".into()];
                slot.parsed.root_items = vec![group("NPC_", 0x901, vec![]), group("INFO", 0xA00, vec![("CTDA", condition)])];
                if with_list {
                    let mut entry = vec![1, 0, 0, 0];
                    entry.extend(blocked.to_le_bytes());
                    entry.extend([1, 0, 0, 0]);
                    slot.parsed.root_items.push(group("LVLN", 0xB00, vec![("LLCT", vec![1]), ("LVLO", entry)]));
                }
                slot.invalidate_sections();
            }
            let owned = create_run(RunParams {
                source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(),
                master_handle_ids: vec![master.id()],
                config: RunConfig { output_plugin_name: "Converted.esm".into(), ..Default::default() },
            }).unwrap();
            owned.with(|run| {
                let target_key = FormKey { plugin: run.interner.intern("Converted.esm"), local: 0x901 };
                run.legacy.fnv_blocked_creature_targets.push(target_key);
                run.legacy.fnv_skipped_targets.push(target_key);
                run.legacy.creature_primary_npc_reservations.push(CreaturePrimaryNpcReservation {
                    source: FormKey { plugin: run.interner.intern("FalloutNV.esm"), local: 0x901 }, target: target_key,
                });
                if shared {
                    let corpus = CreatureCorpusPlan { version: 1, candidate_count: 0, planned: Vec::new(), rejected: Vec::new() };
                    let plan = CreatureCorpusExecutionPlan {
                        version: PLAN_VERSION, debug_dir: DEFAULT_DEBUG_DIR.into(),
                        native_catalog: finalize_bridge("fnv_fo3_creature_catalog", 0, &corpus, Vec::new()).unwrap(),
                        corpus, jobs: Vec::new(),
                    };
                    write_json(&temp.path().join(default_plan_path()), &plan).unwrap();
                    let params = serde_json::json!({});
                    let cancel = AtomicBool::new(false);
                    ExecuteCreatureCorpusPhase.run(&mut PhaseCtx {
                        run, mod_path: temp.path(), source_extracted_dir: temp.path(), target_extracted_dir: None,
                        target_data_dir: None, params: &params, cancel: &cancel,
                    }).unwrap();
                    let laps = run.event_tx.drain_timings().into_iter().map(|row| row.name).collect::<Vec<_>>();
                    assert_eq!(laps, ["execute_creature_corpus.null_unwritten_creatures", "execute_creature_corpus.anchor_corpse_ragdolls",
                        "execute_creature_corpus.assign_crime_factions", "execute_creature_corpus.wire_vendors",
                        "execute_creature_corpus.wire_companions", "execute_creature_corpus.total"]);
                } else {
                    esp_authoring_core::plugin_runtime::plugin_handle_remove_records_native(target.id(), vec![blocked]).unwrap();
                    let swept = run.run_world_rules(conv_rules_fo76::sweeps::FIX_INVALID_TARGET_FORMKEYS).unwrap();
                    assert_eq!(swept.records_changed > 0, with_list, "exercise both cached and rewritten targets");
                    let referrers = std::collections::HashSet::from([0x0100_0A00]);
                    let targets = std::collections::HashSet::from([blocked]);
                    assert_eq!(esp_authoring_core::plugin_runtime::plugin_handle_null_form_ids_in_native(target.id(), &referrers, &targets).unwrap(), 1);
                    for factory in [conv_core::rules::leveled_lists::CLEAN, conv_rules_legacy::corpse_ragdoll::ANCHOR_CREATURE_CORPSE_RAGDOLLS,
                        conv_rules_legacy::crime::ASSIGN_CRIME_FACTIONS, conv_rules_legacy::vendors::WIRE_VENDORS] {
                        run.run_world_rules(factory).unwrap();
                    }
                }
                let condition = with_target_items(target.id(), |items, _| {
                    let records = target_records(items);
                    assert!(!records.iter().any(|record| record.signature == "NPC_"));
                    if with_list {
                        let list = records.iter().find(|record| record.signature == "LVLN").unwrap();
                        assert!(!list.subrecords.iter().any(|sub| sub.signature == "LVLO"));
                        assert_eq!(list.subrecords.iter().find(|sub| sub.signature == "LLCT").unwrap().data.as_ref(), &[0]);
                    }
                    records.into_iter().find(|record| record.signature == "INFO").unwrap().subrecords[0].data.to_vec()
                }).unwrap();
                assert_eq!(&condition[12..16], &[0; 4]);
                Ok::<_, RunError>((regen_taps::write::encode_handle(target.id()).unwrap().1, run.mapper_state.as_ref().unwrap().next_object_id))
            }).unwrap()
        };
        for with_list in [false, true] {
            assert_eq!(execute(true, with_list), execute(false, with_list), "same bytes and allocation state, with_list={with_list}");
        }
    }

    #[test]
    fn fnv_ready_family_executes_publish_commit_and_runtime_receipts() {
        use crate::run::{OwnedPluginHandle, RunConfig, RunError, RunParams, create_run};

        let temp = tempfile::tempdir().expect("tempdir");
        let (recipe, job) = evidence_bound_fixture_job(&temp);
        let target_plugin = recipe.projection.base.target_plugin.clone();
        let source = OwnedPluginHandle::new("FalloutNV.esm", "fnv");
        let target = OwnedPluginHandle::new(&target_plugin, "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None)
            .expect("Fallout4 master");
        let target_master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        let owned = create_run(RunParams {
            source: Game::Fnv,
            target: Game::Fo4,
            source_handle_id: source.id(),
            target_handle_id: target.id(),
            master_handle_ids: vec![target_master.id()],
            config: RunConfig { output_plugin_name: target_plugin.clone(), ..Default::default() },
        })
        .expect("create FNV run");
        let corpus = CreatureCorpusPlan { version: 1, candidate_count: 0, planned: Vec::new(), rejected: Vec::new() };
        let plan = CreatureCorpusExecutionPlan {
            version: PLAN_VERSION,
            debug_dir: DEFAULT_DEBUG_DIR.to_string(),
            native_catalog: fixture_bridge_registry(&corpus).expect("bridge"),
            corpus,
            jobs: vec![job],
        };
        let roots = SourceRoots { mod_root: temp.path(), source_extracted: temp.path(), target_extracted: None, target_data: None };

        let registry = owned.with(|run| {
            run.mapper_state = Some(conv_legacy_model::formkey_mapper::MapperState::new(
                std::iter::empty(),
                conv_legacy_model::formkey_mapper::MapperOptions { output_plugin_name: target_plugin.clone(), ..Default::default() },
            ));
            Ok::<_, RunError>(
                execute_evidence_bound_batch(&plan, ExecutionMode::Strict, temp.path(), &mut run.legacy_run(), &roots, None, &mut Steps::new("test"))
                    .expect("execute the ready family"),
            )
        })
        .expect("run");

        assert_eq!(registry.families.len(), 1, "{registry:?}");
        let family = &registry.families[0];
        assert_eq!(family.disposition, TerminalDisposition::Published, "{:?}", family.message);
        assert!(family.assets_published > 0);
        for path in [&recipe.rig.paths.project, &recipe.rig.paths.character, &recipe.rig.paths.root_behavior] {
            assert!(!temp.path().join("data/Meshes").join(path_from_canonical(path)).exists(), "{path} not published: the bridge ships graphless");
        }
        let staging = temp.path().join(path_from_canonical(DEFAULT_DEBUG_DIR)).join("recipe_staging");
        assert!(fs::read_dir(&staging).map_or(true, |mut entries| entries.next().is_none()), "batch staging removed");
        assert!(
            temp.path()
                .join(path_from_canonical(DEFAULT_DEBUG_DIR))
                .join("prepared_execution")
                .join(format!("{}.json", stable_family_dir(&family.family_id)))
                .is_file()
        );
        let committed = owned.with(|run| {
            Ok::<_, RunError>(["RACE", "NPC_", "WEAP", "IDLE"].map(|sig| {
                crate::source_read::iter_form_keys_of_sig(target.id(), SigCode::from_str(sig).unwrap(), &run.interner)
                    .expect("target records")
                    .len()
            }))
        })
        .expect("run");
        assert_eq!(committed, [1, 1, 1, 5], "RACE/NPC_/WEAP/IDLE committed to the output plugin");
        drop(owned);
    }

    struct InjectFailure {
        fail_target: String,
    }

    impl ArtifactStager for InjectFailure {
        fn stage(&self, source: &Path, destination: &Path) -> Result<(), ConversionError> {
            if path_display(destination).ends_with(&self.fail_target) {
                return Err(ConversionError::InvalidData("injected family failure".to_string()));
            }
            FilesystemStager.stage(source, destination)
        }
    }

    #[test]
    fn evidence_bound_preparation_uses_workers_in_order_and_cleans_staging_on_failure() {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .expect("rayon pool");
        let worker_indices = Arc::new(Mutex::new(BTreeSet::new()));
        let inputs = (0..512usize).collect::<Vec<_>>();
        let results = pool.install(|| {
            parallel_prepare_ordered(&inputs, |value| {
                worker_indices
                    .lock()
                    .expect("worker index lock")
                    .insert(rayon::current_thread_index().expect("rayon worker"));
                // Hold the first item until another worker has stolen work, so a loaded machine cannot let one worker drain the whole batch.
                if *value == 0 {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while worker_indices.lock().expect("worker index lock").len() < 2
                        && std::time::Instant::now() < deadline
                    {
                        std::thread::yield_now();
                    }
                }
                Ok::<_, ()>(*value)
            })
        });

        assert_eq!(
            results.into_iter().collect::<Result<Vec<_>, _>>().unwrap(),
            inputs
        );
        assert!(worker_indices.lock().unwrap().len() > 1);

        let temp = tempfile::tempdir().expect("tempdir");
        let staging_parent = temp.path().join("recipe_staging").join("batch");
        fs::create_dir_all(&staging_parent).expect("staging directory");
        fs::write(staging_parent.join("partial.hkx"), b"partial").expect("partial artifact");
        let corpus = CreatureCorpusPlan {
            version: 1,
            candidate_count: 0,
            planned: Vec::new(),
            rejected: Vec::new(),
        };
        let plan = CreatureCorpusExecutionPlan {
            version: PLAN_VERSION,
            debug_dir: DEFAULT_DEBUG_DIR.to_string(),
            native_catalog: fixture_bridge_registry(&corpus).expect("fixture bridge"),
            corpus,
            jobs: vec![fixture_job(
                "failed-family",
                "Failed",
                "Meshes/Actors/Failed",
                Vec::new(),
            )],
        };

        let registry = failed_evidence_bound_registry_with_cleanup(
            &plan,
            "failed-family",
            "injected failure".to_string(),
            &staging_parent,
        );

        assert!(registry.strict_aborted);
        assert_eq!(registry.families[0].disposition, TerminalDisposition::Failed);
        assert!(!staging_parent.exists());
    }

    fn evidence_bound_fixture_job(
        temp: &tempfile::TempDir,
    ) -> (crate::source_rig::SourceRigExecutableRecipe, CreatureCorpusJob) {
        let fixture_root = temp.path().join("live-builder-output");
        let (recipe, artifacts, closure) =
            conv_rigs::test_support::evidence_bound_execution_fixture(&fixture_root);
        let relative = |path: &Path| {
            path.strip_prefix(temp.path())
                .expect("fixture path below mod root")
                .to_string_lossy()
                .replace('\\', "/")
        };
        let recipe_path = fixture_root.join("recipe.json");
        fs::write(&recipe_path, recipe.canonical_json().unwrap()).expect("recipe");
        let closure_path = fixture_root.join("closure.json");
        fs::write(&closure_path, &closure.receipt_json).expect("closure receipt");
        let closure_receipt =
            nif_core_native::creature_closure::CreatureClosureReceipt::parse_and_validate(
                &closure.receipt_json,
            )
            .expect("closure receipt");
        let source_key = recipe.projection.source_primary_identity.stable_key();
        let family_id = recipe.batch_intent.family_id.clone();
        let publish_root = family_publish_root(&recipe);
        let planned_recipe = PlannedExecutableRecipe {
            source_key: source_key.clone(),
            family_id: family_id.clone(),
            publish_root: publish_root.clone(),
            recipe_source_root: ArtifactSourceRoot::Mod,
            recipe_path: relative(&recipe_path),
            recipe_blake3: recipe.stable_hash_blake3().unwrap(),
            creature_closure_receipt_source_root: ArtifactSourceRoot::Mod,
            creature_closure_receipt_path: relative(&closure_path),
            creature_closure_receipt_blake3: closure_receipt.receipt_hash,
            creature_closure_staged_data_source_root: ArtifactSourceRoot::Mod,
            creature_closure_staged_data_root: relative(&closure.staged_data_root),
            converted_artifacts: artifacts
                .iter()
                .map(|artifact| PlannedConvertedArtifact {
                    runtime_path: artifact.receipt.runtime_path.clone(),
                    source_root: ArtifactSourceRoot::Mod,
                    source_path: relative(&artifact.path),
                    source_blake3: artifact.receipt.blake3.clone(),
                })
                .collect(),
        };
        let job = CreatureCorpusJob {
            job_id: stable_job_id(&source_key, &family_id, "all-ready"),
            source_key,
            output_slug: "all-ready".to_string(),
            family_id,
            adapter: CreatureAdapterProfile::EvidenceBoundRecipe,
            unsupported_capability: None,
            publish_root,
            graph_paths: Vec::new(),
            artifacts: Vec::new(),
            executable_recipe: Some(planned_recipe),
            member_source_keys: Vec::new(),
            candidate_recipes: Vec::new(),
            family_bundle_blake3: None,
            preflight_issues: Vec::new(),
        };
        (recipe, job)
    }

    #[test]
    fn all_ready_evidence_preparation_is_parallel_deterministic_and_commits_exact_records() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (_, job) = evidence_bound_fixture_job(&temp);
        let roots = SourceRoots {
            mod_root: temp.path(),
            source_extracted: temp.path(),
            target_extracted: None,
            target_data: None,
        };
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .expect("rayon pool");
        let worker_indices = Arc::new(Mutex::new(BTreeSet::new()));
        let inputs = (0..4usize)
            .map(|index| (index, temp.path().join(format!("worker-{index}"))))
            .collect::<Vec<_>>();
        let interner = StringInterner::new();
        let prepared = pool.install(|| {
            parallel_prepare_ordered(&inputs, |(index, staging)| {
                worker_indices
                    .lock()
                    .expect("worker lock")
                    .insert(rayon::current_thread_index().expect("rayon worker"));
                std::thread::sleep(std::time::Duration::from_millis(25));
                prepare_evidence_bound_family(&job, staging, &roots, &interner)
                    .map(|prepared| (*index, prepared))
            })
        });
        let prepared = prepared
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .expect("all families ready");
        assert_eq!(
            prepared.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        assert!(worker_indices.lock().unwrap().len() > 1);
        let first_receipt = &prepared[0].1.execution.receipt;
        assert!(prepared.iter().all(
            |(_, family)| family.execution.receipt.recipe_blake3 == first_receipt.recipe_blake3
        ));
        let recipe = prepared[0].1.candidate_recipes[0].clone();
        validate_family_actor_action_ownership(std::slice::from_ref(&recipe))
            .expect("single complete Actor Action owner");
        let family = recipe
            .rebuild_record_family_batch(&interner)
            .expect("record family");
        let emitted_signatures = family.closures[0]
            .closure
            .records
            .iter()
            .map(|record| record.sig.as_str().to_string())
            .collect::<Vec<_>>();
        assert_eq!(recipe.actor_action_records.len(), 5);
        assert_eq!(emitted_signatures.len(), 11);
        assert_eq!(
            emitted_signatures
                .iter()
                .filter(|signature| signature.as_str() == "WEAP")
                .count(),
            1
        );
        assert_eq!(
            emitted_signatures
                .iter()
                .filter(|signature| signature.as_str() == "IDLE")
                .count(),
            recipe.actor_action_records.len()
        );
        assert!(
            !emitted_signatures
                .iter()
                .any(|signature| signature == "SPEL")
        );
        let race = family.closures[0]
            .closure
            .records
            .iter()
            .find(|record| record.sig.as_str() == "RACE")
            .expect("generated RACE");
        let race_strings = |signature: &str| {
            race.fields
                .iter()
                .filter(|field| field.sig.as_str() == signature)
                .filter_map(|field| match field.value {
                    FieldValue::String(value) => interner.resolve(value),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // AnimationBridge animates the family: the RACE names no behaviour graph.
        assert!(
            !race_strings("MODL")
                .iter()
                .any(|path| path.eq_ignore_ascii_case(&recipe.rig.paths.project))
        );
        assert!(crate::fixups::havok::anim_text_data_emit::subgraphs_from_race_record(race, &interner).is_empty());
        assert!(
            family.closures[0]
                .required_target_records
                .iter()
                .any(|dependency| dependency.signature == "AACT")
        );
        let emitted_keys = family.closures[0]
            .closure
            .records
            .iter()
            .map(|record| record.form_key.local)
            .collect::<BTreeSet<_>>();
        let npc = family.closures[0]
            .closure
            .records
            .iter()
            .find(|record| record.sig.as_str() == "NPC_")
            .expect("generated NPC");
        assert!(npc.fields.iter().any(|field| {
            field.sig.as_str() == "WNAM"
                && matches!(field.value, FieldValue::FormKey(form_key) if emitted_keys.contains(&form_key.local))
        }));
        assert!(
            !emitted_signatures
                .iter()
                .any(|signature| signature == "PROJ")
        );

        let target_plugin = recipe.projection.base.target_plugin.clone();
        let target_handle = esp_authoring_core::plugin_runtime::plugin_handle_new_native(
            &target_plugin,
            Some("fo4"),
        )
        .expect("target plugin");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(
            target_handle,
            "Fallout4.esm",
            None,
        )
        .expect("Fallout4 master");
        let requested_unrelated = format!("00F000:{target_plugin}");
        let unrelated =
            esp_authoring_core::plugin_runtime::plugin_handle_replace_authoring_record_value(
                target_handle,
                &serde_json::json!({
                    "signature": "NPC_",
                    "form_id": requested_unrelated,
                    "eid": "UnrelatedSameSignature",
                    "fields": [{ "EDID": "UnrelatedSameSignature" }]
                }),
            )
            .expect("unrelated NPC");
        let mut mapper = conv_legacy_model::formkey_mapper::MapperState::new(
            std::iter::empty(),
            conv_legacy_model::formkey_mapper::MapperOptions {
                output_plugin_name: target_plugin.clone(),
                ..Default::default()
            },
        );
        let schema = conv_legacy_model::schema::AuthoringSchema::for_game("fo4").expect("FO4 schema");
        let mut session = crate::session::open_session(target_handle, None).expect("session");
        let prepared_records = crate::source_rig::prepare_creature_record_families_batch(
            &mut session,
            &mut mapper,
            vec![family],
            &schema,
            &interner,
        )
        .expect("prepare exact record family");
        let prepared_commit = crate::source_rig::prepare_creature_record_commit_batch(
            prepared_records,
            target_plugin,
            "fo4",
            std::slice::from_ref(&recipe),
            &schema,
            &interner,
        )
        .expect("bind recipe to record batch");
        let committed = prepared_commit.commit();
        assert_eq!(committed.receipt().mapping_count, 1);
        assert_eq!(committed.receipt().record_count, emitted_signatures.len());
        assert!(
            session
                .record_exists_in_handle(target_handle, &unrelated)
                .expect("read unrelated NPC")
        );
        drop(session);
    }

    #[test]
    fn best_effort_publishes_good_families_and_strict_failures_roll_back_every_family() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (plan, roots) = two_family_fixture(temp.path());
        let mut registry = execute_batch(
            &plan,
            ExecutionMode::BestEffort,
            temp.path(),
            &roots,
            None,
            &InjectFailure {
                fail_target: "bad.hkx".to_string(),
            },
        )
        .expect("batch");
        normalize_execution_registry(&mut registry);

        assert!(
            temp.path()
                .join("data/Meshes/Actors/Good/good.hkx")
                .is_file()
        );
        assert!(!temp.path().join("data/Meshes/Actors/Bad").exists());
        assert_eq!(registry.family_disposition_counts.get("published"), Some(&1));
        assert_eq!(registry.family_disposition_counts.get("failed"), Some(&1));

        let temp = tempfile::tempdir().expect("tempdir");
        let (plan, roots) = two_family_fixture(temp.path());
        let mut registry = execute_batch(
            &plan,
            ExecutionMode::Strict,
            temp.path(),
            &roots,
            None,
            &InjectFailure {
                fail_target: "bad.hkx".to_string(),
            },
        )
        .expect("batch");
        normalize_execution_registry(&mut registry);

        assert!(registry.strict_aborted);
        assert!(!temp.path().join("data/Meshes/Actors/Good").exists());
        assert!(!temp.path().join("data/Meshes/Actors/Bad").exists());
        assert_eq!(
            registry.family_disposition_counts.get("aborted_strict"),
            Some(&1)
        );
        assert_eq!(registry.family_disposition_counts.get("failed"), Some(&1));
        let failed = registry.families.iter().find(|family| family.disposition == TerminalDisposition::Failed).expect("failed family");
        let message = strict_abort_message(&registry, Path::new("registry.json"));
        assert!(message.contains(&failed.family_id) && message.contains(failed.message.as_deref().expect("message")), "{message}");

        let temp = tempfile::tempdir().expect("tempdir");
        let (mut plan, roots) = two_family_fixture(temp.path());
        plan.jobs[1].publish_root = "Textures/Bad".to_string();
        plan.jobs[1].artifacts[0].target_path = "Textures/Bad/bad.hkx".to_string();
        fs::create_dir_all(temp.path().join("data")).expect("data root");
        fs::write(temp.path().join("data/Textures"), b"parent collision").expect("blocking parent");

        let mut registry = execute_batch(
            &plan,
            ExecutionMode::Strict,
            temp.path(),
            &roots,
            None,
            &FilesystemStager,
        )
        .expect("batch");
        normalize_execution_registry(&mut registry);

        assert!(registry.strict_aborted);
        assert!(!temp.path().join("data/Meshes/Actors/Good").exists());
        assert_eq!(registry.family_disposition_counts.get("failed"), Some(&1));
        assert_eq!(
            registry.family_disposition_counts.get("aborted_strict"),
            Some(&1)
        );
    }

    #[test]
    fn attached_ba2_sink_commits_strict_batch_atomically_or_rolls_back() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (plan, roots) = two_family_fixture(temp.path());
        let sink = crate::sinks::SinkSet {
            ba2: Some(
                crate::sinks::Ba2ShardWriter::new(temp.path().join("spill")).expect("BA2 sink"),
            ),
            loose: crate::sinks::LooseSink {
                enabled: true,
                mod_root: temp.path().to_path_buf(),
            },
            terrain: crate::sinks::TerrainSidecarSink::default(),
        };

        let mut registry = execute_batch(
            &plan,
            ExecutionMode::Strict,
            temp.path(),
            &roots,
            Some(&sink),
            &FilesystemStager,
        )
        .expect("batch");
        normalize_execution_registry(&mut registry);

        assert!(!registry.strict_aborted);
        assert_eq!(sink.ba2.as_ref().expect("BA2").entry_count(), 2);
        assert!(temp.path().join("data/Meshes/Actors/Good").exists());
        assert!(temp.path().join("data/Meshes/Actors/Bad").exists());

        let temp = tempfile::tempdir().expect("tempdir");
        let (plan, roots) = two_family_fixture(temp.path());
        let sink = crate::sinks::SinkSet {
            ba2: Some(
                crate::sinks::Ba2ShardWriter::new(temp.path().join("spill")).expect("BA2 sink"),
            ),
            loose: crate::sinks::LooseSink {
                enabled: true,
                mod_root: temp.path().join("wrong-loose-root"),
            },
            terrain: crate::sinks::TerrainSidecarSink::default(),
        };

        let mut registry = execute_batch(
            &plan,
            ExecutionMode::Strict,
            temp.path(),
            &roots,
            Some(&sink),
            &FilesystemStager,
        )
        .expect("batch");
        normalize_execution_registry(&mut registry);

        assert!(registry.strict_aborted);
        assert_eq!(sink.ba2.as_ref().expect("BA2").entry_count(), 0);
        assert!(!temp.path().join("data/Meshes/Actors/Good").exists());
        assert!(!temp.path().join("data/Meshes/Actors/Bad").exists());
    }

    #[test]
    fn missing_record_batches_and_unsupported_families_publish_nothing_and_are_counted() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (mut plan, roots) = two_family_fixture(temp.path());
        fs::write(temp.path().join("race.record"), b"prepared record fixture")
            .expect("record source");
        plan.jobs.truncate(1);
        plan.jobs[0].artifacts.push(PlannedArtifact {
            source_root: ArtifactSourceRoot::Mod,
            source_path: "race.record".to_string(),
            target_path: "Records/Good/RACE.record".to_string(),
            kind: ArtifactKind::Record,
            record_signature: Some("RACE".to_string()),
            dependencies: Vec::new(),
            root: false,
            source_blake3: None,
            skeleton_name: None,
            float_slot_names: Vec::new(),
            sequence_index: None,
            event_map: BTreeMap::new(),
            target_sample_rate_hz: None,
        });

        let mut registry = execute_batch(
            &plan,
            ExecutionMode::Strict,
            temp.path(),
            &roots,
            None,
            &FilesystemStager,
        )
        .expect("batch");
        normalize_execution_registry(&mut registry);

        assert!(registry.strict_aborted);
        assert_eq!(registry.family_disposition_counts.get("failed"), Some(&1));
        assert!(!temp.path().join("data/Meshes/Actors/Good").exists());

        let temp = tempfile::tempdir().expect("tempdir");
        let (mut plan, roots) = two_family_fixture(temp.path());
        plan.jobs[1].adapter = CreatureAdapterProfile::UnsupportedCapability;
        plan.jobs[1].unsupported_capability = Some("flight_behavior".to_string());
        plan.jobs[1].preflight_issues = vec![PreflightIssue::UnsupportedCapability {
            capability: "flight_behavior".to_string(),
        }];
        let mut registry = execute_batch(
            &plan,
            ExecutionMode::BestEffort,
            temp.path(),
            &roots,
            None,
            &FilesystemStager,
        )
        .expect("batch");
        normalize_execution_registry(&mut registry);

        assert_eq!(
            registry
                .family_disposition_counts
                .get("unsupported_capability"),
            Some(&1)
        );
        assert!(!temp.path().join("data/Meshes/Actors/Bad").exists());
    }

    #[test]
    fn source_extracted_havok_is_rejected_before_publish() {
        let temp = tempfile::tempdir().expect("tempdir");
        fs::write(temp.path().join("source.hkx"), b"skyrim bytes").expect("source");
        let mut artifact =
            fixture_artifact("source.hkx", "Meshes/Actors/Unsafe/Animations/Idle.hkx");
        artifact.source_root = ArtifactSourceRoot::SourceExtracted;
        artifact.root = true;
        let mut job = fixture_job(
            "family-unsafe",
            "Unsafe",
            "Meshes/Actors/Unsafe",
            vec![artifact],
        );
        job.preflight_issues = adapter_contract_issues(job.adapter, &job.artifacts);
        assert!(
            job.preflight_issues
                .iter()
                .any(|issue| matches!(issue, PreflightIssue::UnconvertedSourceArtifact { .. }))
        );
        let mut nif = fixture_artifact(
            "source.nif",
            "Meshes/Actors/Unsafe/CharacterAssets/Body.nif",
        );
        nif.source_root = ArtifactSourceRoot::SourceExtracted;
        nif.kind = ArtifactKind::VisualNif;
        assert!(
            adapter_contract_issues(job.adapter, &[nif])
                .iter()
                .all(|issue| {
                    !matches!(issue, PreflightIssue::UnconvertedSourceArtifact { .. })
                })
        );
        let corpus = CreatureCorpusPlan {
            version: 1,
            candidate_count: 0,
            planned: Vec::new(),
            rejected: Vec::new(),
        };
        let plan = CreatureCorpusExecutionPlan {
            version: PLAN_VERSION,
            debug_dir: DEFAULT_DEBUG_DIR.to_string(),
            native_catalog: fixture_bridge_registry(&corpus).expect("bridge"),
            corpus,
            jobs: vec![job],
        };
        let roots = SourceRoots {
            mod_root: temp.path(),
            source_extracted: temp.path(),
            target_extracted: None,
            target_data: None,
        };
        let mut registry = execute_batch(
            &plan,
            ExecutionMode::BestEffort,
            temp.path(),
            &roots,
            None,
            &FilesystemStager,
        )
        .expect("batch");
        normalize_execution_registry(&mut registry);
        assert_eq!(registry.family_disposition_counts.get("failed"), Some(&1));
        assert!(!temp.path().join("data/Meshes/Actors/Unsafe").exists());
    }

    #[test]
    fn native_bridge_hash_and_candidate_accounting_are_pinned() {
        let identity = SourceCreatureIdentity {
            namespace: "skyrimse".to_string(),
            plugin: "Skyrim.esm".to_string(),
            local_form_id: 0x1320a,
        };
        let corpus = CreatureCorpusPlan::build(
            Vec::new(),
            Vec::new(),
            vec![CreatureCorpusCandidate {
                source_identity: identity.clone(),
                primary_record_identity: identity.clone(),
                output_slug: "wolf-race-01320a".to_string(),
                rig_family: "wolf-family".to_string(),
                motion_set: "wolf-motion".to_string(),
                record_variants: Vec::new(),
                preflight_rejections: vec![CreatureRejectionReason::UpstreamCatalogRejected {
                    catalog: "synthetic_skyrim_catalog".to_string(),
                    reason_code: "missing_source_owned_race_data".to_string(),
                    detail: "synthetic bridge fixture".to_string(),
                }],
            }],
        )
        .expect("corpus");
        let bridge = finalize_bridge(
            "synthetic_skyrim_catalog",
            1,
            &corpus,
            vec![NativeBridgeEntry {
                source_key: identity.stable_key(),
                subject: NativeBridgeSubject::RaceCandidate,
                disposition: "catalog_rejected".to_string(),
                reason_codes: vec!["missing_source_owned_race_data".to_string()],
            }],
        )
        .expect("bridge");
        validate_native_bridge(&bridge, &corpus).expect("valid bridge");
        assert_eq!(bridge.winner_count, 1);
        assert_eq!(corpus.rejected.len(), 1);
        assert_eq!(
            bridge.entries_blake3,
            bridge_entries_hash(&bridge.entries).unwrap()
        );

        let mut tampered = bridge;
        tampered.entries_blake3 = "00".repeat(32);
        assert!(validate_native_bridge(&tampered, &corpus).is_err());
    }

    fn fnv_family_groups_fixture(
        mod_root: &Path,
    ) -> (CreatureCorpusPlan, BTreeMap<String, Vec<FnvFamilyCandidate>>, PathBuf, PathBuf) {
        let output_dir = mod_root.join(path_from_canonical(DEFAULT_DEBUG_DIR));
        let work_root = output_dir.join(LIVE_PREPARED_WORK_DIR);
        let final_root = output_dir.join(LIVE_PREPARED_DIR);
        let (recipe, artifacts, closure) =
            conv_rigs::test_support::evidence_bound_execution_fixture(&work_root.join("fixture"));
        let closure_receipt =
            nif_core_native::creature_closure::CreatureClosureReceipt::parse_and_validate(&closure.receipt_json)
                .expect("closure receipt");
        let identity = recipe.projection.source_primary_identity.clone();
        let candidate = || FnvFamilyCandidate {
            source_key: identity.stable_key(),
            recipe: recipe.clone(),
            closure: closure_receipt.clone(),
            closure_staged_data_root: closure.staged_data_root.clone(),
            // Every candidate lists the family's staged files; list them twice to cover the read-once memo.
            converted_artifacts: artifacts
                .iter()
                .chain(&artifacts)
                .map(|artifact| fnv_candidates::FnvFo3ConvertedArtifact {
                    runtime_path: artifact.receipt.runtime_path.clone(),
                    source_path: artifact.path.clone(),
                })
                .collect(),
        };
        let families = BTreeMap::from([
            ("fam-a".to_string(), vec![candidate()]),
            ("fam-b".to_string(), vec![candidate()]),
        ]);
        let corpus = CreatureCorpusPlan::build(
            Vec::new(),
            Vec::new(),
            vec![CreatureCorpusCandidate {
                source_identity: identity.clone(),
                primary_record_identity: identity,
                output_slug: "fixture-slug".to_string(),
                rig_family: "fixture-family".to_string(),
                motion_set: "fixture-motion".to_string(),
                record_variants: Vec::new(),
                preflight_rejections: vec![contract_rejection("fixture_blocker", "fixture".to_string())],
            }],
        )
        .expect("corpus");
        (corpus, families, work_root, final_root)
    }

    fn tree_bytes(root: &Path) -> BTreeMap<String, Vec<u8>> {
        recursive_relative_files(root)
            .expect("tree")
            .into_iter()
            .map(|relative| {
                let bytes = source_vfs::read(root.join(path_from_canonical(&relative))).expect("file");
                (relative, bytes)
            })
            .collect()
    }

    #[test]
    fn written_creature_recipe_hash_matches_legacy_hash_and_rejects_invalid_recipe() {
        let root = tempfile::tempdir().expect("tempdir");
        let (mut recipe, _, _) =
            conv_rigs::test_support::evidence_bound_execution_fixture(&root.path().join("fixture"));
        let path = root.path().join("recipe.json");
        let hash = write_canonical_recipe(&path, &recipe).expect("write recipe");
        let bytes = fs::read(&path).expect("read recipe");
        assert_eq!(bytes, recipe.canonical_json().unwrap().into_bytes());
        assert_eq!(hash, recipe.stable_hash_blake3().unwrap());

        recipe.version = 0;
        assert!(write_canonical_recipe(&path, &recipe).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn streamed_fnv_materialization_matches_batch_bundles() {
        let streamed_root = tempfile::tempdir().expect("tempdir");
        let (corpus, families, work_root, final_root) = fnv_family_groups_fixture(streamed_root.path());
        let streamed = materialize_fnv_family_jobs(&corpus, families, streamed_root.path(), &work_root, &final_root)
            .expect("streamed materialization");

        let batch_root = tempfile::tempdir().expect("tempdir");
        let (corpus, families, batch_work_root, batch_final_root) = fnv_family_groups_fixture(batch_root.path());
        let bundles = families
            .into_iter()
            .map(|(family_id, candidates)| {
                let mut bundle = fnv_family_bundle(family_id, candidates).expect("bundle");
                bundle.converted_artifacts.iter_mut().for_each(|artifact| artifact.source_blake3 = None);
                bundle
            })
            .collect::<Vec<_>>();
        let batch = materialize_live_family_jobs(&corpus, &bundles, batch_root.path(), &batch_work_root, &batch_final_root)
            .expect("batch materialization");

        assert_eq!(streamed.len(), 2);
        assert_eq!(
            serde_json::to_value(&streamed).unwrap(),
            serde_json::to_value(&batch).unwrap(),
            "same jobs, hashes and order"
        );
        assert_eq!(tree_bytes(&work_root), tree_bytes(&batch_work_root), "same staged files");
    }

    #[test]
    fn live_preparation_accounts_blocked_candidates_and_promotes_atomically() {
        let candidates = [0x100u32, 0x101]
            .into_iter()
            .map(|local| {
                let identity = SourceCreatureIdentity {
                    namespace: "fnv".to_string(),
                    plugin: "FalloutNV.esm".to_string(),
                    local_form_id: local,
                };
                CreatureCorpusCandidate {
                    source_identity: identity.clone(),
                    primary_record_identity: identity,
                    output_slug: format!("blocked-{local:06x}"),
                    rig_family: "blocked-family".to_string(),
                    motion_set: "missing-motion".to_string(),
                    record_variants: Vec::new(),
                    preflight_rejections: vec![contract_rejection(
                        "fixture_blocker",
                        "fixture blocker".to_string(),
                    )],
                }
            })
            .collect();
        let corpus = CreatureCorpusPlan::build(Vec::new(), Vec::new(), candidates).expect("corpus");
        let registry = blocked_live_preparation(
            "fnv",
            &corpus,
            "live_fixture_blocked",
            "fixture live preparation is blocked",
        );

        assert_eq!(registry.candidate_count, 2);
        assert_eq!(registry.ready_candidate_count, 0);
        assert_eq!(registry.blocked_candidate_count, 2);
        assert_eq!(
            registry
                .terminals
                .iter()
                .map(|terminal| terminal.member_source_keys.len())
                .sum::<usize>(),
            2
        );
        assert!(registry.terminals.iter().all(|terminal| {
            terminal.disposition == "blocked" && terminal.blockers[0].code == "live_fixture_blocked"
        }));

        let temp = tempfile::tempdir().expect("tempdir");
        let final_root = temp.path().join("live_prepared");
        let work_root = temp.path().join("live_prepared.work");
        fs::create_dir_all(&final_root).expect("final root");
        fs::write(final_root.join("old.txt"), b"old").expect("old output");
        fs::create_dir_all(final_root.join("families")).expect("old nested dir");
        fs::write(final_root.join("families").join("old.json"), b"old").expect("old nested output");
        fs::create_dir_all(&work_root).expect("work root");
        fs::write(work_root.join("new.txt"), b"new").expect("new output");

        promote_live_preparation_root(&work_root, &final_root, None).expect("atomic publish");
        assert!(!work_root.exists());
        assert!(!final_root.join("old.txt").exists());
        assert!(!final_root.join("families").exists());
        assert_eq!(source_vfs::read(final_root.join("new.txt")).unwrap(), b"new");
        assert!(!final_root.with_extension("previous").exists());

        fs::create_dir_all(&work_root).expect("second work root");
        fs::write(work_root.join("failed.txt"), b"failed").expect("failed output");
        fs::create_dir_all(final_root.with_extension("previous")).expect("stale backup");
        assert!(promote_live_preparation_root(&work_root, &final_root, None).is_err());
        cleanup_live_preparation_work_root(&work_root).expect("rollback work root");
        assert!(!work_root.exists());
        assert_eq!(source_vfs::read(final_root.join("new.txt")).unwrap(), b"new");
        assert!(!final_root.join("failed.txt").exists());
    }

    #[test]
    fn evidence_recipe_promotes_only_its_exact_rejected_catalog_identity() {
        let identity = SourceCreatureIdentity {
            namespace: "fnv".to_string(),
            plugin: "FalloutNV.esm".to_string(),
            local_form_id: 0x11_2233,
        };
        let corpus = CreatureCorpusPlan::build(
            Vec::new(),
            Vec::new(),
            vec![CreatureCorpusCandidate {
                source_identity: identity.clone(),
                primary_record_identity: identity.clone(),
                output_slug: "promoted-gecko".to_string(),
                rig_family: "catalog-gecko".to_string(),
                motion_set: "catalog-gecko-motion".to_string(),
                record_variants: Vec::new(),
                preflight_rejections: vec![CreatureRejectionReason::UpstreamCatalogRejected {
                    catalog: "synthetic_fnv_catalog".to_string(),
                    reason_code: "source_rig_conversion_unavailable".to_string(),
                    detail: "prepared recipe supplies the verified conversion".to_string(),
                }],
            }],
        )
        .expect("rejected corpus");
        let source_key = identity.stable_key();
        let family_id = "family-promoted-gecko".to_string();
        let executable_recipe = PlannedExecutableRecipe {
            source_key: source_key.clone(),
            family_id: family_id.clone(),
            publish_root: "Meshes/Actors/PromotedGecko".to_string(),
            recipe_source_root: ArtifactSourceRoot::Mod,
            recipe_path: "debug/creature_corpus/prepared/gecko/recipe.json".to_string(),
            recipe_blake3: "11".repeat(32),
            creature_closure_receipt_source_root: ArtifactSourceRoot::Mod,
            creature_closure_receipt_path: "debug/creature_corpus/prepared/gecko/nif_receipt.json"
                .to_string(),
            creature_closure_receipt_blake3: "22".repeat(32),
            creature_closure_staged_data_source_root: ArtifactSourceRoot::Mod,
            creature_closure_staged_data_root: "debug/creature_corpus/prepared/gecko/nif_data"
                .to_string(),
            converted_artifacts: vec![PlannedConvertedArtifact {
                runtime_path: "Actors/PromotedGecko/Skeleton.hkx".to_string(),
                source_root: ArtifactSourceRoot::Mod,
                source_path: "debug/creature_corpus/prepared/gecko/Skeleton.hkx".to_string(),
                source_blake3: "33".repeat(32),
            }],
        };
        let job = CreatureCorpusJob {
            job_id: stable_job_id(&source_key, &family_id, "promoted-gecko"),
            source_key,
            output_slug: "promoted-gecko".to_string(),
            family_id,
            adapter: CreatureAdapterProfile::EvidenceBoundRecipe,
            unsupported_capability: None,
            publish_root: "Meshes/Actors/PromotedGecko".to_string(),
            graph_paths: Vec::new(),
            artifacts: Vec::new(),
            executable_recipe: Some(executable_recipe),
            member_source_keys: Vec::new(),
            candidate_recipes: Vec::new(),
            family_bundle_blake3: None,
            preflight_issues: Vec::new(),
        };
        let mut plan = CreatureCorpusExecutionPlan {
            version: PLAN_VERSION,
            debug_dir: DEFAULT_DEBUG_DIR.to_string(),
            native_catalog: fixture_bridge_registry(&corpus).expect("bridge"),
            corpus,
            jobs: vec![job],
        };

        validate_execution_plan(&plan).expect("verified rejected source may be promoted");
        let mut bundle = plan.clone();
        bundle.corpus.rejected[0].primary_record_identity = SourceCreatureIdentity {
            namespace: "fnv".to_string(),
            plugin: "FalloutNV.esm".to_string(),
            local_form_id: 0x11_2244,
        };
        let source_key = bundle.jobs[0].source_key.clone();
        bundle.jobs[0].member_source_keys = vec![source_key.clone()];
        bundle.jobs[0].candidate_recipes = vec![PlannedCandidateRecipe {
            source_root_key: None,
            source_key,
            recipe_source_root: ArtifactSourceRoot::Mod,
            recipe_path: "debug/creature_corpus/prepared/gecko/candidate.json".to_string(),
            recipe_blake3: "44".repeat(32),
        }];
        bundle.jobs[0].family_bundle_blake3 = Some(stable_family_bundle_hash(&bundle.jobs[0]));
        validate_execution_plan(&bundle)
            .expect("family bundle ownership follows the candidate source identity");
        let mut branch = bundle.clone();
        let original_key = branch.jobs[0].source_key.clone();
        let generated_key = SourceCreatureIdentity {
            namespace: "fnv".into(), plugin: format!("B21_LegacyTemplate_{}.esm", "ab".repeat(32)),
            local_form_id: identity.local_form_id,
        }.stable_key();
        branch.jobs[0].source_key = generated_key.clone();
        branch.jobs[0].executable_recipe.as_mut().unwrap().source_key = generated_key.clone();
        branch.jobs[0].member_source_keys = vec![generated_key.clone()];
        branch.jobs[0].candidate_recipes[0].source_key = generated_key;
        branch.jobs[0].candidate_recipes[0].source_root_key = Some(original_key.clone());
        branch.jobs[0].job_id = stable_job_id(&branch.jobs[0].source_key, &branch.jobs[0].family_id, &branch.jobs[0].output_slug);
        branch.jobs[0].family_bundle_blake3 = Some(stable_family_bundle_hash(&branch.jobs[0]));
        validate_execution_plan(&branch).expect("generated branch resolves its real source corpus boundary");
        for invalid_root in [original_key.replace("fnv|", "fo3|"), original_key.replace("falloutnv.esm", "unknown.esm")] {
            let mut invalid = branch.clone();
            invalid.jobs[0].candidate_recipes[0].source_root_key = Some(invalid_root);
            invalid.jobs[0].family_bundle_blake3 = Some(stable_family_bundle_hash(&invalid.jobs[0]));
            assert!(validate_execution_plan(&invalid).is_err());
        }
        let mut missing_origin = branch.clone();
        missing_origin.jobs[0].candidate_recipes[0].source_root_key = None;
        missing_origin.jobs[0].family_bundle_blake3 = Some(stable_family_bundle_hash(&missing_origin.jobs[0]));
        assert!(validate_execution_plan(&missing_origin).is_err());
        let mut both = bundle.clone();
        both.jobs.extend(branch.jobs.clone());
        both.jobs[1].family_id = "other-branch-family".into();
        let outcomes = both.jobs.iter().enumerate().map(|(index, job)| FamilyExecutionRegistry {
            family_id: job.family_id.clone(), staging_dir: String::new(), publish_root: job.publish_root.clone(),
            disposition: if index == 0 { TerminalDisposition::Published } else { TerminalDisposition::Failed },
            job_ids: vec![job.job_id.clone()], assets_published: 0, records_deferred: 0,
            message: (index == 1).then(|| "branch failed".into()),
        }).collect::<Vec<_>>();
        let outcomes = candidate_execution_registries(&both, &outcomes);
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].source_key, original_key);
        assert_eq!(outcomes[0].disposition, TerminalDisposition::Failed);
        let mut curated = plan.clone();
        curated.corpus.rejected[0].reasons = vec![CreatureRejectionReason::CuratedExclusion {
            policy: "synthetic-curated-exclusion".to_string(),
        }];
        assert!(validate_execution_plan(&curated).is_err());
        plan.jobs[0]
            .executable_recipe
            .as_mut()
            .expect("recipe")
            .source_key = "fnv|FalloutNV.esm|00ffffff".to_string();
        assert!(validate_execution_plan(&plan).is_err());
    }

    #[test]
    fn family_bundle_has_one_asset_closure_and_distinct_candidate_recipes() {
        let family = RigFamily {
            id: "catalog-family".to_string(),
            root_node: "Root".to_string(),
            race_data: RaceDataMapping::Mapped {
                target: grounded_race_data(),
            },
        };
        let motion = MotionSet {
            id: "catalog-motion".to_string(),
            graph_template: CreatureGraphTemplate::PassiveGround,
            idle_clip: "Idle".to_string(),
            locomotion_clips: BTreeMap::new(),
            attacks: Vec::new(),
            attack_kinds: BTreeMap::new(),
            required_overlays: Vec::new(),
            overlays: Vec::new(),
            required_rigs: Vec::new(),
            rigs: Vec::new(),
        };
        let planned = [0x100u32, 0x101]
            .into_iter()
            .map(|local| {
                let identity = SourceCreatureIdentity {
                    namespace: "fnv".to_string(),
                    plugin: "FalloutNV.esm".to_string(),
                    local_form_id: local,
                };
                let output_slug = format!("creature-{local:06x}");
                crate::source_rig::PlannedCreature {
                    source_identity: identity.clone(),
                    primary_record_identity: identity.clone(),
                    source_key: identity.stable_key(),
                    output_slug: output_slug.clone(),
                    readiness: crate::source_rig::CreatureReadiness::Ready,
                    capabilities: crate::source_rig::CapabilityRegistry {
                        required: Vec::new(),
                        available: Vec::new(),
                        missing: Vec::new(),
                    },
                    rig_family: family.clone(),
                    motion_set: motion.clone(),
                    record_variants: vec![RecordVariant {
                        source_identity: identity,
                        output_slug: "base".to_string(),
                        display_name: format!("Creature {local:06X}"),
                        body_nif: "Meshes/Actors/Test/Body.nif".to_string(),
                        level: 1,
                        health: 10,
                        action_points: 10,
                        primary: true,
                        attack_ids: Vec::new(),
                    }],
                }
            })
            .collect::<Vec<_>>();
        let corpus = CreatureCorpusPlan {
            version: 1,
            candidate_count: planned.len(),
            planned,
            rejected: Vec::new(),
        };
        corpus.validate().expect("fixture corpus");
        let members = corpus
            .planned
            .iter()
            .map(|candidate| candidate.source_key.clone())
            .collect::<Vec<_>>();
        let family_id = "motion-project-family".to_string();
        let publish_root = "Meshes/Actors/TestFamily".to_string();
        let asset_recipe = PlannedExecutableRecipe {
            source_key: members[0].clone(),
            family_id: family_id.clone(),
            publish_root: publish_root.clone(),
            recipe_source_root: ArtifactSourceRoot::Mod,
            recipe_path: "debug/creature_corpus/live/family/asset_recipe.json".to_string(),
            recipe_blake3: "11".repeat(32),
            creature_closure_receipt_source_root: ArtifactSourceRoot::Mod,
            creature_closure_receipt_path: "debug/creature_corpus/live/family/closure.json"
                .to_string(),
            creature_closure_receipt_blake3: "22".repeat(32),
            creature_closure_staged_data_source_root: ArtifactSourceRoot::Mod,
            creature_closure_staged_data_root: "debug/creature_corpus/live/family/closure_data"
                .to_string(),
            converted_artifacts: vec![PlannedConvertedArtifact {
                runtime_path: "Actors/TestFamily/Skeleton.hkx".to_string(),
                source_root: ArtifactSourceRoot::Mod,
                source_path: "debug/creature_corpus/live/family/Skeleton.hkx".to_string(),
                source_blake3: "33".repeat(32),
            }],
        };
        let candidate_recipes = members
            .iter()
            .enumerate()
            .map(|(index, source_key)| PlannedCandidateRecipe {
                source_root_key: None,
                source_key: source_key.clone(),
                recipe_source_root: ArtifactSourceRoot::Mod,
                recipe_path: format!("debug/creature_corpus/live/family/candidate-{index}.json"),
                recipe_blake3: format!("{:02x}", 0x44 + index).repeat(32),
            })
            .collect::<Vec<_>>();
        let mut job = CreatureCorpusJob {
            job_id: stable_job_id(&members[0], &family_id, &corpus.planned[0].output_slug),
            source_key: members[0].clone(),
            output_slug: corpus.planned[0].output_slug.clone(),
            family_id,
            adapter: CreatureAdapterProfile::EvidenceBoundRecipe,
            unsupported_capability: None,
            publish_root,
            graph_paths: Vec::new(),
            artifacts: Vec::new(),
            executable_recipe: Some(asset_recipe),
            member_source_keys: members,
            candidate_recipes,
            family_bundle_blake3: None,
            preflight_issues: Vec::new(),
        };
        job.family_bundle_blake3 = Some(stable_family_bundle_hash(&job));
        let plan = CreatureCorpusExecutionPlan {
            version: PLAN_VERSION,
            debug_dir: DEFAULT_DEBUG_DIR.to_string(),
            native_catalog: fixture_bridge_registry(&corpus).expect("bridge"),
            corpus,
            jobs: vec![job],
        };

        validate_execution_plan(&plan).expect("valid family bundle");
        assert_eq!(plan.jobs.len(), 1);
        assert_eq!(effective_candidate_recipes(&plan.jobs[0]).len(), 2);

        let mut missing_candidate = plan.clone();
        missing_candidate.jobs[0].candidate_recipes.pop();
        missing_candidate.jobs[0].member_source_keys.pop();
        missing_candidate.jobs[0].family_bundle_blake3 =
            Some(stable_family_bundle_hash(&missing_candidate.jobs[0]));
        assert!(validate_execution_plan(&missing_candidate).is_err());

        let mut stale = plan;
        stale.jobs[0].candidate_recipes[0].recipe_blake3 = "aa".repeat(32);
        assert!(validate_execution_plan(&stale).is_err());
    }

    #[test]
    fn supported_ground_melee_family_becomes_planned_with_complete_evidence() {
        let evidence = ground_melee_motion_evidence("creatures/test/skeleton.nif");
        let rig = evidence.rig.clone();
        let mut adapters = LegacyBridgeAdapters {
            motion_evidence: vec![evidence.clone()],
            ..LegacyBridgeAdapters::default()
        };
        add_converted_clips(&mut adapters, &evidence);
        adapters
            .converted_rig_roots
            .insert(rig.clone(), "Bip01".to_string());
        adapters.race_data.insert(rig.clone(), grounded_race_data());
        adapters.behavior_ready.insert(rig.clone());

        let (motion_sets, registry) = build_legacy_motion_bridge(&adapters).expect("motion bridge");
        assert_eq!(registry.family_count, 1);
        assert_eq!(registry.terminal_family_count, 1);
        assert_eq!(registry.emitted_motion_set_count, 1);
        assert_eq!(
            registry.entries[0].disposition,
            NativeMotionDisposition::ReadyGroundMelee
        );
        let motion = motion_sets.first().expect("ground melee motion").clone();
        let identity = SourceCreatureIdentity {
            namespace: "fnv".to_string(),
            plugin: "FalloutNV.esm".to_string(),
            local_form_id: 0x100,
        };
        let corpus = CreatureCorpusPlan::build(
            vec![RigFamily {
                id: legacy_family_id(&rig),
                root_node: "Bip01".to_string(),
                race_data: RaceDataMapping::Mapped {
                    target: grounded_race_data(),
                },
            }],
            vec![motion.clone()],
            vec![CreatureCorpusCandidate {
                source_identity: identity.clone(),
                primary_record_identity: identity.clone(),
                output_slug: "test-creature-000100".to_string(),
                rig_family: legacy_family_id(&rig),
                motion_set: motion.id.clone(),
                record_variants: vec![RecordVariant {
                    source_identity: identity,
                    output_slug: "base".to_string(),
                    display_name: "Test Creature".to_string(),
                    body_nif: "Meshes/Actors/Test/CharacterAssets/Body.nif".to_string(),
                    level: 1,
                    health: 50,
                    action_points: 25,
                    primary: true,
                    attack_ids: motion
                        .attacks
                        .iter()
                        .map(|attack| attack.id.clone())
                        .collect(),
                }],
                preflight_rejections: Vec::new(),
            }],
        )
        .expect("source-rig corpus");
        assert_eq!(corpus.candidate_count, 1);
        assert_eq!(corpus.planned.len(), 1);
        assert!(corpus.rejected.is_empty());
        assert_eq!(
            corpus.candidate_count,
            corpus.planned.len() + corpus.rejected.len()
        );

        let root = tempfile::tempdir().expect("tempdir");
        let roots = SourceRoots {
            mod_root: root.path(),
            source_extracted: root.path(),
            target_extracted: None,
            target_data: None,
        };
        assert!(build_jobs(&corpus, &BTreeMap::new(), &roots).is_err());
    }

    #[allow(clippy::approx_constant)] // -1.570_796 is a 7-digit yaw fixture; its exact text reaches the "planar yaw" reason string.
    fn ground_melee_motion_evidence(skeleton: &str) -> fnv_motion::CreatureMotionFamilyEvidence {
        let rig = test_motion_rig(skeleton);
        let specs = [
            (
                "idle.kf",
                "Idle",
                fnv_motion::SequenceCycle::Loop,
                fnv_motion::RootMotionEvidence::Stationary {
                    accum_root: Some("Bip01".to_string()),
                },
                vec!["start", "end"],
            ),
            (
                "forward.kf",
                "Forward",
                fnv_motion::SequenceCycle::Loop,
                fnv_motion::RootMotionEvidence::Planar {
                    accum_root: "Bip01".to_string(),
                    distance: 64.0,
                    yaw_radians: 0.0,
                },
                vec!["start", "m:L", "m:R", "end"],
            ),
            (
                "turnleft.kf",
                "TurnLeft",
                fnv_motion::SequenceCycle::Loop,
                fnv_motion::RootMotionEvidence::Planar {
                    accum_root: "Bip01".to_string(),
                    distance: 0.0,
                    yaw_radians: -1.570_796,
                },
                vec!["start", "end"],
            ),
            (
                "turnright.kf",
                "TurnRight",
                fnv_motion::SequenceCycle::Loop,
                fnv_motion::RootMotionEvidence::Planar {
                    accum_root: "Bip01".to_string(),
                    distance: 0.0,
                    yaw_radians: 1.570_796,
                },
                vec!["start", "end"],
            ),
            (
                "attack.kf",
                "AttackRight",
                fnv_motion::SequenceCycle::Clamp,
                fnv_motion::RootMotionEvidence::Stationary {
                    accum_root: Some("Bip01".to_string()),
                },
                vec!["start", "Hit", "end"],
            ),
            (
                "death.kf",
                "Death",
                fnv_motion::SequenceCycle::Clamp,
                fnv_motion::RootMotionEvidence::Stationary {
                    accum_root: Some("Bip01".to_string()),
                },
                vec!["start", "end"],
            ),
        ];
        let mut evidence = Vec::new();
        for (filename, name, cycle, root_motion, events) in specs {
            let source_kf = format!(
                "{}/{}",
                skeleton
                    .trim_end_matches("skeleton.nif")
                    .trim_end_matches('/'),
                filename
            );
            evidence.push(parsed_motion(
                &rig,
                &source_kf,
                name,
                cycle,
                root_motion,
                &events,
                &["Bip01"],
            ));
        }
        fnv_motion::CreatureMotionFamilyEvidence {
            rig,
            referenced_kfs: evidence
                .iter()
                .map(|entry| entry.source_kf.clone())
                .collect(),
            kf_evidence: evidence,
            weapon_attacks: Vec::new(),
            creature_traits: vec![fnv_motion::CreatureTraitEvidence {
                motion_trait: fnv_motion::CreatureMotionTrait::Walks,
                source_creature: fnv_catalog::StableFormKey {
                    local: 0x100,
                    plugin: "FalloutNV.esm".to_string(),
                },
                field: "Walks".to_string(),
                value: "true".to_string(),
            }],
            weapon_blocker: None,
            folded_weapons: Vec::new(),
        }
    }

    fn test_motion_rig(skeleton: &str) -> fnv_catalog::RigFamilyKey {
        fnv_catalog::RigFamilyKey {
            game: fnv_catalog::LegacyCreatureGame::Fnv,
            skeleton_path: skeleton.to_string(),
        }
    }

    fn parsed_motion(
        rig: &fnv_catalog::RigFamilyKey,
        source_kf: &str,
        name: &str,
        cycle: fnv_motion::SequenceCycle,
        root_motion: fnv_motion::RootMotionEvidence,
        events: &[&str],
        targets: &[&str],
    ) -> fnv_motion::CreatureKfEvidence {
        fnv_motion::CreatureKfEvidence {
            source_game: rig.game,
            source_kf: source_kf.to_string(),
            sequence: fnv_motion::KfParseEvidence::Parsed(
                fnv_motion::NiControllerSequenceEvidence {
                    sequence_index: 0,
                    name: name.to_string(),
                    cycle,
                    start_time: 0.0,
                    stop_time: 1.0,
                    frequency: 1.0,
                    text_keys: events
                        .iter()
                        .enumerate()
                        .map(|(index, text)| fnv_motion::TextKeyEvidence {
                            time: index as f64 / events.len() as f64,
                            text: (*text).to_string(),
                        })
                        .collect(),
                    binding: fnv_motion::BindingEvidence {
                        source_skeleton_path: rig.skeleton_path.clone(),
                        transform_track_count: 1,
                        float_track_count: 0,
                        controller_types: vec!["NiTransformController".to_string()],
                        interpolator_types: vec!["NiTransformInterpolator".to_string()],
                        target_names: targets.iter().map(|target| (*target).to_string()).collect(),
                        transform_priorities: Default::default(),
                        transform_components: Default::default(),
                        required_float_slots: Vec::new(),
                        compatibility: fnv_motion::BindingCompatibility::Verified,
                        compatibility_detail: None,
                    },
                    root_motion,
                },
            ),
            idle_claims: Vec::new(),
        }
    }

    fn add_converted_clips(
        adapters: &mut LegacyBridgeAdapters,
        evidence: &fnv_motion::CreatureMotionFamilyEvidence,
    ) {
        for source_kf in &evidence.referenced_kfs {
            let stem = Path::new(source_kf)
                .file_stem()
                .and_then(|value| value.to_str())
                .expect("KF stem");
            adapters.converted_clips.insert(
                legacy_clip_key(&evidence.rig, source_kf),
                format!("Meshes/Actors/Test/Animations/{stem}.hkx"),
            );
        }
    }

    fn grounded_race_data() -> Fo4RaceDataTarget {
        Fo4RaceDataTarget {
            male_height: 1.0,
            female_height: 1.0,
            male_default_weight: [0.33, 0.34, 0.33],
            female_default_weight: [0.33, 0.34, 0.33],
            flags: vec![crate::source_rig::Fo4RaceFlag::Walks],
            acceleration_rate: 100.0,
            deceleration_rate: 100.0,
            size: crate::source_rig::Fo4RaceSize::Medium,
            injured_health_percent: 0.2,
            body_biped_object: 0,
            aim_angle_tolerance: 30.0,
            flight_radius: 0.0,
            angular_acceleration_rate: 90.0,
            angular_tolerance: 5.0,
            flags_2: Vec::new(),
            xp_value: 10,
            orientation_limit_pitch: 45.0,
            orientation_limit_roll: 20.0,
        }
    }

    fn two_family_fixture(root: &Path) -> (CreatureCorpusExecutionPlan, SourceRoots<'_>) {
        fs::write(root.join("good.hkx"), b"good").expect("good source");
        fs::write(root.join("bad.hkx"), b"bad").expect("bad source");
        let mut good = fixture_artifact("good.hkx", "Meshes/Actors/Good/good.hkx");
        good.root = true;
        let mut bad = fixture_artifact("bad.hkx", "Meshes/Actors/Bad/bad.hkx");
        bad.root = true;
        let jobs = vec![
            fixture_job("family-good", "Good", "Meshes/Actors/Good", vec![good]),
            fixture_job("family-bad", "Bad", "Meshes/Actors/Bad", vec![bad]),
        ];
        let corpus = CreatureCorpusPlan {
            version: 1,
            candidate_count: 0,
            planned: Vec::new(),
            rejected: Vec::new(),
        };
        let native_catalog = fixture_bridge_registry(&corpus).expect("fixture bridge");
        (
            CreatureCorpusExecutionPlan {
                version: PLAN_VERSION,
                debug_dir: DEFAULT_DEBUG_DIR.to_string(),
                native_catalog,
                corpus,
                jobs,
            },
            SourceRoots {
                mod_root: root,
                source_extracted: root,
                target_extracted: Some(root),
                target_data: Some(root),
            },
        )
    }

    fn fixture_artifact(source: &str, target: &str) -> PlannedArtifact {
        PlannedArtifact {
            source_root: ArtifactSourceRoot::Mod,
            source_path: source.to_string(),
            target_path: target.to_string(),
            kind: ArtifactKind::Asset,
            record_signature: None,
            dependencies: Vec::new(),
            root: false,
            source_blake3: None,
            skeleton_name: None,
            float_slot_names: Vec::new(),
            sequence_index: None,
            event_map: BTreeMap::new(),
            target_sample_rate_hz: None,
        }
    }

    fn fixture_job(
        family: &str,
        slug: &str,
        publish_root: &str,
        artifacts: Vec<PlannedArtifact>,
    ) -> CreatureCorpusJob {
        let source_key = format!("test|test.esm|{}", slug.to_ascii_lowercase());
        CreatureCorpusJob {
            job_id: stable_job_id(&source_key, family, slug),
            source_key,
            output_slug: slug.to_string(),
            family_id: family.to_string(),
            adapter: CreatureAdapterProfile::SkyrimWolf,
            unsupported_capability: None,
            publish_root: publish_root.to_string(),
            graph_paths: artifacts
                .iter()
                .filter(|artifact| {
                    matches!(
                        artifact.kind,
                        ArtifactKind::CharacterHkx
                            | ArtifactKind::RootBehaviorHkx
                            | ArtifactKind::CoreBehaviorHkx
                    )
                })
                .map(|artifact| artifact.target_path.clone())
                .collect(),
            artifacts,
            executable_recipe: None,
            member_source_keys: Vec::new(),
            candidate_recipes: Vec::new(),
            family_bundle_blake3: None,
            preflight_issues: Vec::new(),
        }
    }
}
