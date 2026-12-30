//! `ConversionRun`: per-conversion-run state, and the `OwnedRun` that owns it.
//!
//! `FormKeyMapper` views borrow the run's interner, so they are built per phase instead of stored.

use conv_core::error::ConversionError;
#[cfg(test)]
#[path = "run/container_tests.rs"]
mod container_tests;
#[cfg(test)]
#[path = "run/perk_identity_tests.rs"]
mod perk_identity_tests;
#[cfg(test)]
#[path = "run/quest_namesake_tests.rs"]
mod quest_namesake_tests;
#[path = "run/fnv_creature_scripts.rs"]
mod fnv_creature_scripts;
#[path = "run/fnv_legacy_deferred.rs"]
pub(crate) mod fnv_legacy_deferred;
pub(crate) mod oblivion_scripting;
#[path = "run/fnv_voice_manifest.rs"]
mod fnv_voice_manifest;
mod fnv_dialogue_menu;
mod fnv_script_variable_conditions;
mod fnv_talking_activator_conditions;
pub(crate) mod fnv_package_watchers;
mod fnv_base_script_overrides;
pub(crate) mod fnv_dialogue_packages;
mod fnv_condition_state;
mod fnv_runner;
mod interior_batches;
mod world_plugin_indexes;
pub use world_plugin_indexes::WorldPluginIndexes;
mod fnv_record_bakes;
mod fnv_unique_actors;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use rustc_hash::{FxHashMap, FxHashSet};

use conv_legacy_model::errors::RecordReadError;
use crate::fixups::{FixupConfig, FixupContext, FixupError, FixupRegistry, FixupReport};
use crate::fnv_legacy_scripting::record_identity::{
    LegacyRecordIdentity, LegacyRecordTopology, PreparedLegacyRecordPayload,
};
use crate::fnv_legacy_scripting::{
    FnvLegacyScriptingContext, FnvLegacyScriptingResult, FnvScriptingError, translate_all_dial,
    translate_all_scen,
};
use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions, MapperState};
#[cfg(test)]
use conv_legacy_model::formkey_mapper::{FIRST_ALLOCATION_ID, ResolutionMode, allows_editor_id_vanilla_remap, is_static_marker_editor_id, mapper_allows_editor_id_vanilla_remap, requires_shared_dna_for_remap};
use crate::full_plugin::{AssetPhaseFlags, FullPluginRunState, WarningPolicy, intern_plugin_names};
use conv_legacy_model::ids::{FormKey, SigCode};
#[cfg(test)]
use conv_legacy_model::ids::{SubrecordSig};
use crate::legacy_pack_preflight::{LegacyPackExpectedCounts, LegacyPackOriginRow};
use conv_legacy_model::record::{FieldValue, Record};
#[cfg(test)]
use conv_legacy_model::record::{FieldEntry};
use conv_legacy_model::schema::AuthoringSchema;
use crate::source_read::{collect_eid_index, form_key_to_read_str, iter_form_keys_of_sig, plugin_context_for_handle, plugin_name_for_handle, read_record_relayout_by_form_key};
use conv_legacy_model::sym::StringInterner;
use conv_legacy_model::sym::Sym;
use crate::target_write::{ExistingAuthoringRecordPlacement, add_record_native, encode_form_key_for_handle, existing_authoring_record_placement_native, plugin_header_flags_native, rebuild_worldspace_groups_from_source_native, relocate_authoring_record_native};
use crate::game::{Decision, DeferredKind, Game};

const FIXUP_WARNING_LOG_LIMIT: usize = 32;
const FIXUP_DIAGNOSTIC_LOG_LIMIT: usize = 64;

fn fixup_warning_log_messages(
    phase: &str,
    name: &str,
    iteration: u32,
    report: &FixupReport,
    interner: &StringInterner,
) -> Vec<String> {
    let mut messages = report
        .warnings
        .iter()
        .take(FIXUP_WARNING_LOG_LIMIT)
        .map(|warning| {
            let detail = interner.resolve(*warning).unwrap_or("<unresolved>");
            format!("[{phase}] diagnostic {name} iter={iteration} {detail}")
        })
        .collect::<Vec<_>>();
    if report.warnings.len() > FIXUP_WARNING_LOG_LIMIT {
        messages.push(format!(
            "[{phase}] diagnostic {name} iter={iteration} truncated={} total={}",
            report.warnings.len() - FIXUP_WARNING_LOG_LIMIT,
            report.warnings.len()
        ));
    }
    messages
}

fn emit_fixup_warning_logs(
    event_tx: &crate::phase::EventSender,
    phase: &'static str,
    name: &str,
    iteration: u32,
    report: &FixupReport,
    interner: &StringInterner,
) {
    for message in fixup_warning_log_messages(phase, name, iteration, report, interner) {
        eprintln!("{message}");
        let _ = event_tx.try_send(crate::phase::PhaseEvent::Log {
            phase,
            level: crate::phase::LogLevel::Warn,
            message,
        });
    }
}

fn emit_fixup_diagnostic_logs(
    event_tx: &crate::phase::EventSender,
    phase: &'static str,
    name: &str,
    iteration: u32,
    report: &FixupReport,
    interner: &StringInterner,
) {
    let total = report.diagnostics.len();
    for diagnostic in report.diagnostics.iter().take(FIXUP_DIAGNOSTIC_LOG_LIMIT) {
        let detail = interner.resolve(*diagnostic).unwrap_or("<unresolved>");
        let message = format!("[{phase}] decision {name} iter={iteration} {detail}");
        eprintln!("{message}");
        let _ = event_tx.try_send(crate::phase::PhaseEvent::Log {
            phase,
            level: crate::phase::LogLevel::Info,
            message,
        });
    }
    if total > FIXUP_DIAGNOSTIC_LOG_LIMIT {
        let message = format!(
            "[{phase}] decision {name} iter={iteration} truncated={} total={total}",
            total - FIXUP_DIAGNOSTIC_LOG_LIMIT
        );
        eprintln!("{message}");
        let _ = event_tx.try_send(crate::phase::PhaseEvent::Log {
            phase,
            level: crate::phase::LogLevel::Info,
            message,
        });
    }
}

fn rules_total(report: &conv_core::engine::Report, elapsed_ms: u64, interner: &StringInterner) -> FixupReport {
    let mut total = FixupReport::empty();
    for (_, rule) in crate::rules_bridge::fixup_reports(report, elapsed_ms, interner) {
        total.records_changed += rule.records_changed;
        total.records_added += rule.records_added;
        total.records_dropped += rule.records_dropped;
        total.warnings.extend(rule.warnings);
        total.diagnostics.extend(rule.diagnostics);
        total.message = total.message.or(rule.message);
    }
    total
}

fn log_repair_memory(name: &str) {
    if let Some(memory) = memory_stats::memory_stats() {
        eprintln!(
            "[repair_memory] {name} working_set_bytes={} virtual_bytes={}",
            memory.physical_mem, memory.virtual_mem
        );
    }
}

/// The run's one `Sink` and `MemoryBudget`, shared by every asset job.
pub struct AssetJobCore {
    pub sink: regen_core::Sink,
    pub budget: regen_core::MemoryBudget,
    /// None after the texture phase has consumed the source refs or scanned on its own.
    pub(crate) source_nif_texture_refs: std::sync::Mutex<Option<crate::phase::nif_texture_discovery::SourceNifTextureRefs>>,
}

impl AssetJobCore {
    pub fn new(mod_root: &Path, archive: Option<Arc<dyn regen_core::ArchiveSink>>, cache: regen_core::CacheMode) -> Self {
        let sink = regen_core::Sink::new(mod_root.join("data"), archive);
        let sink = match cache {
            regen_core::CacheMode::Off => sink,
            mode => sink.with_cache(regen_core::Cache::load(mod_root, mode)),
        };
        Self::with_sink(sink)
    }

    pub fn with_sink(sink: regen_core::Sink) -> Self {
        Self {
            sink,
            budget: regen_core::MemoryBudget::default(),
            source_nif_texture_refs: std::sync::Mutex::new(Some(Default::default())),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunConfig {
    pub strict_mapper: bool,
    /// Prefer vanilla target records for EditorID matches.
    pub use_base_game_assets: bool,
    pub preserve_source_ids: bool,
    pub overwrite_existing: bool,
    pub asset_cache: regen_core::CacheMode,
    pub generated_object_id_floor: u32,
    pub output_plugin_name: String,
    pub is_whole_plugin: bool,
    /// A third-party mod converted on top of an already-converted base: only its own meshes are relocated.
    pub user_mod: bool,
    /// `None` for whole-plugin or unknown-root conversions.
    pub root_sig: Option<conv_legacy_model::ids::SigCode>,
    /// Havok fixups gate on this being `Some` to find HKX assets next to the source plugin.
    pub mod_path: Option<std::path::PathBuf>,
    /// Havok fixups read reference rigs and behaviors here that the mod does not ship.
    pub source_extracted_dir: Option<std::path::PathBuf>,
    pub additional_source_asset_roots: Vec<std::path::PathBuf>,
    pub legacy_music_tracks: Vec<LegacyMusicTrackRow>,
    pub target_extracted_dir: Option<std::path::PathBuf>,
    pub target_data_dir: Option<std::path::PathBuf>,
    pub conversion_workers: Option<usize>,
    pub warning_policy: WarningPolicy,
    pub asset_phases: AssetPhaseFlags,
    pub target_record_preflight: Vec<TargetRecordPreflightRow>,
    pub target_master_names: Vec<String>,
    pub base_asset_namespace: String,
    /// Data-relative mesh subtrees whose path collisions drive asset relocation. Empty means the FO76 to FO4 default.
    pub base_asset_relocation_mesh_roots: Vec<String>,
    /// Data-relative subtrees whose source assets overwrite the target game's files instead of being skipped as
    /// base-owned. Empty means the pair default.
    pub base_overwrite_prefixes: Vec<String>,
    /// Worldspace offset for projected-navmesh geometry, matching the offset placed records get.
    /// The parent cell index and index-based topology are untouched.
    pub projected_navmesh_offset: [f32; 3],
    pub skip_record_signatures: Vec<String>,
    /// Whole-plugin FO76 to FO4 worldspace runs only. Defers the LCTN LCUN/LCEP/ACEP class past the pre-copy
    /// null-dangling pass; `repair_placed_child_refs` resolves it after the cell-slice copy.
    pub defer_placed_child_ref_class: bool,
    pub legacy_pack_origins: Vec<LegacyPackOriginRow>,
    pub legacy_pack_raw_source_counts: Option<LegacyPackExpectedCounts>,
    pub legacy_pack_expected_counts: Option<LegacyPackExpectedCounts>,
    pub legacy_pack_provenance_required: bool,
    pub legacy_runtime_origins: Vec<crate::merge_sources::LegacyRuntimeOriginRow>,
    /// Requires F4FS. Meshes keep source materials and PBR texture channels instead of the FO4 material bake.
    pub native_assets: bool,
    /// With native FO76 assets, replaces matching FO4 materials, textures and meshes with inline texture bindings.
    pub replace_fo4_materials: bool,
    pub frame_power_armor: bool,
    pub nifs_only: bool,
    /// Seeded into the translate stage's table: `((source plugin, object id), (target plugin, object id))`. Resolves a
    /// third-party mod's references into base-game masters to the converted base.
    pub mapper_seed: Vec<((String, u32), (String, u32))>,
    /// Target masters that are converted plugins: references reach them only through `mapper_seed`, never by EditorID.
    pub converted_masters: Vec<String>,
    /// fo3:fo4: source subrecords of each WEAP the merge dropped, keyed by its merged `(plugin, object id)`.
    /// Creature clips read their weapon's animation from them.
    pub retargeted_source_weapons: Vec<((String, u32), Vec<conv_core::plugin::Sub>)>,
    /// The converted masters' `<stem> - Main.ba2`, for the meshes a user mod's records reuse from them.
    pub converted_master_archives: Vec<std::path::PathBuf>,
    /// A condition on a base script reads the class name the base conversion gave it there. Never written.
    pub converted_master_plugins: Vec<std::path::PathBuf>,
    /// A user mod's edits of `converted_masters` records, written as overrides: source raw FormID and how.
    pub base_overrides: Vec<(u32, conv_translate::driver::base_override::BaseOverride)>,
    /// A user mod's Data folders (loose files, then unpacked archives), read before the source extract.
    pub user_mod_asset_roots: Vec<std::path::PathBuf>,
    /// Base-master GMSTs the creature phases read as evidence, keyed by `(plugin, object id)`. Never written.
    pub user_mod_base_settings: Vec<((String, u32), Vec<conv_core::plugin::Sub>)>,
    /// Base-master BPTDs, keyed like [`Self::user_mod_base_settings`]. Never written.
    pub user_mod_base_body_parts: Vec<((String, u32), Vec<conv_core::plugin::Sub>)>,
    /// Base-game masters in load order, read by the face phase. Never written.
    pub user_mod_base_masters: Vec<std::path::PathBuf>,
    /// xNVSE script runner files, converted into one start-game quest by the FNV scripting phase.
    pub fnv_runner_files: Vec<conv_fnv_scripting::runner::RunnerFile>,
    /// The script files a script runs through `CompileScript`, each a `FNVUDF:<name>` script with a Global `Call`.
    pub fnv_udf_files: Vec<conv_fnv_scripting::runner::UdfFile>,
    /// B42 Inventory descriptions `(EditorID, text)`, baked into converted records' `DESC`.
    pub fnv_descriptions: Vec<(String, String)>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct LegacyMusicTrackRow {
    pub legacy_relative_path: String,
    pub source_path: String,
    pub asset_path: String,
    pub track_path: String,
}

impl RunConfig {
    pub(crate) fn skips_fo76_quest_dialogue(&self) -> bool {
        self.skip_record_signatures.iter().any(|sig| {
            matches!(
                sig.trim().to_ascii_uppercase().as_str(),
                "QUST" | "DIAL" | "INFO"
            )
        })
    }

    pub(crate) fn converted_master_inputs(&self) -> crate::converted_master_swaps::Inputs<'_> {
        crate::converted_master_swaps::Inputs {
            archives: &self.converted_master_archives,
            mod_roots: &self.user_mod_asset_roots,
            source_roots: self.source_extracted_dir.iter().chain(&self.additional_source_asset_roots).cloned().collect(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetRecordPreflightRow {
    pub editor_id: String,
    pub signature: String,
    pub form_key: String,
}

#[derive(Debug, Clone)]
pub(crate) struct TargetMasterRecordContext {
    handle_id: u64,
    plugin_name: String,
}

pub(crate) fn read_target_record_if_available(
    interner: &StringInterner,
    output_plugin_name: &str,
    target_handle_id: u64,
    target_master_record_contexts: &[TargetMasterRecordContext],
    schema_target: &AuthoringSchema,
    form_key: FormKey,
) -> Result<Option<Record>, RunError> {
    let plugin = interner.resolve(form_key.plugin).ok_or_else(|| {
        RunError::InvalidConfig(format!(
            "unresolved target record plugin for {:06X}",
            form_key.local
        ))
    })?;
    let handle_id = if plugin.eq_ignore_ascii_case(output_plugin_name) {
        Some(target_handle_id)
    } else {
        target_master_record_contexts
            .iter()
            .find(|context| context.plugin_name.eq_ignore_ascii_case(plugin))
            .map(|context| context.handle_id)
    };
    let Some(handle_id) = handle_id else {
        return Ok(None);
    };
    match read_record_relayout_by_form_key(handle_id, &form_key, schema_target, interner, None) {
        Ok(record) => Ok(Some(record)),
        Err(RecordReadError::NotFound(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnvScriLink {
    pub target_form_key: String,
    pub source_scpt_form_key: String,
}

fn first_record_form_key(value: &FieldValue) -> Option<FormKey> {
    match value {
        FieldValue::FormKey(form_key) => Some(*form_key),
        FieldValue::List(values) => values.iter().find_map(first_record_form_key),
        FieldValue::Struct(fields) => fields
            .iter()
            .find_map(|(_, value)| first_record_form_key(value)),
        _ => None,
    }
}

#[derive(Debug, thiserror::Error)]
#[error("must contain exactly one {signature} FormKey")]
struct ExactFormKeyError {
    signature: String,
}

fn exact_record_form_key(record: &Record, signature: &[u8; 4]) -> Result<FormKey, ExactFormKeyError> {
    let values = record
        .fields
        .iter()
        .filter(|field| &field.sig.0 == signature)
        .filter_map(|field| first_record_form_key(&field.value))
        .collect::<Vec<_>>();
    let [value] = values.as_slice() else {
        return Err(ExactFormKeyError { signature: String::from_utf8_lossy(signature).into_owned() });
    };
    Ok(*value)
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum LegacyFormKeyError {
    #[error("{0}")]
    Native(String),
    #[error("legacy FormKey missing ':' or '@': {0:?}")]
    MissingSeparator(String),
    #[error("legacy FormKey hex parse error in {text:?}: {source}")]
    BadHex { text: String, source: std::num::ParseIntError },
    #[error("legacy FormKey plugin name is empty: {0:?}")]
    EmptyPlugin(String),
}

pub(crate) fn parse_legacy_form_key_text(text: &str, interner: &StringInterner) -> Result<FormKey, LegacyFormKeyError> {
    if text.contains('@') {
        return FormKey::parse(text, interner).map_err(|error| LegacyFormKeyError::Native(error.to_string()));
    }
    let (local, plugin) = text
        .split_once(':')
        .ok_or_else(|| LegacyFormKeyError::MissingSeparator(text.to_string()))?;
    let local = u32::from_str_radix(local.trim_start_matches("0x"), 16)
        .map_err(|source| LegacyFormKeyError::BadHex { text: text.to_string(), source })?;
    if plugin.is_empty() {
        return Err(LegacyFormKeyError::EmptyPlugin(text.to_string()));
    }
    Ok(FormKey {
        local,
        plugin: interner.intern(plugin),
    })
}

#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct LegacyFormKeyAllocationIntent {
    pub source_fk: FormKey,
    pub editor_id: Option<Sym>,
    pub target_sig: SigCode,
}

#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LegacyFormKeyPreallocationCoverage {
    pub eligible: usize,
    pub mapped: usize,
    pub missing: usize,
}

#[cfg(test)]
fn legacy_output_allocation_floor(
    source: Game,
    target: Game,
    source_plugin_name: &str,
    output_plugin_name: &str,
    preserve_source_ids: bool,
    current_floor: u32,
    source_locals: impl IntoIterator<Item = u32>,
) -> Result<Option<u32>, &'static str> {
    if !matches!(source, Game::Fnv | Game::Fo3)
        || target != Game::Fo4
        || !source_plugin_name.eq_ignore_ascii_case(output_plugin_name)
    {
        return Ok(None);
    }

    let mut max_source_local = None;
    let mut needs_generated_id = !preserve_source_ids;
    for local in source_locals {
        max_source_local = Some(max_source_local.map_or(local, |current: u32| current.max(local)));
        needs_generated_id |= local < FIRST_ALLOCATION_ID;
    }
    if !needs_generated_id {
        return Ok(None);
    }
    let Some(max_source_local) = max_source_local else {
        return Ok(None);
    };
    let next = max_source_local
        .checked_add(1)
        .ok_or("legacy source/output plugin identity leaves no disjoint FormID allocation space")?;
    if next > 0x00FF_FFFF {
        return Err(
            "legacy source/output plugin identity leaves no disjoint FormID allocation space",
        );
    }
    Ok(Some(current_floor.max(next)))
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordWriteMode {
    TopicChildInfo,
}

#[cfg(test)]
fn allocation_editor_id_for_parent(
    editor_id: Option<Sym>,
    write_mode: RecordWriteMode,
    target_parent: Option<FormKey>,
    output_plugin: Sym,
) -> Option<Sym> {
    if matches!(write_mode, RecordWriteMode::TopicChildInfo)
        && target_parent.is_some_and(|parent| parent.plugin == output_plugin)
    {
        return None;
    }
    editor_id
}

#[derive(Debug, Clone)]
pub(crate) struct SkyrimPackLiveProjection {
    source_form_key: FormKey,
    target_form_key: FormKey,
    target_template: FormKey,
    lowering: crate::skyrimse_fo4_runtime::package::SkyrimPackLowering,
    reference_mappings: BTreeMap<String, FormKey>,
    template_evidence:
        crate::skyrimse_fo4_runtime::package::SkyrimPackTemplateMaterializationEvidence,
    materialization: crate::skyrimse_fo4_runtime::package::SkyrimPackMaterialization,
}

#[derive(Debug, Clone)]
pub(crate) struct SkyrimDialogueLiveProjection {
    component_id: String,
    projection: crate::skyrimse_fo4_runtime::dialogue::SkyrimDialogueProjection,
}

#[derive(Debug, Clone)]
pub(crate) struct SkyrimStoryManagerLiveProjection {
    component_id: String,
    source_records: Vec<Record>,
    event_mapping: crate::skyrimse_fo4_runtime::story_manager::SkyrimStoryEventMapping,
    projection: Option<crate::skyrimse_fo4_runtime::story_manager::SkyrimStoryManagerProjection>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct SkyrimQuestRuntimeAssetManifestInput {
    output_plugin: String,
    intents: Vec<SkyrimQuestRuntimeVoiceIntentInput>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct SkyrimQuestRuntimeVoiceIntentInput {
    source_info: String,
    target_info: String,
    source_speaker: String,
    target_speaker: String,
    response_number: u8,
    transcript: String,
    voice_type: SkyrimQuestRuntimeVoiceTypeInput,
    source_fuz: SkyrimQuestRuntimeAssetEvidenceInput,
    source_lip: SkyrimQuestRuntimeAssetEvidenceInput,
    target_audio: SkyrimQuestRuntimeTargetAudioInput,
    target_lip: SkyrimQuestRuntimeAssetEvidenceInput,
    sequence: Option<SkyrimQuestRuntimeSequenceInput>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct SkyrimQuestRuntimeVoiceTypeInput {
    source_voice_type: String,
    target_voice_type: String,
    target_identity: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct SkyrimQuestRuntimeAssetEvidenceInput {
    relative_path: String,
    exists: bool,
    byte_len: u64,
    blake3: String,
    provenance: SkyrimQuestRuntimeAssetProvenanceInput,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
enum SkyrimQuestRuntimeAssetProvenanceInput {
    SourceArchive {
        archive: String,
    },
    LooseFile,
    Converted {
        source_blake3: String,
        converter: String,
    },
}

#[derive(Debug, Clone, serde::Deserialize)]
struct SkyrimQuestRuntimeTargetAudioInput {
    format: String,
    evidence: SkyrimQuestRuntimeAssetEvidenceInput,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct SkyrimQuestRuntimeSequenceInput {
    kind: String,
    source_seq: SkyrimQuestRuntimeAssetEvidenceInput,
    target_seq: SkyrimQuestRuntimeAssetEvidenceInput,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct SkyrimQuestRuntimeAssetCopyReceipt {
    rows: Vec<SkyrimQuestRuntimeAssetCopyRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize)]
struct SkyrimQuestRuntimeAssetCopyRow {
    semantic_role: String,
    source_path: String,
    target_path: String,
    source_root: String,
    size: u64,
    blake3: String,
    source_blake3: String,
}

impl SkyrimQuestRuntimeAssetEvidenceInput {
    fn into_voice_evidence(self) -> crate::skyrimse_fo4_runtime::voice::SkyrimVoiceAssetEvidence {
        use crate::skyrimse_fo4_runtime::voice::SkyrimVoiceAssetProvenance;

        let provenance = match self.provenance {
            SkyrimQuestRuntimeAssetProvenanceInput::SourceArchive { archive } => {
                SkyrimVoiceAssetProvenance::SourceArchive { archive }
            }
            SkyrimQuestRuntimeAssetProvenanceInput::LooseFile => {
                SkyrimVoiceAssetProvenance::LooseFile
            }
            SkyrimQuestRuntimeAssetProvenanceInput::Converted {
                source_blake3,
                converter,
            } => SkyrimVoiceAssetProvenance::Converted {
                source_blake3,
                converter,
            },
        };
        crate::skyrimse_fo4_runtime::voice::SkyrimVoiceAssetEvidence {
            relative_path: self.relative_path,
            exists: self.exists,
            byte_len: self.byte_len,
            blake3: self.blake3,
            provenance,
        }
    }
}

fn skyrim_voice_evidence_json(
    evidence: &crate::skyrimse_fo4_runtime::voice::SkyrimVoiceAssetEvidence,
) -> serde_json::Value {
    use crate::skyrimse_fo4_runtime::voice::SkyrimVoiceAssetProvenance;

    let provenance = match &evidence.provenance {
        SkyrimVoiceAssetProvenance::SourceArchive { archive } => {
            serde_json::json!({"kind": "source_archive", "archive": archive})
        }
        SkyrimVoiceAssetProvenance::LooseFile => serde_json::json!({"kind": "loose_file"}),
        SkyrimVoiceAssetProvenance::Converted {
            source_blake3,
            converter,
        } => serde_json::json!({
            "kind": "converted",
            "source_blake3": source_blake3,
            "converter": converter,
        }),
    };
    serde_json::json!({
        "relative_path": evidence.relative_path,
        "exists": evidence.exists,
        "byte_len": evidence.byte_len,
        "blake3": evidence.blake3,
        "provenance": provenance,
    })
}

fn skyrim_voice_receipt_json(
    receipt: &crate::skyrimse_fo4_runtime::voice::SkyrimDialogueVoiceAssetReceipt,
    interner: &StringInterner,
) -> serde_json::Value {
    use crate::skyrimse_fo4_runtime::voice::{
        SkyrimSequencePlaybackKind, SkyrimVoiceAdmission, SkyrimVoiceAudioFormat,
    };

    let intents = receipt
        .intents
        .iter()
        .map(|intent| {
            let voice_type = intent.voice_type.as_ref().map(|voice_type| {
                serde_json::json!({
                    "source_voice_type": voice_type.source_voice_type.format(interner),
                    "target_voice_type": voice_type.target_voice_type.format(interner),
                    "target_identity": voice_type.target_identity,
                })
            });
            let target_audio = intent.target_audio.as_ref().map(|(format, evidence)| {
                serde_json::json!({
                    "format": match format {
                        SkyrimVoiceAudioFormat::Xwm => "xwm",
                        SkyrimVoiceAudioFormat::Wav => "wav",
                    },
                    "evidence": skyrim_voice_evidence_json(evidence),
                })
            });
            let sequence = intent.sequence.as_ref().map(|sequence| {
                serde_json::json!({
                    "kind": match sequence.kind {
                        SkyrimSequencePlaybackKind::Scene => "scene",
                        SkyrimSequencePlaybackKind::StartGameEnabledQuest => {
                            "start_game_enabled_quest"
                        }
                    },
                    "source_seq": skyrim_voice_evidence_json(&sequence.source_seq),
                    "target_seq": skyrim_voice_evidence_json(&sequence.target_seq),
                })
            });
            serde_json::json!({
                "source_info": intent.source_info.format(interner),
                "target_info": intent.target_info.format(interner),
                "source_speaker": intent.source_speaker.format(interner),
                "target_speaker": intent.target_speaker.format(interner),
                "response_number": intent.response_number,
                "transcript": intent.transcript,
                "voice_type": voice_type,
                "target_voice_path": intent.target_voice_path,
                "source_fuz": intent.source_fuz.as_ref().map(skyrim_voice_evidence_json),
                "source_lip": intent.source_lip.as_ref().map(skyrim_voice_evidence_json),
                "target_audio": target_audio,
                "target_lip": intent.target_lip.as_ref().map(skyrim_voice_evidence_json),
                "sequence": sequence,
                "admission": match &intent.admission {
                    SkyrimVoiceAdmission::Ready => "ready".to_string(),
                    SkyrimVoiceAdmission::Rejected(reason) => format!("rejected:{reason}"),
                },
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "output_plugin": receipt.output_plugin,
        "intents": intents,
    })
}

/// All state for one mod conversion run.
/// `mapper_state` is created lazily (before dependency reservations or at the start of translation); fixups reuse it.
pub struct ConversionRun {
    pub source: Game,
    pub target: Game,
    pub source_handle_id: u64,
    pub target_handle_id: u64,
    pub master_handle_ids: Vec<u64>,
    pub(crate) target_master_record_contexts: Vec<TargetMasterRecordContext>,
    pub interner: StringInterner,
    pub schema_source: Arc<AuthoringSchema>,
    pub schema_target: Arc<AuthoringSchema>,
    /// Signatures the translate stage leaves out: the pair map's, `--exclude-record`, the terrain-owned.
    pub skip_record_sigs: FxHashSet<String>,
    pub config: RunConfig,
    pub mapper_state: Option<MapperState>,
    /// The mapper's keyed converter ids once [`Self::release_remap_state`] dropped it, until the driver takes them.
    released_converter_ids: Option<conv_core::converter_ids::ConverterIds>,
    pub(crate) script_reference_state: Option<crate::script_references::ScriptReferenceState>,
    pub(crate) generated_object_id_reservations: FxHashSet<u32>,
    /// Oblivion GLOBs written so far, by lowercased EditorID: FormKey text.
    pub(crate) oblivion_known_topics: HashMap<String, String>,
    /// Lowercased EditorIDs the Oblivion scripts pass to AddScriptPackage/Wait/StopWaiting.
    pub(crate) oblivion_runtime_packages: std::collections::BTreeSet<String>,
    /// FNV/FO3 GLOBs that conditions read for values FO4 cannot query.
    pub(crate) fnv_condition_state: fnv_condition_state::FnvConditionState,
    pub decisions: Vec<Decision>,
    pub warnings: Vec<Sym>,
    pub deferred: Vec<(FormKey, DeferredKind)>,
    pub legacy: crate::legacy_pair::LegacyPairState,
    /// Called every 1000 records with `RecordsProcessed`; return false to cancel. Also gets `Status` lines during silent setup.
    pub progress_callback: Option<ProgressCallback>,
    pub event_tx: crate::phase::EventSender,
    pub event_rx: crossbeam_channel::Receiver<crate::phase::PhaseEvent>,
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// None before the `walk` phase runs.
    pub dependency_graph: Option<esp_authoring_core::plugin_runtime::WalkOutput>,
    pub full_plugin_state: FullPluginRunState,
    /// Terrain bundles found by the record phase, executed later by `convert_textures_v2`.
    pub terrain_texture_jobs: Vec<crate::terrain_textures::manifest::TerrainTextureJob>,
    pub(crate) race_looks: std::collections::BTreeMap<&'static str, crate::race_origins::Look>,
    pub(crate) terrain_shared: crate::phase::terrain::TerrainRunShared,
    /// What one world stage hands a later one. The story manager route seed and placed-actor locations stay for the
    /// quest runtime inventory and the leveled catalog.
    pub(crate) world_state: conv_core::world_state::WorldState,
    pub(crate) world_plugin_indexes: std::sync::Weak<WorldPluginIndexes>,
    /// Normalized data-relative paths that collide with FO4 base assets and are relocated under `base_asset_namespace`.
    pub relocation_members: std::collections::HashSet<String>,
    /// Subset of `relocation_members` relocated for geometry and collision only (material and texture slots stay un-namespaced).
    pub relocation_mesh_only_members: std::collections::HashSet<String>,
    /// Data-relative keys written over FO4's own file. Empty unless `RunConfig::replace_fo4_materials` is active.
    pub native_overwrite_paths: std::collections::HashSet<String>,
    /// `starfield_sounds`: Wwise event GUID text and event name to the synthetic source key of its SNDR, for events only a
    /// sidecar names.
    pub starfield_sidecar_sndrs: rustc_hash::FxHashMap<String, conv_legacy_model::ids::FormKey>,
    pub nif_dependencies: Arc<crate::relocation::NifDependencyCache>,
    // Keeps the weakly cached preparation alive for other runs to reuse.
    _relocation_preparation: Option<Arc<crate::relocation::RelocationPreparation>>,
    pub output_nif_dependencies: Arc<crate::modt_manifest::OutputNifDependencies>,
    pub relocation_warnings: Vec<String>,
    /// The source plugin the relocation set was built from, so an asset stage tap replays with the same set.
    pub relocation_source_plugin: Option<std::path::PathBuf>,
    pub target_assets: Option<std::sync::Arc<crate::target_assets::TargetAssetStore>>,
    pub(crate) source_asset_inventory: Option<Arc<crate::source_inventory::SourceAssetInventory>>,
    /// Attached via `sinks_attach_run`. None keeps the legacy behavior.
    pub output_sink: Option<std::sync::Arc<crate::sinks::SinkSet>>,
    pub asset_jobs: Option<Arc<AssetJobCore>>,
    owned_handles: Option<OwnedRunHandles>,
    pub default_target_path: Option<PathBuf>,
    pub(crate) target_mode: TargetMode,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CreatureDependencyAdmission {
    pub source_form_key: FormKey,
    pub source_signature: SigCode,
    pub owner_family_ids: Vec<String>,
    pub legacy_idle: Option<LegacyIdle>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LegacyIdle {
    pub source_kf: String,
    pub previous: Option<FormKey>,
    pub behavior_path: String,
    pub event: String,
    pub dynamic_clip: Option<String>,
    pub on_command: bool,
}

/// The records the creature batch reserves (Skyrim) or the reserved `NPC_` sources (FNV/FO3).
#[derive(Clone, Debug, Default)]
pub(crate) struct CreaturePlanInput {
    pub skyrim_sources: Vec<SkyrimCreatureReservationSource>,
    pub primary: Vec<FormKey>,
    pub ancillary: Vec<FormKey>,
    pub expected_candidates: usize,
    /// Skyrim's converted human idles: source IDLE, FO4 clip, graph event.
    pub human_idles: Vec<(FormKey, String, &'static str)>,
    /// The anim objects their clips load: source ANIO, the EditorID the clips name.
    pub held_objects: Vec<(FormKey, String)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CreaturePrimaryNpcReservation {
    pub source: FormKey,
    pub target: FormKey,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CreatureAncillaryNpcReservation {
    pub source: FormKey,
    pub target: FormKey,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum SkyrimCreatureReservedRecordKind {
    Race,
    Npc,
    Armor,
    ArmorAddon,
    BodyPartData,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SkyrimCreatureReservationOwner {
    pub source_race: FormKey,
    pub motion_family_id: String,
    pub normalized_project_path: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SkyrimCreatureReservationSource {
    pub source: FormKey,
    pub kind: SkyrimCreatureReservedRecordKind,
    pub owners: Vec<SkyrimCreatureReservationOwner>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SkyrimCreatureRecordReservation {
    pub source: FormKey,
    pub target: FormKey,
    pub kind: SkyrimCreatureReservedRecordKind,
    pub owners: Vec<SkyrimCreatureReservationOwner>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum SkyrimCreatureAncillaryRecordKind {
    SyntheticNpc,
    NpcVariant,
    ArmorVariant,
    ArmorAddonVariant,
    BodyPartDataVariant,
    Weapon,
    /// A MOVT synthesized from the source race's speeds when no vanilla FO4 analog is within tolerance.
    MovementType,
    FlyMovementType,
    /// The ground-only twin of a flying race (AnimationBridge lands a flyer by switching to it).
    GroundRace,
    #[cfg(test)]
    Projectile,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SkyrimCreatureAncillaryReservationRequest {
    pub source_race: FormKey,
    pub event: String,
    pub ordinal: u32,
    pub kind: SkyrimCreatureAncillaryRecordKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SkyrimCreatureAncillaryReservationReceipt {
    pub source_race: FormKey,
    pub event: String,
    pub ordinal: u32,
    pub kind: SkyrimCreatureAncillaryRecordKind,
    pub target: FormKey,
}

pub(crate) use conv_rules_legacy::translate::creatures::run::{
    CreatureActorActionReservationReceipt, CreatureActorActionReservationRequest,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TargetMode {
    CreateNew,
    OpenExisting,
}

pub struct RunParams {
    pub source: Game,
    pub target: Game,
    pub source_handle_id: u64,
    pub target_handle_id: u64,
    pub master_handle_ids: Vec<u64>,
    pub config: RunConfig,
}

/// A plugin handle owned by a conversion run. Deliberately non-`Clone`: ownership may only move into a run.
pub struct OwnedPluginHandle {
    id: Option<u64>,
}

impl OwnedPluginHandle {
    pub fn load(
        plugin_path: &Path,
        game: &str,
        strings_dir: Option<&Path>,
    ) -> Result<Self, RunError> {
        let id = esp_authoring_core::plugin_runtime::plugin_handle_load_no_py(
            &plugin_path.to_string_lossy(),
            Some(game),
            strings_dir.map(|path| path.to_string_lossy()).as_deref(),
            None,
            false,
        )
        .map_err(RunError::InvalidConfig)?;
        Ok(Self { id: Some(id) })
    }

    pub fn load_index(plugin_path: &Path, game: &str) -> Result<Self, RunError> {
        Self::load_index_with_strings(plugin_path, game, None, None)
    }

    pub(crate) fn load_source(
        plugin_path: &Path,
        game: &str,
        strings_dir: Option<&Path>,
    ) -> Result<Self, RunError> {
        if game != "fo76" {
            return Self::load(plugin_path, game, strings_dir);
        }
        Self::load_compact_placed_records(plugin_path, game, strings_dir)
    }

    pub(crate) fn load_compact_placed_records(
        plugin_path: &Path,
        game: &str,
        strings_dir: Option<&Path>,
    ) -> Result<Self, RunError> {
        let id = esp_authoring_core::plugin_runtime::plugin_handle_load_lazy_records_no_py(
            &plugin_path.to_string_lossy(),
            game,
            strings_dir.map(|path| path.to_string_lossy()).as_deref(),
            &[*b"REFR", *b"ACHR", *b"PGRE", *b"PHZD"],
        )
        .map_err(RunError::InvalidConfig)?;
        Ok(Self { id: Some(id) })
    }

    pub(crate) fn load_projection(
        plugin_path: &Path,
        game: &str,
        signatures: &[[u8; 4]],
    ) -> Result<Self, RunError> {
        let id = esp_authoring_core::plugin_runtime::plugin_handle_load_projection_no_py(
            &plugin_path.to_string_lossy(), game, signatures,
        ).map_err(RunError::InvalidConfig)?;
        Ok(Self { id: Some(id) })
    }

    pub fn load_index_with_strings(
        plugin_path: &Path,
        game: &str,
        strings_dir: Option<&str>,
        language: Option<&str>,
    ) -> Result<Self, RunError> {
        let id = esp_authoring_core::plugin_runtime::plugin_handle_load_index_no_py(
            &plugin_path.to_string_lossy(),
            Some(game),
            strings_dir,
            language,
        )
        .map_err(RunError::InvalidConfig)?;
        Ok(Self { id: Some(id) })
    }

    pub fn new(plugin_name: &str, game: &str) -> Self {
        Self {
            id: Some(esp_authoring_core::plugin_runtime::plugin_handle_new_no_py(
                plugin_name,
                Some(game),
            )),
        }
    }

    pub fn id(&self) -> u64 {
        self.id.expect("owned plugin handle was released")
    }

    pub fn release(&mut self) -> bool {
        self.id
            .take()
            .is_some_and(esp_authoring_core::plugin_runtime::plugin_handle_close_native)
    }
}

impl Drop for OwnedPluginHandle {
    fn drop(&mut self) {
        self.release();
    }
}

pub struct OwnedRunHandles {
    pub source: Option<OwnedPluginHandle>,
    pub target: OwnedPluginHandle,
    pub masters: Vec<OwnedPluginHandle>,
}

impl Drop for OwnedRunHandles {
    fn drop(&mut self) {
        for master in self.masters.iter_mut().rev() {
            master.release();
        }
        self.source.as_mut().map(OwnedPluginHandle::release);
        self.target.release();
    }
}

pub enum ProgressEvent<'a> {
    Status(&'a str),
    RecordsProcessed(u64),
}

/// The return value matters only for `RecordsProcessed`: false cancels the run.
pub type ProgressCallback = Box<dyn for<'a> Fn(ProgressEvent<'a>) -> bool + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("invalid run config: {0}")]
    InvalidConfig(String),
    #[error("conversion run lock is poisoned")]
    LockPoisoned,
    #[error("translation cancelled")]
    Cancelled,
    #[error("legacy PACK preflight blocked conversion: {}", .0.summary())]
    LegacyPackPreflight(Box<conv_rules_legacy::translate::preflight::Report>),
}

impl From<RecordReadError> for RunError {
    fn from(e: RecordReadError) -> Self {
        RunError::InvalidConfig(format!("record read: {e}"))
    }
}

impl From<FixupError> for RunError {
    fn from(e: FixupError) -> Self {
        RunError::InvalidConfig(format!("fixup: {e}"))
    }
}

impl From<FnvScriptingError> for RunError {
    fn from(e: FnvScriptingError) -> Self {
        RunError::InvalidConfig(format!("fnv scripting: {e}"))
    }
}

#[derive(Default, Debug, Clone)]
pub struct TranslateStats {
    pub records_translated: u32,
    pub records_vanilla_remapped: u32,
    pub records_dropped: u32,
    pub records_deferred: u32,
    pub records_failed: u32,
    /// Diagnostics a tail counted that are not failed records (the NAVI rebuild's).
    pub warnings: u32,
    pub by_signature: HashMap<String, SignatureTranslateStats>,
}

#[derive(Default, Debug, Clone)]
pub struct SignatureTranslateStats {
    pub seen: u32,
    pub translated: u32,
    pub vanilla_remapped: u32,
    pub dropped: u32,
    pub deferred: u32,
    pub failed: u32,
}

impl TranslateStats {
    pub(crate) fn signature_entry(
        &mut self,
        sig: conv_legacy_model::ids::SigCode,
    ) -> &mut SignatureTranslateStats {
        self.by_signature
            .entry(sig.as_str().to_string())
            .or_default()
    }

    pub(crate) fn absorb(&mut self, other: TranslateStats) {
        self.records_translated += other.records_translated;
        self.records_vanilla_remapped += other.records_vanilla_remapped;
        self.records_dropped += other.records_dropped;
        self.records_deferred += other.records_deferred;
        self.records_failed += other.records_failed;
        self.warnings += other.warnings;
        for (signature, stats) in other.by_signature {
            let entry = self.by_signature.entry(signature).or_default();
            entry.seen += stats.seen;
            entry.translated += stats.translated;
            entry.vanilla_remapped += stats.vanilla_remapped;
            entry.dropped += stats.dropped;
            entry.deferred += stats.deferred;
            entry.failed += stats.failed;
        }
    }
}

#[cfg(test)]
fn validate_total_skyrim_actor_translation(
    plan: &crate::skyrimse_fo4_runtime::planner::SkyrimCapabilityPlan,
    stats: &TranslateStats,
    creature_batch_owned: &FxHashSet<FormKey>,
) -> Result<(), ConversionError> {
    for signature in ["RACE", "NPC_", "ACHR"] {
        let expected = plan
            .record_signatures
            .iter()
            .filter(|(form_key, candidate)| {
                candidate.as_str() == signature && !creature_batch_owned.contains(form_key)
            })
            .count() as u32;
        let actual = stats
            .by_signature
            .get(signature)
            .cloned()
            .unwrap_or_default();
        let completed = actual.translated + actual.vanilla_remapped;
        if completed != expected {
            return Err(ConversionError::InvalidData(format!(
                "Skyrim actor conversion incomplete for {signature}: expected={expected} completed={completed} translated={} vanilla_remapped={} dropped={} deferred={} failed={}",
                actual.translated,
                actual.vanilla_remapped,
                actual.dropped,
                actual.deferred,
                actual.failed,
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
fn skyrim_projected_quest_action(
    action: crate::skyrimse_fo4_runtime::planner::SkyrimMinimalQuestActionSpec,
) -> crate::skyrimse_fo4_runtime::quest::SkyrimQuestFragmentAction {
    use crate::skyrimse_fo4_runtime::planner::SkyrimMinimalQuestActionSpec as Source;
    use crate::skyrimse_fo4_runtime::quest::SkyrimQuestFragmentAction as Target;
    match action {
        Source::SetObjectiveDisplayed { index, displayed } => {
            Target::SetObjectiveDisplayed { index, displayed }
        }
        Source::SetObjectiveCompleted { index, completed } => {
            Target::SetObjectiveCompleted { index, completed }
        }
        Source::SetStage { index } => Target::SetStage(index),
        Source::CompleteQuest => Target::CompleteQuest,
        Source::Stop => Target::Stop,
    }
}

#[cfg(test)]
fn hash_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

#[cfg(test)]
fn hash_skyrim_pack_field_value(
    hasher: &mut blake3::Hasher,
    value: &FieldValue,
    interner: &StringInterner,
) -> Result<(), ConversionError> {
    match value {
        FieldValue::None => {
            hasher.update(&[0]);
        }
        FieldValue::Bool(value) => {
            hasher.update(&[1, u8::from(*value)]);
        }
        FieldValue::Int(value) => {
            hasher.update(&[2]);
            hasher.update(&value.to_le_bytes());
        }
        FieldValue::Uint(value) => {
            hasher.update(&[3]);
            hasher.update(&value.to_le_bytes());
        }
        FieldValue::Float(value) => {
            hasher.update(&[4]);
            hasher.update(&value.to_bits().to_le_bytes());
        }
        FieldValue::String(value) => {
            hasher.update(&[5]);
            let value = interner
                .resolve(*value)
                .ok_or_else(|| ConversionError::InvalidData("Skyrim PACK evidence contains an unresolved string".to_string()))?;
            hash_len_prefixed(hasher, value.as_bytes());
        }
        FieldValue::Bytes(value) => {
            hasher.update(&[6]);
            hash_len_prefixed(hasher, value);
        }
        FieldValue::FormKey(value) => {
            hasher.update(&[7]);
            hash_len_prefixed(hasher, value.format(interner).as_bytes());
        }
        FieldValue::List(values) => {
            hasher.update(&[8]);
            hasher.update(&(values.len() as u64).to_le_bytes());
            for value in values {
                hash_skyrim_pack_field_value(hasher, value, interner)?;
            }
        }
        FieldValue::Struct(fields) => {
            hasher.update(&[9]);
            hasher.update(&(fields.len() as u64).to_le_bytes());
            for (name, value) in fields {
                let name = interner.resolve(*name).ok_or_else(|| {
                    ConversionError::InvalidData("Skyrim PACK evidence contains an unresolved struct field".to_string())
                })?;
                hash_len_prefixed(hasher, name.as_bytes());
                hash_skyrim_pack_field_value(hasher, value, interner)?;
            }
        }
    };
    Ok(())
}

#[cfg(test)]
fn skyrim_pack_record_blake3(record: &Record, interner: &StringInterner) -> Result<String, ConversionError> {
    let mut hasher = blake3::Hasher::new();
    hash_len_prefixed(&mut hasher, record.sig.as_str().as_bytes());
    hash_len_prefixed(&mut hasher, record.form_key.format(interner).as_bytes());
    hasher.update(&record.flags.bits().to_le_bytes());
    hasher.update(&(record.fields.len() as u64).to_le_bytes());
    for field in &record.fields {
        hash_len_prefixed(&mut hasher, field.sig.as_str().as_bytes());
        hash_skyrim_pack_field_value(&mut hasher, &field.value, interner)?;
    }
    Ok(hasher.finalize().to_hex().to_string())
}

#[cfg(test)]
fn skyrim_pack_source_template(
    record: &Record,
    interner: &StringInterner,
) -> Result<FormKey, ConversionError> {
    let mut pkcu = record
        .fields
        .iter()
        .filter(|field| field.sig.as_str() == "PKCU");
    let value = &pkcu
        .next()
        .ok_or_else(|| ConversionError::InvalidData("Skyrim PACK has no PKCU procedure template".to_string()))?
        .value;
    if pkcu.next().is_some() {
        return Err(ConversionError::Conflict("Skyrim PACK has duplicate PKCU procedure templates".to_string()));
    }
    let FieldValue::Struct(fields) = value else {
        return Err(ConversionError::InvalidData("Skyrim PACK PKCU is not decoded as a struct".to_string()));
    };
    let mut templates = fields.iter().filter_map(|(name, value)| {
        interner
            .resolve(*name)
            .is_some_and(|name| name.eq_ignore_ascii_case("package_template"))
            .then_some(value)
    });
    let Some(FieldValue::FormKey(template)) = templates.next() else {
        return Err(ConversionError::InvalidData("Skyrim PACK PKCU has no decoded package_template".to_string()));
    };
    if templates.next().is_some() {
        return Err(ConversionError::Conflict("Skyrim PACK PKCU has duplicate package_template fields".to_string()));
    }
    Ok(*template)
}

#[cfg(test)]
fn skyrim_pack_family(
    record: &Record,
) -> Result<crate::skyrimse_fo4_runtime::package::SkyrimPackProcedureFamily, ConversionError> {
    let locations = record
        .fields
        .iter()
        .filter(|field| field.sig.as_str() == "PLDT")
        .count();
    let targets = record
        .fields
        .iter()
        .filter(|field| field.sig.as_str() == "PTDA")
        .count();
    match (locations, targets) {
        (1, 0) => Ok(crate::skyrimse_fo4_runtime::package::SkyrimPackProcedureFamily::Travel),
        (0, 1) => Ok(crate::skyrimse_fo4_runtime::package::SkyrimPackProcedureFamily::Patrol),
        _ => Err(ConversionError::InvalidData("Skyrim PACK is neither the exact Travel nor Patrol shape".to_string())),
    }
}

fn authoring_script_attachments(value: &serde_json::Value) -> Vec<(String, BTreeSet<String>)> {
    fn property_names(value: &serde_json::Value, output: &mut BTreeSet<String>) {
        match value {
            serde_json::Value::Object(object) => {
                if let Some(name) = object
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case("propertyName"))
                    .and_then(|(_, value)| value.as_str())
                {
                    output.insert(name.to_string());
                }
                for child in object.values() {
                    property_names(child, output);
                }
            }
            serde_json::Value::Array(values) => {
                for child in values {
                    property_names(child, output);
                }
            }
            _ => {}
        }
    }

    fn walk(value: &serde_json::Value, output: &mut Vec<(String, BTreeSet<String>)>) {
        match value {
            serde_json::Value::Object(object) => {
                if let Some(class_name) = object
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case("ScriptName"))
                    .and_then(|(_, value)| value.as_str())
                {
                    let mut properties = BTreeSet::new();
                    if let Some(value) = object
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case("Properties"))
                        .map(|(_, value)| value)
                    {
                        property_names(value, &mut properties);
                    }
                    output.push((class_name.to_string(), properties));
                }
                for child in object.values() {
                    walk(child, output);
                }
            }
            serde_json::Value::Array(values) => {
                for child in values {
                    walk(child, output);
                }
            }
            _ => {}
        }
    }

    let mut output = Vec::new();
    walk(value, &mut output);
    output
}

fn authoring_top_level_vmad_script_attachments(
    value: &serde_json::Value,
) -> Result<Vec<(String, BTreeSet<String>)>, ConversionError> {
    fn object_value_ci<'a>(
        value: &'a serde_json::Value,
        key: &str,
    ) -> Option<&'a serde_json::Value> {
        value
            .as_object()?
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
            .map(|(_, value)| value)
    }

    fn attachment(value: &serde_json::Value) -> Result<Option<(String, BTreeSet<String>)>, ConversionError> {
        let Some(class_name) = object_value_ci(value, "ScriptName")
            .and_then(serde_json::Value::as_str)
            .filter(|class_name| !class_name.trim().is_empty())
        else {
            return Ok(None);
        };
        let properties = object_value_ci(value, "Properties")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|property| {
                object_value_ci(property, "propertyName")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
            .collect::<BTreeSet<_>>();
        Ok(Some((class_name.to_string(), properties)))
    }

    let fields = value
        .get("fields")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| ConversionError::InvalidData("authoring QUST has no field array".to_string()))?;
    let vmads = fields
        .iter()
        .filter_map(|field| {
            field.as_object().and_then(|object| {
                object
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case("VirtualMachineAdapter"))
                    .map(|(_, value)| value)
            })
        })
        .collect::<Vec<_>>();
    let [vmad] = vmads.as_slice() else {
        return Err(ConversionError::InvalidData(format!(
            "authoring QUST requires exactly one VMAD field, found {}",
            vmads.len()
        )));
    };
    let mut by_class = BTreeMap::<String, BTreeSet<String>>::new();
    if let Some(scripts) = object_value_ci(vmad, "Scripts").and_then(serde_json::Value::as_array) {
        for script in scripts {
            if let Some((class_name, properties)) = attachment(script)? {
                by_class.entry(class_name).or_default().extend(properties);
            }
        }
    }
    if let Some(fragment_script) = object_value_ci(vmad, "Script Fragments")
        .and_then(|fragments| object_value_ci(fragments, "Script"))
    {
        if let Some((class_name, properties)) = attachment(fragment_script)? {
            by_class.entry(class_name).or_default().extend(properties);
        }
    }
    Ok(by_class.into_iter().collect())
}

fn resolve_fnv_expected_receipt(
    expected: &conv_quest_runtime::QuestRuntimeExpectedReceipt,
    synthetic_targets: &BTreeMap<
        conv_quest_runtime::QuestRecordKey,
        conv_quest_runtime::QuestRecordKey,
    >,
) -> Result<conv_quest_runtime::QuestRuntimeExpectedReceipt, ConversionError> {
    use conv_quest_runtime::{
        LocalizedStringReceipt, QuestRecordKey, QuestRuntimeExpectedReceipt, StartRouteReceipt,
        TopologyPlacement, VmadAttachmentReceipt,
    };

    for record in &expected.emitted_records {
        if record.form_key.starts_with("intent:fnv:") && !synthetic_targets.contains_key(record) {
            return Err(ConversionError::InvalidData(format!(
                "FNV quest runtime synthetic intent {} {} has no live allocation",
                record.signature, record.form_key
            )));
        }
    }
    let resolve_record = |record: &QuestRecordKey| {
        synthetic_targets
            .get(record)
            .cloned()
            .unwrap_or_else(|| record.clone())
    };
    let resolve_group_path = |path: &[String]| {
        path.iter()
            .map(|segment| {
                synthetic_targets
                    .iter()
                    .fold(segment.clone(), |value, (intent, target)| {
                        value.replace(&intent.form_key, &target.form_key)
                    })
            })
            .collect::<Vec<_>>()
    };

    Ok(QuestRuntimeExpectedReceipt {
        emitted_records: expected
            .emitted_records
            .iter()
            .map(resolve_record)
            .collect(),
        placements: expected
            .placements
            .iter()
            .map(|placement| TopologyPlacement {
                record: resolve_record(&placement.record),
                group_path: resolve_group_path(&placement.group_path),
            })
            .collect(),
        localized_strings: expected
            .localized_strings
            .iter()
            .map(|localized| LocalizedStringReceipt {
                owner: resolve_record(&localized.owner),
                field: localized.field.clone(),
                table: localized.table.clone(),
                string_id: localized.string_id,
            })
            .collect(),
        scripts: expected.scripts.clone(),
        vmad_attachments: expected
            .vmad_attachments
            .iter()
            .map(|attachment| VmadAttachmentReceipt {
                owner: resolve_record(&attachment.owner),
                script_class: attachment.script_class.clone(),
                property_names: attachment.property_names.clone(),
                compiler_evidence_id: attachment.compiler_evidence_id.clone(),
            })
            .collect(),
        routes: expected
            .routes
            .iter()
            .map(|route| StartRouteReceipt {
                route_id: route.route_id.clone(),
                quest: resolve_record(&route.quest),
                producer_evidence_id: route.producer_evidence_id.clone(),
                node_chain: route.node_chain.iter().map(resolve_record).collect(),
            })
            .collect(),
    })
}

fn validate_fnv_synthetic_target_set(
    receipts: &[conv_quest_runtime::QuestRuntimeExpectedReceipt],
    synthetic_targets: &BTreeMap<
        conv_quest_runtime::QuestRecordKey,
        conv_quest_runtime::QuestRecordKey,
    >,
) -> Result<(), ConversionError> {
    let expected = receipts
        .iter()
        .flat_map(|receipt| &receipt.emitted_records)
        .filter(|record| record.form_key.starts_with("intent:fnv:"))
        .cloned()
        .collect::<BTreeSet<_>>();
    let actual = synthetic_targets.keys().cloned().collect::<BTreeSet<_>>();
    if expected == actual {
        Ok(())
    } else {
        Err(ConversionError::InvalidData(format!(
            "FNV quest runtime synthetic allocation set differs from admission: expected={} actual={}",
            expected.len(),
            actual.len()
        )))
    }
}

fn expected_placement_matches(
    placement: &conv_quest_runtime::TopologyPlacement,
    actual: ExistingAuthoringRecordPlacement,
    handle_id: u64,
    interner: &StringInterner,
) -> Result<bool, ConversionError> {
    let owner = |group_type: u32| {
        placement
            .group_path
            .iter()
            .find_map(|segment| segment.strip_prefix(&format!("GRUP:type={group_type}:owner=")))
            .map(|value| parse_legacy_or_native_form_key(value, interner))
            .transpose()
    };
    match actual {
        ExistingAuthoringRecordPlacement::TopLevel => {
            Ok(placement.group_path == [format!("GRUP:{}", placement.record.signature)])
        }
        ExistingAuthoringRecordPlacement::QuestChild {
            parent_quest_form_id,
        } => Ok(owner(10)?
            .map(|parent| encode_form_key_for_handle(handle_id, parent, interner))
            .transpose().map_err(ConversionError::external)?
            == Some(parent_quest_form_id)),
        ExistingAuthoringRecordPlacement::TopicChild {
            parent_dialogue_form_id,
        } => Ok(owner(7)?
            .map(|parent| encode_form_key_for_handle(handle_id, parent, interner))
            .transpose().map_err(ConversionError::external)?
            == Some(parent_dialogue_form_id)),
    }
}

fn authoring_quest_starts_enabled(record: &serde_json::Value) -> bool {
    let Some(fields) = record.get("fields").and_then(serde_json::Value::as_array) else {
        return false;
    };
    fields.iter().any(|field| {
        field
            .as_object()
            .and_then(|object| {
                object
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case("DNAM"))
                    .map(|(_, value)| value)
            })
            .is_some_and(|dnam| {
                authoring_named_u64(dnam, "flags").is_some_and(|flags| flags & 1 != 0)
            })
    })
}

#[cfg(test)]
fn clear_skyrim_projected_quest_start_enabled(
    record: &mut Record,
    interner: &StringInterner,
) -> Result<(), ConversionError> {
    let mut dnams = record
        .fields
        .iter_mut()
        .filter(|field| field.sig.as_str() == "DNAM")
        .collect::<Vec<_>>();
    let [dnam] = dnams.as_mut_slice() else {
        return Err(ConversionError::InvalidData("projected Skyrim Story Manager QUST requires exactly one DNAM".to_string()));
    };
    let FieldValue::Struct(fields) = &mut dnam.value else {
        return Err(ConversionError::InvalidData("projected Skyrim Story Manager QUST DNAM is not structured".to_string()));
    };
    let Some((_, FieldValue::Uint(flags))) = fields.iter_mut().find(|(name, _)| {
        interner
            .resolve(*name)
            .is_some_and(|name| name.eq_ignore_ascii_case("flags"))
    }) else {
        return Err(ConversionError::InvalidData("projected Skyrim Story Manager QUST DNAM has no flags".to_string()));
    };
    if *flags & 1 == 0 {
        return Err(
            ConversionError::InvalidData("projected Skyrim Story Manager QUST was not autostart before routing".to_string()),
        );
    }
    *flags &= !1;
    Ok(())
}

fn authoring_named_u64(value: &serde_json::Value, name: &str) -> Option<u64> {
    match value {
        serde_json::Value::Object(object) => object
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .and_then(|(_, value)| value.as_u64())
            .or_else(|| {
                object
                    .values()
                    .find_map(|child| authoring_named_u64(child, name))
            }),
        serde_json::Value::Array(values) => values
            .iter()
            .find_map(|child| authoring_named_u64(child, name)),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn is_mandatory_skyrim_actor_record(
    source: Game,
    target: Game,
    signature: SigCode,
) -> bool {
    source == Game::SkyrimSe
        && target == Game::Fo4
        && matches!(signature.as_str(), "RACE" | "NPC_" | "ACHR")
}

// Each run has its own lock, so phases on distinct runs run concurrently. The event receiver and cancel flag sit outside
// it, so draining and cancelling never wait on a running phase. Share an `OwnedRun` between threads with `Arc`.

/// One conversion run and the parts of it that stay reachable without the run lock.
pub struct OwnedRun {
    id: u64,
    pub run: Arc<Mutex<ConversionRun>>,
    pub events: crossbeam_channel::Receiver<crate::phase::PhaseEvent>,
    pub event_tx: crate::phase::EventSender,
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl OwnedRun {
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Locks only this run for the duration of `f`.
    pub fn with<R, E>(&self, f: impl FnOnce(&mut ConversionRun) -> Result<R, E>) -> Result<R, RunError>
    where
        E: Into<RunError>,
    {
        let mut run = self.run.lock().map_err(|_| RunError::LockPoisoned)?;
        f(&mut run).map_err(Into::into)
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn form_key_to_legacy_str(
    fk: conv_legacy_model::ids::FormKey,
    interner: &StringInterner,
) -> Option<String> {
    let plugin = interner.resolve(fk.plugin)?;
    Some(format!("{:06X}:{}", fk.local, plugin))
}

fn parse_legacy_or_native_form_key(
    value: &str,
    interner: &StringInterner,
) -> Result<FormKey, ConversionError> {
    if value.contains('@') {
        return FormKey::parse(value, interner);
    }
    let (hex, plugin) = value
        .split_once(':')
        .ok_or_else(|| ConversionError::Missing(format!("FormKey missing ':' or '@': {value:?}")))?;
    FormKey::parse(&format!("{hex}@{plugin}"), interner)
}

fn normalized_editor_id(editor_id: &str) -> String {
    editor_id.to_ascii_lowercase()
}

fn normalized_eid_sym(eid: Sym, interner: &StringInterner) -> Sym {
    interner
        .resolve(eid)
        .map(|editor_id| interner.intern(&normalized_editor_id(editor_id)))
        .unwrap_or(eid)
}

#[cfg(test)]
pub(crate) fn normalized_eid_opt(eid: Option<Sym>, interner: &StringInterner) -> Option<Sym> {
    eid.map(|eid| normalized_eid_sym(eid, interner))
}

/// What the projected-NAVM outcome loop reads of a written record: keys, non-null FormRefs, raw master-0 refs.
struct NavmCapture {
    source: conv_translate::site::FormKey,
    key: conv_translate::site::FormKey,
    sig: [u8; 4],
    refs: Vec<conv_translate::site::FormKey>,
    raw_refs: Vec<u32>,
}

impl NavmCapture {
    fn of(c: &conv_translate::driver::Cand) -> Self {
        let refs = c
            .rec
            .sites
            .iter()
            .filter_map(|site| match site.kind {
                conv_translate::site::SiteKind::FormRef(k) if k.local != 0 => Some(k),
                _ => None,
            })
            .collect();
        let raw_refs = c
            .rec
            .subs
            .iter()
            .enumerate()
            .filter(|(k, sub)| matches!(&sub.sig, b"XLCN" | b"XEZN" | b"XAPR") && c.kinds[*k].is_bytes() && c.rec.sites_in(*k).next().is_none())
            .filter_map(|(_, sub)| sub.data.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())))
            .filter(|raw| *raw != 0 && raw >> 24 == 0)
            .collect();
        NavmCapture { source: c.source, key: c.rec.key, sig: c.rec.sig, refs, raw_refs }
    }
}

/// Placed-child raw FormIDs of the cells in `cell_object_ids`, by section, in file order.
#[derive(Default)]
pub(crate) struct InteriorCellChildren {
    pub persistent: Vec<u32>,
    pub temporary: Vec<u32>,
}

pub(crate) fn interior_cell_children(source: &conv_core::plugin::Plugin, cell_object_ids: &FxHashSet<u32>) -> FxHashMap<u32, InteriorCellChildren> {
    let mut out: FxHashMap<u32, InteriorCellChildren> = FxHashMap::default();
    for (id, path) in source.file_order() {
        let [.., cell, section] = path else { continue };
        let cell_obj = u32::from_le_bytes(cell.label) & 0x00FF_FFFF;
        if cell.kind != 6 || !cell_object_ids.contains(&cell_obj) {
            continue;
        }
        match section.kind {
            8 => out.entry(cell_obj).or_default().persistent.push(id),
            9 => out.entry(cell_obj).or_default().temporary.push(id),
            _ => {}
        }
    }
    out
}

/// Per-record accounting up to encode: `true` when the record reached the encoder (an order-kernel drop is counted
/// by the encoder).
fn interior_translated(c: &conv_translate::driver::Cand, stats: &mut TranslateStats) -> bool {
    use conv_translate::driver::Disposition;
    let sig = SigCode(c.source_sig);
    match c.disposition {
        Disposition::Translated => true,
        Disposition::Dropped if conv_translate_stage::subset::kernel_dropped(c) => true,
        Disposition::Dropped => {
            stats.records_dropped += 1;
            stats.signature_entry(sig).dropped += 1;
            false
        }
        Disposition::Deferred => {
            stats.records_deferred += 1;
            stats.signature_entry(sig).deferred += 1;
            false
        }
        Disposition::Failed => {
            stats.records_failed += 1;
            false
        }
        Disposition::VanillaRemapped => {
            stats.records_vanilla_remapped += 1;
            stats.signature_entry(sig).vanilla_remapped += 1;
            false
        }
    }
}

fn set_nvnm_parent_interior(rec: &mut conv_translate::rec::TRec, cell_file_form_id: u32) {
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"NVNM" && !s.data.is_empty()) {
        let Ok(mut payload) = esp_authoring_core::nvnm::parse_nvnm(&sub.data) else { continue };
        payload.parent = esp_authoring_core::nvnm::NvnmParent::Interior { cell: cell_file_form_id };
        sub.data = esp_authoring_core::nvnm::write_nvnm(&payload);
    }
}

#[cfg(test)]
fn target_editor_id_collides_any_signature(
    target_eid_index: &FxHashMap<Sym, Vec<(FormKey, conv_legacy_model::ids::SigCode)>>,
    interner: &StringInterner,
    editor_id: &str,
) -> bool {
    let normalized = interner.intern(&normalized_editor_id(editor_id));
    target_eid_index
        .get(&normalized)
        .is_some_and(|matches| !matches.is_empty())
}

#[cfg(test)]
fn target_editor_id_has_same_signature(
    target_eid_index: &FxHashMap<Sym, Vec<(FormKey, conv_legacy_model::ids::SigCode)>>,
    interner: &StringInterner,
    editor_id: &str,
    sig: conv_legacy_model::ids::SigCode,
) -> bool {
    let normalized = interner.intern(&normalized_editor_id(editor_id));
    target_eid_index.get(&normalized).is_some_and(|matches| {
        matches
            .iter()
            .any(|(_, candidate_sig)| *candidate_sig == sig)
    })
}

#[cfg(test)]
fn target_editor_id_has_same_object_id(
    target_eid_index: &FxHashMap<Sym, Vec<(FormKey, conv_legacy_model::ids::SigCode)>>,
    interner: &StringInterner,
    editor_id: &str,
    sig: conv_legacy_model::ids::SigCode,
    local: u32,
) -> bool {
    let normalized = interner.intern(&normalized_editor_id(editor_id));
    target_eid_index.get(&normalized).is_some_and(|matches| {
        matches.iter().any(|(form_key, candidate_sig)| {
            *candidate_sig == sig && form_key.local & 0x00FF_FFFF == local & 0x00FF_FFFF
        })
    })
}

#[cfg(test)]
/// The target namesake a renamed collision inherits flags and VMAD from. A shared-DNA signature has no donor.
pub(crate) fn target_collision_donor_form_key(
    target_eid_index: &FxHashMap<Sym, Vec<(FormKey, conv_legacy_model::ids::SigCode)>>,
    shared_dna_remap_signatures: &[String],
    interner: &StringInterner,
    editor_id: &str,
    sig: conv_legacy_model::ids::SigCode,
) -> Option<FormKey> {
    if matches!(sig.as_str(), "PERK" | "NPC_")
        || crate::phase::perk_cards::abilities::preserves_magic_name(sig.as_str(), editor_id)
        || requires_shared_dna_for_remap(shared_dna_remap_signatures, sig) {
        return None;
    }
    let normalized = interner.intern(&normalized_editor_id(editor_id));
    target_eid_index.get(&normalized).and_then(|matches| {
        matches
            .iter()
            .find(|(_, candidate_sig)| *candidate_sig == sig)
            .map(|(form_key, _)| *form_key)
    })
}

#[cfg(test)]
fn set_record_editor_id(record: &mut Record, interner: &StringInterner, editor_id: &str) {
    let eid_sym = interner.intern(editor_id);
    record.eid = Some(eid_sym);

    let edid_sig = SubrecordSig::from_str("EDID").expect("EDID is a valid subrecord signature");
    if let Some(field) = record.fields.iter_mut().find(|field| field.sig == edid_sig) {
        field.value = FieldValue::String(eid_sym);
        return;
    }
    record.fields.insert(
        0,
        FieldEntry {
            sig: edid_sig,
            value: FieldValue::String(eid_sym),
        },
    );
}

#[cfg(test)]
pub(crate) fn rename_fo76_target_editor_id_collision(
    record: &mut Record,
    target_eid_index: &FxHashMap<Sym, Vec<(FormKey, conv_legacy_model::ids::SigCode)>>,
    vanilla_remap_blocked_source_form_keys: &FxHashSet<FormKey>,
    shared_dna_remap_signatures: &[String],
    interner: &StringInterner,
    force_same_signature_rename: bool,
) -> Option<(String, String)> {
    let original = interner.resolve(record.eid?)?.to_owned();
    if original.is_empty()
        || conv_legacy_model::formkey_mapper::is_engine_identity_editor_id(record.sig, &original)
    {
        return None;
    }

    let same_signature =
        target_editor_id_has_same_signature(target_eid_index, interner, &original, record.sig);
    let static_marker = is_static_marker_editor_id(record.sig, &original);
    let container_marker = record.sig.as_str() == "CONT"
        && conv_legacy_model::formkey_mapper::is_placement_marker_editor_id(record.sig, &original);
    let decal_texture_set = is_fo76_decal_texture_set(record.sig, &original);
    let source_record_blocked = vanilla_remap_blocked_source_form_keys.contains(&record.form_key);
    let should_rename =
        if !target_editor_id_collides_any_signature(target_eid_index, interner, &original) {
            false
        } else if source_record_blocked {
            true
        } else if same_signature && (static_marker || container_marker) {
            false
        } else if same_signature
            && requires_shared_dna_for_remap(shared_dna_remap_signatures, record.sig)
        {
            !target_editor_id_has_same_object_id(
                target_eid_index,
                interner,
                &original,
                record.sig,
                record.form_key.local,
            )
        } else if force_same_signature_rename
            || decal_texture_set
            || record.sig.as_str() == "CELL"
            || !allows_editor_id_vanilla_remap(record.sig)
        {
            true
        } else {
            !same_signature
        };
    if !should_rename {
        return None;
    }

    let mut candidate = format!("{original}fo76");
    let mut suffix = 1_u32;
    while target_editor_id_collides_any_signature(target_eid_index, interner, &candidate) {
        candidate = format!("{original}fo76{suffix}");
        suffix += 1;
    }
    set_record_editor_id(record, interner, &candidate);
    Some((original, candidate))
}

const FO76_FO4_DEFAULT_BASE_ASSET_NAMESPACE: &str = "FO76";
const SKYRIMSE_FO4_DEFAULT_BASE_ASSET_NAMESPACE: &str = "Skyrim";

#[cfg(test)]
fn is_fo76_decal_texture_set(sig: conv_legacy_model::ids::SigCode, editor_id: &str) -> bool {
    sig.as_str() == "TXST"
        && editor_id
            .as_bytes()
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"decal"))
}

/// FO76 records whose same-EditorID FO4 record is different content. Kept source-owned so collision relocation
/// namespaces their assets.
const FO76_FO4_VANILLA_REMAP_BLOCKED_FORM_IDS: &[u32] = &[
    0x0001_A4B9, // Newspaper01
    // Empty FO76 OMODs whose FO4 namesakes change already-authored ranges (converted weapon ranges go negative).
    0x0004_98A1, // mod_UniversalOffset_Range_Shotgun
    0x0004_98A2, // mod_UniversalOffset_Range_BoltAction
    0x0011_14F8, // DLC03_mod_UniversalOffset_Range_LeverGun
    // FO76 shares FO4's `AnimsGrip*` ids. Remapped, every weapon would carry the keyword FO4's third-person fan is gated on. Source
    // ownership blocks that; `restore_generic_grips_on_unowned_weapons` puts FO4's keyword back on reskins with no animation keyword.
    0x0001_F948, // AnimsGripPistol
    0x0001_F947, // AnimsGripRifleAssault
    0x0004_64EF, // AnimsGripRifleStraight
    0x000A_A937, // AnimsGripShoulderFired
    // The Fixer/combat shotgun family keeps its FO76 GunBehavior route.
    0x000B_9560, // AnimsCombatShotgun
    // The FO4 namesake template belongs to an unrelated faction. Remapped, converted robobrains attack other robots.
    0x0035_3D54, // DLC01EncRoboBrain01Template
    // FO76 inherited FO4's random-encounter skeleton at identical ids. Source-owned, each game routes only its own pool;
    // `separate_fo76_random_encounters` gates the FO76 branch on Appalachia.
    0x0002_7DE0, // REMainBranch
    0x0002_E4FF, // REEncounterTypeObject
    0x0002_E500, // REEncounterTypeChokepoint
    0x0002_E501, // REEncounterTypeAssault
    0x0002_E502, // REEncounterTypeCamp
    0x0004_A600, // REEncounterTypeScene
    0x000A_C4EE, // REEncounterTypeCheckpoint
    0x0010_27A6, // REEncounterTypeTravel
];

/// Trigger bases, remap-blocked with the list above. Each binds its own encounter-type keyword and `RE_Parent` quest;
/// a remapped base or the collision donor would replace that wiring with FO4's.
const FO76_FO4_RE_TRIGGER_BASE_FORM_IDS: &[u32] = &[
    0x0002_DFE5, // RETriggerScene
    0x0002_E503, // RETriggerTravel
    0x0002_E504, // RETriggerCamp
    0x0002_E505, // RETriggerObject
    0x0002_E507, // RETriggerAssault
    0x0002_E51B, // RETriggerSecondary
];

// HumanRace RPRM/RPRF use inherited IDs, but FO76's face morphs differ from FO4's.
const FO76_CHARACTER_PRESET_FORM_IDS: &[u32] = &[
    0x18B5F8, 0x18B5F9, 0x18B5FB, 0x0576D1, 0x05A7A1,
    0x05A79F, 0x05A795, 0x05A793, 0x05A791, 0x05A772,
    0x1E73F4, 0x23228B, 0x23228C, 0x23228D, 0x23228E,
    0x18B5F7, 0x18B5F6, 0x18B5F5, 0x18B5F4, 0x18B5F3,
    0x225B6A, 0x225B69, 0x225B68, 0x225B67, 0x231346,
    0x231348, 0x231349, 0x23134A, 0x23134B, 0x23134C,
];

#[cfg(test)]
/// Signatures that get a `fo76` EDID suffix when emitted despite a same-signature target-master collision. ARMO/ARMA
/// are not remap-blocked (wearable armor reuses FO4 records), but emitted creature skins need unique EDIDs.
const FO76_FO4_FORCE_COLLISION_RENAME_SIGS: &[&str] = &[
    "STAT", "SCOL", "MSTT", "ARMO", "ARMA", "INNR", "CONT", "PERK", "NPC_",
];

pub(crate) fn editor_id_vanilla_remap_blocked_sigs(source: Game, target: Game) -> Vec<String> {
    conv_translate::driver::policy::Pair { source: source.as_str(), target: target.as_str() }
        .blocked_sigs()
        .iter()
        .map(|sig| String::from_utf8_lossy(sig).into_owned())
        .collect()
}

pub(crate) fn editor_id_shared_dna_remap_sigs(source: Game, target: Game) -> Vec<String> {
    conv_translate::driver::policy::Pair { source: source.as_str(), target: target.as_str() }
        .shared_dna_sigs()
        .iter()
        .map(|sig| String::from_utf8_lossy(sig).into_owned())
        .collect()
}

pub(crate) fn editor_id_vanilla_remap_blocked_source_form_keys(
    source: Game,
    target: Game,
    interner: &StringInterner,
) -> FxHashSet<FormKey> {
    if source != Game::Fo76 || target != Game::Fo4 {
        return FxHashSet::default();
    }
    let source_plugin = interner.intern(FO76_MASTER_PLUGIN_NAME);
    FO76_FO4_VANILLA_REMAP_BLOCKED_FORM_IDS
        .iter()
        .chain(FO76_FO4_RE_TRIGGER_BASE_FORM_IDS)
        .chain(FO76_CHARACTER_PRESET_FORM_IDS)
        .chain(crate::phase::perk_cards::abilities::PRESERVED_MAGIC.iter().map(|(id, _, _)| id))
        .map(|&local| FormKey {
            local,
            plugin: source_plugin,
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn is_editor_id_collision_rename_forced(
    source: Game,
    target: Game,
    sig: conv_legacy_model::ids::SigCode,
) -> bool {
    if source != Game::Fo76 || target != Game::Fo4 {
        return false;
    }
    FO76_FO4_FORCE_COLLISION_RENAME_SIGS
        .iter()
        .any(|blocked| blocked.eq_ignore_ascii_case(sig.as_str()))
}

pub(crate) fn base_asset_namespace<'a>(
    config: &'a RunConfig,
    source: Game,
    target: Game,
) -> Option<&'a str> {
    let configured = config.base_asset_namespace.trim();
    if !configured.is_empty() {
        return Some(configured);
    }
    if source == Game::Fo76 && target == Game::Fo4 {
        return Some(FO76_FO4_DEFAULT_BASE_ASSET_NAMESPACE);
    }
    if source == Game::SkyrimSe && target == Game::Fo4 {
        return Some(SKYRIMSE_FO4_DEFAULT_BASE_ASSET_NAMESPACE);
    }
    if target == Game::Fo4 && let Some(root) = source.legacy_asset_root() {
        return Some(root);
    }
    None
}

pub fn native_assets_active(run: &ConversionRun) -> bool {
    run.config.native_assets && matches!(run.source, Game::Fo76 | Game::Starfield) && run.target == Game::Fo4
}

#[cfg(test)]
mod native_assets_active_tests {
    use super::*;

    #[test]
    fn legacy_fallout_runs_namespace_assets_under_their_own_game_root() {
        let config = RunConfig::default();
        assert_eq!(base_asset_namespace(&config, Game::Fnv, Game::Fo4), Some("fnv"));
        assert_eq!(base_asset_namespace(&config, Game::Fo3, Game::Fo4), Some("fo3"));
        assert_eq!(base_asset_namespace(&config, Game::Oblivion, Game::Fo4), None);
        let configured = RunConfig { base_asset_namespace: "Custom".into(), ..Default::default() };
        assert_eq!(base_asset_namespace(&configured, Game::Fo3, Game::Fo4), Some("Custom"));
    }
}

/// The relocation namespace for a run (`""` when relocation is inactive), shared by the asset phases.
pub fn base_asset_namespace_for_run(run: &ConversionRun) -> String {
    base_asset_namespace(&run.config, run.source, run.target)
        .unwrap_or("")
        .to_string()
}

/// Explicit config wins, else the pair default; the material and texture base-owned gates share it.
pub fn base_overwrite_prefixes_for_run(run: &ConversionRun) -> Vec<String> {
    base_overwrite_prefixes(&run.config, run.source, run.target)
}

fn base_overwrite_prefixes(config: &RunConfig, source: Game, target: Game) -> Vec<String> {
    let configured = &config.base_overwrite_prefixes;
    let source: Vec<String> = if !configured.is_empty() {
        configured.clone()
    } else if source == Game::Fo76 && target == Game::Fo4 {
        crate::relocation::FO76_FO4_DEFAULT_BASE_OVERWRITE_PREFIXES
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    } else {
        Vec::new()
    };
    source
        .iter()
        .map(|prefix| materials_native::convert::normalize_base_overwrite_prefix(prefix))
        .filter(|prefix| !prefix.is_empty())
        .collect()
}

#[cfg(test)]
const BASE_ASSET_MODEL_FIELD_SIGS: &[&str] = &["MODL", "MOD2", "MOD3", "MOD4", "MOD5"];

#[cfg(test)]
/// Maps a MODL/MOD2/... path into the `relocation_members` key space; must agree with `normalize_rel`.
fn relocation_modl_key(path: &str) -> String {
    let rel = crate::relocation::normalize_rel(path);
    if rel.is_empty() || rel.starts_with("meshes/") {
        rel
    } else {
        format!("meshes/{rel}")
    }
}

#[cfg(test)]
fn is_relocated_mesh_variant(path: &str, members: &std::collections::HashSet<String>) -> bool {
    let key = relocation_modl_key(path);
    members.contains(&key) || key.strip_prefix("meshes/firstperson/")
        .is_some_and(|original| members.contains(&format!("meshes/{original}")))
}

#[cfg(test)]
/// Only paths present in `relocation_members` move into `namespace`; there is no signature blacklist.
pub(crate) fn namespace_base_asset_model_paths(
    record: &mut Record,
    relocation_members: &std::collections::HashSet<String>,
    namespace: &str,
    interner: &StringInterner,
) -> usize {
    if relocation_members.is_empty() || namespace.trim().is_empty() {
        return 0;
    }
    let mut updated = 0usize;
    for field in record.fields.iter_mut() {
        if BASE_ASSET_MODEL_FIELD_SIGS
            .iter()
            .any(|sig| field.sig.as_str().eq_ignore_ascii_case(sig))
        {
            updated += namespace_mesh_path_value(
                &mut field.value,
                relocation_members,
                namespace,
                interner,
            );
        }
    }
    updated
}

#[cfg(test)]
fn namespace_mesh_path_value(
    value: &mut FieldValue,
    relocation_members: &std::collections::HashSet<String>,
    namespace: &str,
    interner: &StringInterner,
) -> usize {
    match value {
        FieldValue::String(sym) => {
            let Some(current) = interner.resolve(*sym) else {
                return 0;
            };
            if !is_relocated_mesh_variant(current, relocation_members) {
                return 0;
            }
            let Some(namespaced) = namespaced_mesh_model_path(current, namespace) else {
                return 0;
            };
            if namespaced == current {
                return 0;
            }
            *sym = interner.intern(&namespaced);
            1
        }
        FieldValue::Bytes(bytes) => {
            let had_nul = bytes.last().is_some_and(|byte| *byte == 0);
            let current = String::from_utf8_lossy(bytes.as_slice());
            let current = current.trim_end_matches('\0');
            if !is_relocated_mesh_variant(current, relocation_members) {
                return 0;
            }
            let Some(namespaced) = namespaced_mesh_model_path(current, namespace) else {
                return 0;
            };
            if namespaced == current {
                return 0;
            }
            bytes.clear();
            bytes.extend_from_slice(namespaced.as_bytes());
            if had_nul {
                bytes.push(0);
            }
            1
        }
        FieldValue::Struct(fields) => {
            let mut updated = 0usize;
            for (key, nested) in fields.iter_mut() {
                let key_name = interner.resolve(*key).unwrap_or("");
                if matches!(
                    key_name,
                    "File" | "Path" | "Filename" | "FileName" | "ModelFileName"
                ) {
                    updated +=
                        namespace_mesh_path_value(nested, relocation_members, namespace, interner);
                }
            }
            updated
        }
        FieldValue::List(values) => values
            .iter_mut()
            .map(|nested| {
                namespace_mesh_path_value(nested, relocation_members, namespace, interner)
            })
            .sum(),
        _ => 0,
    }
}

#[cfg(test)]
fn namespaced_mesh_model_path(path: &str, namespace: &str) -> Option<String> {
    let namespace = namespace.trim().trim_matches(|c| c == '/' || c == '\\');
    if namespace.is_empty() {
        return None;
    }
    let mut rel = path.trim().trim_matches('\0').replace('\\', "/");
    rel = rel.trim_start_matches('/').to_owned();
    if rel.is_empty() || rel.contains(':') {
        return None;
    }
    rel = strip_ascii_prefix(rel, "data/");
    rel = strip_ascii_prefix(rel, "meshes/");
    let lower = rel.to_ascii_lowercase();
    let namespace_lower = namespace.to_ascii_lowercase();
    let namespaced =
        if lower == namespace_lower || lower.starts_with(&format!("{namespace_lower}/")) {
            rel
        } else {
            format!("{namespace}/{rel}")
        };
    Some(namespaced.replace('/', "\\"))
}

#[cfg(test)]
fn relocation_material_key(path: &str) -> String {
    let rel = crate::relocation::normalize_rel(path);
    if rel.is_empty() || rel.starts_with("materials/") {
        rel
    } else {
        format!("materials/{rel}")
    }
}

#[cfg(test)]
pub(crate) fn namespace_base_asset_decal_material_path(
    record: &mut Record,
    relocation_members: &std::collections::HashSet<String>,
    namespace: &str,
    interner: &StringInterner,
) -> usize {
    if record.sig.as_str() != "TXST" || relocation_members.is_empty() || namespace.trim().is_empty()
    {
        return 0;
    }
    let mut updated = 0;
    for field in record
        .fields
        .iter_mut()
        .filter(|field| field.sig.as_str() == "MNAM")
    {
        updated += namespace_decal_material_value(
            &mut field.value,
            relocation_members,
            namespace,
            interner,
        );
    }
    updated
}

#[cfg(test)]
fn namespace_decal_material_value(
    value: &mut FieldValue,
    relocation_members: &std::collections::HashSet<String>,
    namespace: &str,
    interner: &StringInterner,
) -> usize {
    match value {
        FieldValue::String(sym) => {
            let Some(current) = interner.resolve(*sym) else {
                return 0;
            };
            if !relocation_members.contains(&relocation_material_key(current)) {
                return 0;
            }
            let Some(namespaced) = namespaced_material_path(current, namespace) else {
                return 0;
            };
            *sym = interner.intern(&namespaced);
            1
        }
        FieldValue::Bytes(bytes) => {
            let had_nul = bytes.last().is_some_and(|byte| *byte == 0);
            let current = String::from_utf8_lossy(bytes.as_slice());
            let current = current.trim_end_matches('\0');
            if !relocation_members.contains(&relocation_material_key(current)) {
                return 0;
            }
            let Some(namespaced) = namespaced_material_path(current, namespace) else {
                return 0;
            };
            bytes.clear();
            bytes.extend_from_slice(namespaced.as_bytes());
            if had_nul {
                bytes.push(0);
            }
            1
        }
        _ => 0,
    }
}

#[cfg(test)]
fn namespaced_material_path(path: &str, namespace: &str) -> Option<String> {
    let namespace = namespace.trim().trim_matches(|c| c == '/' || c == '\\');
    if namespace.is_empty() {
        return None;
    }
    let normalized = path.trim().trim_matches('\0').replace('\\', "/");
    if normalized.is_empty() || normalized.contains(':') {
        return None;
    }
    let mut parts: Vec<&str> = normalized
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.is_empty() || parts.iter().any(|part| *part == "..") {
        return None;
    }
    let insert_at = usize::from(
        parts
            .first()
            .is_some_and(|part| part.eq_ignore_ascii_case("materials")),
    );
    if parts
        .get(insert_at)
        .is_some_and(|part| part.eq_ignore_ascii_case(namespace))
    {
        return None;
    }
    parts.insert(insert_at, namespace);
    Some(parts.join("\\"))
}

#[cfg(test)]
/// Point an IMGS colour LUT at its relocated copy. TX00 is relative to `Textures\`.
pub(crate) fn namespace_imagespace_lut_path(
    record: &mut Record,
    relocation_members: &std::collections::HashSet<String>,
    namespace: &str,
    interner: &StringInterner,
) -> usize {
    let namespace = namespace.trim().trim_matches(|c| c == '/' || c == '\\');
    if record.sig.as_str() != "IMGS" || relocation_members.is_empty() || namespace.is_empty() {
        return 0;
    }
    let mut updated = 0;
    for field in record
        .fields
        .iter_mut()
        .filter(|field| field.sig.as_str() == "TX00")
    {
        let FieldValue::String(sym) = field.value else {
            continue;
        };
        let Some(current) = interner.resolve(sym) else {
            continue;
        };
        if !relocation_members.contains(&crate::relocation::normalize_texture_member(current)) {
            continue;
        }
        let relative = strip_ascii_prefix(
            strip_ascii_prefix(current.trim_matches('\0').replace('/', "\\"), "data\\"),
            "textures\\",
        );
        field.value = FieldValue::String(interner.intern(&format!("{namespace}\\{relative}")));
        updated += 1;
    }
    updated
}

#[cfg(test)]
fn strip_ascii_prefix(value: String, prefix: &str) -> String {
    if value.len() >= prefix.len() && value[..prefix.len()].eq_ignore_ascii_case(prefix) {
        value[prefix.len()..].to_owned()
    } else {
        value
    }
}

#[cfg(test)]
fn allows_source_target_preflight_remap(
    source: Game,
    target: Game,
    sig: conv_legacy_model::ids::SigCode,
    editor_id: &str,
) -> bool {
    // INFO identity depends on parent-DIAL topology, which is unavailable during preflight.
    if source == Game::Fo76 && target == Game::Fo4 && matches!(sig.as_str(), "CELL" | "INFO") {
        return false;
    }
    if source == Game::Fo76 && target == Game::Fo4 && is_fo76_decal_texture_set(sig, editor_id) {
        return false;
    }
    if source == Game::Fo76 && target == Game::Fo4 && is_static_marker_editor_id(sig, editor_id) {
        return true;
    }
    let mapper_options = MapperOptions {
        vanilla_remap_blocked_signatures: editor_id_vanilla_remap_blocked_sigs(source, target),
        ..Default::default()
    };
    mapper_allows_editor_id_vanilla_remap(&mapper_options, sig, Some(editor_id))
}

pub(crate) fn mapper_entries_from_preflight(
    config: &RunConfig,
    interner: &StringInterner,
) -> Vec<(Sym, FormKey, conv_legacy_model::ids::SigCode)> {
    let mut out = Vec::with_capacity(config.target_record_preflight.len());
    for row in &config.target_record_preflight {
        if row.editor_id.is_empty() {
            continue;
        }
        let Ok(sig) = conv_legacy_model::ids::SigCode::from_str(&row.signature) else {
            continue;
        };
        let Ok(form_key) = parse_legacy_or_native_form_key(&row.form_key, interner) else {
            continue;
        };
        out.push((
            interner.intern(&normalized_editor_id(&row.editor_id)),
            form_key,
            sig,
        ));
    }
    out
}

#[cfg(test)]
fn has_fo76_creature_weapon_prefix(editor_id: &str) -> bool {
    let mut chars = editor_id.chars();
    matches!(chars.next(), Some('c'))
        && matches!(chars.next(), Some('r'))
        && chars.next().is_some_and(char::is_uppercase)
}

#[cfg(test)]
fn fo76_fo4_weap_editor_id_aliases(
    original_editor_id: &str,
    normalized_editor_id: &str,
) -> Vec<String> {
    let mut aliases = Vec::new();
    if has_fo76_creature_weapon_prefix(original_editor_id) {
        if let Some(alias) = normalized_editor_id
            .strip_prefix("cr")
            .filter(|s| !s.is_empty())
        {
            aliases.push(alias.to_string());
        }
    }
    if let Some(alias) = normalized_editor_id
        .strip_prefix("zzz_")
        .filter(|s| !s.is_empty())
    {
        aliases.push(alias.to_string());
    }
    aliases
}

#[cfg(test)]
fn allows_fo76_fo4_weap_local_alias(
    original_editor_id: &str,
    normalized_editor_id: &str,
    sig: conv_legacy_model::ids::SigCode,
) -> bool {
    sig.as_str() == "WEAP"
        && (has_fo76_creature_weapon_prefix(original_editor_id)
            || normalized_editor_id.starts_with("zzz_"))
}

#[cfg(test)]
fn fo76_fo4_collision_layer_alias(editor_id: &str) -> Option<&'static str> {
    match editor_id {
        "l_proj_no_collide_proj" => Some("l_spell"),
        _ => None,
    }
}

pub(crate) fn fo76_fo4_voice_type_alias(editor_id: &str) -> Option<&'static str> {
    // FO4's combat dialogue still selects the original name of FO76's renamed first voice.
    editor_id
        .eq_ignore_ascii_case("CrSuperMutant01")
        .then_some("crsupermutant")
}

#[cfg(test)]
const FO4_HUMAN_RACE_LOCAL: u32 = 0x0001_3746;
#[cfg(test)]
const FO4_HUMAN_CHILD_RACE_LOCAL: u32 = 0x0011_D83F;
#[cfg(test)]
const FO4_GHOUL_RACE_LOCAL: u32 = 0x000E_AFB6;

#[cfg(test)]
/// FNV/FO3 humanoid races have legacy layouts FO4 RACE cannot hold. They resolve to the matching official FO4 race before
/// allocation, so references follow the donor and the source RACE is a target-master remap.
const FNV_FO3_FO4_HUMANOID_RACE_SUBSTITUTIONS: &[(&str, u32)] = &[
    ("CaucasianOldAged", FO4_HUMAN_RACE_LOCAL),
    ("AfricanAmericanOldAged", FO4_HUMAN_RACE_LOCAL),
    ("AsianOldAged", FO4_HUMAN_RACE_LOCAL),
    ("HispanicOldAged", FO4_HUMAN_RACE_LOCAL),
    ("AfricanAmericanRaider", FO4_HUMAN_RACE_LOCAL),
    ("AsianRaider", FO4_HUMAN_RACE_LOCAL),
    ("HispanicRaider", FO4_HUMAN_RACE_LOCAL),
    ("CaucasianRaider", FO4_HUMAN_RACE_LOCAL),
    ("TestQACaucasian", FO4_HUMAN_RACE_LOCAL),
    ("HispanicOld", FO4_HUMAN_RACE_LOCAL),
    ("HispanicChild", FO4_HUMAN_CHILD_RACE_LOCAL),
    ("CaucasianOld", FO4_HUMAN_RACE_LOCAL),
    ("CaucasianChild", FO4_HUMAN_CHILD_RACE_LOCAL),
    ("AsianOld", FO4_HUMAN_RACE_LOCAL),
    ("AsianChild", FO4_HUMAN_CHILD_RACE_LOCAL),
    ("AfricanAmericanOld", FO4_HUMAN_RACE_LOCAL),
    ("AfricanAmericanChild", FO4_HUMAN_CHILD_RACE_LOCAL),
    ("AfricanAmerican", FO4_HUMAN_RACE_LOCAL),
    ("Ghoul", FO4_GHOUL_RACE_LOCAL),
    ("Asian", FO4_HUMAN_RACE_LOCAL),
    ("Hispanic", FO4_HUMAN_RACE_LOCAL),
    ("Caucasian", FO4_HUMAN_RACE_LOCAL),
    ("Christine", FO4_HUMAN_RACE_LOCAL),
    ("WhitelegsCacasians", FO4_HUMAN_RACE_LOCAL),
    ("WhiteLegsAfricanAmerican", FO4_HUMAN_RACE_LOCAL),
    ("DeadHorseCaucasian", FO4_HUMAN_RACE_LOCAL),
    ("DeadHorseAfricanAmerican", FO4_HUMAN_RACE_LOCAL),
    ("SorrowAfricanAmerican", FO4_HUMAN_RACE_LOCAL),
    ("SorrowCacasian", FO4_HUMAN_RACE_LOCAL),
    ("Lobotomites", FO4_HUMAN_RACE_LOCAL),
    ("MarkedMenGhoul", FO4_GHOUL_RACE_LOCAL),
    ("DLCPittHispanicMut", FO4_HUMAN_RACE_LOCAL),
    ("DLCPittAsianMut", FO4_HUMAN_RACE_LOCAL),
    ("DLCPittCaucasianMut", FO4_HUMAN_RACE_LOCAL),
    ("DLCPittAfricanAmericanMut", FO4_HUMAN_RACE_LOCAL),
    ("HispanicTribal", FO4_HUMAN_RACE_LOCAL),
    ("CaucasianTribal", FO4_HUMAN_RACE_LOCAL),
    ("AsianTribal", FO4_HUMAN_RACE_LOCAL),
    ("AfricanAmericanTribal", FO4_HUMAN_RACE_LOCAL),
];

const FO76_MASTER_PLUGIN_NAME: &str = "SeventySix.esm";
#[cfg(test)]
const FO4_MASTER_PLUGIN_NAME: &str = "Fallout4.esm";

#[cfg(test)]
fn fnv_fo3_fo4_humanoid_race_substitution_mappings(
    source_entries: &[(Sym, FormKey, conv_legacy_model::ids::SigCode)],
    interner: &StringInterner,
    source: Game,
    target: Game,
) -> Vec<(FormKey, FormKey)> {
    if !matches!(source, Game::Fnv | Game::Fo3) || target != Game::Fo4 {
        return Vec::new();
    }
    let Ok(race_sig) = SigCode::from_str("RACE") else {
        return Vec::new();
    };
    let target_plugin = interner.intern(FO4_MASTER_PLUGIN_NAME);
    source_entries
        .iter()
        .filter_map(|(editor_id, source_form_key, signature)| {
            if *signature != race_sig {
                return None;
            }
            let editor_id = interner.resolve(*editor_id)?;
            let (_, target_local) = FNV_FO3_FO4_HUMANOID_RACE_SUBSTITUTIONS
                .iter()
                .find(|(candidate, _)| candidate.eq_ignore_ascii_case(editor_id))?;
            Some((
                *source_form_key,
                FormKey {
                    local: *target_local,
                    plugin: target_plugin,
                },
            ))
        })
        .collect()
}


#[cfg(test)]
fn source_target_mappings_from_preflight(
    source_entries: impl IntoIterator<Item = (Sym, FormKey, conv_legacy_model::ids::SigCode)>,
    target_entries: &[(Sym, FormKey, conv_legacy_model::ids::SigCode)],
    interner: &StringInterner,
    source: Game,
    target: Game,
) -> Vec<(FormKey, FormKey)> {
    let blocked_source_form_keys = FxHashSet::default();
    source_target_mappings_from_preflight_with_skips(
        source_entries,
        target_entries,
        interner,
        source,
        target,
        &blocked_source_form_keys,
    )
}

#[cfg(test)]
fn source_target_mappings_from_preflight_with_skips(
    source_entries: impl IntoIterator<Item = (Sym, FormKey, conv_legacy_model::ids::SigCode)>,
    target_entries: &[(Sym, FormKey, conv_legacy_model::ids::SigCode)],
    interner: &StringInterner,
    source: Game,
    target: Game,
    blocked_source_form_keys: &FxHashSet<FormKey>,
) -> Vec<(FormKey, FormKey)> {
    let mut target_by_key: FxHashMap<(Sym, conv_legacy_model::ids::SigCode), FormKey> = FxHashMap::default();
    for &(editor_id, form_key, signature) in target_entries {
        target_by_key
            .entry((editor_id, signature))
            .or_insert(form_key);
    }
    let mut target_by_local_sig: FxHashMap<(u32, conv_legacy_model::ids::SigCode), FormKey> =
        FxHashMap::default();
    if source == Game::Fo76 && target == Game::Fo4 {
        for &(_editor_id, form_key, signature) in target_entries {
            target_by_local_sig
                .entry((form_key.local, signature))
                .or_insert(form_key);
        }
    }

    let pair_blocked_source_form_keys =
        editor_id_vanilla_remap_blocked_source_form_keys(source, target, interner);
    let shared_dna_remap_signatures = editor_id_shared_dna_remap_sigs(source, target);
    let mut mappings = Vec::new();
    for (source_editor_id, source_form_key, source_signature) in source_entries {
        if blocked_source_form_keys.contains(&source_form_key)
            || pair_blocked_source_form_keys.contains(&source_form_key)
        {
            continue;
        }
        let original_editor_id_str = interner.resolve(source_editor_id).unwrap_or("");
        if !allows_source_target_preflight_remap(
            source,
            target,
            source_signature,
            original_editor_id_str,
        ) {
            continue;
        }
        let normalized_editor_id = normalized_eid_sym(source_editor_id, interner);
        if let Some(&target_form_key) = target_by_key.get(&(normalized_editor_id, source_signature))
        {
            if !requires_shared_dna_for_remap(&shared_dna_remap_signatures, source_signature)
                || target_form_key.local & 0x00FF_FFFF == source_form_key.local & 0x00FF_FFFF
            {
                mappings.push((source_form_key, target_form_key));
            }
            continue;
        }
        if source == Game::Fo76 && target == Game::Fo4 {
            let source_editor_id_str = interner.resolve(normalized_editor_id).unwrap_or("");
            let mut mapped = false;
            let alias = match source_signature.as_str() {
                "COLL" => fo76_fo4_collision_layer_alias(source_editor_id_str),
                "VTYP" => fo76_fo4_voice_type_alias(source_editor_id_str),
                _ => None,
            };
            if let Some(alias) = alias {
                let alias_sym = interner.intern(alias);
                if let Some(&target_form_key) = target_by_key.get(&(alias_sym, source_signature)) {
                    mappings.push((source_form_key, target_form_key));
                    mapped = true;
                }
            }
            for alias in
                fo76_fo4_weap_editor_id_aliases(original_editor_id_str, source_editor_id_str)
            {
                if mapped {
                    break;
                }
                let alias_sym = interner.intern(&alias);
                if let Some(&target_form_key) = target_by_key.get(&(alias_sym, source_signature)) {
                    mappings.push((source_form_key, target_form_key));
                    mapped = true;
                    break;
                }
            }
            if !mapped
                && allows_fo76_fo4_weap_local_alias(
                    original_editor_id_str,
                    source_editor_id_str,
                    source_signature,
                )
            {
                if let Some(&target_form_key) =
                    target_by_local_sig.get(&(source_form_key.local, source_signature))
                {
                    mappings.push((source_form_key, target_form_key));
                }
            }
        }
    }
    mappings
}

#[cfg(test)]
fn source_race_has_same_editor_id_target(
    source_race: FormKey,
    source_entries: &[(Sym, FormKey, conv_legacy_model::ids::SigCode)],
    target_entries: &[(Sym, FormKey, conv_legacy_model::ids::SigCode)],
    interner: &StringInterner,
) -> bool {
    let Ok(race_sig) = SigCode::from_str("RACE") else {
        return false;
    };
    let Some((source_editor_id, _, _)) = source_entries
        .iter()
        .find(|(_, form_key, sig)| *form_key == source_race && *sig == race_sig)
    else {
        return false;
    };
    let normalized_source_editor_id = normalized_eid_sym(*source_editor_id, interner);
    target_entries.iter().any(|(target_editor_id, _, sig)| {
        *sig == race_sig
            && normalized_eid_sym(*target_editor_id, interner) == normalized_source_editor_id
    })
}

#[cfg(test)]
pub(crate) fn capture_fnv_scri_target_text(
    record: &Record,
    interner: &StringInterner,
    raw_form_id_resolver: &dyn Fn(u32) -> Option<FormKey>,
) -> Result<Option<String>, ConversionError> {
    let scri_sig = SubrecordSig::from_str("SCRI").map_err(ConversionError::external)?;
    let mut entries = record.fields.iter().filter(|entry| entry.sig == scri_sig);
    let Some(entry) = entries.next() else {
        return Ok(None);
    };
    if entries.next().is_some() {
        return Err(ConversionError::InvalidData(format!(
            "{} {:06X} has multiple SCRI fields",
            record.sig.as_str(),
            record.form_key.local
        )));
    }
    match &entry.value {
        FieldValue::FormKey(form_key) => form_key_to_legacy_str(*form_key, interner)
            .map(Some)
            .ok_or_else(|| {
                ConversionError::InvalidData(format!(
                    "{} {:06X} SCRI FormKey plugin cannot be rendered",
                    record.sig.as_str(),
                    record.form_key.local
                ))
            }),
        FieldValue::String(symbol) => {
            let value = interner.resolve(*symbol).ok_or_else(|| {
                ConversionError::InvalidData(format!(
                    "{} {:06X} SCRI string cannot be resolved",
                    record.sig.as_str(),
                    record.form_key.local
                ))
            })?;
            let value = value.trim();
            Ok((!value.is_empty()).then(|| value.to_string()))
        }
        FieldValue::Bytes(bytes) => {
            let raw: [u8; 4] = bytes.as_slice().try_into().map_err(|_| {
                format!(
                    "{} {:06X} SCRI raw value has {} bytes, expected 4",
                    record.sig.as_str(),
                    record.form_key.local,
                    bytes.len()
                )
            })?;
            let raw = u32::from_le_bytes(raw);
            if raw == 0 {
                return Ok(None);
            }
            let form_key = raw_form_id_resolver(raw).ok_or_else(|| {
                ConversionError::InvalidData(format!(
                    "{} {:06X} SCRI raw FormID {raw:08X} cannot be resolved",
                    record.sig.as_str(),
                    record.form_key.local
                ))
            })?;
            form_key_to_legacy_str(form_key, interner)
                .map(Some)
                .ok_or_else(|| {
                    ConversionError::InvalidData(format!(
                        "{} {:06X} SCRI raw FormID {raw:08X} plugin cannot be rendered",
                        record.sig.as_str(),
                        record.form_key.local
                    ))
                })
        }
        other => Err(ConversionError::Unsupported(format!(
            "{} {:06X} SCRI has unsupported decoded value {other:?}",
            record.sig.as_str(),
            record.form_key.local
        ))),
    }
}

#[cfg(test)]
pub(crate) fn append_fnv_scri_link(
    links: &mut Vec<FnvScriLink>,
    target_form_key: FormKey,
    source_scpt_form_key: &str,
    interner: &StringInterner,
) -> Result<(), ConversionError> {
    let target_form_key = form_key_to_legacy_str(target_form_key, interner)
        .ok_or_else(|| ConversionError::InvalidData("SCRI attachment target FormKey cannot be rendered".to_string()))?;
    if let Some(existing) = links
        .iter()
        .find(|link| link.target_form_key.eq_ignore_ascii_case(&target_form_key))
    {
        if existing
            .source_scpt_form_key
            .eq_ignore_ascii_case(source_scpt_form_key)
        {
            return Ok(());
        }
        return Err(ConversionError::InvalidData(format!(
            "SCRI attachment target {target_form_key} resolves to both {} and {source_scpt_form_key}",
            existing.source_scpt_form_key
        )));
    }
    links.push(FnvScriLink {
        target_form_key,
        source_scpt_form_key: source_scpt_form_key.to_string(),
    });
    Ok(())
}

pub(crate) fn target_master_names_for_skip(
    config: &RunConfig,
    whole_plugin_names: Vec<String>,
) -> Vec<String> {
    if !config.target_master_names.is_empty() {
        config.target_master_names.clone()
    } else if config.is_whole_plugin {
        whole_plugin_names
    } else {
        Vec::new()
    }
}

#[cfg(test)]
pub(crate) fn is_target_master_remap(
    target_fk: FormKey,
    target_master_syms: &FxHashSet<Sym>,
) -> bool {
    target_master_syms.contains(&target_fk.plugin)
}

fn supports_source_worldspace_topology_rebuild(source: Game, target: Game) -> bool {
    target == Game::Fo4 && matches!(source, Game::Fnv | Game::Fo3 | Game::SkyrimSe | Game::Oblivion)
}

fn collect_fo76_decal_material_members(source_handle_id: u64) -> Result<Vec<String>, ConversionError> {
    let form_keys =
        esp_authoring_core::plugin_runtime::plugin_handle_record_form_keys_by_signature_no_py(
            source_handle_id,
            "TXST",
        )?;
    let mut members = BTreeSet::new();
    for form_key in form_keys {
        let values = esp_authoring_core::plugin_runtime::plugin_handle_read_raw_subrecords_no_py(
            source_handle_id,
            &form_key,
            "MNAM",
        )?;
        for value in values {
            let path = String::from_utf8_lossy(&value);
            let mut member = crate::relocation::normalize_rel(&path);
            if member.is_empty() {
                continue;
            }
            if !member.starts_with("materials/") {
                member = format!("materials/{member}");
            }
            if member.ends_with(".bgsm") || member.ends_with(".bgem") {
                members.insert(member);
            }
        }
    }
    Ok(members.into_iter().collect())
}

const FO76_MODEL_SWAP_SIGNATURES: &[&str] = &[
    "ACTI", "ADDN", "ALCH", "AMMO", "ANIO", "ARTO", "BOOK", "CONT", "DOOR", "EXPL", "FLOR", "FURN",
    "HAZD", "IDLM", "INGR", "KEYM", "LIGH", "MATO", "MISC", "MSTT", "NOTE", "PROJ", "SCOL", "STAT",
    "TACT", "TERM", "TRAP", "TREE", "UTIL", "WEAP",
];

fn collect_fo76_swapped_models(
    source_handle_id: u64,
) -> Result<crate::relocation::SwappedModels, ConversionError> {
    use esp_authoring_core::plugin_runtime::{
        plugin_handle_read_raw_subrecords_batch_no_py as read_subrecords,
        plugin_handle_record_form_keys_by_signature_no_py as form_keys,
    };
    let path = |bytes: &[u8]| crate::relocation::normalize_rel(&String::from_utf8_lossy(bytes));
    let mut originals = std::collections::HashSet::new();
    for form_key in form_keys(source_handle_id, "MSWP")? {
        let [names] = read_subrecords(source_handle_id, &form_key, ["BNAM"])?;
        for name in names {
            let material = path(&name);
            if !material.is_empty() {
                originals.insert(if material.starts_with("materials/") {
                    material
                } else {
                    format!("materials/{material}")
                });
            }
        }
    }
    let mut meshes = BTreeSet::new();
    for signature in FO76_MODEL_SWAP_SIGNATURES {
        for form_key in form_keys(source_handle_id, signature)? {
            let [models, swaps] = read_subrecords(source_handle_id, &form_key, ["MODL", "MODS"])?;
            if swaps.is_empty() {
                continue;
            }
            for model in models {
                let mesh = path(&model);
                if mesh.ends_with(".nif") {
                    meshes.insert(if mesh.starts_with("meshes/") { mesh } else { format!("meshes/{mesh}") });
                }
            }
        }
    }
    Ok(crate::relocation::SwappedModels { meshes: meshes.into_iter().collect(), originals })
}

fn collect_fo76_imagespace_lut_members(source_handle_id: u64) -> Result<Vec<String>, ConversionError> {
    let form_keys =
        esp_authoring_core::plugin_runtime::plugin_handle_record_form_keys_by_signature_no_py(
            source_handle_id,
            "IMGS",
        )?;
    let mut members = BTreeSet::new();
    for form_key in form_keys {
        let values = esp_authoring_core::plugin_runtime::plugin_handle_read_raw_subrecords_no_py(
            source_handle_id,
            &form_key,
            "TX00",
        )?;
        for value in values {
            let member =
                crate::relocation::normalize_texture_member(&String::from_utf8_lossy(&value));
            if member.ends_with(".dds") {
                members.insert(member);
            }
        }
    }
    Ok(members.into_iter().collect())
}

fn needs_fo4_placed_ref_target_repair(source: Game, target: Game) -> bool {
    target == Game::Fo4 && matches!(source, Game::Fo76 | Game::Starfield)
}

/// The target's official archives, mounted at `target_extracted_dir`. A Data folder without them (test fixtures) has none.
fn open_target_assets(
    target: Game,
    config: &mut RunConfig,
) -> Result<Option<Arc<crate::target_assets::TargetAssetStore>>, RunError> {
    let (Game::Fo4 | Game::Starfield, Some(data_dir)) = (target, config.target_data_dir.as_deref()) else {
        return Ok(None);
    };
    if crate::target_assets::official_archives(data_dir).is_err() {
        return Ok(None);
    }
    let root = crate::target_assets::mount_root(config.target_extracted_dir.as_deref(), data_dir);
    let store = crate::target_assets::TargetAssetStore::open_shared(data_dir, &root)
        .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
    config.target_extracted_dir = Some(root);
    Ok(Some(store))
}

pub fn create_run(params: RunParams) -> Result<OwnedRun, RunError> {
    create_run_in_mode(params, TargetMode::CreateNew)
}

fn create_run_in_mode(params: RunParams, target_mode: TargetMode) -> Result<OwnedRun, RunError> {
    if params.source == params.target {
        // Same-game is valid (FO4 to FO4 for normalisation passes).
    }

    let mut step_started = std::time::Instant::now();
    let mut log_step = |name: &str| {
        eprintln!(
            "[run_open_timing] {name} elapsed_ms={}",
            step_started.elapsed().as_millis()
        );
        step_started = std::time::Instant::now();
    };
    let schema_source = AuthoringSchema::for_game(params.source.as_str())
        .map_err(|e| RunError::InvalidConfig(format!("source schema: {e}")))?;
    let schema_target = AuthoringSchema::for_game(params.target.as_str())
        .map_err(|e| RunError::InvalidConfig(format!("target schema: {e}")))?;

    let mut config = params.config;
    let skip_record_sigs = conv_translate_stage::skip_for_pair(
        params.source.as_str(),
        params.target.as_str(),
        &crate::translate_stage::exclusions(&config, params.source, params.target),
    )
    .map_err(|e| RunError::InvalidConfig(format!("skip signatures: {e}")))?
    .iter()
    .map(|sig| String::from_utf8_lossy(sig).into_owned())
    .collect();
    if target_mode == TargetMode::CreateNew && config.generated_object_id_floor != 0 {
        esp_authoring_core::plugin_runtime::plugin_handle_raise_next_object_id_no_py(
            params.target_handle_id,
            config.generated_object_id_floor,
        )
        .map_err(|e| RunError::InvalidConfig(format!("generated object-id floor: {e}")))?;
    }
    if target_mode == TargetMode::CreateNew {
        crate::plugin_header::normalize_target_plugin_header(
            params.target_handle_id,
            params.target.as_str(),
        )?;
    }

    let (event_tx, event_rx) = crossbeam_channel::bounded(1024);
    let event_tx = crate::phase::EventSender::new(event_tx);
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    log_step("schemas_and_translator");

    let target_assets = open_target_assets(params.target, &mut config)?;
    log_step("target_asset_store");

    // A run that opens an existing plugin without a source writes no assets and translates nothing, so it builds no relocation plan.
    let relocation_source_dir = config
        .source_extracted_dir
        .clone()
        .filter(|_| params.source_handle_id != 0 || target_mode == TargetMode::CreateNew);
    let (decal_materials, decal_material_scan_warning) = if params.source == Game::Fo76
        && params.target == Game::Fo4
        && relocation_source_dir.is_some()
    {
        match collect_fo76_decal_material_members(params.source_handle_id) {
            Ok(materials) => (materials, None),
            Err(error) => (
                Vec::new(),
                Some(format!("relocation: TXST material scan failed: {error}")),
            ),
        }
    } else {
        (Vec::new(), None)
    };

    let (swapped_models, swapped_model_scan_warning) = if params.source == Game::Fo76
        && params.target == Game::Fo4
        && relocation_source_dir.is_some()
    {
        match collect_fo76_swapped_models(params.source_handle_id) {
            Ok(swapped) => (swapped, None),
            Err(error) => (
                Default::default(),
                Some(format!("relocation: material swap scan failed: {error}")),
            ),
        }
    } else {
        (Default::default(), None)
    };

    let mut relocation = if matches!(params.source, Game::Fo76 | Game::SkyrimSe)
        && params.target == Game::Fo4
    {
        let roots: Vec<String> = if config.base_asset_relocation_mesh_roots.is_empty() {
            let defaults = if params.source == Game::Fo76 {
                crate::relocation::FO76_FO4_DEFAULT_RELOCATION_MESH_ROOTS
            } else {
                crate::relocation::SKYRIMSE_FO4_DEFAULT_RELOCATION_MESH_ROOTS
            };
            defaults.iter().map(|s| (*s).to_string()).collect()
        } else {
            config.base_asset_relocation_mesh_roots.clone()
        };
        match (&relocation_source_dir, target_assets.as_deref()) {
            (Some(fo76), Some(store)) => {
                crate::relocation::build_relocation_member_set_with_target_store(
                    &roots, fo76, store, &swapped_models,
                )
            }
            (Some(fo76), None) => match &config.target_extracted_dir {
                Some(fo4) => crate::relocation::build_relocation_member_set(
                    &roots, fo76, fo4, &swapped_models,
                ),
                None => crate::relocation::RelocationBuildResult {
                    members: std::collections::HashSet::new(),
                    warnings: vec![
                        "relocation: target asset catalog/overlay unset — collision detection disabled"
                            .to_string(),
                    ],
                    ..Default::default()
                },
            },
            _ => crate::relocation::RelocationBuildResult {
                members: std::collections::HashSet::new(),
                warnings: vec![
                    "relocation: source extracted dir unset — collision detection disabled"
                        .to_string(),
                ],
                ..Default::default()
            },
        }
    } else {
        crate::relocation::RelocationBuildResult::default()
    };
    log_step("decal_scan_and_relocation_member_set");

    let mesh_closure_members = relocation.members.clone();
    if params.source == Game::Fo76
        && params.target == Game::Fo4
        && let Some(source_dir) = relocation_source_dir.as_deref()
    {
        let warnings = if let Some(store) = target_assets.as_deref() {
            crate::relocation::extend_with_changed_decal_assets_from_target_store(
                &mut relocation.members,
                &decal_materials,
                source_dir,
                store,
            )
        } else if let Some(target_dir) = config.target_extracted_dir.as_deref() {
            crate::relocation::extend_with_changed_decal_assets(
                &mut relocation.members,
                &decal_materials,
                source_dir,
                target_dir,
            )
        } else {
            Vec::new()
        };
        relocation.warnings.extend(warnings);

        match collect_fo76_imagespace_lut_members(params.source_handle_id) {
            Ok(luts) => {
                let warnings = if let Some(store) = target_assets.as_deref() {
                    crate::relocation::extend_with_changed_textures_from_target_store(
                        &mut relocation.members,
                        &luts,
                        source_dir,
                        store,
                    )
                } else if let Some(target_dir) = config.target_extracted_dir.as_deref() {
                    crate::relocation::extend_with_changed_textures(
                        &mut relocation.members,
                        &luts,
                        source_dir,
                        target_dir,
                    )
                } else {
                    Vec::new()
                };
                relocation.warnings.extend(warnings);
            }
            Err(error) => relocation
                .warnings
                .push(format!("relocation: IMGS LUT scan failed: {error}")),
        }
    }
    // Legacy Fallout textures all ship under their game root (`textures/fnv|fo3/...`), so only Skyrim relocates.
    if params.source == Game::SkyrimSe
        && params.target == Game::Fo4
        && let Some(source_dir) = relocation_source_dir.as_deref()
    {
        let textures = crate::relocation::source_textures(source_dir);
        let mut source_dirs = vec![source_dir];
        source_dirs.extend(config.additional_source_asset_roots.iter().map(std::path::PathBuf::as_path));
        let warnings = crate::relocation::extend_with_changed_legacy_textures(
            &mut relocation.members,
            &textures,
            &source_dirs,
            target_assets.as_deref(),
            config.target_extracted_dir.as_deref(),
        );
        relocation.warnings.extend(warnings);
    }
    if let Some(warning) = decal_material_scan_warning {
        relocation.warnings.push(warning);
    }
    if let Some(warning) = swapped_model_scan_warning {
        relocation.warnings.push(warning);
    }
    if params.source == Game::Fo76
        && params.target == Game::Fo4
        && let Some(source_dir) = relocation_source_dir.as_deref()
    {
        crate::relocation::drop_target_only_textures(&mut relocation.members, source_dir, |member| match target_assets.as_deref() {
            Some(store) => store.has_asset(member),
            None => config.target_extracted_dir.as_deref().is_some_and(|dir| {
                source_vfs::is_file(&dir.join(member.replace('/', std::path::MAIN_SEPARATOR_STR)))
            }),
        });
    }
    log_step("relocation_decals_and_luts");
    // Records name the scans' members at the FO76 path, FO4's own records and meshes at FO4's.
    let dual_members: std::collections::HashSet<String> =
        relocation.members.difference(&mesh_closure_members).cloned().collect();
    drop(mesh_closure_members);

    let native_overwrite_paths = match relocation_source_dir.as_deref() {
        Some(source_dir)
            if config.native_assets
                && config.replace_fo4_materials
                && params.source == Game::Fo76
                && params.target == Game::Fo4 =>
        {
            let target_has = |path: &str| match target_assets.as_deref() {
                Some(store) => store.has_asset(path),
                None => config.target_extracted_dir.as_deref().is_some_and(|dir| {
                    source_vfs::is_file(&dir.join(path.replace('/', std::path::MAIN_SEPARATOR_STR)))
                }),
            };
            let target_nif_refs = |path: &str| {
                if let Some(store) = target_assets.as_deref() {
                    if !store.has_asset(path) {
                        return None;
                    }
                    let (materials, textures) = store
                        .dependencies_for(path)
                        .iter()
                        .cloned()
                        .partition(|dependency| dependency.starts_with("materials/"));
                    return Some(nif_core_native::model::ReferencedAssetPaths {
                        materials,
                        textures: textures
                            .into_iter()
                            .filter(|dependency: &String| dependency.starts_with("textures/"))
                            .collect(),
                    });
                }
                let dir = config.target_extracted_dir.as_deref()?;
                relocation
                    .nif_dependencies
                    .get(&dir.join(path.replace('/', std::path::MAIN_SEPARATOR_STR)))
            };
            let prefixes = base_overwrite_prefixes(&config, params.source, params.target);
            let build = || {
                crate::relocation::build_native_overwrite_set(
                    source_dir,
                    &relocation.members,
                    &dual_members,
                    &target_has,
                    &target_nif_refs,
                    &prefixes,
                )
            };
            match target_assets.as_deref() {
                Some(store) => {
                    let mut members: Vec<&String> = relocation.members.iter().collect();
                    members.sort();
                    let target_dir = config.target_extracted_dir.as_deref().map(|dir| dir.display().to_string());
                    let mut key = vec![source_dir.display().to_string(), target_dir.unwrap_or_default()];
                    key.push(prefixes.join("|"));
                    key.extend(members.into_iter().cloned());
                    let mut dual: Vec<String> = dual_members.iter().map(|m| format!("dual:{m}")).collect();
                    dual.sort();
                    key.extend(dual);
                    store.native_overwrite_set(key, build)
                }
                None => build(),
            }
        }
        _ => std::collections::HashSet::new(),
    };
    log_step("native_overwrite_set");

    let target_master_record_contexts = params
        .master_handle_ids
        .iter()
        .filter_map(|handle_id| {
            plugin_context_for_handle(*handle_id)
                .ok()
                .map(|(plugin_name, _)| TargetMasterRecordContext {
                    handle_id: *handle_id,
                    plugin_name,
                })
        })
        .collect();

    let run = ConversionRun {
        source: params.source,
        target: params.target,
        source_handle_id: params.source_handle_id,
        target_handle_id: params.target_handle_id,
        master_handle_ids: params.master_handle_ids,
        target_master_record_contexts,
        interner: StringInterner::new(),
        schema_source,
        schema_target,
        skip_record_sigs,
        config,
        mapper_state: None,
        race_looks: Default::default(),
        released_converter_ids: None,
        script_reference_state: None,
        generated_object_id_reservations: FxHashSet::default(),
        oblivion_known_topics: HashMap::new(),
        oblivion_runtime_packages: Default::default(),
        fnv_condition_state: Default::default(),
        decisions: Vec::new(),
        warnings: Vec::new(),
        deferred: Vec::new(),
        legacy: Default::default(),
        progress_callback: None,
        event_tx,
        event_rx,
        cancel,
        dependency_graph: None,
        full_plugin_state: FullPluginRunState::default(),
        terrain_texture_jobs: Vec::new(),
        terrain_shared: Default::default(),
        world_state: Default::default(),
        world_plugin_indexes: Default::default(),
        relocation_members: relocation.members,
        relocation_mesh_only_members: relocation.mesh_only_members,
        native_overwrite_paths,
        nif_dependencies: relocation.nif_dependencies,
        _relocation_preparation: relocation.preparation,
        output_nif_dependencies: Arc::default(),
        relocation_warnings: relocation.warnings,
        relocation_source_plugin: None,
        target_assets,
        source_asset_inventory: None,
        output_sink: None,
        asset_jobs: None,
        owned_handles: None,
        default_target_path: None,
        target_mode,
        starfield_sidecar_sndrs: Default::default(),
    };

    Ok(OwnedRun {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        events: run.event_rx.clone(),
        event_tx: run.event_tx.clone(),
        cancel: Arc::clone(&run.cancel),
        run: Arc::new(Mutex::new(run)),
    })
}

pub(crate) fn create_owned_run(
    source: Game,
    target: Game,
    config: RunConfig,
    handles: OwnedRunHandles,
    default_target_path: PathBuf,
    target_mode: TargetMode,
) -> Result<OwnedRun, RunError> {
    let params = RunParams {
        source,
        target,
        source_handle_id: handles.source.as_ref().map_or(0, OwnedPluginHandle::id),
        target_handle_id: handles.target.id(),
        master_handle_ids: handles.masters.iter().map(OwnedPluginHandle::id).collect(),
        config,
    };
    let owned = create_run_in_mode(params, target_mode)?;
    owned.with(|run| {
        run.owned_handles = Some(handles);
        run.default_target_path = Some(default_target_path);
        Ok::<_, RunError>(())
    })?;
    Ok(owned)
}

impl ConversionRun {
    pub fn tap_handles(&self) -> regen_taps::TapHandles<'_> {
        regen_taps::TapHandles {
            target: self.target_handle_id,
            source: Some(self.source_handle_id).filter(|id| *id != 0),
            masters: &self.master_handle_ids,
            mod_path: self.config.mod_path.as_deref(),
            source_game: self.source.as_str(),
            target_game: self.target.as_str(),
        }
    }

    /// A `record:` stage tap with the mapper sidecars (`mapper/run.json`, `mapper.tsv`) a world-stage replay restores from.
    pub fn tap_record_stage(&self, label: &str, when: regen_taps::When) {
        self.tap_stage("record", label, when, None);
    }

    /// A `kind:label` stage tap with the mapper sidecars. `after_of` names the stage whose `after` tap this `before` tap equals.
    pub(crate) fn tap_stage(&self, kind: &str, label: &str, when: regen_taps::When, after_of: Option<&str>) {
        let Some(state) = self.mapper_state.as_ref() else {
            return regen_taps::tap(kind, label, when, after_of, &self.tap_handles());
        };
        crate::mapper_sidecar::tap_run_sidecar(state, &self.interner);
        let mapper = |dir: &std::path::Path| {
            if !self.world_state.is_empty() {
                self.world_state.write(dir)?;
            }
            state.to_table(&self.interner).write(dir)
        };
        regen_taps::tap_with(kind, label, when, after_of, &self.tap_handles(), Some(&mapper));
    }

    pub fn set_projected_worlds(&mut self, worlds: Vec<conv_core::world_state::ProjectedWorld>) {
        self.world_state.projected_worlds = worlds;
    }

    /// Share file-backed source and master indexes until the caller drops the returned owner.
    #[must_use]
    pub fn share_world_plugin_indexes(&mut self) -> Arc<WorldPluginIndexes> {
        let indexes = Arc::new(WorldPluginIndexes::new(self.source_handle_id, &self.master_handle_ids));
        self.world_plugin_indexes = Arc::downgrade(&indexes);
        indexes
    }

    /// Runs a world stage's rule set on the live handles. The report is empty when the rule set does not apply to the pair.
    pub fn run_world_rules(&mut self, factory: conv_core::engine::RuleFactory) -> Result<FixupReport, FixupError> {
        let mut inputs = crate::rules_bridge::RuleInputs::with_world_indexes(self.world_plugin_indexes.upgrade());
        self.run_world_rules_with(factory, &mut inputs)
    }

    pub(crate) fn run_world_rules_with(&mut self, factory: conv_core::engine::RuleFactory, inputs: &mut crate::rules_bridge::RuleInputs) -> Result<FixupReport, FixupError> {
        let dropped_output_object_ids = self.legacy.fnv_skipped_targets.iter().map(|key| key.local).collect::<Vec<_>>();
        let output_plugin_name = self.config.output_plugin_name.clone();
        let mapper = self
            .mapper_state
            .get_or_insert_with(|| MapperState::new([], MapperOptions { output_plugin_name, ..MapperOptions::default() }));
        let handles = crate::rules_bridge::RuleHandles {
            target: self.target_handle_id,
            source: Some(self.source_handle_id).filter(|id| *id != 0),
            masters: &self.master_handle_ids,
            source_game: self.source.as_str(),
            target_game: self.target.as_str(),
            source_extracted_dir: self.config.source_extracted_dir.as_deref(),
            target_extracted_dir: self.config.target_extracted_dir.as_deref(),
            mod_path: self.config.mod_path.as_deref(),
            whole_plugin: self.config.is_whole_plugin,
            root_sig: self.config.root_sig.map(|s| s.0),
            defer_placed_child_ref_class: self.config.defer_placed_child_ref_class,
            nif_assets: self.config.asset_phases.nifs,
            frame_power_armor: self.config.frame_power_armor,
            unresolved_source_refs: &[],
            dropped_output_object_ids: &dropped_output_object_ids,
            target_assets: self.target_assets.clone(),
            converted_masters: self.config.converted_master_inputs(),
        };
        let started = std::time::Instant::now();
        let Some(report) = crate::rules_bridge::run_rule_set_with(factory, inputs, &handles, mapper, &self.interner, &mut self.world_state)
            .map_err(|e| FixupError::HandleError(format!("{}: {e}", factory.name)))?
        else {
            return Ok(FixupReport::empty());
        };
        let total = rules_total(&report, started.elapsed().as_millis() as u64, &self.interner);
        self.warnings.extend(total.warnings.iter().copied());
        Ok(total)
    }

    /// The story manager stage's route seed. Empty until that stage ran (FO76 to FO4 only).
    pub fn story_manager_route_seed(&self) -> crate::phase::story_manager::StoryManagerRouteSeedReport {
        self.world_state.story_manager_routes.clone().unwrap_or_else(|| {
            crate::phase::story_manager::StoryManagerRouteSeedReport::empty(self.source.as_str(), self.target.as_str())
        })
    }

    /// The target masters' read handles as (plugin name, handle id).
    pub(crate) fn target_master_handles(&self) -> impl Iterator<Item = (&str, u64)> {
        self.target_master_record_contexts
            .iter()
            .map(|context| (context.plugin_name.as_str(), context.handle_id))
    }

    pub(crate) fn read_target_record_if_available(
        &self,
        form_key: FormKey,
    ) -> Result<Option<Record>, RunError> {
        read_target_record_if_available(
            &self.interner,
            &self.config.output_plugin_name,
            self.target_handle_id,
            &self.target_master_record_contexts,
            &self.schema_target,
            form_key,
        )
    }

    pub(crate) fn legacy_run(&mut self) -> crate::legacy_pair::LegacyRun<'_> {
        crate::legacy_pair::LegacyRun {
            source: self.source,
            target: self.target,
            source_handle_id: self.source_handle_id,
            target_handle_id: self.target_handle_id,
            master_handle_ids: &self.master_handle_ids,
            target_master_record_contexts: &self.target_master_record_contexts,
            interner: &mut self.interner,
            schema_source: &self.schema_source,
            schema_target: &self.schema_target,
            config: &self.config,
            mapper_state: &mut self.mapper_state,
            output_sink: self.output_sink.as_deref(),
            legacy: &mut self.legacy,
        }
    }


    pub(crate) fn creature_ancillary_npc_reservations(&self) -> &[CreatureAncillaryNpcReservation] {
        &self.legacy.creature_ancillary_npc_reservations
    }




    pub(crate) fn skyrim_creature_record_reservations(&self) -> &[SkyrimCreatureRecordReservation] {
        &self.legacy.skyrim_creature_record_reservations
    }

    pub(crate) fn reserve_skyrim_creature_ancillary_records(
        &mut self,
        requests: Vec<SkyrimCreatureAncillaryReservationRequest>,
    ) -> Result<(), RunError> {
        if self.source != Game::SkyrimSe || self.target != Game::Fo4 {
            return Err(RunError::InvalidConfig(
                "Skyrim creature ancillary reservations require Skyrim SE -> FO4".to_string(),
            ));
        }
        if self.legacy.skyrim_creature_ancillary_reservations_installed {
            return Err(RunError::InvalidConfig(
                "Skyrim creature ancillary reservations are already installed".to_string(),
            ));
        }
        let state = self.mapper_state.as_mut().ok_or_else(|| {
            RunError::InvalidConfig(
                "mapper state must be initialized before Skyrim creature ancillary reservations"
                    .to_string(),
            )
        })?;
        self.legacy.skyrim_creature_ancillary_reservations =
            allocate_skyrim_creature_ancillary_reservations(
                state,
                &self.interner,
                &self.legacy.skyrim_creature_record_reservations,
                requests,
            )
            .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        self.legacy.skyrim_creature_ancillary_reservations_installed = true;
        Ok(())
    }

    pub(crate) fn skyrim_creature_ancillary_reservations(
        &self,
    ) -> &[SkyrimCreatureAncillaryReservationReceipt] {
        &self.legacy.skyrim_creature_ancillary_reservations
    }

    pub(crate) fn reserve_creature_actor_action_records(
        &mut self,
        requests: Vec<CreatureActorActionReservationRequest>,
    ) -> Result<(), RunError> {
        if !matches!(
            (self.source, self.target),
            (Game::SkyrimSe | Game::Fnv | Game::Fo3 | Game::Oblivion, Game::Fo4)
        ) {
            return Err(RunError::InvalidConfig(format!(
                "creature Actor Action reservations are unsupported for {} -> {}",
                self.source.as_str(),
                self.target.as_str()
            )));
        }
        if self.legacy.creature_actor_action_reservations_installed {
            return Err(RunError::InvalidConfig(
                "creature Actor Action reservations are already installed".to_string(),
            ));
        }
        let state = self.mapper_state.as_mut().ok_or_else(|| {
            RunError::InvalidConfig(
                "mapper state must be initialized before creature Actor Action reservations"
                    .to_string(),
            )
        })?;
        self.legacy.creature_actor_action_reservations =
            allocate_creature_actor_action_reservations(state, &self.interner, requests)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        self.legacy.creature_actor_action_reservations_installed = true;
        Ok(())
    }

    pub(crate) fn creature_actor_action_reservations(
        &self,
    ) -> &[CreatureActorActionReservationReceipt] {
        &self.legacy.creature_actor_action_reservations
    }


    pub(crate) fn store_creature_dependency_plan(
        &mut self,
        admissions: Vec<CreatureDependencyAdmission>,
        plan: CreaturePlanInput,
    ) -> Result<(), RunError> {
        if self.legacy.creature_dependency_plan_installed {
            return Err(RunError::InvalidConfig(
                "creature dependency plan is already installed".to_string(),
            ));
        }
        self.install_creature_dependency_admissions(admissions)?;
        self.legacy.creature_plan = Some(plan);
        self.legacy.creature_dependency_plan_installed = true;
        Ok(())
    }

    pub(crate) fn install_creature_dependency_admissions(
        &mut self,
        admissions: Vec<CreatureDependencyAdmission>,
    ) -> Result<(), RunError> {
        if !matches!(
            (self.source, self.target),
            (Game::SkyrimSe | Game::Fnv | Game::Fo3 | Game::Oblivion, Game::Fo4)
        ) {
            return Err(RunError::InvalidConfig(format!(
                "creature dependency admissions are unsupported for {} -> {}",
                self.source.as_str(),
                self.target.as_str()
            )));
        }
        let mut installed = FxHashMap::default();
        for mut admission in admissions {
            admission
                .owner_family_ids
                .sort_by_key(|owner| owner.to_ascii_lowercase());
            admission
                .owner_family_ids
                .dedup_by(|left, right| left.eq_ignore_ascii_case(right));
            if admission.owner_family_ids.is_empty() {
                return Err(RunError::InvalidConfig(format!(
                    "creature dependency {} {:06X} has no owning family",
                    admission.source_signature.as_str(),
                    admission.source_form_key.local
                )));
            }
            let source_form_key = admission.source_form_key;
            if installed.insert(source_form_key, admission).is_some() {
                return Err(RunError::InvalidConfig(format!(
                    "duplicate creature dependency admission {:06X}",
                    source_form_key.local
                )));
            }
        }
        self.legacy.creature_dependency_admissions = installed;
        self.legacy.creature_dependency_terminals.clear();
        Ok(())
    }

    pub(crate) fn is_admitted_creature_dependency(
        &self,
        form_key: FormKey,
        signature: SigCode,
    ) -> bool {
        self.legacy.creature_dependency_admissions
            .get(&form_key)
            .is_some_and(|admission| admission.source_signature == signature)
    }


    pub(crate) fn creature_dependency_failure(
        &self,
        form_key: FormKey,
        signature: SigCode,
        disposition: &str,
    ) -> RunError {
        let owners = self
            .legacy.creature_dependency_admissions
            .get(&form_key)
            .map(|admission| admission.owner_family_ids.join(","))
            .unwrap_or_else(|| "unknown".to_string());
        RunError::InvalidConfig(format!(
            "creature_dependency_terminal:{}:{:06X}:{}:owners={owners}",
            signature.as_str(),
            form_key.local,
            disposition
        ))
    }

    pub(crate) fn record_creature_dependency_terminal(&mut self, form_key: FormKey) {
        if self.legacy.creature_dependency_admissions.contains_key(&form_key) {
            self.legacy.creature_dependency_terminals.insert(form_key);
        }
    }

    pub(crate) fn is_deferred_creature_script_dependency(&self, form_key: FormKey, signature: SigCode) -> bool {
        matches!(self.source, Game::Fnv | Game::Fo3 | Game::Oblivion) && self.target == Game::Fo4
            && self.is_admitted_creature_dependency(form_key, signature)
            && (signature.as_str() == "SCPT" || (signature.as_str() == "QUST"
                && matches!(form_key.local, 0x0FED44 | 0x1083DE)
                && self.interner.resolve(form_key.plugin).is_some_and(|plugin| plugin.eq_ignore_ascii_case("FalloutNV.esm"))))
    }

    pub(crate) fn validate_creature_dependency_publication(&self) -> Result<(), RunError> {
        for admission in self.legacy.creature_dependency_admissions.values() {
            if !self.legacy.creature_dependency_terminals.contains(&admission.source_form_key) {
                return Err(self.creature_dependency_failure(admission.source_form_key, admission.source_signature, "missing_publication_evidence"));
            }
        }
        Ok(())
    }

    pub(crate) fn write_fnv_creature_script_publication(&self, mod_path: &std::path::Path, receipt_path: &std::path::Path) -> Result<(), RunError> {
        let scripts = self.legacy.fnv_pending_vmad_scripts.iter().filter(|script| {
            parse_legacy_form_key_text(&script.source_form_key, &self.interner).is_ok_and(|source|
                self.is_admitted_creature_dependency(source, SigCode::from_str("SCPT").unwrap())
                    && !self.legacy.fnv_skipped_creature_scripts.contains(&source))
        }).collect::<Vec<_>>();
        crate::fnv_legacy_scripting::creature_publication::write(mod_path, receipt_path, &scripts, &self.legacy.fnv_quest_runtime_compiler_evidence)
            .map_err(|error| RunError::InvalidConfig(error.to_string()))
    }



    pub fn source_handle(&self) -> Option<u64> {
        (self.source_handle_id != 0).then_some(self.source_handle_id)
    }

    pub fn require_source_handle(&self) -> Result<u64, RunError> {
        self.source_handle().ok_or_else(|| {
            RunError::InvalidConfig("this phase requires a source plugin".to_string())
        })
    }

    pub fn release_source_handle(&mut self) -> bool {
        let released = self
            .owned_handles
            .as_mut()
            .and_then(|handles| handles.source.as_mut())
            .is_some_and(OwnedPluginHandle::release);
        if released {
            self.source_handle_id = 0;
            if let Some(handles) = self.owned_handles.as_mut() {
                handles.source = None;
            }
        }
        released
    }

    /// Moves the target plugin out of the run (`FinalPlugin`); the run must not touch its target afterwards.
    pub(crate) fn take_target(&mut self) -> Option<OwnedPluginHandle> {
        let id = self.owned_handles.as_mut()?.target.id.take()?;
        Some(OwnedPluginHandle { id: Some(id) })
    }

    pub fn release_master_handles(&mut self) -> usize {
        let Some(handles) = self.owned_handles.as_mut() else {
            return 0;
        };
        let mut released = 0;
        for master in handles.masters.iter_mut().rev() {
            released += usize::from(master.release());
        }
        handles.masters.clear();
        self.master_handle_ids.clear();
        self.target_master_record_contexts.clear();
        released
    }

    #[cfg(test)]
    pub(crate) fn read_explicit_target_master_record(
        &self,
        form_key_text: &str,
    ) -> Result<Record, FnvScriptingError> {
        let form_key = FormKey::parse(form_key_text, &self.interner).map_err(|error| {
            FnvScriptingError::Setup(format!(
                "invalid explicit target donor {form_key_text}: {error}"
            ))
        })?;
        let plugin = self.interner.resolve(form_key.plugin).ok_or_else(|| {
            FnvScriptingError::Setup(format!(
                "explicit target donor plugin is unresolved: {form_key_text}"
            ))
        })?;
        let context = self
            .target_master_record_contexts
            .iter()
            .find(|context| context.plugin_name.eq_ignore_ascii_case(plugin))
            .ok_or_else(|| {
                FnvScriptingError::Setup(format!(
                    "explicit target donor master is not loaded: {plugin}"
                ))
            })?;
        read_record_relayout_by_form_key(
            context.handle_id,
            &form_key,
            &self.schema_target,
            &self.interner,
            None,
        )
        .map_err(|error| {
            FnvScriptingError::Setup(format!(
                "read explicit target donor {form_key_text}: {error}"
            ))
        })
    }

    /// Emits a status line through the progress callback, if set. The event channel is starved while `translate_all` holds the
    /// run lock, so this is how silent setup shows. Callback errors are ignored.
    fn emit_status(&self, message: &str) {
        let Some(cb) = self.progress_callback.as_ref() else {
            return;
        };
        cb(ProgressEvent::Status(message));
    }

    #[cfg(test)]
    pub(crate) fn preallocate_legacy_form_key_intents(
        &mut self,
        intents: impl IntoIterator<Item = LegacyFormKeyAllocationIntent>,
    ) -> LegacyFormKeyPreallocationCoverage {
        let mut coverage = LegacyFormKeyPreallocationCoverage::default();
        let state = self
            .mapper_state
            .as_mut()
            .expect("mapper_state initialized before legacy preallocation");
        let mut mapper = FormKeyMapper::from_state(state, &self.interner);
        for intent in intents {
            coverage.eligible += 1;
            let normalized_eid = normalized_eid_opt(intent.editor_id, mapper.interner);
            mapper.allocate_or_resolve(intent.source_fk, normalized_eid, intent.target_sig);
            if mapper.lookup(intent.source_fk).is_some() {
                coverage.mapped += 1;
            } else {
                coverage.missing += 1;
            }
        }
        coverage
    }

    /// The gate audits the base game's whole package corpus by count; a mod has its own packages, and one the
    /// classifier rejects still lowers on the translator's fallback.
    pub(crate) fn legacy_pack_gate_active(&self) -> bool {
        self.config.is_whole_plugin
            && !self.config.user_mod
            && matches!(self.source, Game::Fnv | Game::Fo3)
            && self.target == Game::Fo4
    }








    pub(crate) fn skyrim_minimal_quest_candidate_manifest_json(
        &mut self,
    ) -> Result<String, RunError> {
        if self.source != Game::SkyrimSe || self.target != Game::Fo4 {
            return Ok("[]".to_string());
        }
        let signature = SigCode::from_str("QUST")
            .map_err(|error| RunError::InvalidConfig(format!("QUST signature: {error}")))?;
        let form_keys =
            iter_form_keys_of_sig(self.source_handle_id, signature, &mut self.interner)?;
        let mut rows = Vec::new();
        for form_key in form_keys {
            let Ok(record) = read_record_relayout_by_form_key(
                self.source_handle_id,
                &form_key,
                &self.schema_source,
                &self.interner,
                None,
            ) else {
                continue;
            };
            if let Ok(row) = crate::skyrimse_fo4_runtime::planner::minimal_quest_candidate_manifest(
                &record,
                &self.interner,
            ) {
                rows.push(row);
            }
        }
        rows.sort_by(|left, right| left.component_id.cmp(&right.component_id));
        serde_json::to_string(&rows)
            .map_err(|error| RunError::InvalidConfig(format!("Skyrim quest manifest: {error}")))
    }

    pub(crate) fn install_skyrim_minimal_quest_actions(
        &mut self,
        class_prefix: &str,
        requests: Vec<crate::skyrimse_fo4_runtime::planner::SkyrimMinimalQuestActionRequest>,
    ) -> Result<(), RunError> {
        if self.source != Game::SkyrimSe || self.target != Game::Fo4 {
            return Err(RunError::InvalidConfig(
                "Skyrim minimal quest actions require SkyrimSE -> FO4".to_string(),
            ));
        }
        if self.legacy.skyrim_runtime_capability_plan.is_some() {
            return Err(RunError::InvalidConfig(
                "Skyrim minimal quest actions must be installed before translate_v2".to_string(),
            ));
        }
        if class_prefix.is_empty()
            || !class_prefix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(RunError::InvalidConfig(
                "Skyrim minimal quest class prefix is invalid".to_string(),
            ));
        }
        let mut installed = HashMap::new();
        for request in requests {
            if request.component_id.trim().is_empty() || request.actions.is_empty() {
                return Err(RunError::InvalidConfig(
                    "Skyrim minimal quest action request is incomplete".to_string(),
                ));
            }
            if installed
                .insert(request.component_id.clone(), request.actions)
                .is_some()
            {
                return Err(RunError::InvalidConfig(format!(
                    "duplicate Skyrim minimal quest action request {}",
                    request.component_id
                )));
            }
        }
        self.legacy.skyrim_minimal_quest_action_requests = installed;
        self.legacy.skyrim_minimal_quest_class_prefix = Some(class_prefix.to_string());
        Ok(())
    }

    #[cfg(test)]
    fn skyrim_pack_donor_evidence(
        &self,
        source: &Record,
    ) -> Result<
        (
            crate::skyrimse_fo4_runtime::package::SkyrimPackProcedureEvidence,
            crate::skyrimse_fo4_runtime::package::SkyrimPackTemplateMaterializationEvidence,
            FormKey,
        ),
        RunError,
    > {
        use crate::skyrimse_fo4_runtime::package::{
            SkyrimPackBlueprintKind, SkyrimPackFo4TemplateBlueprint, SkyrimPackProcedureEvidence,
            SkyrimPackProcedureFamily, SkyrimPackTemplateMaterializationEvidence,
        };

        let family = skyrim_pack_family(source).map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        let (target_template_text, blueprint) = match family {
            SkyrimPackProcedureFamily::Travel => (
                "002CB0@Fallout4.esm",
                SkyrimPackFo4TemplateBlueprint::TravelV1,
            ),
            SkyrimPackProcedureFamily::Patrol => (
                "002CE0@Fallout4.esm",
                SkyrimPackFo4TemplateBlueprint::PatrolV2,
            ),
        };
        let donor = self
            .read_explicit_target_master_record(target_template_text)
            .map_err(|error| {
                RunError::InvalidConfig(format!(
                    "Skyrim PACK canonical donor {target_template_text} is unavailable: {error}"
                ))
            })?;
        if donor.sig.as_str() != "PACK"
            || !donor
                .form_key
                .format(&self.interner)
                .eq_ignore_ascii_case(target_template_text)
            || donor.fields.is_empty()
            || !donor.warnings.is_empty()
        {
            return Err(RunError::InvalidConfig(format!(
                "Skyrim PACK canonical donor {target_template_text} failed structural validation"
            )));
        }
        let source_template =
            skyrim_pack_source_template(source, &self.interner).map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        let source_digest =
            skyrim_pack_record_blake3(source, &self.interner).map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        let target_digest =
            skyrim_pack_record_blake3(&donor, &self.interner).map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        let evidence_id = format!(
            "skyrim-pack-blueprint:{}:{}:{}",
            source.form_key.format(&self.interner),
            &source_digest[..16],
            &target_digest[..16]
        );
        let procedure = SkyrimPackProcedureEvidence {
            family,
            source_template: source_template.format(&self.interner),
            target_template: donor.form_key.format(&self.interner),
            kind: SkyrimPackBlueprintKind::ExactSemanticBlueprint,
            evidence_id: evidence_id.clone(),
            source_blueprint_blake3: source_digest,
            target_blueprint_blake3: target_digest.clone(),
        };
        let materialization = SkyrimPackTemplateMaterializationEvidence {
            family,
            blueprint,
            evidence_id: format!("{evidence_id}:materialization"),
            target_template: donor.form_key.format(&self.interner),
            target_blueprint_blake3: target_digest,
        };
        Ok((procedure, materialization, donor.form_key))
    }

    #[cfg(test)]
    fn validate_skyrim_story_manager_target_event_root(
        &self,
        event: crate::skyrimse_fo4_runtime::story_manager::SkyrimFo4StoryEvent,
        target: FormKey,
    ) -> Result<(), RunError> {
        let (expected_local, expected_editor_id) = event
            .canonical_fo4_root()
            .ok_or_else(|| RunError::InvalidConfig(event.unsupported_reason()))?;
        let plugin = self.interner.resolve(target.plugin).unwrap_or_default();
        if target.local != expected_local || !plugin.eq_ignore_ascii_case("Fallout4.esm") {
            return Err(RunError::InvalidConfig(format!(
                "Skyrim Story Manager event {} is not mapped to its canonical FO4 SMEN root",
                event.name()
            )));
        }
        let record = self.read_target_record_if_available(target)?.ok_or_else(|| {
            RunError::InvalidConfig(format!(
                "Skyrim Story Manager canonical target {}@Fallout4.esm is absent from the loaded target master",
                format_args!("{expected_local:06X}")
            ))
        })?;
        let editor_id = record
            .eid
            .and_then(|value| self.interner.resolve(value))
            .unwrap_or_default();
        let event_codes = record
            .fields
            .iter()
            .filter(|field| field.sig.as_str() == "ENAM")
            .filter_map(|field| match &field.value {
                FieldValue::Uint(value) => u32::try_from(*value).ok(),
                FieldValue::Int(value) => u32::try_from(*value).ok(),
                FieldValue::Bytes(bytes) if bytes.len() == 4 => {
                    Some(u32::from_le_bytes(bytes[..4].try_into().ok()?))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        if record.sig.as_str() != "SMEN"
            || !editor_id.eq_ignore_ascii_case(expected_editor_id)
            || event_codes.as_slice() != [event.code()]
        {
            return Err(RunError::InvalidConfig(format!(
                "Skyrim Story Manager canonical target {expected_local:06X}@Fallout4.esm does not match SMEN/{}/{}",
                event.name(),
                expected_editor_id
            )));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn plan_skyrim_runtime_records(
        &mut self,
        records: Vec<Record>,
    ) -> Result<(), RunError> {
        if self.source != Game::SkyrimSe || self.target != Game::Fo4 {
            return Ok(());
        }
        if self.legacy.skyrim_runtime_capability_plan.is_some() {
            return Err(RunError::InvalidConfig(
                "Skyrim runtime components were already planned for this run".to_string(),
            ));
        }
        let mut by_local = HashMap::with_capacity(records.len());
        for record in &records {
            if by_local.insert(record.form_key.local, record).is_some() {
                return Err(RunError::InvalidConfig(format!(
                    "Skyrim runtime component preflight has duplicate local FormID {:06X}",
                    record.form_key.local
                )));
            }
        }
        let mut topology = Vec::new();
        if records.iter().any(|record| record.sig.as_str() == "INFO") {
            let options = &self.mapper_state.as_ref().ok_or_else(|| {
                RunError::InvalidConfig("Skyrim runtime INFO parent topology requires mapper state".into())
            })?.options;
            let info_parents = crate::fnv_legacy_scripting::from_run::source_info_parents(self.source_handle_id, options, &self.interner)
                .map_err(|error| RunError::InvalidConfig(format!("build Skyrim runtime INFO parent topology: {error}")))?;
            let by_key = records.iter().map(|record| (record.form_key, record)).collect::<HashMap<_, _>>();
            for (info_key, dial_key) in info_parents {
                let (Some(info), Some(dial)) = (by_key.get(&info_key), by_key.get(&dial_key)) else {
                    continue;
                };
                if info.sig.as_str() == "INFO" && dial.sig.as_str() == "DIAL" {
                    topology.push(crate::skyrimse_fo4_runtime::planner::SourceTopologyEdge {
                        parent: dial.form_key,
                        child: info.form_key,
                        kind: crate::skyrimse_fo4_runtime::receipt::RuntimeTopologyKind::TopicChild,
                    });
                }
            }
        }
        if records.iter().any(|record| record.sig.as_str() == "ACHR") {
            let cell_sig = SigCode::from_str("CELL")
                .map_err(|error| RunError::InvalidConfig(format!("CELL signature: {error}")))?;
            let cells = iter_form_keys_of_sig(self.source_handle_id, cell_sig, &mut self.interner)?;
            let cell_ids = cells
                .iter()
                .map(|cell| cell.local)
                .collect::<FxHashSet<_>>();
            let cell_by_local = cells
                .into_iter()
                .map(|cell| (cell.local, cell))
                .collect::<HashMap<_, _>>();
            let children = crate::source_read::collect_interior_cell_children(
                self.source_handle_id,
                &cell_ids,
            )?;
            for (cell_local, children) in children {
                let Some(parent) = cell_by_local.get(&cell_local).copied() else {
                    continue;
                };
                for (locals, kind) in [
                    (
                        &children.persistent,
                        crate::skyrimse_fo4_runtime::receipt::RuntimeTopologyKind::PersistentCellChild,
                    ),
                    (
                        &children.temporary,
                        crate::skyrimse_fo4_runtime::receipt::RuntimeTopologyKind::TemporaryCellChild,
                    ),
                ] {
                    for child_local in locals {
                        let Some(child) = by_local.get(child_local) else {
                            continue;
                        };
                        if child.sig.as_str() == "ACHR" {
                            topology.push(
                                crate::skyrimse_fo4_runtime::planner::SourceTopologyEdge {
                                    parent,
                                    child: child.form_key,
                                    kind,
                                },
                            );
                        }
                    }
                }
            }
        }
        let mut capability_plan = crate::skyrimse_fo4_runtime::planner::plan_components(
            records.clone(),
            &topology,
            &self.interner,
        )
        .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        self.legacy.skyrim_minimal_quest_projections.clear();
        self.legacy.skyrim_minimal_alias_projections.clear();
        self.legacy.skyrim_pack_projections.clear();
        self.legacy.skyrim_scene_projections.clear();
        self.legacy.skyrim_dialogue_projections.clear();
        self.legacy.skyrim_story_manager_projections.clear();
        self.legacy.skyrim_quest_runtime_voice_receipt = None;
        self.legacy.skyrim_quest_runtime_asset_copy_receipt = None;
        let class_prefix = self
            .legacy.skyrim_minimal_quest_class_prefix
            .clone()
            .unwrap_or_else(|| "Skyrim".to_string());
        let requests = self.legacy.skyrim_minimal_quest_action_requests.clone();
        let mut admitted_requests = FxHashSet::default();
        for record in records
            .iter()
            .filter(|record| record.sig.as_str() == "QUST")
        {
            let Ok(manifest) =
                crate::skyrimse_fo4_runtime::planner::minimal_quest_candidate_manifest(
                    record,
                    &self.interner,
                )
            else {
                continue;
            };
            let Some(actions) = requests.get(&manifest.component_id).cloned() else {
                continue;
            };
            let component = capability_plan
                .components
                .iter()
                .find(|component| {
                    component
                        .members
                        .iter()
                        .any(|member| member.form_key.eq_ignore_ascii_case(&manifest.source_quest))
                })
                .ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "{} has no Skyrim runtime component",
                        manifest.component_id
                    ))
                })?;
            let component_form_keys = component
                .members
                .iter()
                .map(|member| FormKey::parse(&member.form_key, &self.interner))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let component_records = component_form_keys
                .iter()
                .map(|form_key| {
                    records
                        .iter()
                        .find(|candidate| candidate.form_key == *form_key)
                        .ok_or_else(|| {
                            RunError::InvalidConfig(format!(
                                "{} component member {} is unavailable",
                                manifest.component_id,
                                form_key.format(&self.interner)
                            ))
                        })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let package_records = component_records
                .iter()
                .copied()
                .filter(|member| member.sig.as_str() == "PACK")
                .collect::<Vec<_>>();
            let scene_records = component_records
                .iter()
                .copied()
                .filter(|member| member.sig.as_str() == "SCEN")
                .collect::<Vec<_>>();
            let dialogue_records = component_records
                .iter()
                .copied()
                .filter(|member| matches!(member.sig.as_str(), "DLVW" | "DLBR" | "DIAL" | "INFO"))
                .collect::<Vec<_>>();
            let story_records = component_records
                .iter()
                .copied()
                .filter(|member| matches!(member.sig.as_str(), "SMEN" | "SMBN" | "SMQN"))
                .collect::<Vec<_>>();
            let story_route = if story_records.is_empty() {
                None
            } else {
                let roots = story_records
                    .iter()
                    .copied()
                    .filter(|story| story.sig.as_str() == "SMEN")
                    .collect::<Vec<_>>();
                let [source_root] = roots.as_slice() else {
                    return Err(RunError::InvalidConfig(format!(
                        "{} Story Manager component requires exactly one SMEN",
                        manifest.component_id
                    )));
                };
                let event_codes = source_root
                    .fields
                    .iter()
                    .filter(|field| field.sig.as_str() == "ENAM")
                    .filter_map(|field| match &field.value {
                        FieldValue::Uint(value) => u32::try_from(*value).ok(),
                        FieldValue::Int(value) => u32::try_from(*value).ok(),
                        FieldValue::Bytes(bytes) if bytes.len() == 4 => {
                            Some(u32::from_le_bytes(bytes[..4].try_into().ok()?))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                let [event_code] = event_codes.as_slice() else {
                    return Err(RunError::InvalidConfig(format!(
                        "{} Story Manager SMEN requires exactly one decoded ENAM event identity",
                        manifest.component_id
                    )));
                };
                let event =
                    crate::skyrimse_fo4_runtime::story_manager::SkyrimFo4StoryEvent::from_code(
                        *event_code,
                    )
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                let (target_local, _) = event
                    .canonical_fo4_root()
                    .ok_or_else(|| RunError::InvalidConfig(event.unsupported_reason()))?;
                let target = FormKey {
                    local: target_local,
                    plugin: self.interner.intern("Fallout4.esm"),
                };
                self.validate_skyrim_story_manager_target_event_root(event, target)?;
                Some((source_root.form_key, event, target))
            };
            if component_records.iter().any(|member| {
                !matches!(
                    member.sig.as_str(),
                    "QUST"
                        | "PACK"
                        | "SCEN"
                        | "DLVW"
                        | "DLBR"
                        | "DIAL"
                        | "INFO"
                        | "SMEN"
                        | "SMBN"
                        | "SMQN"
                )
            }) || component_records
                .iter()
                .filter(|member| member.sig.as_str() == "QUST")
                .count()
                != 1
            {
                return Err(RunError::InvalidConfig(format!(
                    "{} owns unsupported quest runtime dependency records",
                    manifest.component_id
                )));
            }
            let mut package_inputs = Vec::with_capacity(package_records.len());
            for package_record in package_records {
                let (procedure_evidence, template_evidence, target_template) =
                    self.skyrim_pack_donor_evidence(package_record)?;
                let classification = crate::skyrimse_fo4_runtime::package::classify_skyrim_pack(
                    package_record,
                    &procedure_evidence,
                    &self.interner,
                )
                .map_err(|reason| {
                    RunError::InvalidConfig(format!(
                        "{} package {} classification rejected: {reason:?}",
                        manifest.component_id,
                        package_record.form_key.format(&self.interner)
                    ))
                })?;
                package_inputs.push((
                    (*package_record).clone(),
                    classification,
                    template_evidence,
                    target_template,
                ));
            }
            let dependencies =
                crate::skyrimse_fo4_runtime::planner::minimal_quest_dependency_form_keys(
                    record,
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let mut allocation_records = vec![record.clone()];
            for dependency in dependencies {
                let dependency_record = read_record_relayout_by_form_key(
                    self.source_handle_id,
                    &dependency,
                    &self.schema_source,
                    &self.interner,
                    None,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} dependency {:06X} cannot be read: {error}",
                        manifest.component_id, dependency.local
                    ))
                })?;
                allocation_records.push(dependency_record);
            }
            let minimal_allocation_keys = allocation_records
                .iter()
                .map(|record| record.form_key)
                .collect::<FxHashSet<_>>();
            allocation_records.extend(
                package_inputs
                    .iter()
                    .map(|(package, _, _, _)| package.clone()),
            );
            allocation_records.extend(scene_records.iter().map(|scene| (*scene).clone()));
            allocation_records.extend(dialogue_records.iter().map(|dialogue| (*dialogue).clone()));
            allocation_records.extend(story_records.iter().map(|story| (*story).clone()));
            let mut allocated = allocation_records
                .iter()
                .map(|record| record.form_key)
                .collect::<FxHashSet<_>>();
            for (_, classification, _, _) in &package_inputs {
                for dependency in &classification.dependencies {
                    if dependency
                        .eq_ignore_ascii_case(&classification.procedure_evidence.source_template)
                        || dependency.eq_ignore_ascii_case(
                            &classification.procedure_evidence.target_template,
                        )
                    {
                        continue;
                    }
                    let dependency = FormKey::parse(dependency, &self.interner)
                        .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                    if !allocated.insert(dependency) {
                        continue;
                    }
                    let dependency_record = read_record_relayout_by_form_key(
                        self.source_handle_id,
                        &dependency,
                        &self.schema_source,
                        &self.interner,
                        None,
                    )
                    .map_err(|error| {
                        RunError::InvalidConfig(format!(
                            "{} package dependency {} cannot be read: {error}",
                            manifest.component_id,
                            dependency.format(&self.interner)
                        ))
                    })?;
                    allocation_records.push(dependency_record);
                }
            }
            let coverage = self.preallocate_legacy_form_key_intents(
                allocation_records
                    .iter()
                    .filter(|record| record.sig.as_str() != "SMEN")
                    .map(|record| LegacyFormKeyAllocationIntent {
                        source_fk: record.form_key,
                        editor_id: record.eid,
                        target_sig: record.sig,
                    }),
            );
            if coverage.mapped != coverage.eligible || coverage.missing != 0 {
                return Err(RunError::InvalidConfig(format!(
                    "{} target FormID preallocation is incomplete",
                    manifest.component_id
                )));
            }
            let mapper = self.mapper_state.as_ref().expect("mapper initialized");
            let target_by_source = allocation_records
                .iter()
                .map(|record| {
                    let target = if record.sig.as_str() == "SMEN" {
                        story_route
                            .filter(|(source, _, _)| *source == record.form_key)
                            .map(|(_, _, target)| target)
                            .expect("Story Manager root was validated before allocation")
                    } else {
                        mapper.source_to_target[&record.form_key]
                    };
                    (record.form_key, (target, record.sig))
                })
                .collect::<HashMap<_, _>>();
            let mut admission = crate::skyrimse_fo4_runtime::planner::admit_minimal_quest(
                record,
                &target_by_source
                    .iter()
                    .filter(|(source, _)| minimal_allocation_keys.contains(source))
                    .map(|(source, target)| (*source, *target))
                    .collect::<HashMap<_, _>>(),
                &class_prefix,
                actions.clone(),
                &self.interner,
            )
            .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let minimal_projection_plan = admission.plan.clone();
            let component_owned_sources = component_records
                .iter()
                .filter(|member| member.sig.as_str() != "QUST")
                .map(|member| member.form_key)
                .collect::<FxHashSet<_>>();
            for allocation in &allocation_records {
                if minimal_allocation_keys.contains(&allocation.form_key) {
                    continue;
                }
                let target = target_by_source[&allocation.form_key].0;
                let source_key = conv_quest_runtime::QuestRecordKey::new(
                    allocation.sig.as_str(),
                    allocation.form_key.format(&self.interner),
                );
                let target_key = conv_quest_runtime::QuestRecordKey::new(
                    allocation.sig.as_str(),
                    target.format(&self.interner),
                );
                admission
                    .plan
                    .mappings
                    .push(conv_quest_runtime::SourceTargetFormMapping {
                        source: source_key.clone(),
                        target: target_key.clone(),
                    });
                if component_owned_sources.contains(&allocation.form_key) {
                    admission.plan.owned_records.push(source_key.clone());
                    let placements = match allocation.sig.as_str() {
                        "SCEN" => Some((
                            crate::skyrimse_fo4_runtime::scene::scene_placement(
                                &source_key,
                                &admission.plan.root_quest,
                            ),
                            crate::skyrimse_fo4_runtime::scene::scene_placement(
                                &target_key,
                                &admission
                                    .plan
                                    .mappings
                                    .iter()
                                    .find(|mapping| mapping.source == admission.plan.root_quest)
                                    .expect("root quest mapping validated")
                                    .target,
                            ),
                        )),
                        "PACK" => Some((
                            conv_quest_runtime::TopologyPlacement {
                                record: source_key,
                                group_path: vec!["GRUP:PACK".to_string()],
                            },
                            conv_quest_runtime::TopologyPlacement {
                                record: target_key.clone(),
                                group_path: vec!["GRUP:PACK".to_string()],
                            },
                        )),
                        "SMEN" | "SMBN" | "SMQN" => Some((
                            conv_quest_runtime::TopologyPlacement {
                                record: source_key.clone(),
                                group_path: vec![format!("GRUP:{}", allocation.sig.as_str())],
                            },
                            conv_quest_runtime::TopologyPlacement {
                                record: target_key.clone(),
                                group_path: vec![format!("GRUP:{}", allocation.sig.as_str())],
                            },
                        )),
                        _ => None,
                    };
                    if allocation.sig.as_str() != "SMEN" {
                        admission
                            .plan
                            .expected_receipt
                            .emitted_records
                            .insert(target_key.clone());
                    }
                    if let Some((source_placement, target_placement)) = placements {
                        admission.plan.source_topology.insert(source_placement);
                        admission
                            .plan
                            .target_topology
                            .insert(target_placement.clone());
                        if allocation.sig.as_str() != "SMEN" {
                            admission
                                .plan
                                .expected_receipt
                                .placements
                                .insert(target_placement);
                        }
                    }
                } else {
                    admission.plan.shared_records.insert(source_key.clone());
                    admission
                        .plan
                        .dependencies
                        .direct
                        .insert(source_key.clone());
                    admission.plan.dependencies.recursive.insert(source_key);
                }
            }
            admission.plan.mappings.sort();
            let mut dialogue_projections = Vec::new();
            if !dialogue_records.is_empty() {
                let dialogue_keys = dialogue_records
                    .iter()
                    .map(|dialogue| dialogue.form_key)
                    .collect::<FxHashSet<_>>();
                let mut source_topic_children = HashMap::<FormKey, Vec<FormKey>>::new();
                for edge in &topology {
                    if matches!(
                        edge.kind,
                        crate::skyrimse_fo4_runtime::receipt::RuntimeTopologyKind::TopicChild
                    ) && dialogue_keys.contains(&edge.parent)
                        && dialogue_keys.contains(&edge.child)
                    {
                        source_topic_children
                            .entry(edge.parent)
                            .or_default()
                            .push(edge.child);
                    }
                }
                for children in source_topic_children.values_mut() {
                    children.sort_by_key(|child| child.local);
                    children.dedup();
                }
                let dialogue_plan =
                    crate::skyrimse_fo4_runtime::dialogue::SkyrimDialoguePlan::derive(
                        &dialogue_records
                            .iter()
                            .map(|record| (*record).clone())
                            .collect::<Vec<_>>(),
                        &source_topic_children,
                        &self.interner,
                    )
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                if let Some(reason) = dialogue_plan.unsupported_reason() {
                    return Err(RunError::InvalidConfig(format!(
                        "{} dialogue admission rejected: {reason}",
                        manifest.component_id
                    )));
                }
                let dialogue_target_by_source = target_by_source
                    .iter()
                    .map(|(source, (target, _))| (*source, *target))
                    .collect::<HashMap<_, _>>();
                let fallout4_master = self.interner.intern("Fallout4.esm");
                let projection = crate::skyrimse_fo4_runtime::dialogue::project_dialogue(
                    &dialogue_plan,
                    &dialogue_target_by_source,
                    fallout4_master,
                    &self.interner,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} dialogue projection rejected: {error}",
                        manifest.component_id
                    ))
                })?;
                if !projection.receipt.fragment_intents.is_empty() {
                    return Err(RunError::InvalidConfig(format!(
                        "{} dialogue requires fragment compiler evidence",
                        manifest.component_id
                    )));
                }
                for edge in &projection.receipt.topology {
                    use crate::skyrimse_fo4_runtime::dialogue::SkyrimDialogueTopologyKind;
                    let signature = dialogue_records
                        .iter()
                        .find(|record| record.form_key == edge.source_child)
                        .expect("dialogue source topology record exists")
                        .sig
                        .as_str();
                    let source_child = conv_quest_runtime::QuestRecordKey::new(
                        signature,
                        edge.source_child.format(&self.interner),
                    );
                    let target_child = conv_quest_runtime::QuestRecordKey::new(
                        signature,
                        edge.target_child.format(&self.interner),
                    );
                    let (source_path, target_path) = match edge.kind {
                        SkyrimDialogueTopologyKind::TopLevel => {
                            (vec!["GRUP:DLVW".to_string()], vec!["GRUP:DLVW".to_string()])
                        }
                        SkyrimDialogueTopologyKind::QuestChild => (
                            vec![
                                "QUST".to_string(),
                                edge.source_parent.format(&self.interner),
                                "children:10".to_string(),
                            ],
                            vec![
                                "QUST".to_string(),
                                edge.target_parent.format(&self.interner),
                                "children:10".to_string(),
                            ],
                        ),
                        SkyrimDialogueTopologyKind::TopicChild => (
                            vec![
                                "DIAL".to_string(),
                                edge.source_parent.format(&self.interner),
                                "children:7".to_string(),
                            ],
                            vec![
                                "DIAL".to_string(),
                                edge.target_parent.format(&self.interner),
                                "children:7".to_string(),
                            ],
                        ),
                    };
                    admission.plan.source_topology.insert(
                        conv_quest_runtime::TopologyPlacement {
                            record: source_child,
                            group_path: source_path,
                        },
                    );
                    let target_placement = conv_quest_runtime::TopologyPlacement {
                        record: target_child,
                        group_path: target_path,
                    };
                    admission
                        .plan
                        .target_topology
                        .insert(target_placement.clone());
                    admission
                        .plan
                        .expected_receipt
                        .placements
                        .insert(target_placement);
                }
                dialogue_projections.push(SkyrimDialogueLiveProjection {
                    component_id: manifest.component_id.clone(),
                    projection,
                });
            }
            let mut story_projection = None;
            if !story_records.is_empty() {
                let (source_root_form_key, story_event, _) =
                    story_route.expect("Story Manager route was validated before allocation");
                let source_root = story_records
                    .iter()
                    .copied()
                    .find(|story| story.form_key == source_root_form_key)
                    .expect("validated Story Manager root exists");
                if story_records.len() != 3
                    || story_records
                        .iter()
                        .filter(|story| story.sig.as_str() == "SMBN")
                        .count()
                        != 1
                    || story_records
                        .iter()
                        .filter(|story| story.sig.as_str() == "SMQN")
                        .count()
                        != 1
                {
                    return Err(RunError::InvalidConfig(format!(
                        "{} Story Manager component requires one SMEN, SMBN, and SMQN",
                        manifest.component_id
                    )));
                }
                let source_root_key = conv_quest_runtime::QuestRecordKey::new(
                    "SMEN",
                    source_root.form_key.format(&self.interner),
                );
                let target_root_key = conv_quest_runtime::QuestRecordKey::new(
                    "SMEN",
                    target_by_source[&source_root.form_key]
                        .0
                        .format(&self.interner),
                );
                let route_id = format!("skyrim-story-route:{:06X}", record.form_key.local);
                admission
                    .plan
                    .semantics
                    .start_flags
                    .remove(&conv_quest_runtime::QuestStartFlag::StartGameEnabled);
                admission.plan.inbound_producers.clear();
                admission.plan.expected_receipt.routes.clear();
                admission.plan.inbound_producers.insert(
                    conv_quest_runtime::StartProducerIntent {
                        producer_id: route_id.clone(),
                        carrier: source_root_key,
                        producer_kind: "native_story_event".to_string(),
                        evidence_id: format!("fo4-native-event:{}", story_event.name()),
                        proven: true,
                    },
                );
                admission.plan.start_disposition =
                    Some(conv_quest_runtime::StartDisposition::StoryManager {
                        route_id: route_id.clone(),
                    });
                let mut source_records = story_records
                    .iter()
                    .map(|story| (*story).clone())
                    .collect::<Vec<_>>();
                source_records.push(record.clone());
                story_projection = Some(SkyrimStoryManagerLiveProjection {
                    component_id: manifest.component_id.clone(),
                    source_records,
                    event_mapping:
                        crate::skyrimse_fo4_runtime::story_manager::SkyrimStoryEventMapping {
                            event: story_event,
                            target_event_root: target_root_key,
                            producer_id: route_id,
                        },
                    projection: None,
                });
            }
            let issues = admission.plan.validation_issues();
            if !issues.is_empty() {
                return Err(RunError::InvalidConfig(format!(
                    "{} expanded component contract is invalid: {}",
                    manifest.component_id,
                    serde_json::to_string(&issues).unwrap_or_default()
                )));
            }
            let reference_mappings = target_by_source
                .iter()
                .map(|(source, (target, _))| (source.format(&self.interner), *target))
                .collect::<BTreeMap<_, _>>();
            let mut package_projections = Vec::with_capacity(package_inputs.len());
            for (package, classification, template_evidence, target_template) in package_inputs {
                let target_form_key = target_by_source[&package.form_key].0;
                let lowering = crate::skyrimse_fo4_runtime::package::lower_skyrim_pack(
                    &classification,
                    &crate::skyrimse_fo4_runtime::package::SkyrimPackLoweringRequest {
                        component_id: manifest.component_id.clone(),
                        quest_component_admitted: true,
                        source_owned_by_component: true,
                        target_record: target_form_key.format(&self.interner),
                        script_projections: Vec::new(),
                    },
                )
                .map_err(|reason| {
                    RunError::InvalidConfig(format!(
                        "{} package {} lowering rejected: {reason:?}",
                        manifest.component_id,
                        package.form_key.format(&self.interner)
                    ))
                })?;
                let materialization =
                    crate::skyrimse_fo4_runtime::package::materialize_skyrim_pack(
                        &lowering,
                        package.form_key,
                        target_form_key,
                        target_template,
                        &reference_mappings,
                        &template_evidence,
                        &self.interner,
                    )
                    .map_err(|reason| {
                        RunError::InvalidConfig(format!(
                            "{} package {} materialization rejected: {reason:?}",
                            manifest.component_id,
                            package.form_key.format(&self.interner)
                        ))
                    })?;
                if !materialization.pending_script_projections.is_empty()
                    || materialization.receipt.vmad_attached
                {
                    return Err(RunError::InvalidConfig(format!(
                        "{} package {} crossed the compiler/VMAD boundary",
                        manifest.component_id,
                        package.form_key.format(&self.interner)
                    )));
                }
                package_projections.push(SkyrimPackLiveProjection {
                    source_form_key: package.form_key,
                    target_form_key,
                    target_template,
                    lowering,
                    reference_mappings: reference_mappings.clone(),
                    template_evidence,
                    materialization,
                });
            }
            let mut scene_projections = Vec::with_capacity(scene_records.len());
            for scene in scene_records {
                let scene_admission = crate::skyrimse_fo4_runtime::scene::admit_scene_record(
                    &admission.plan,
                    scene,
                    &crate::skyrimse_fo4_runtime::scene::SkyrimSceneAdmissionEvidence::default(),
                    &self.interner,
                )
                .map_err(|rejection| {
                    RunError::InvalidConfig(format!(
                        "{} scene {} admission rejected: {rejection}",
                        manifest.component_id,
                        scene.form_key.format(&self.interner)
                    ))
                })?;
                let scene_projection = crate::skyrimse_fo4_runtime::scene::project_scene(
                    &scene_admission.plan,
                    &self.interner,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} scene {} projection rejected: {error}",
                        manifest.component_id,
                        scene.form_key.format(&self.interner)
                    ))
                })?;
                if !scene_projection.pending_vmad.is_empty() {
                    return Err(RunError::InvalidConfig(format!(
                        "{} scene {} requires fragment compiler evidence",
                        manifest.component_id,
                        scene.form_key.format(&self.interner)
                    )));
                }
                scene_projections.push(scene_projection);
            }
            let target_local = target_by_source[&record.form_key].0.local;
            let fragment = crate::skyrimse_fo4_runtime::quest::SkyrimQuestFragmentSource {
                fragment_id: admission.fragment_id.clone(),
                stage_index: admission.stage_index,
                stage_item_index: admission.stage_item_index,
                actions: admission
                    .actions
                    .iter()
                    .cloned()
                    .map(skyrim_projected_quest_action)
                    .collect(),
            };
            let mut projection = crate::skyrimse_fo4_runtime::quest::project_minimal_quest(
                &minimal_projection_plan,
                &admission.editor_id,
                admission.priority,
                admission.title.clone(),
                fragment,
                &class_prefix,
                &self.interner,
            )
            .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            if story_projection.is_some() {
                clear_skyrim_projected_quest_start_enabled(&mut projection.record, &self.interner)
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            }
            let alias_projection = crate::skyrimse_fo4_runtime::alias::project_quest_aliases(
                &admission.plan,
                &admission.alias_evidence,
                &[],
            )
            .map_err(|error| {
                RunError::InvalidConfig(format!(
                    "{} alias projection rejected: {error}",
                    manifest.component_id
                ))
            })?;
            let alias_application =
                crate::skyrimse_fo4_runtime::alias::apply_alias_projection_to_qust(
                    &mut projection.record,
                    &alias_projection,
                    &self.interner,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} alias materialization rejected: {error}",
                        manifest.component_id
                    ))
                })?;
            if alias_application.receipt.preserved_quest_vmad_count != 0
                || alias_application.receipt.alias_vmad_attachment_count != 0
            {
                return Err(RunError::InvalidConfig(format!(
                    "{} alias materialization crossed the pre-compile VMAD boundary",
                    manifest.component_id
                )));
            }
            if projection.record.form_key.local != target_local {
                return Err(RunError::InvalidConfig(format!(
                    "{} projector changed the preallocated target FormID",
                    manifest.component_id
                )));
            }
            for member in &component_form_keys {
                let disposition = capability_plan
                    .by_record
                    .get_mut(member)
                    .expect("planned component member has disposition");
                disposition.supported = true;
                disposition.reason = None;
                disposition.component_ids = vec![manifest.component_id.clone()];
            }
            let component = capability_plan
                .components
                .iter_mut()
                .find(|component| {
                    component
                        .members
                        .iter()
                        .any(|member| member.form_key.eq_ignore_ascii_case(&manifest.source_quest))
                })
                .expect("planned QUST component exists");
            component.component_id = manifest.component_id.clone();
            component.family = "quest".to_string();
            component.decision =
                crate::skyrimse_fo4_runtime::receipt::RuntimeComponentDecision::Supported;
            component.reason = None;
            capability_plan
                .minimal_quests
                .insert(record.form_key, admission);
            self.legacy.skyrim_minimal_alias_projections.push(alias_projection);
            self.legacy.skyrim_pack_projections.extend(package_projections);
            self.legacy.skyrim_scene_projections.extend(scene_projections);
            self.legacy.skyrim_dialogue_projections
                .extend(dialogue_projections);
            if let Some(story_projection) = story_projection {
                self.legacy.skyrim_story_manager_projections.push(story_projection);
            }
            self.legacy.skyrim_minimal_quest_projections.push(projection);
            admitted_requests.insert(manifest.component_id);
        }
        let mut missing = requests
            .keys()
            .filter(|component_id| !admitted_requests.contains(*component_id))
            .cloned()
            .collect::<Vec<_>>();
        missing.sort();
        if !missing.is_empty() {
            return Err(RunError::InvalidConfig(format!(
                "Skyrim minimal quest action requests were not admitted: {}",
                missing.join(",")
            )));
        }
        self.legacy.skyrim_runtime_capability_plan = Some(capability_plan);
        Ok(())
    }

    fn freeze_skyrim_localized_receipt(
        &mut self,
        component_id: &str,
        form_key: FormKey,
        signature: SigCode,
    ) -> Result<(), RunError> {
        let rows = crate::target_write::existing_localized_string_occurrences_native(
            self.target_handle_id,
            form_key,
            signature.as_str(),
            &self.interner,
        )
        .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        let owner = conv_quest_runtime::QuestRecordKey::new(
            signature.as_str(),
            form_key.format(&self.interner),
        );
        let admission = self
            .legacy.skyrim_runtime_capability_plan
            .as_mut()
            .and_then(|capability| {
                capability
                    .minimal_quests
                    .values_mut()
                    .find(|admission| admission.plan.component_id == component_id)
            })
            .ok_or_else(|| {
                RunError::InvalidConfig(format!(
                    "{component_id} has no admitted localized-string receipt owner"
                ))
            })?;
        admission
            .plan
            .expected_receipt
            .localized_strings
            .retain(|localized| localized.owner != owner);
        for (field, table, string_id) in rows {
            admission.plan.expected_receipt.localized_strings.insert(
                conv_quest_runtime::LocalizedStringReceipt {
                    owner: owner.clone(),
                    field,
                    table,
                    string_id,
                },
            );
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn emit_skyrim_minimal_quest_projections(
        &mut self,
    ) -> Result<TranslateStats, RunError> {
        let mut stats = TranslateStats::default();
        if self.source != Game::SkyrimSe || self.target != Game::Fo4 {
            return Ok(stats);
        }
        for projection in self.legacy.skyrim_pack_projections.clone() {
            crate::skyrimse_fo4_runtime::package::verify_skyrim_pack_record_receipt(
                &projection.lowering,
                &projection.materialization.record,
                projection.source_form_key,
                projection.target_form_key,
                projection.target_template,
                &projection.reference_mappings,
                &projection.template_evidence,
                &projection.materialization.receipt,
                &self.interner,
            )
            .map_err(|reason| {
                RunError::InvalidConfig(format!(
                    "emit admitted Skyrim PACK {} receipt rejected: {reason:?}",
                    projection.source_form_key.format(&self.interner)
                ))
            })?;
            crate::target_write::add_record_native(
                self.target_handle_id,
                projection.materialization.record,
                &self.schema_target,
                &self.interner,
            )
            .map_err(|error| {
                RunError::InvalidConfig(format!(
                    "emit admitted Skyrim PACK {}: {error}",
                    projection.source_form_key.format(&self.interner)
                ))
            })?;
            stats.records_translated += 1;
            stats.signature_entry(SigCode(*b"PACK")).translated += 1;
        }
        for projection in self.legacy.skyrim_minimal_quest_projections.clone() {
            let component_id = projection.component_id.clone();
            let form_key = projection.record.form_key;
            let signature = projection.record.sig;
            crate::target_write::add_record_native(
                self.target_handle_id,
                projection.record,
                &self.schema_target,
                &self.interner,
            )
            .map_err(|error| {
                RunError::InvalidConfig(format!(
                    "emit admitted Skyrim quest {}: {error}",
                    projection.component_id
                ))
            })?;
            self.freeze_skyrim_localized_receipt(&component_id, form_key, signature)?;
            stats.records_translated += 1;
            stats.signature_entry(SigCode(*b"QUST")).translated += 1;
        }
        for live in self.legacy.skyrim_dialogue_projections.clone() {
            let records = live
                .projection
                .top_level
                .iter()
                .chain(&live.projection.quest_children)
                .chain(
                    live.projection
                        .topic_children
                        .iter()
                        .map(|info| &info.record),
                )
                .cloned()
                .collect::<Vec<_>>();
            let topic_parent_by_info = live
                .projection
                .topic_children
                .iter()
                .map(|info| (info.record.form_key, info.parent_topic))
                .collect::<HashMap<_, _>>();
            live.projection
                .receipt
                .validate_materialized(&records, &topic_parent_by_info)
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} dialogue receipt rejected before emission: {error}",
                        live.component_id
                    ))
                })?;
            for record in live.projection.top_level {
                let signature = record.sig;
                let form_key = record.form_key;
                crate::target_write::add_record_native(
                    self.target_handle_id,
                    record,
                    &self.schema_target,
                    &self.interner,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} emit top-level dialogue record: {error}",
                        live.component_id
                    ))
                })?;
                self.freeze_skyrim_localized_receipt(&live.component_id, form_key, signature)?;
                stats.records_translated += 1;
                stats.signature_entry(signature).translated += 1;
            }
            for record in live.projection.quest_children {
                let signature = record.sig;
                let form_key = record.form_key;
                let inserted = crate::target_write::add_quest_child_record_native(
                    self.target_handle_id,
                    record,
                    &self.schema_target,
                    &self.interner,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} emit QUST-child dialogue record: {error}",
                        live.component_id
                    ))
                })?;
                if !inserted {
                    return Err(RunError::InvalidConfig(format!(
                        "{} dialogue QUST parent is missing",
                        live.component_id
                    )));
                }
                self.freeze_skyrim_localized_receipt(&live.component_id, form_key, signature)?;
                stats.records_translated += 1;
                stats.signature_entry(signature).translated += 1;
            }
            for info in live.projection.topic_children {
                let form_key = info.record.form_key;
                let parent_form_id = encode_form_key_for_handle(
                    self.target_handle_id,
                    info.parent_topic,
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                let inserted = crate::target_write::add_topic_child_record_native(
                    self.target_handle_id,
                    info.record,
                    parent_form_id,
                    &self.schema_target,
                    &self.interner,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} emit DIAL-child INFO: {error}",
                        live.component_id
                    ))
                })?;
                if !inserted {
                    return Err(RunError::InvalidConfig(format!(
                        "{} dialogue DIAL parent is missing",
                        live.component_id
                    )));
                }
                self.freeze_skyrim_localized_receipt(
                    &live.component_id,
                    form_key,
                    SigCode(*b"INFO"),
                )?;
                stats.records_translated += 1;
                stats.signature_entry(SigCode(*b"INFO")).translated += 1;
            }
        }
        for projection in self.legacy.skyrim_scene_projections.clone() {
            projection
                .receipt
                .validate_materialized(
                    &projection.record,
                    &projection.parent_quest,
                    projection.group_type,
                    &projection.pending_vmad,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let inserted = crate::target_write::add_quest_child_record_native(
                self.target_handle_id,
                projection.record,
                &self.schema_target,
                &self.interner,
            )
            .map_err(|error| {
                RunError::InvalidConfig(format!(
                    "emit admitted Skyrim SCEN {}: {error}",
                    projection.receipt.target_scene.form_key
                ))
            })?;
            if !inserted {
                return Err(RunError::InvalidConfig(format!(
                    "emit admitted Skyrim SCEN {}: target QUST parent is missing",
                    projection.receipt.target_scene.form_key
                )));
            }
            stats.records_translated += 1;
            stats.signature_entry(SigCode(*b"SCEN")).translated += 1;
        }
        Ok(stats)
    }

    pub(crate) fn emit_skyrim_minimal_quest_psc_manifest_json(
        &mut self,
        mod_path: &Path,
    ) -> Result<String, RunError> {
        let artifacts = self
            .legacy.skyrim_minimal_quest_projections
            .iter()
            .map(|projection| projection.psc_artifact.clone())
            .collect::<Vec<_>>();
        let manifest =
            crate::skyrimse_fo4_runtime::papyrus::emit_script_sources(mod_path, &artifacts)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        serde_json::to_string(&manifest).map_err(|error| {
            RunError::InvalidConfig(format!("serialize Skyrim PSC manifest: {error}"))
        })
    }

    pub(crate) fn reconcile_skyrim_minimal_quest_compiler_evidence(
        &mut self,
        evidence: Vec<crate::skyrimse_fo4_runtime::papyrus::SkyrimPscCompilerEvidence>,
    ) -> Result<u32, RunError> {
        if self.source != Game::SkyrimSe || self.target != Game::Fo4 {
            if evidence.is_empty() {
                return Ok(0);
            }
            return Err(RunError::InvalidConfig(
                "Skyrim quest compiler evidence requires SkyrimSE -> FO4".to_string(),
            ));
        }
        let mut by_manifest = HashMap::new();
        for row in evidence {
            if by_manifest.insert(row.manifest_id.clone(), row).is_some() {
                return Err(RunError::InvalidConfig(
                    "duplicate Skyrim quest compiler evidence manifest".to_string(),
                ));
            }
        }
        let required = self
            .legacy.skyrim_minimal_quest_projections
            .iter()
            .map(|projection| projection.psc_manifest.manifest_id.clone())
            .collect::<BTreeSet<_>>();
        let provided = by_manifest.keys().cloned().collect::<BTreeSet<_>>();
        if required != provided {
            return Err(RunError::InvalidConfig(format!(
                "Skyrim quest compiler evidence set does not match the admitted manifest: required={} provided={}",
                required.len(),
                provided.len()
            )));
        }

        let output_plugin = plugin_name_for_handle(self.target_handle_id)?;
        let mut updates = Vec::with_capacity(self.legacy.skyrim_minimal_quest_projections.len());
        let mut validated_evidence =
            Vec::with_capacity(self.legacy.skyrim_minimal_quest_projections.len());
        for projection in &self.legacy.skyrim_minimal_quest_projections {
            let evidence = by_manifest
                .get(&projection.psc_manifest.manifest_id)
                .expect("compiler evidence set equality checked");
            let attachment = crate::skyrimse_fo4_runtime::quest::build_vmad_attachment_intent(
                projection,
                Some(evidence),
            )
            .map_err(|error| {
                RunError::InvalidConfig(format!(
                    "{} compiler evidence rejected: {error}",
                    projection.component_id
                ))
            })?;
            let record_key = format!("{}:{:06X}", output_plugin, projection.record.form_key.local);
            let mut record =
                esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_value_json(
                    self.target_handle_id,
                    &record_key,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "read admitted Skyrim quest {record_key} before VMAD attachment: {error}"
                    ))
                })?
                .ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "admitted Skyrim quest {record_key} is missing before VMAD attachment"
                    ))
                })?;
            let record_object = record.as_object_mut().ok_or_else(|| {
                RunError::InvalidConfig(format!(
                    "admitted Skyrim quest {record_key} authoring payload is not an object"
                ))
            })?;
            if let Some(signature) = record_object.get("signature") {
                if signature.as_str() != Some("QUST") {
                    return Err(RunError::InvalidConfig(format!(
                        "admitted Skyrim quest {record_key} changed signature before VMAD attachment"
                    )));
                }
            } else {
                record_object.insert(
                    "signature".to_string(),
                    serde_json::Value::String("QUST".to_string()),
                );
            }
            crate::fnv_legacy_scripting::vmad::attach_vmad_payload_to_record(
                &mut record,
                attachment.payload,
            )
            .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            updates.push((record_key, record));
            validated_evidence.push(evidence.clone());
        }
        for (record_key, record) in &updates {
            esp_authoring_core::plugin_runtime::plugin_handle_replace_authoring_record_value(
                self.target_handle_id,
                record,
            )
            .map_err(|error| {
                RunError::InvalidConfig(format!(
                    "attach evidence-gated Skyrim quest VMAD to {record_key}: {error}"
                ))
            })?;
        }
        let localized_targets = self
            .legacy.skyrim_minimal_quest_projections
            .iter()
            .map(|projection| {
                (
                    projection.component_id.clone(),
                    projection.record.form_key,
                    projection.record.sig,
                )
            })
            .collect::<Vec<_>>();
        for (component_id, form_key, signature) in localized_targets {
            self.freeze_skyrim_localized_receipt(&component_id, form_key, signature)?;
        }
        self.legacy.skyrim_minimal_quest_compiler_evidence = validated_evidence;
        self.legacy.skyrim_minimal_quest_receipts_finalized = false;
        Ok(updates.len() as u32)
    }

    fn skyrim_dialogue_voice_dependency(
        &self,
        requirement: &crate::skyrimse_fo4_runtime::dialogue::SkyrimDialogueVoiceRequirement,
    ) -> Result<
        (
            crate::skyrimse_fo4_runtime::voice::SkyrimVoiceTypeDependency,
            String,
        ),
        RunError,
    > {
        let source_speaker = read_record_relayout_by_form_key(
            self.source_handle_id,
            &requirement.source_speaker,
            &self.schema_source,
            &self.interner,
            None,
        )
        .map_err(|error| {
            RunError::InvalidConfig(format!(
                "Skyrim dialogue source speaker {} is unavailable: {error}",
                requirement.source_speaker.format(&self.interner)
            ))
        })?;
        let source_voice_type =
            exact_record_form_key(&source_speaker, b"VTCK").map_err(|reason| {
                RunError::InvalidConfig(format!(
                    "Skyrim dialogue source speaker {} {reason}",
                    requirement.source_speaker.format(&self.interner)
                ))
            })?;
        let source_voice = read_record_relayout_by_form_key(
            self.source_handle_id,
            &source_voice_type,
            &self.schema_source,
            &self.interner,
            None,
        )
        .map_err(|error| {
            RunError::InvalidConfig(format!(
                "Skyrim dialogue source voice type {} is unavailable: {error}",
                source_voice_type.format(&self.interner)
            ))
        })?;
        let source_identity = source_voice
            .eid
            .and_then(|editor_id| self.interner.resolve(editor_id))
            .filter(|editor_id| !editor_id.trim().is_empty())
            .ok_or_else(|| {
                RunError::InvalidConfig(format!(
                    "Skyrim dialogue source voice type {} has no editor identity",
                    source_voice_type.format(&self.interner)
                ))
            })?
            .to_string();

        let target_speaker = self
            .read_target_record_if_available(requirement.target_speaker)?
            .ok_or_else(|| {
                RunError::InvalidConfig(format!(
                    "Skyrim dialogue target speaker {} is not materialized",
                    requirement.target_speaker.format(&self.interner)
                ))
            })?;
        let target_voice_type =
            exact_record_form_key(&target_speaker, b"VTCK").map_err(|reason| {
                RunError::InvalidConfig(format!(
                    "Skyrim dialogue target speaker {} {reason}",
                    requirement.target_speaker.format(&self.interner)
                ))
            })?;
        let target_voice = self
            .read_target_record_if_available(target_voice_type)?
            .ok_or_else(|| {
                RunError::InvalidConfig(format!(
                    "Skyrim dialogue target voice type {} is not materialized",
                    target_voice_type.format(&self.interner)
                ))
            })?;
        let target_identity = target_voice
            .eid
            .and_then(|editor_id| self.interner.resolve(editor_id))
            .filter(|editor_id| !editor_id.trim().is_empty())
            .ok_or_else(|| {
                RunError::InvalidConfig(format!(
                    "Skyrim dialogue target voice type {} has no editor identity",
                    target_voice_type.format(&self.interner)
                ))
            })?
            .to_string();
        Ok((
            crate::skyrimse_fo4_runtime::voice::SkyrimVoiceTypeDependency {
                source_voice_type,
                target_voice_type,
                target_identity,
            },
            source_identity,
        ))
    }

    pub(crate) fn skyrim_quest_runtime_asset_requirements_json(&self) -> Result<String, RunError> {
        if self.source != Game::SkyrimSe || self.target != Game::Fo4 {
            return Ok("{\"output_plugin\":\"\",\"requirements\":[]}".to_string());
        }
        let requirements = self
            .legacy.skyrim_dialogue_projections
            .iter()
            .flat_map(|live| &live.projection.receipt.voice_intents)
            .map(|requirement| {
                let (voice_type, source_identity) =
                    self.skyrim_dialogue_voice_dependency(requirement)?;
                let preview = crate::skyrimse_fo4_runtime::voice::plan_dialogue_voice_assets(
                    &self.config.output_plugin_name,
                    &[crate::skyrimse_fo4_runtime::voice::SkyrimDialogueVoiceAssetInput::from_dialogue_requirement(
                        requirement,
                        Some(voice_type.clone()),
                        None,
                        None,
                        None,
                        None,
                        None,
                    )],
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                let target_voice_path = preview.intents[0]
                    .target_voice_path
                    .clone()
                    .ok_or_else(|| RunError::InvalidConfig(
                        "Skyrim dialogue target voice path is invalid".to_string()
                    ))?;
                let source_plugin = self
                    .interner
                    .resolve(requirement.source_info.plugin)
                    .ok_or_else(|| RunError::InvalidConfig(
                        "Skyrim dialogue source plugin is unresolved".to_string()
                    ))?;
                Ok::<_, RunError>(serde_json::json!({
                    "source_info": requirement.source_info.format(&self.interner),
                    "target_info": requirement.target_info.format(&self.interner),
                    "source_speaker": requirement.source_speaker.format(&self.interner),
                    "target_speaker": requirement.target_speaker.format(&self.interner),
                    "response_number": requirement.response_number,
                    "transcript": requirement.transcript,
                    "source_voice_directory": format!(
                        "sound/voice/{source_plugin}/{source_identity}"
                    ),
                    "source_stems": [
                        format!("{:08x}_{}", requirement.source_info.local, requirement.response_number),
                        format!("{:06x}_{:02}", requirement.source_info.local, requirement.response_number),
                    ],
                    "target_voice_path": target_voice_path,
                    "voice_type": {
                        "source_voice_type": voice_type.source_voice_type.format(&self.interner),
                        "target_voice_type": voice_type.target_voice_type.format(&self.interner),
                        "target_identity": voice_type.target_identity,
                    },
                }))
            })
            .collect::<Result<Vec<_>, _>>()?;
        serde_json::to_string(&serde_json::json!({
            "output_plugin": self.config.output_plugin_name,
            "requirements": requirements,
        }))
        .map_err(|error| {
            RunError::InvalidConfig(format!("serialize Skyrim asset requirements: {error}"))
        })
    }

    pub(crate) fn install_skyrim_quest_runtime_asset_manifest_json(
        &mut self,
        manifest_json: &str,
    ) -> Result<String, RunError> {
        use crate::skyrimse_fo4_runtime::voice::{
            SkyrimDialogueVoiceAssetInput, SkyrimSequenceAssetInput, SkyrimSequencePlaybackKind,
            SkyrimVoiceAdmission, SkyrimVoiceAudioFormat, SkyrimVoiceTypeDependency,
        };

        if self.legacy.skyrim_minimal_quest_compiler_evidence.len()
            != self.legacy.skyrim_minimal_quest_projections.len()
        {
            return Err(RunError::InvalidConfig(
                "Skyrim quest runtime assets require completed PSC/PEX reconciliation".to_string(),
            ));
        }
        let manifest = serde_json::from_str::<SkyrimQuestRuntimeAssetManifestInput>(manifest_json)
            .map_err(|error| {
                RunError::InvalidConfig(format!(
                    "parse Skyrim quest runtime asset manifest: {error}"
                ))
            })?;
        if !manifest
            .output_plugin
            .eq_ignore_ascii_case(&self.config.output_plugin_name)
        {
            return Err(RunError::InvalidConfig(
                "Skyrim quest runtime asset manifest targets another output plugin".to_string(),
            ));
        }
        let requirements = self
            .legacy.skyrim_dialogue_projections
            .iter()
            .flat_map(|live| live.projection.receipt.voice_intents.iter())
            .cloned()
            .collect::<Vec<_>>();
        if manifest.intents.len() != requirements.len() {
            return Err(RunError::InvalidConfig(format!(
                "Skyrim quest runtime asset manifest inventory differs: expected {}, got {}",
                requirements.len(),
                manifest.intents.len()
            )));
        }
        let mut inputs = Vec::with_capacity(manifest.intents.len());
        for intent in manifest.intents {
            let source_info = FormKey::parse(&intent.source_info, &self.interner)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let target_info = FormKey::parse(&intent.target_info, &self.interner)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let source_speaker = FormKey::parse(&intent.source_speaker, &self.interner)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let target_speaker = FormKey::parse(&intent.target_speaker, &self.interner)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let requirement = requirements
                .iter()
                .find(|requirement| {
                    requirement.source_info == source_info
                        && requirement.target_info == target_info
                        && requirement.response_number == intent.response_number
                })
                .ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "Skyrim quest runtime asset manifest has an unknown INFO response {}:{}",
                        intent.target_info, intent.response_number
                    ))
                })?;
            if requirement.source_speaker != source_speaker
                || requirement.target_speaker != target_speaker
                || requirement.transcript.trim() != intent.transcript.trim()
            {
                return Err(RunError::InvalidConfig(format!(
                    "Skyrim quest runtime asset manifest changed INFO response {}:{} identity",
                    intent.target_info, intent.response_number
                )));
            }
            let (actual_voice_type, _) = self.skyrim_dialogue_voice_dependency(requirement)?;
            let declared_voice_type = SkyrimVoiceTypeDependency {
                source_voice_type: FormKey::parse(
                    &intent.voice_type.source_voice_type,
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?,
                target_voice_type: FormKey::parse(
                    &intent.voice_type.target_voice_type,
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?,
                target_identity: intent.voice_type.target_identity,
            };
            if declared_voice_type != actual_voice_type {
                return Err(RunError::InvalidConfig(format!(
                    "Skyrim quest runtime asset manifest voice type differs for {}:{}",
                    intent.target_info, intent.response_number
                )));
            }
            let audio_format = match intent.target_audio.format.to_ascii_lowercase().as_str() {
                "xwm" => SkyrimVoiceAudioFormat::Xwm,
                "wav" => SkyrimVoiceAudioFormat::Wav,
                other => {
                    return Err(RunError::InvalidConfig(format!(
                        "unsupported Skyrim quest runtime target audio format {other:?}"
                    )));
                }
            };
            let sequence = intent
                .sequence
                .map(|sequence| {
                    let kind = match sequence.kind.as_str() {
                        "scene" => SkyrimSequencePlaybackKind::Scene,
                        "start_game_enabled_quest" => {
                            SkyrimSequencePlaybackKind::StartGameEnabledQuest
                        }
                        other => {
                            return Err(RunError::InvalidConfig(format!(
                                "unsupported Skyrim quest runtime sequence kind {other:?}"
                            )));
                        }
                    };
                    Ok(SkyrimSequenceAssetInput {
                        kind,
                        source_seq: Some(sequence.source_seq.into_voice_evidence()),
                        target_seq: Some(sequence.target_seq.into_voice_evidence()),
                    })
                })
                .transpose()?;
            inputs.push(SkyrimDialogueVoiceAssetInput::from_dialogue_requirement(
                requirement,
                Some(actual_voice_type),
                Some(intent.source_fuz.into_voice_evidence()),
                Some(intent.source_lip.into_voice_evidence()),
                Some((
                    audio_format,
                    intent.target_audio.evidence.into_voice_evidence(),
                )),
                Some(intent.target_lip.into_voice_evidence()),
                sequence,
            ));
        }
        let receipt = crate::skyrimse_fo4_runtime::voice::plan_dialogue_voice_assets(
            &manifest.output_plugin,
            &inputs,
        )
        .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        if let Some(rejected) = receipt
            .intents
            .iter()
            .find(|intent| !matches!(intent.admission, SkyrimVoiceAdmission::Ready))
        {
            return Err(RunError::InvalidConfig(format!(
                "Skyrim quest runtime voice response {:06X}:{} rejected: {:?}",
                rejected.target_info.local, rejected.response_number, rejected.admission
            )));
        }
        let canonical = skyrim_voice_receipt_json(&receipt, &self.interner);
        self.legacy.skyrim_quest_runtime_voice_receipt = Some(receipt);
        self.legacy.skyrim_quest_runtime_asset_copy_receipt = None;
        serde_json::to_string(&canonical).map_err(|error| {
            RunError::InvalidConfig(format!(
                "serialize Skyrim quest runtime asset manifest: {error}"
            ))
        })
    }

    pub(crate) fn reconcile_skyrim_quest_runtime_asset_copy_receipt_json(
        &mut self,
        receipt_json: &str,
    ) -> Result<u32, RunError> {
        use crate::skyrimse_fo4_runtime::voice::{
            SkyrimSequencePlaybackKind, SkyrimVoiceAdmission, SkyrimVoiceAssetProvenance,
        };

        let receipt = serde_json::from_str::<SkyrimQuestRuntimeAssetCopyReceipt>(receipt_json)
            .map_err(|error| {
                RunError::InvalidConfig(format!(
                    "parse Skyrim quest runtime asset receipt: {error}"
                ))
            })?;
        let voice_receipt = self
            .legacy.skyrim_quest_runtime_voice_receipt
            .as_ref()
            .ok_or_else(|| {
                RunError::InvalidConfig(
                    "Skyrim quest runtime asset receipt arrived before manifest admission"
                        .to_string(),
                )
            })?;
        let mut expected = Vec::new();
        for intent in &voice_receipt.intents {
            if !matches!(intent.admission, SkyrimVoiceAdmission::Ready) {
                return Err(RunError::InvalidConfig(
                    "Skyrim quest runtime asset receipt contains a rejected intent".to_string(),
                ));
            }
            let source_fuz = intent
                .source_fuz
                .as_ref()
                .expect("ready intent has source FUZ");
            let source_lip = intent
                .source_lip
                .as_ref()
                .expect("ready intent has source LIP");
            let (_, audio) = intent
                .target_audio
                .as_ref()
                .expect("ready intent has audio");
            let lip = intent
                .target_lip
                .as_ref()
                .expect("ready intent has target LIP");
            for (semantic_role, _source, target) in [
                ("dialogue_audio", source_fuz, audio),
                ("dialogue_lip", source_lip, lip),
            ] {
                let SkyrimVoiceAssetProvenance::Converted { source_blake3, .. } =
                    &target.provenance
                else {
                    unreachable!("ready intent conversion provenance validated")
                };
                expected.push(SkyrimQuestRuntimeAssetCopyRow {
                    semantic_role: semantic_role.to_string(),
                    source_path: target.relative_path.clone(),
                    target_path: target.relative_path.clone(),
                    source_root: String::new(),
                    size: target.byte_len,
                    blake3: target.blake3.clone(),
                    source_blake3: source_blake3.clone(),
                });
            }
            if let Some(sequence) = &intent.sequence {
                let SkyrimVoiceAssetProvenance::Converted { source_blake3, .. } =
                    &sequence.target_seq.provenance
                else {
                    unreachable!("ready sequence conversion provenance validated")
                };
                expected.push(SkyrimQuestRuntimeAssetCopyRow {
                    semantic_role: match sequence.kind {
                        SkyrimSequencePlaybackKind::Scene => "sequence_scene",
                        SkyrimSequencePlaybackKind::StartGameEnabledQuest => {
                            "sequence_start_game_enabled_quest"
                        }
                    }
                    .to_string(),
                    source_path: sequence.target_seq.relative_path.clone(),
                    target_path: sequence.target_seq.relative_path.clone(),
                    source_root: String::new(),
                    size: sequence.target_seq.byte_len,
                    blake3: sequence.target_seq.blake3.clone(),
                    source_blake3: source_blake3.clone(),
                });
            }
        }
        let mut actual = receipt.rows.clone();
        if actual.iter().any(|row| row.source_root.trim().is_empty()) {
            return Err(RunError::InvalidConfig(
                "Skyrim quest runtime asset receipt has an empty converted source root".to_string(),
            ));
        }
        let mut canonical_actual = actual.clone();
        canonical_actual.sort_by(|left, right| {
            left.target_path
                .to_ascii_lowercase()
                .cmp(&right.target_path.to_ascii_lowercase())
                .then_with(|| left.semantic_role.cmp(&right.semantic_role))
        });
        if actual != canonical_actual {
            return Err(RunError::InvalidConfig(
                "Skyrim quest runtime asset receipt is not deterministic".to_string(),
            ));
        }
        for row in &mut actual {
            row.source_root.clear();
        }
        expected.sort_by(|left, right| {
            left.target_path
                .to_ascii_lowercase()
                .cmp(&right.target_path.to_ascii_lowercase())
                .then_with(|| left.semantic_role.cmp(&right.semantic_role))
        });
        if actual != expected {
            return Err(RunError::InvalidConfig(
                "Skyrim quest runtime asset receipt does not close the frozen voice manifest"
                    .to_string(),
            ));
        }
        let count = receipt.rows.len() as u32;
        self.legacy.skyrim_quest_runtime_asset_copy_receipt = Some(receipt);
        self.legacy.skyrim_minimal_quest_receipts_finalized = false;
        Ok(count)
    }


    pub(crate) fn finalize_skyrim_runtime_receipt(&mut self) -> Result<(), RunError> {
        if self.source != Game::SkyrimSe || self.target != Game::Fo4 {
            return Ok(());
        }
        self.reconcile_skyrim_minimal_quest_post_fixup_receipts()?;
        let plan = self
            .legacy.skyrim_runtime_capability_plan
            .as_ref()
            .ok_or_else(|| {
                RunError::InvalidConfig("Skyrim runtime component plan is missing".to_string())
            })?;
        let mapper = self.mapper_state.as_ref().ok_or_else(|| {
            RunError::InvalidConfig("Skyrim runtime mapper state is missing".to_string())
        })?;
        let render = |form_key: FormKey| -> Result<String, RunError> {
            let plugin = self.interner.resolve(form_key.plugin).ok_or_else(|| {
                RunError::InvalidConfig(format!(
                    "Skyrim runtime FormKey {:06X} has an unresolved plugin",
                    form_key.local
                ))
            })?;
            Ok(format!("{:06X}@{plugin}", form_key.local))
        };
        let mut mappings = Vec::new();
        let mut admitted = FxHashSet::default();
        let mut dropped = FxHashSet::default();
        for (source, disposition) in &plan.by_record {
            if disposition.supported {
                let target = mapper
                    .source_to_target
                    .get(source)
                    .copied()
                    .ok_or_else(|| {
                        RunError::InvalidConfig(format!(
                            "supported Skyrim runtime record {:06X} has no target mapping",
                            source.local
                        ))
                    })?;
                let source_signature = plan.record_signatures[source].clone();
                let target_signature = plan.target_signatures[source].clone();
                mappings.push(crate::skyrimse_fo4_runtime::receipt::FrozenRecordMapping {
                    source: crate::skyrimse_fo4_runtime::receipt::RuntimeRecordIdentity {
                        form_key: render(*source)?,
                        signature: source_signature,
                    },
                    target: crate::skyrimse_fo4_runtime::receipt::RuntimeRecordIdentity {
                        form_key: render(target)?,
                        signature: target_signature,
                    },
                });
                admitted.insert(*source);
            } else {
                dropped.insert(*source);
            }
        }
        mappings.sort_by(|left, right| left.source.form_key.cmp(&right.source.form_key));
        let mut topology = Vec::new();
        for edge in &plan.source_topology {
            let parent = FormKey::parse(&edge.parent_form_key, &self.interner)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let child = FormKey::parse(&edge.child_form_key, &self.interner)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            if !admitted.contains(&child) {
                continue;
            }
            let target_parent = mapper
                .source_to_target
                .get(&parent)
                .copied()
                .ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "supported Skyrim topology parent {:06X} has no target mapping",
                        parent.local
                    ))
                })?;
            let target_child = mapper.source_to_target[&child];
            topology.push(crate::skyrimse_fo4_runtime::receipt::RuntimeTopologyEdge {
                parent_form_key: render(target_parent)?,
                child_form_key: render(target_child)?,
                kind: edge.kind,
            });
        }
        let components_supported = plan
            .components
            .iter()
            .filter(|component| {
                matches!(
                    component.decision,
                    crate::skyrimse_fo4_runtime::receipt::RuntimeComponentDecision::Supported
                )
            })
            .count() as u32;
        let receipt = crate::skyrimse_fo4_runtime::SkyrimRuntimeReceipt {
            version: crate::skyrimse_fo4_runtime::SkyrimRuntimeReceipt::VERSION,
            source_game: "skyrimse".to_string(),
            target_game: "fo4".to_string(),
            source_plugin: mapper.options.source_plugin_name.clone(),
            target_plugin: mapper.options.output_plugin_name.clone(),
            components: plan.components.clone(),
            mappings,
            topology,
            signature_adaptations: plan
                .components
                .iter()
                .flat_map(|component| component.adaptations.iter().cloned())
                .collect(),
            script_bindings: Vec::new(),
            assets: Vec::new(),
            accounting: crate::skyrimse_fo4_runtime::SkyrimRuntimeAccounting {
                components_seen: plan.components.len() as u32,
                components_supported,
                components_dropped: plan.components.len() as u32 - components_supported,
                records_written: admitted.len() as u32,
                records_dropped: dropped.len() as u32,
                script_bindings_expected: 0,
                script_bindings_attached: 0,
            },
        };
        receipt.validate_shape().map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        self.legacy.skyrim_runtime_receipt = Some(receipt);
        Ok(())
    }

    fn reconcile_skyrim_minimal_quest_post_fixup_receipts(&mut self) -> Result<(), RunError> {
        if self.legacy.skyrim_minimal_quest_receipts_finalized {
            return Ok(());
        }
        let admissions = self
            .legacy.skyrim_runtime_capability_plan
            .as_ref()
            .map(|plan| plan.minimal_quests.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        if admissions.is_empty() {
            self.legacy.skyrim_minimal_quest_receipts_finalized = true;
            return Ok(());
        }
        if self.legacy.skyrim_minimal_quest_compiler_evidence.len()
            != self.legacy.skyrim_minimal_quest_projections.len()
        {
            return Err(RunError::InvalidConfig(
                "admitted Skyrim quest compiler evidence was not reconciled before fixups"
                    .to_string(),
            ));
        }
        if self.legacy.skyrim_minimal_alias_projections.len()
            != self.legacy.skyrim_minimal_quest_projections.len()
        {
            return Err(RunError::InvalidConfig(
                "admitted Skyrim quest alias projections were not frozen before fixups".to_string(),
            ));
        }
        let required_voice_lines = self
            .legacy.skyrim_dialogue_projections
            .iter()
            .map(|dialogue| dialogue.projection.receipt.voice_intents.len())
            .sum::<usize>();
        if required_voice_lines != 0
            && (self.legacy.skyrim_quest_runtime_voice_receipt.is_none()
                || self.legacy.skyrim_quest_runtime_asset_copy_receipt.is_none())
        {
            return Err(RunError::InvalidConfig(
                "admitted Skyrim quest voice/LIP asset receipt was not reconciled before fixups"
                    .to_string(),
            ));
        }
        let projections = self.legacy.skyrim_minimal_quest_projections.clone();
        for admission in admissions {
            let projection = projections
                .iter()
                .find(|projection| projection.component_id == admission.plan.component_id)
                .ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "{} has no frozen Skyrim quest projection",
                        admission.plan.component_id
                    ))
                })?;
            let target_form_key = projection.record.form_key;
            let topology = crate::target_write::existing_record_topology_native(
                self.target_handle_id,
                target_form_key,
                "QUST",
                &self.interner,
            )
            .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let target_form_id =
                encode_form_key_for_handle(self.target_handle_id, target_form_key, &self.interner)
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let placement =
                existing_authoring_record_placement_native(self.target_handle_id, target_form_id)
                    .ok();
            let mut actual = conv_quest_runtime::QuestRuntimePostFixupReceipt::default();
            for _ in 0..topology.occurrences {
                actual.emitted_records.push(projection.target_quest.clone());
                if matches!(placement, Some(ExistingAuthoringRecordPlacement::TopLevel)) {
                    actual
                        .placements
                        .push(conv_quest_runtime::TopologyPlacement {
                            record: projection.target_quest.clone(),
                            group_path: vec!["GRUP:QUST".to_string()],
                        });
                }
            }
            for (field, table, string_id) in
                crate::target_write::existing_localized_string_occurrences_native(
                    self.target_handle_id,
                    target_form_key,
                    "QUST",
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?
            {
                actual
                    .localized_strings
                    .push(conv_quest_runtime::LocalizedStringReceipt {
                        owner: projection.target_quest.clone(),
                        field,
                        table,
                        string_id,
                    });
            }
            let evidence = self
                .legacy.skyrim_minimal_quest_compiler_evidence
                .iter()
                .find(|row| row.manifest_id == projection.psc_manifest.manifest_id);
            if crate::skyrimse_fo4_runtime::quest::build_vmad_attachment_intent(
                projection, evidence,
            )
            .is_ok()
            {
                actual
                    .scripts
                    .extend(admission.plan.expected_receipt.scripts.iter().cloned());
            }
            let record_key = format!(
                "{}:{:06X}",
                plugin_name_for_handle(self.target_handle_id)?,
                target_form_key.local
            );
            let authoring =
                esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_value_json(
                    self.target_handle_id,
                    &record_key,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let alias_projection = self
                .legacy.skyrim_minimal_alias_projections
                .iter()
                .find(|alias| alias.component_id == admission.plan.component_id)
                .ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "{} has no frozen Skyrim alias projection",
                        admission.plan.component_id
                    ))
                })?;
            let target_record = read_record_relayout_by_form_key(
                self.target_handle_id,
                &target_form_key,
                &self.schema_target,
                &self.interner,
                None,
            )
            .map_err(|error| {
                RunError::InvalidConfig(format!(
                    "{} read target QUST for alias audit: {error}",
                    admission.plan.component_id
                ))
            })?;
            let quest_vmad_count = target_record
                .fields
                .iter()
                .filter(|field| field.sig.as_str() == "VMAD")
                .count();
            let mut alias_record = target_record.clone();
            alias_record
                .fields
                .retain(|field| field.sig.as_str() != "VMAD");
            for field in &mut alias_record.fields {
                if field.sig.as_str() == "ALED"
                    && matches!(&field.value, FieldValue::Bytes(bytes) if bytes.is_empty())
                {
                    field.value = FieldValue::None;
                }
            }
            let alias_receipt =
                crate::skyrimse_fo4_runtime::alias::verify_alias_projection_in_record(
                    &alias_record,
                    alias_projection,
                    &self.interner,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} post-fixup alias receipt was damaged: {error}",
                        admission.plan.component_id
                    ))
                })?;
            if quest_vmad_count != 1
                || alias_receipt.preserved_quest_vmad_count != 0
                || alias_receipt.alias_vmad_attachment_count != 0
            {
                return Err(RunError::InvalidConfig(format!(
                    "{} post-fixup alias receipt has an invalid VMAD boundary",
                    admission.plan.component_id
                )));
            }
            for package in self.legacy.skyrim_pack_projections.iter().filter(|package| {
                package.lowering.target.component_id == admission.plan.component_id
            }) {
                let topology = crate::target_write::existing_record_topology_native(
                    self.target_handle_id,
                    package.target_form_key,
                    "PACK",
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                let target_form_id = encode_form_key_for_handle(
                    self.target_handle_id,
                    package.target_form_key,
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                let placement = existing_authoring_record_placement_native(
                    self.target_handle_id,
                    target_form_id,
                )
                .ok();
                let target_key = conv_quest_runtime::QuestRecordKey::new(
                    "PACK",
                    package.target_form_key.format(&self.interner),
                );
                for _ in 0..topology.occurrences {
                    actual.emitted_records.push(target_key.clone());
                    if matches!(placement, Some(ExistingAuthoringRecordPlacement::TopLevel)) {
                        actual
                            .placements
                            .push(conv_quest_runtime::TopologyPlacement {
                                record: target_key.clone(),
                                group_path: vec!["GRUP:PACK".to_string()],
                            });
                    }
                }
                let record = read_record_relayout_by_form_key(
                    self.target_handle_id,
                    &package.target_form_key,
                    &self.schema_target,
                    &self.interner,
                    None,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} read target PACK for receipt audit: {error}",
                        admission.plan.component_id
                    ))
                })?;
                crate::skyrimse_fo4_runtime::package::verify_skyrim_pack_record_receipt(
                    &package.lowering,
                    &record,
                    package.source_form_key,
                    package.target_form_key,
                    package.target_template,
                    &package.reference_mappings,
                    &package.template_evidence,
                    &package.materialization.receipt,
                    &self.interner,
                )
                .map_err(|reason| {
                    RunError::InvalidConfig(format!(
                        "{} post-fixup PACK receipt was damaged: {reason:?}",
                        admission.plan.component_id
                    ))
                })?;
            }
            for scene in self
                .legacy.skyrim_scene_projections
                .iter()
                .filter(|scene| scene.receipt.component_id == admission.plan.component_id)
            {
                let target_form_key = scene.record.form_key;
                let topology = crate::target_write::existing_record_topology_native(
                    self.target_handle_id,
                    target_form_key,
                    "SCEN",
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                let target_form_id = encode_form_key_for_handle(
                    self.target_handle_id,
                    target_form_key,
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                let placement = existing_authoring_record_placement_native(
                    self.target_handle_id,
                    target_form_id,
                )
                .ok();
                let expected_parent =
                    FormKey::parse(&scene.receipt.target_parent_quest.form_key, &self.interner)
                        .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                let expected_parent_form_id = encode_form_key_for_handle(
                    self.target_handle_id,
                    expected_parent,
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                for _ in 0..topology.occurrences {
                    actual
                        .emitted_records
                        .push(scene.receipt.target_scene.clone());
                    if matches!(
                        placement,
                        Some(ExistingAuthoringRecordPlacement::QuestChild {
                            parent_quest_form_id
                        }) if parent_quest_form_id == expected_parent_form_id
                    ) {
                        actual.placements.push(
                            crate::skyrimse_fo4_runtime::scene::scene_placement(
                                &scene.receipt.target_scene,
                                &scene.receipt.target_parent_quest,
                            ),
                        );
                    }
                }
                let record = read_record_relayout_by_form_key(
                    self.target_handle_id,
                    &target_form_key,
                    &self.schema_target,
                    &self.interner,
                    None,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "{} read target SCEN for receipt audit: {error}",
                        admission.plan.component_id
                    ))
                })?;
                scene
                    .receipt
                    .validate_materialized(
                        &record,
                        &scene.parent_quest,
                        scene.group_type,
                        &scene.pending_vmad,
                    )
                    .map_err(|error| {
                        RunError::InvalidConfig(format!(
                            "{} post-fixup SCEN receipt was damaged: {error}",
                            admission.plan.component_id
                        ))
                    })?;
            }
            for dialogue in self
                .legacy.skyrim_dialogue_projections
                .iter()
                .filter(|dialogue| dialogue.component_id == admission.plan.component_id)
            {
                use crate::skyrimse_fo4_runtime::dialogue::SkyrimDialogueTopologyKind;
                let expected_records = dialogue
                    .projection
                    .top_level
                    .iter()
                    .chain(&dialogue.projection.quest_children)
                    .chain(
                        dialogue
                            .projection
                            .topic_children
                            .iter()
                            .map(|info| &info.record),
                    )
                    .collect::<Vec<_>>();
                let mut reopened = Vec::with_capacity(expected_records.len());
                let mut topic_parent_by_info = HashMap::new();
                for expected_record in expected_records {
                    let edge = dialogue
                        .projection
                        .receipt
                        .topology
                        .iter()
                        .find(|edge| edge.target_child == expected_record.form_key)
                        .ok_or_else(|| {
                            RunError::InvalidConfig(format!(
                                "{} dialogue target {} has no frozen topology",
                                admission.plan.component_id,
                                expected_record.form_key.format(&self.interner)
                            ))
                        })?;
                    let topology = crate::target_write::existing_record_topology_native(
                        self.target_handle_id,
                        expected_record.form_key,
                        expected_record.sig.as_str(),
                        &self.interner,
                    )
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                    let target_form_id = encode_form_key_for_handle(
                        self.target_handle_id,
                        expected_record.form_key,
                        &self.interner,
                    )
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                    let placement = existing_authoring_record_placement_native(
                        self.target_handle_id,
                        target_form_id,
                    )
                    .ok();
                    let target_key = conv_quest_runtime::QuestRecordKey::new(
                        expected_record.sig.as_str(),
                        expected_record.form_key.format(&self.interner),
                    );
                    let expected_parent_form_id = encode_form_key_for_handle(
                        self.target_handle_id,
                        edge.target_parent,
                        &self.interner,
                    )
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                    for _ in 0..topology.occurrences {
                        actual.emitted_records.push(target_key.clone());
                        let path = match (edge.kind, placement) {
                            (
                                SkyrimDialogueTopologyKind::TopLevel,
                                Some(ExistingAuthoringRecordPlacement::TopLevel),
                            ) => Some(vec!["GRUP:DLVW".to_string()]),
                            (
                                SkyrimDialogueTopologyKind::QuestChild,
                                Some(ExistingAuthoringRecordPlacement::QuestChild {
                                    parent_quest_form_id,
                                }),
                            ) if parent_quest_form_id == expected_parent_form_id => Some(vec![
                                "QUST".to_string(),
                                edge.target_parent.format(&self.interner),
                                "children:10".to_string(),
                            ]),
                            (
                                SkyrimDialogueTopologyKind::TopicChild,
                                Some(ExistingAuthoringRecordPlacement::TopicChild {
                                    parent_dialogue_form_id,
                                }),
                            ) if parent_dialogue_form_id == expected_parent_form_id => {
                                topic_parent_by_info
                                    .insert(expected_record.form_key, edge.target_parent);
                                Some(vec![
                                    "DIAL".to_string(),
                                    edge.target_parent.format(&self.interner),
                                    "children:7".to_string(),
                                ])
                            }
                            _ => None,
                        };
                        if let Some(group_path) = path {
                            actual
                                .placements
                                .push(conv_quest_runtime::TopologyPlacement {
                                    record: target_key.clone(),
                                    group_path,
                                });
                        }
                    }
                    for (field, table, string_id) in
                        crate::target_write::existing_localized_string_occurrences_native(
                            self.target_handle_id,
                            expected_record.form_key,
                            expected_record.sig.as_str(),
                            &self.interner,
                        )
                        .map_err(|error| RunError::InvalidConfig(error.to_string()))?
                    {
                        actual.localized_strings.push(
                            conv_quest_runtime::LocalizedStringReceipt {
                                owner: target_key.clone(),
                                field,
                                table,
                                string_id,
                            },
                        );
                    }
                    reopened.push(
                        read_record_relayout_by_form_key(
                            self.target_handle_id,
                            &expected_record.form_key,
                            &self.schema_target,
                            &self.interner,
                            None,
                        )
                        .map_err(|error| {
                            RunError::InvalidConfig(format!(
                                "{} read target dialogue record for receipt audit: {error}",
                                admission.plan.component_id
                            ))
                        })?,
                    );
                }
                dialogue
                    .projection
                    .receipt
                    .validate_materialized(&reopened, &topic_parent_by_info)
                    .map_err(|error| {
                        RunError::InvalidConfig(format!(
                            "{} post-fixup dialogue receipt was damaged: {error}",
                            admission.plan.component_id
                        ))
                    })?;
            }
            let mut story_route_validated = false;
            if let Some(story) = self
                .legacy.skyrim_story_manager_projections
                .iter()
                .find(|story| story.component_id == admission.plan.component_id)
            {
                let story_projection = story.projection.as_ref().ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "{} Story Manager route was not committed before fixups",
                        admission.plan.component_id
                    ))
                })?;
                for expected_record in &story_projection.records {
                    let target_key = conv_quest_runtime::QuestRecordKey::new(
                        expected_record.sig.as_str(),
                        expected_record.form_key.format(&self.interner),
                    );
                    let topology = crate::target_write::existing_record_topology_native(
                        self.target_handle_id,
                        expected_record.form_key,
                        expected_record.sig.as_str(),
                        &self.interner,
                    )
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                    let target_form_id = encode_form_key_for_handle(
                        self.target_handle_id,
                        expected_record.form_key,
                        &self.interner,
                    )
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                    let placement = existing_authoring_record_placement_native(
                        self.target_handle_id,
                        target_form_id,
                    )
                    .ok();
                    for _ in 0..topology.occurrences {
                        actual.emitted_records.push(target_key.clone());
                        if matches!(placement, Some(ExistingAuthoringRecordPlacement::TopLevel)) {
                            actual
                                .placements
                                .push(conv_quest_runtime::TopologyPlacement {
                                    record: target_key.clone(),
                                    group_path: vec![format!(
                                        "GRUP:{}",
                                        expected_record.sig.as_str()
                                    )],
                                });
                        }
                    }
                    let reopened = read_record_relayout_by_form_key(
                        self.target_handle_id,
                        &expected_record.form_key,
                        &self.schema_target,
                        &self.interner,
                        None,
                    )
                    .map_err(|error| {
                        RunError::InvalidConfig(format!(
                            "{} read projected Story Manager {}: {error}",
                            admission.plan.component_id,
                            expected_record.sig.as_str()
                        ))
                    })?;
                    if reopened.sig != expected_record.sig
                        || reopened.form_key != expected_record.form_key
                        || reopened.eid != expected_record.eid
                        || reopened.flags != expected_record.flags
                        || reopened.fields != expected_record.fields
                        || reopened.warnings != expected_record.warnings
                    {
                        return Err(RunError::InvalidConfig(format!(
                            "{} post-fixup Story Manager {} receipt was damaged",
                            admission.plan.component_id,
                            expected_record.sig.as_str()
                        )));
                    }
                }
                let expected_route = &story_projection.route_receipt.route;
                if admission
                    .plan
                    .expected_receipt
                    .routes
                    .contains(expected_route)
                    && authoring
                        .as_ref()
                        .is_some_and(|record| !authoring_quest_starts_enabled(record))
                {
                    actual.routes.push(expected_route.clone());
                    story_route_validated = true;
                }
            }
            if let Some(authoring) = authoring.as_ref() {
                for (script_class, property_names) in
                    authoring_top_level_vmad_script_attachments(authoring)
                        .map_err(|error| RunError::InvalidConfig(error.to_string()))?
                {
                    let matching = admission
                        .plan
                        .expected_receipt
                        .vmad_attachments
                        .iter()
                        .filter(|attachment| {
                            attachment.owner == projection.target_quest
                                && attachment.script_class.eq_ignore_ascii_case(&script_class)
                                && attachment.property_names == property_names
                        })
                        .collect::<Vec<_>>();
                    if let [attachment] = matching.as_slice() {
                        actual.vmad_attachments.push((*attachment).clone());
                    } else {
                        actual
                            .vmad_attachments
                            .push(conv_quest_runtime::VmadAttachmentReceipt {
                                owner: projection.target_quest.clone(),
                                script_class,
                                property_names,
                                compiler_evidence_id: String::new(),
                            });
                    }
                }
            }
            if !story_route_validated
                && authoring
                    .as_ref()
                    .is_some_and(authoring_quest_starts_enabled)
            {
                actual
                    .routes
                    .extend(admission.plan.expected_receipt.routes.iter().cloned());
            }
            let comparison = conv_quest_runtime::compare_post_fixup_receipt(
                &admission.plan.expected_receipt,
                &actual,
            );
            if !comparison.intact {
                return Err(RunError::InvalidConfig(format!(
                    "{} post-fixup quest runtime receipt was damaged: {}",
                    admission.plan.component_id,
                    serde_json::to_string(&comparison.required_damage).unwrap_or_default()
                )));
            }
        }
        self.legacy.skyrim_minimal_quest_receipts_finalized = true;
        Ok(())
    }

    fn reconcile_fnv_quest_runtime_post_fixup_receipts(&mut self) -> Result<(), RunError> {
        if self.legacy.fnv_quest_runtime_receipts_finalized {
            return Ok(());
        }
        if self.legacy.fnv_quest_runtime_component_plans.is_empty() {
            self.legacy.fnv_quest_runtime_receipts_finalized = true;
            return Ok(());
        }
        if self.legacy.fnv_quest_runtime_component_plans.len()
            != self.legacy.fnv_quest_runtime_expected_receipts.len()
        {
            return Err(RunError::InvalidConfig(
                "FNV quest runtime retained plan/receipt counts differ".to_string(),
            ));
        }
        validate_fnv_synthetic_target_set(
            &self.legacy.fnv_quest_runtime_expected_receipts,
            &self.legacy.fnv_quest_runtime_synthetic_targets,
        )
        .map_err(|error| RunError::InvalidConfig(error.to_string()))?;

        let plans = self.legacy.fnv_quest_runtime_component_plans.clone();
        for (plan, frozen) in plans.iter().zip(&self.legacy.fnv_quest_runtime_expected_receipts) {
            if &plan.expected_receipt != frozen {
                return Err(RunError::InvalidConfig(format!(
                    "{} frozen FNV quest runtime receipt changed after admission",
                    plan.component_id
                )));
            }
            let expected =
                resolve_fnv_expected_receipt(frozen, &self.legacy.fnv_quest_runtime_synthetic_targets)
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let mut actual = conv_quest_runtime::QuestRuntimePostFixupReceipt::default();
            let mut authoring_records = BTreeMap::new();
            let target_is_localized = plugin_header_flags_native(self.target_handle_id)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?
                & 0x0000_0080
                != 0;

            for record in &expected.emitted_records {
                let target = parse_legacy_or_native_form_key(&record.form_key, &self.interner)
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                let topology = crate::target_write::existing_record_topology_native(
                    self.target_handle_id,
                    target,
                    &record.signature,
                    &self.interner,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                actual
                    .emitted_records
                    .extend(std::iter::repeat_n(record.clone(), topology.occurrences));

                let target_form_id =
                    encode_form_key_for_handle(self.target_handle_id, target, &self.interner)
                        .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                if let Ok(placement) = existing_authoring_record_placement_native(
                    self.target_handle_id,
                    target_form_id,
                ) {
                    for expected_placement in expected
                        .placements
                        .iter()
                        .filter(|candidate| candidate.record == *record)
                    {
                        if expected_placement_matches(
                            expected_placement,
                            placement,
                            self.target_handle_id,
                            &self.interner,
                        )
                        .map_err(|error| RunError::InvalidConfig(error.to_string()))?
                        {
                            actual.placements.extend(std::iter::repeat_n(
                                expected_placement.clone(),
                                topology.occurrences,
                            ));
                        }
                    }
                }

                if target_is_localized {
                    for (field, table, string_id) in
                        crate::target_write::existing_localized_string_occurrences_native(
                            self.target_handle_id,
                            target,
                            &record.signature,
                            &self.interner,
                        )
                        .map_err(|error| RunError::InvalidConfig(error.to_string()))?
                    {
                        actual.localized_strings.push(
                            conv_quest_runtime::LocalizedStringReceipt {
                                owner: record.clone(),
                                field,
                                table,
                                string_id,
                            },
                        );
                    }
                }

                let plugin = self.interner.resolve(target.plugin).ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "{} target plugin is unresolved",
                        record.form_key
                    ))
                })?;
                let authoring_key = format!("{plugin}:{:06X}", target.local);
                let authoring = esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_value_json(
                    self.target_handle_id,
                    &authoring_key,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "read FNV quest runtime record {authoring_key}: {error}"
                    ))
                })?;
                authoring_records.insert(record.clone(), authoring);
            }

            for owner in expected
                .vmad_attachments
                .iter()
                .map(|attachment| &attachment.owner)
                .chain(expected.routes.iter().map(|route| &route.quest))
            {
                if authoring_records.contains_key(owner) {
                    continue;
                }
                let target = parse_legacy_or_native_form_key(&owner.form_key, &self.interner)
                    .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                let plugin = self.interner.resolve(target.plugin).ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "{} target plugin is unresolved",
                        owner.form_key
                    ))
                })?;
                let authoring_key = format!("{plugin}:{:06X}", target.local);
                let authoring = esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_value_json(
                    self.target_handle_id,
                    &authoring_key,
                )
                .map_err(|error| {
                    RunError::InvalidConfig(format!(
                        "read FNV quest runtime external owner {authoring_key}: {error}"
                    ))
                })?;
                authoring_records.insert(owner.clone(), authoring);
            }

            for expected_script in &expected.scripts {
                let occurrences = self
                    .legacy.fnv_quest_runtime_compiler_evidence
                    .iter()
                    .filter(|evidence| {
                        evidence.compiled_success
                            && !evidence.relative_pex_path.trim().is_empty()
                            && evidence
                                .class_name
                                .eq_ignore_ascii_case(&expected_script.class_name)
                    })
                    .count();
                actual
                    .scripts
                    .extend(std::iter::repeat_n(expected_script.clone(), occurrences));
            }

            for (owner, authoring) in &authoring_records {
                let Some(authoring) = authoring else {
                    continue;
                };
                for (script_class, property_names) in authoring_script_attachments(authoring) {
                    let matching = expected
                        .vmad_attachments
                        .iter()
                        .filter(|attachment| {
                            attachment.owner == *owner
                                && attachment.script_class.eq_ignore_ascii_case(&script_class)
                                && attachment.property_names == property_names
                        })
                        .collect::<Vec<_>>();
                    if let [attachment] = matching.as_slice() {
                        actual.vmad_attachments.push((*attachment).clone());
                    } else {
                        actual
                            .vmad_attachments
                            .push(conv_quest_runtime::VmadAttachmentReceipt {
                                owner: owner.clone(),
                                script_class,
                                property_names,
                                compiler_evidence_id: String::new(),
                            });
                    }
                }
            }

            for route in &expected.routes {
                if authoring_records
                    .get(&route.quest)
                    .and_then(Option::as_ref)
                    .is_some_and(authoring_quest_starts_enabled)
                {
                    actual.routes.push(route.clone());
                }
            }

            let comparison = conv_quest_runtime::compare_post_fixup_receipt(&expected, &actual);
            if !comparison.intact {
                return Err(RunError::InvalidConfig(format!(
                    "{} post-fixup FNV quest runtime receipt was damaged: {}",
                    plan.component_id,
                    serde_json::to_string(&comparison.required_damage).unwrap_or_default()
                )));
            }
        }
        self.legacy.fnv_quest_runtime_receipts_finalized = true;
        Ok(())
    }



    pub(crate) fn emit_story_manager_subset(
        &mut self,
    ) -> Result<crate::phase::story_manager::StoryManagerEmitStats, RunError> {
        let mut emit_stats = crate::phase::story_manager::StoryManagerEmitStats::default();
        if self.source == Game::SkyrimSe && self.target == Game::Fo4 {
            if self.legacy.skyrim_story_manager_projections.is_empty() {
                return Ok(emit_stats);
            }
            if self.legacy.skyrim_minimal_quest_compiler_evidence.len()
                != self.legacy.skyrim_minimal_quest_projections.len()
            {
                return Err(RunError::InvalidConfig(
                    "Skyrim Story Manager commitment requires completed PSC/PEX evidence"
                        .to_string(),
                ));
            }
            let required_voice_lines = self
                .legacy.skyrim_dialogue_projections
                .iter()
                .map(|dialogue| dialogue.projection.receipt.voice_intents.len())
                .sum::<usize>();
            if required_voice_lines != 0
                && (self.legacy.skyrim_quest_runtime_voice_receipt.is_none()
                    || self.legacy.skyrim_quest_runtime_asset_copy_receipt.is_none())
            {
                return Err(RunError::InvalidConfig(
                    "Skyrim Story Manager commitment requires reconciled voice/LIP assets"
                        .to_string(),
                ));
            }
            for index in 0..self.legacy.skyrim_story_manager_projections.len() {
                if self.legacy.skyrim_story_manager_projections[index]
                    .projection
                    .is_some()
                {
                    continue;
                }
                let live = self.legacy.skyrim_story_manager_projections[index].clone();
                let plan = self
                    .legacy.skyrim_runtime_capability_plan
                    .as_ref()
                    .and_then(|capability| {
                        capability
                            .minimal_quests
                            .values()
                            .find(|admission| admission.plan.component_id == live.component_id)
                    })
                    .map(|admission| admission.plan.clone())
                    .ok_or_else(|| {
                        RunError::InvalidConfig(format!(
                            "{} has no admitted Story Manager component plan",
                            live.component_id
                        ))
                    })?;
                let mut projection =
                    crate::skyrimse_fo4_runtime::story_manager::project_story_manager_chain(
                        &live.source_records,
                        &plan,
                        &live.event_mapping,
                        &self.interner,
                    )
                    .map_err(|error| {
                        RunError::InvalidConfig(format!(
                            "{} Story Manager projection rejected: {error}",
                            live.component_id
                        ))
                    })?;
                for record in &projection.records {
                    add_record_native(
                        self.target_handle_id,
                        record.clone(),
                        &self.schema_target,
                        &self.interner,
                    )
                    .map_err(|error| {
                        RunError::InvalidConfig(format!(
                            "{} emit projected {}: {error}",
                            live.component_id,
                            record.sig.as_str()
                        ))
                    })?;
                    emit_stats.translate.records_translated += 1;
                    emit_stats.translate.signature_entry(record.sig).translated += 1;
                }
                projection.records = projection
                    .records
                    .iter()
                    .map(|record| {
                        read_record_relayout_by_form_key(
                            self.target_handle_id,
                            &record.form_key,
                            &self.schema_target,
                            &self.interner,
                            None,
                        )
                        .map_err(|error| {
                            RunError::InvalidConfig(format!(
                                "{} freeze emitted Story Manager {} receipt: {error}",
                                live.component_id,
                                record.sig.as_str()
                            ))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let admission = self
                    .legacy.skyrim_runtime_capability_plan
                    .as_mut()
                    .and_then(|capability| {
                        capability
                            .minimal_quests
                            .values_mut()
                            .find(|admission| admission.plan.component_id == live.component_id)
                    })
                    .expect("Story Manager admission exists after projection");
                admission
                    .plan
                    .expected_receipt
                    .routes
                    .insert(projection.route_receipt.route.clone());
                self.legacy.skyrim_story_manager_projections[index].projection = Some(projection);
                emit_stats.selected_nodes += live
                    .source_records
                    .iter()
                    .filter(|record| matches!(record.sig.as_str(), "SMEN" | "SMBN" | "SMQN"))
                    .count() as u32;
            }
            return Ok(emit_stats);
        }
        if !matches!(self.source, Game::Fo76 | Game::Starfield) || self.target != Game::Fo4 {
            return Ok(emit_stats);
        }
        if self.mapper_state.is_none() {
            self.init_mapper_state()?;
        }
        let report = self
            .run_world_rules(conv_world::story_manager::FACTORY)
            .map_err(|e| RunError::InvalidConfig(e.to_string()))?;
        for line in &report.diagnostics {
            let line = self.interner.resolve(*line).unwrap_or_default().to_string();
            let (kind, message) = line.split_once('\t').unwrap_or(("story_manager", line.as_str()));
            let kind = self.interner.intern(kind);
            self.decisions.push(Decision { kind, message: message.to_string() });
        }
        let unresolved = std::mem::take(&mut self.world_state.emitted_unresolved_refs);
        if self.config.is_whole_plugin {
            for ((source_plugin, source_local), (owner_plugin, owner_local), sig) in unresolved {
                let source_ref = FormKey { local: source_local, plugin: self.interner.intern(&source_plugin) };
                let owner = crate::full_plugin::RefOwner {
                    owner: FormKey { local: owner_local, plugin: self.interner.intern(&owner_plugin) },
                    owner_sig: SigCode(sig),
                };
                self.full_plugin_state.capture_unresolved_ref(source_ref, owner);
            }
        }
        let message = report.message.and_then(|m| self.interner.resolve(m)).unwrap_or_default().to_string();
        let count = |key: &str| {
            message
                .split(' ')
                .find_map(|pair| pair.strip_prefix(key)?.strip_prefix('=')?.parse::<u32>().ok())
                .unwrap_or(0)
        };
        emit_stats.selected_nodes = count("selected");
        emit_stats.skipped_nodes = count("skipped");
        emit_stats.quests_changed = count("quests_changed");
        emit_stats.translate.records_translated = count("added");
        emit_stats.translate.records_vanilla_remapped = count("vanilla_remapped");
        emit_stats.translate.records_deferred = count("deferred");
        emit_stats.translate.records_failed = count("failed");
        Ok(emit_stats)
    }


    /// Converts FO76 interior cells, their persistent and temporary children and interior NAVM into the FO4 target. A no-op
    /// unless the pair is FO76 to FO4. Cells translate first, then children of translated cells, persistent before temporary.
    pub fn emit_interior_cells(&mut self, carry_previs: bool) -> Result<TranslateStats, RunError> {
        interior_batches::emit(self, carry_previs)
    }

    /// Translates source NAVM records into existing projected target CELL child groups. This bypasses the normal
    /// `skip_records` entry for NAVM, but only for this structured writer.
    pub fn emit_projected_navmeshes(&mut self) -> Result<TranslateStats, RunError> {
        if self.target != Game::Fo4 || !matches!(self.source, Game::Fo76 | Game::Fnv | Game::Fo3) {
            return Ok(TranslateStats::default());
        }
        if self.mapper_state.is_none() {
            self.init_mapper_state()?;
        }
        self.translate_projected_navmeshes()
    }

    pub fn prepare_terrain_navmesh_graft(
        &mut self,
        prior_plugin_path: &Path,
    ) -> Result<usize, RunError> {
        if self.source != Game::Fo76 || self.target != Game::Fo4 {
            return Ok(0);
        }

        let handle = OwnedPluginHandle::load_compact_placed_records(
            prior_plugin_path,
            self.target.as_str(),
            None,
        )?;
        let object_ids =
            esp_authoring_core::plugin_runtime::graft_terrain_navmesh_object_ids_from_handle(
                handle.id(),
            )
            .map_err(|error| RunError::InvalidConfig(format!("graft_terrain:{error}")))?;

        self.generated_object_id_reservations
            .extend(object_ids.iter().copied());
        if let Some(state) = self.mapper_state.as_mut() {
            state.converter_ids.adopt_registry_ids(&self.config.output_plugin_name, object_ids.iter().copied()).map_err(RunError::InvalidConfig)?;
            let mut mapper = FormKeyMapper::from_state(state, &self.interner);
            mapper.reserve_generated_object_ids(object_ids.iter().copied());
        }
        Ok(object_ids.len())
    }

    /// Grafts exterior terrain, navmesh and terrain-texture records from a prior FO4 output ESM (`prior_handle_id`) instead of
    /// regenerating them. NAVM maps as in `emit_projected_navmeshes`; grafted records bypass the mapper, so every grafted object-id is reserved.
    pub fn graft_terrain_navmesh(
        &mut self,
        prior_handle_id: u64,
    ) -> Result<TranslateStats, RunError> {
        if self.source != Game::Fo76 || self.target != Game::Fo4 {
            return Ok(TranslateStats::default());
        }
        if self.mapper_state.is_none() {
            self.init_mapper_state()?;
        }

        let navm = SigCode::from_str("NAVM")
            .map_err(|e| RunError::InvalidConfig(format!("NAVM signature: {e}")))?;
        let navm_fks = iter_form_keys_of_sig(self.source_handle_id, navm, &mut self.interner)?;
        {
            let state = self
                .mapper_state
                .as_mut()
                .expect("mapper_state initialized before terrain graft");
            let mut mapper = FormKeyMapper::from_state(state, &self.interner);
            for &fk in &navm_fks {
                mapper.try_allocate_or_resolve(fk, None, navm).map_err(RunError::InvalidConfig)?;
            }
        }

        // Same game and masters as the cached FO4 output, so this is a structural clone, not a conversion.
        let report = esp_authoring_core::plugin_runtime::graft_terrain_navmesh_from_handle(
            prior_handle_id,
            self.target_handle_id,
        )
        .map_err(|e| RunError::InvalidConfig(format!("graft_terrain:{e}")))?;

        {
            let state = self
                .mapper_state
                .as_mut()
                .expect("mapper_state initialized before terrain graft");
            let mut mapper = FormKeyMapper::from_state(state, &self.interner);
            mapper.reserve_object_ids(report.object_ids.iter().copied());
        }

        for warning in &report.warnings {
            let w = self.interner.intern(&format!("graft_terrain: {warning}"));
            self.warnings.push(w);
        }

        let added =
            (report.cells + report.lands + report.navms + report.txst + report.ltex + report.gras)
                as u32;
        Ok(TranslateStats {
            records_translated: added,
            records_failed: report.warnings.len() as u32,
            ..TranslateStats::default()
        })
    }

    fn translate_projected_navmeshes(&mut self) -> Result<TranslateStats, RunError> {
        use conv_translate::driver::{Cand, Disposition};
        let mut bridge = crate::subset_bridge::Bridge::open(self)?;
        let source = bridge.world.source.clone();
        let ids: Vec<u32> = source.form_ids(b"NAVM").to_vec();
        if ids.is_empty() {
            return Ok(TranslateStats::default());
        }
        let legacy = matches!(self.source, Game::Fnv | Game::Fo3);
        let mut options = conv_translate_stage::subset::SubsetOptions { ignore_skip: true, ephemeral: true, ..Default::default() };
        if legacy {
            let batch = Arc::new(
                crate::legacy_fallout_navmesh::prepare_legacy_fallout_navmeshes(&source, &ids)
                    .map_err(|error| RunError::InvalidConfig(format!("legacy_fallout_navmesh:{error}")))?,
            );
            options.before.push(Box::new(move |w: &conv_translate::world::World, c: &mut Cand| batch.install(w, c)));
            options.navmesh_cleanup = Some(conv_translate::driver::nvnm::Cleanup::LegacyFallout);
        }

        let whole_plugin_names =
            if self.config.is_whole_plugin && self.config.target_master_names.is_empty() {
                self.target_master_plugin_names()
            } else {
                Vec::new()
            };
        let target_master_names = target_master_names_for_skip(&self.config, whole_plugin_names);
        let target_master_syms: FxHashSet<Sym> = intern_plugin_names(&target_master_names, &self.interner);
        let first_target_master_sym = target_master_names.first().map(|name| self.interner.intern(name));
        let projected_navmesh_offset = self.config.projected_navmesh_offset;

        let crate::subset_bridge::Bridge { world, persisted, emitter, .. } = &mut bridge;
        let mut session = conv_translate_stage::subset::Session::open(world, persisted, options).map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        {
            let keys: Vec<_> = ids.iter().filter_map(|raw| session.world().source_key(*raw)).collect();
            let mut mapper = session.mapper();
            for key in keys {
                mapper.try_allocate_or_resolve(key, None, *b"NAVM").map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            }
        }
        let records: Vec<([u8; 4], u32)> = ids.iter().map(|id| (*b"NAVM", *id)).collect();
        let mut cands = session.translate(&records, None);

        let navm = SigCode(*b"NAVM");
        let mut stats = TranslateStats::default();
        let names = session.world().names.clone();
        // Each record is encoded as it is accepted; only what the outcome loop reads is kept.
        let mut prepared: Vec<NavmCapture> = Vec::with_capacity(cands.len());
        let mut records: Vec<conv_core::plugin::Rec> = Vec::with_capacity(cands.len());
        for mut c in cands.drain(..) {
            stats.signature_entry(navm).seen += 1;
            crate::subset_bridge::absorb(self, &names, &c);
            let sig = SigCode(c.source_sig);
            match c.disposition {
                Disposition::Translated => {}
                Disposition::Dropped => {
                    stats.records_dropped += 1;
                    stats.signature_entry(sig).dropped += 1;
                    continue;
                }
                Disposition::Deferred => {
                    stats.records_deferred += 1;
                    stats.signature_entry(sig).deferred += 1;
                    continue;
                }
                Disposition::Failed => {
                    stats.records_failed += 1;
                    stats.signature_entry(sig).failed += 1;
                    continue;
                }
                Disposition::VanillaRemapped => {
                    stats.records_vanilla_remapped += 1;
                    stats.signature_entry(sig).vanilla_remapped += 1;
                    continue;
                }
            }
            if legacy && c.rec.position(b"NVNM").is_none() {
                self.warnings.push(self.interner.intern("legacy_fallout_navmesh:target normalization dropped NVNM"));
                stats.records_failed += 1;
                stats.signature_entry(sig).failed += 1;
                continue;
            }
            if let Err(e) = crate::target_write::offset_record_nvnm_geometry(&mut c.rec, projected_navmesh_offset) {
                self.warnings.push(self.interner.intern(&format!("projected_navmesh_offset:{e}")));
                stats.records_failed += 1;
                stats.signature_entry(sig).failed += 1;
                continue;
            }
            records.push(session.emit(&c, emitter));
            prepared.push(NavmCapture::of(&c));
        }
        drop(cands);
        drop(session);
        bridge.close(self)?;
        drop(source);
        let outcomes = if records.is_empty() {
            Vec::new()
        } else {
            self.world_state.projected_navmeshes =
                Some(conv_core::world_state::ProjectedNavmeshes { records, outcomes: Vec::new() });
            self.run_world_rules(conv_world::projected::navmeshes::FACTORY)
                .map_err(|e| RunError::InvalidConfig(format!("projected_navmeshes:{e}")))?;
            self.world_state.projected_navmeshes.take().map(|emit| emit.outcomes).unwrap_or_default()
        };
        for (processed, (c, outcome)) in prepared.iter().zip(outcomes).enumerate() {
            let source_fk = crate::subset_bridge::run_key(&self.interner, &names, c.source);
            match outcome {
                Ok(true) => {
                    if self.config.is_whole_plugin {
                        self.capture_full_plugin_raw_record(c, &names, &target_master_syms, first_target_master_sym);
                    }
                    stats.records_translated += 1;
                    stats.signature_entry(navm).translated += 1;
                }
                Ok(false) => {
                    let w = self.interner.intern(&format!(
                        "projected_navmesh_skipped:{}",
                        form_key_to_read_str(&source_fk, &self.interner)
                    ));
                    self.warnings.push(w);
                    stats.records_dropped += 1;
                    stats.signature_entry(navm).dropped += 1;
                }
                Err(e) => {
                    let w = self.interner.intern(&format!("projected_navmesh_write:{e}"));
                    self.warnings.push(w);
                    stats.records_failed += 1;
                    stats.signature_entry(navm).failed += 1;
                }
            }
            if (processed + 1) % 1000 == 0
                && let Some(cb) = self.progress_callback.as_ref()
                && !cb(ProgressEvent::RecordsProcessed((processed + 1) as u64))
            {
                return Err(RunError::Cancelled);
            }
        }

        if self.config.is_whole_plugin {
            let warning = format!(
                "full_plugin_state:unresolved_refs={};target_master_refs={}",
                self.full_plugin_state.unresolved_ref_count(),
                self.full_plugin_state.target_master_ref_count()
            );
            let sym = self.interner.intern(&warning);
            self.warnings.push(sym);
        }

        Ok(stats)
    }

    /// Captures a written record's raw form: signature, FormRefs still in the source plugin, FormRefs into target masters,
    /// and raw master-0 refs of untyped `XLCN`/`XEZN`/`XAPR`.
    fn capture_full_plugin_raw_record(
        &mut self,
        c: &NavmCapture,
        names: &conv_translate::site::PluginNames,
        target_master_syms: &FxHashSet<Sym>,
        first_target_master_sym: Option<Sym>,
    ) {
        let key = |k| crate::subset_bridge::run_key(&self.interner, names, k);
        let owner = crate::full_plugin::RefOwner { owner: key(c.key), owner_sig: SigCode(c.sig) };
        let source_plugin = key(c.source).plugin;
        let state = &mut self.full_plugin_state;
        state.record_translated(owner.owner_sig);
        for fk in c.refs.iter().map(|k| key(*k)) {
            if fk.plugin == source_plugin {
                state.capture_unresolved_ref(fk, owner);
            } else if target_master_syms.contains(&fk.plugin) {
                state.capture_target_master_ref(fk, owner);
            }
        }
        let Some(first) = first_target_master_sym else { return };
        for raw in &c.raw_refs {
            state.capture_target_master_ref(FormKey { local: raw & 0x00FF_FFFF, plugin: first }, owner);
        }
    }








    /// Rebuilds the top-level FO4 NAVI record from the finalized target NAVM graph. The rule's stats line goes to the run's warnings.
    pub fn rebuild_projected_navi(&mut self) -> Result<TranslateStats, RunError> {
        let report = self
            .run_world_rules(conv_world::navi::FACTORY)
            .map_err(|e| RunError::InvalidConfig(e.to_string()))?;
        let mut stats = TranslateStats::default();
        let Some(message) = report.message else {
            return Ok(stats);
        };
        let line = self.interner.resolve(message).unwrap_or_default().to_string();
        let count = |key: &str| -> u32 {
            line.split(' ')
                .find_map(|field| field.strip_prefix(key)?.strip_prefix('=')?.parse::<u32>().ok())
                .unwrap_or(0)
        };
        stats.records_translated = count("records_added") + count("records_replaced");
        stats.records_dropped = count("records_removed").saturating_sub(count("records_replaced"));
        stats.warnings = count("warnings");
        for line in report.diagnostics.iter().filter_map(|d| self.interner.resolve(*d)) {
            eprintln!("{line}");
        }
        self.warnings.push(message);
        Ok(stats)
    }

    pub fn translate(&mut self) -> Result<TranslateStats, RunError> {
        crate::translate_stage::translate_all(self)
    }

    /// Drops the FK remap state to free memory. Call only after fixups; `translate_all` and `apply_fixups_v2` rebuild it.
    pub fn release_remap_state(&mut self) {
        if let Some(mut state) = self.mapper_state.take() {
            if let Some(warning) = crate::window_ids::window_warning(&state) {
                let warning = self.interner.intern(&format!("converter ids: {warning}"));
                self.warnings.push(warning);
            }
            self.released_converter_ids = Some(std::mem::take(&mut state.converter_ids));
        }
    }

    /// The run's keyed converter ids, for steps after the run and the regen's one registry write ([`crate::window_ids::write_run_ids`]).
    pub fn take_converter_ids(&mut self) -> Option<conv_core::converter_ids::ConverterIds> {
        self.released_converter_ids.take().or_else(|| self.mapper_state.as_mut().map(|state| std::mem::take(&mut state.converter_ids)))
    }

    /// The run's keyed converter ids in place, whether the mapper holds them or its release stashed them.
    pub fn converter_ids_mut(&mut self) -> Option<&mut conv_core::converter_ids::ConverterIds> {
        match self.mapper_state.as_mut() {
            Some(state) => Some(&mut state.converter_ids),
            None => self.released_converter_ids.as_mut(),
        }
    }

    /// Hands the run the regen's keyed converter ids to continue, as if its own mapper had released them.
    pub fn give_converter_ids(&mut self, ids: conv_core::converter_ids::ConverterIds) {
        match self.mapper_state.as_mut() {
            Some(state) => state.converter_ids = ids,
            None => self.released_converter_ids = Some(ids),
        }
    }

    /// Fresh ids in the target: from the mapper's cursor while the run has one, else below every key the run's
    /// ids hold ([`crate::window_ids::WindowIds::after_run`]), else below the shipped registry.
    pub(crate) fn window_ids(&self) -> Result<crate::window_ids::WindowIds, String> {
        let plugin = &self.config.output_plugin_name;
        match (&self.mapper_state, &self.released_converter_ids) {
            (None, Some(ids)) => crate::window_ids::WindowIds::after_run(self.target_handle_id, ids, plugin),
            (mapper, _) => crate::window_ids::WindowIds::new(self.target_handle_id, mapper.as_ref(), plugin),
        }
    }



    /// A base `mapper_state` (preflight and master EditorIDs, no mappings) for structured writers that run without the translate mapper.
    pub(crate) fn init_mapper_state(&mut self) -> Result<(), RunError> {
        let (source_plugin_name, source_master_names) =
            match plugin_context_for_handle(self.source_handle_id) {
                Ok(context) => context,
                Err(e) => {
                    let w = self.interner.intern(&format!("source_context_error:{e}"));
                    self.warnings.push(w);
                    (String::new(), Vec::new())
                }
            };
        let target_master_names = if !self.config.target_master_names.is_empty() {
            self.config.target_master_names.clone()
        } else {
            match plugin_context_for_handle(self.target_handle_id) {
                Ok((_plugin_name, masters)) => masters,
                Err(e) => {
                    let w = self.interner.intern(&format!("target_context_error:{e}"));
                    self.warnings.push(w);
                    Vec::new()
                }
            }
        };
        let mapper_opts = MapperOptions {
            output_plugin_name: self.config.output_plugin_name.clone(),
            source_plugin_name,
            source_master_names,
            target_master_names,
            use_base_game_assets: self.config.use_base_game_assets,
            vanilla_remap_blocked_signatures: editor_id_vanilla_remap_blocked_sigs(
                self.source,
                self.target,
            ),
            vanilla_remap_blocked_source_form_keys:
                editor_id_vanilla_remap_blocked_source_form_keys(
                    self.source,
                    self.target,
                    &self.interner,
                ),
            shared_dna_remap_signatures: editor_id_shared_dna_remap_sigs(self.source, self.target),
            preserve_source_ids: self.config.preserve_source_ids,
            generated_object_id_floor: self.config.generated_object_id_floor,
            resolution_mode: if self.config.strict_mapper {
                conv_legacy_model::formkey_mapper::ResolutionMode::Strict
            } else {
                conv_legacy_model::formkey_mapper::ResolutionMode::DeferAndFixup
            },
        };

        if self.mapper_state.is_some() {
            let w = self
                .interner
                .intern("translate:mapper_state_already_set;rebuilding");
            self.warnings.push(w);
        }
        let preflight_eid_entries = mapper_entries_from_preflight(&self.config, &self.interner);
        let mut eid_entries = preflight_eid_entries.clone();
        let master_ids = self.master_handle_ids.clone();
        if !master_ids.is_empty() {
            self.emit_status(&format!(
                "  mapper: scanning {} master plugin(s) for editor-ids…",
                master_ids.len()
            ));
        }
        for master_id in master_ids {
            let master_started = std::time::Instant::now();
            match collect_eid_index(master_id, &self.schema_source, &mut self.interner) {
                Ok(entries) => {
                    let entry_count = entries.len();
                    eid_entries.extend(
                        entries.into_iter().map(|(eid, fk, sig)| {
                            (normalized_eid_sym(eid, &self.interner), fk, sig)
                        }),
                    );
                    self.emit_status(&format!(
                        "  mapper: master handle {} → {} editor-ids ({:.1}s)",
                        master_id,
                        entry_count,
                        master_started.elapsed().as_secs_f64()
                    ));
                }
                Err(e) => {
                    let w = self.interner.intern(&format!("eid_index_error:{e}"));
                    self.warnings.push(w);
                }
            }
        }
        let mut mapper_state = MapperState::new(eid_entries, mapper_opts);
        mapper_state
            .reserved_generated_object_ids
            .extend(self.generated_object_id_reservations.iter().copied());
        mapper_state
            .converter_ids
            .adopt_registry_ids(&self.config.output_plugin_name, self.generated_object_id_reservations.iter().copied())
            .map_err(RunError::InvalidConfig)?;
        self.mapper_state = Some(mapper_state);
        Ok(())
    }











    pub(crate) fn rebuild_full_plugin_worldspace_groups(&mut self) -> Result<(), RunError> {
        // Starfield's 100 m exterior cell has no integer relationship to FO4's 4096 units, so source topology cannot be
        // mirrored. It is re-latticed from the (already scaled) placed positions.
        if self.source == Game::Starfield && self.target == Game::Fo4 {
            return crate::starfield_worldspace::relattice_worldspaces(self);
        }
        if !self.config.is_whole_plugin {
            return Ok(());
        }
        if !supports_source_worldspace_topology_rebuild(self.source, self.target) {
            return Ok(());
        }

        let source_to_target_pairs = self
            .mapper_state
            .as_ref()
            .map(|state| {
                state
                    .source_to_target
                    .iter()
                    .map(|(&source, &target)| (source, target))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let raw_formid_mappings = crate::fo76_navmesh::raw_formid_mappings_for_context(
            source_to_target_pairs,
            &self.interner,
            self.source_handle_id,
            self.target_handle_id,
        )
        .map_err(|e| RunError::InvalidConfig(format!("rebuild_worldspace_groups:{e}")))?;
        let stats = rebuild_worldspace_groups_from_source_native(
            self.target_handle_id,
            self.source_handle_id,
            &raw_formid_mappings,
        )
        .map_err(|e| RunError::InvalidConfig(format!("rebuild_worldspace_groups:{e}")))?;
        let message = format!(
            "rebuild_worldspace_groups: groups_rebuilt={} records_nested={} flat_records_removed={}",
            stats.groups_rebuilt, stats.records_nested, stats.flat_records_removed,
        );
        let sym = self.interner.intern(&message);
        self.warnings.push(sym);
        Ok(())
    }

    pub(crate) fn target_master_plugin_names(&mut self) -> Vec<String> {
        let mut names = Vec::with_capacity(self.master_handle_ids.len());
        for &handle_id in &self.master_handle_ids {
            match plugin_name_for_handle(handle_id) {
                Ok(name) => names.push(name),
                Err(e) => {
                    let sym = self
                        .interner
                        .intern(&format!("full_plugin_master_name_error:{e}"));
                    self.warnings.push(sym);
                }
            }
        }
        names
    }

    /// Executes the canonical fixup segment plan: fused sweeps run the record visitors cleared for fusion, other fixups run as
    /// single-fixup segments.
    pub fn apply_fixups_v2(&mut self) -> Result<Vec<(String, FixupReport)>, FixupError> {
        let mapper_opts = MapperOptions {
            output_plugin_name: self.config.output_plugin_name.clone(),
            source_plugin_name: String::new(),
            source_master_names: Vec::new(),
            target_master_names: self.config.target_master_names.clone(),
            use_base_game_assets: self.config.use_base_game_assets,
            vanilla_remap_blocked_signatures: editor_id_vanilla_remap_blocked_sigs(
                self.source,
                self.target,
            ),
            vanilla_remap_blocked_source_form_keys: FxHashSet::default(),
            shared_dna_remap_signatures: editor_id_shared_dna_remap_sigs(self.source, self.target),
            preserve_source_ids: self.config.preserve_source_ids,
            generated_object_id_floor: self.config.generated_object_id_floor,
            resolution_mode: if self.config.strict_mapper {
                conv_legacy_model::formkey_mapper::ResolutionMode::Strict
            } else {
                conv_legacy_model::formkey_mapper::ResolutionMode::DeferAndFixup
            },
        };
        if self.mapper_state.is_none() {
            self.mapper_state = Some(MapperState::new([], mapper_opts));
        }

        let config = FixupConfig {
            strict: self.config.strict_mapper,
            preserve_source_ids: self.config.preserve_source_ids,
            use_base_game_assets: self.config.use_base_game_assets,
            is_whole_plugin: self.config.is_whole_plugin,
            root_sig: self.config.root_sig,
            skip_record_sigs: self.skip_record_sigs.clone(),
            mod_path: self.config.mod_path.clone(),
            source_extracted_dir: self.config.source_extracted_dir.clone(),
            additional_source_asset_roots: self.config.additional_source_asset_roots.clone(),
            legacy_music_tracks: self.config.legacy_music_tracks.clone(),
            target_extracted_dir: self.config.target_extracted_dir.clone(),
            target_assets: self.target_assets.clone(),
            target_master_handle_ids: self.master_handle_ids.clone(),
            target_schema: Some(Arc::clone(&self.schema_target)),
            source_schema: Some(Arc::clone(&self.schema_source)),
            asset_phases: self.config.asset_phases.clone(),
            defer_placed_child_ref_class: self.config.defer_placed_child_ref_class,
            frame_power_armor: self.config.frame_power_armor,
        };

        let cancel = Arc::clone(&self.cancel);
        let event_tx = self.event_tx.clone();
        let source_handle_id = self.source_handle_id;
        let target_handle_id = self.target_handle_id;

        let all_reports = {
            let interner = &self.interner;
            let mut mapper = FormKeyMapper::from_state(
                self.mapper_state
                    .as_mut()
                    .expect("mapper_state initialized above"),
                interner,
            );

            let mut ctx = FixupContext {
                source_handle_id,
                target_handle_id,
                schema_target: &self.schema_target,
                schema_source: &self.schema_source,
                skip_record_sigs: &self.skip_record_sigs,
                mod_path: self.config.mod_path.as_deref(),
                source_extracted_dir: self.config.source_extracted_dir.as_deref(),
                target_master_handle_ids: &self.master_handle_ids,
                config: &config,
            };

            let log_fixups_v2 = |message: String| {
                eprintln!("{message}");
                let _ = event_tx.try_send(crate::phase::PhaseEvent::Log {
                    phase: "fixups_v2",
                    level: crate::phase::LogLevel::Info,
                    message,
                });
            };
            let mut emit_progress =
                |name: &'static str,
                 iteration: u32,
                 status: &'static str,
                 report: Option<&FixupReport>| {
                    if status == "started" {
                        log_fixups_v2(format!("[fixups_v2] starting {name} iter={iteration}"));
                    } else if let Some(report) = report {
                        let action = if status == "skipped" {
                            "skipped"
                        } else {
                            "finished"
                        };
                        let message = report
                            .message
                            .and_then(|sym| interner.resolve(sym))
                            .map(|text| format!(" message={text}"))
                            .unwrap_or_default();
                        log_fixups_v2(format!(
                            "[fixups_v2] {action} {name} iter={iteration} changed={} dropped={} added={} warnings={} diagnostics={} elapsed_ms={} status_report={} scope={}{}",
                            report.records_changed,
                            report.records_dropped,
                            report.records_added,
                            report.warnings.len(),
                            report.diagnostics.len(),
                            report.elapsed_ms,
                            report.status.as_str(),
                            report.scope.as_str(),
                            message
                        ));
                        emit_fixup_warning_logs(
                            &event_tx,
                            "fixups_v2",
                            name,
                            iteration,
                            report,
                            interner,
                        );
                        emit_fixup_diagnostic_logs(
                            &event_tx,
                            "fixups_v2",
                            name,
                            iteration,
                            report,
                            interner,
                        );
                    }
                };

            let mut all_reports: Vec<(String, FixupReport)> = Vec::new();
            // Fixups never mutate master plugins, so master-derived gather products are shared across all sweeps of this run.
            let mut master_cache = crate::store2::visitor::MasterScanCache::default();
            let tap_handles = regen_taps::TapHandles {
                target: target_handle_id,
                source: Some(source_handle_id).filter(|id| *id != 0),
                masters: &self.master_handle_ids,
                mod_path: self.config.mod_path.as_deref(),
                source_game: self.source.as_str(),
                target_game: self.target.as_str(),
            };
            let mut tap_prev: Option<&'static str> = None;
            let mut rule_inputs = crate::rules_bridge::RuleInputs::default();
            crate::mapper_sidecar::tap_run_sidecar(mapper.state(), interner);
            let unresolved_source_refs =
                if config.is_whole_plugin { self.full_plugin_state.unresolved_source_refs(interner) } else { Vec::new() };
            let dropped_output_object_ids = self.legacy.fnv_skipped_targets.iter().map(|key| key.local).collect::<Vec<_>>();
            crate::full_plugin::tap_sidecar(&unresolved_source_refs, &dropped_output_object_ids, config.defer_placed_child_ref_class);
            for segment in crate::store2::fixups_v2::build_default_segment_plan() {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(FixupError::Cancelled);
                }
                let segment_started = std::time::Instant::now();
                let cache_before = crate::session::SESSION_CACHE_BUILD_NANOS.load(std::sync::atomic::Ordering::Relaxed);
                let reports_before = all_reports.len();
                // Only rule sets keep the encoded target valid; fixups and sweeps edit the handle directly.
                if !matches!(segment, crate::store2::fixups_v2::Segment::Rules(_)) {
                    rule_inputs.target_changed();
                }
                let (segment_kind, segment_name) = 'segment: { match &segment {
                    crate::store2::fixups_v2::Segment::Fixup(make) => {
                        let fixup = make();
                        let fixup_name = fixup.name();
                        log_fixups_v2(format!("[fixups_v2] queued {fixup_name}"));
                        let mut registry = FixupRegistry::new();
                        registry.register(fixup);
                        regen_taps::tap_with("fixup", fixup_name, regen_taps::When::Before, tap_prev, &tap_handles, Some(&|dir: &std::path::Path| mapper.state().to_table(interner).write(dir)));
                        let reports = registry
                            .run_all_with_progress_and_cancel_and_full_plugin_state(
                                &mut ctx,
                                &mut mapper,
                                &mut emit_progress,
                                Some(cancel.as_ref()),
                                Some(&self.full_plugin_state),
                            )?;
                        regen_taps::tap_with("fixup", fixup_name, regen_taps::When::After, None, &tap_handles, Some(&|dir: &std::path::Path| mapper.state().to_table(interner).write(dir)));
                        tap_prev = Some(fixup_name);
                        if reports.is_empty() {
                            log_fixups_v2(format!(
                                "[fixups_v2] skipped {fixup_name} reason=not_applicable"
                            ));
                        }
                        all_reports.extend(reports);
                        ("fixup", fixup_name)
                    }
                    crate::store2::fixups_v2::Segment::Rules(factory) => {
                        let name = factory.name;
                        log_fixups_v2(format!("[fixups_v2] queued {name}"));
                        regen_taps::tap_with("fixup", name, regen_taps::When::Before, tap_prev, &tap_handles, Some(&|dir: &std::path::Path| mapper.state().to_table(interner).write(dir)));
                        let started = std::time::Instant::now();
                        let handles = crate::rules_bridge::RuleHandles {
                            target: target_handle_id,
                            source: Some(source_handle_id).filter(|id| *id != 0),
                            masters: &self.master_handle_ids,
                            source_game: self.source.as_str(),
                            target_game: self.target.as_str(),
                            source_extracted_dir: config.source_extracted_dir.as_deref(),
                            target_extracted_dir: self.config.target_extracted_dir.as_deref(),
                            mod_path: self.config.mod_path.as_deref(),
                            whole_plugin: config.is_whole_plugin,
                            root_sig: config.root_sig.map(|s| s.0),
                            defer_placed_child_ref_class: config.defer_placed_child_ref_class,
                            nif_assets: config.asset_phases.nifs,
                            frame_power_armor: config.frame_power_armor,
                            unresolved_source_refs: &unresolved_source_refs,
                            dropped_output_object_ids: &dropped_output_object_ids,
                            target_assets: self.target_assets.clone(),
                            converted_masters: self.config.converted_master_inputs(),
                        };
                        let report = crate::rules_bridge::run_rule_set(*factory, &mut rule_inputs, &handles, mapper.state_mut(), interner)
                            .map_err(|e| FixupError::HandleError(format!("{name}: {e}")))?;
                        let elapsed_ms = started.elapsed().as_millis() as u64;
                        regen_taps::tap_with("fixup", name, regen_taps::When::After, None, &tap_handles, Some(&|dir: &std::path::Path| mapper.state().to_table(interner).write(dir)));
                        tap_prev = Some(name);
                        let Some(report) = report else {
                            log_fixups_v2(format!("[fixups_v2] skipped {name} reason=not_applicable"));
                            break 'segment ("rules", name);
                        };
                        let reports = crate::rules_bridge::fixup_reports(&report, elapsed_ms, interner);
                        for (_, fixup) in &reports {
                            emit_progress(name, 1, "finished", Some(fixup));
                        }
                        all_reports.extend(reports);
                        ("rules", name)
                    }
                    crate::store2::fixups_v2::Segment::Sweep(label, _) => {
                        let sweep = segment.build_sweep().expect("sweep segment");
                        let sweep_names: Vec<&'static str> = sweep
                            .visitors
                            .iter()
                            .map(|visitor| visitor.name())
                            .collect();
                        for name in &sweep_names {
                            log_fixups_v2(format!("[fixups_v2] queued {name} segment={label}"));
                        }
                        let source_id = Some(source_handle_id).filter(|id| *id != 0);
                        // Taps take the plugin store lock, so they sit outside the sweep's session.
                        regen_taps::tap_with("fixup", label, regen_taps::When::Before, tap_prev, &tap_handles, Some(&|dir: &std::path::Path| mapper.state().to_table(interner).write(dir)));
                        let mut session = crate::session::open_session(target_handle_id, source_id)
                            .map_err(|e| FixupError::HandleError(e.to_string()))?;
                        let reports = crate::store2::visitor::run_sweep(
                            &mut session,
                            &mut mapper,
                            &config,
                            &sweep,
                            &mut master_cache,
                        )?;
                        for (name, report) in &reports {
                            let message = report
                                .message
                                .and_then(|sym| interner.resolve(sym))
                                .map(|text| format!(" message={text}"))
                                .unwrap_or_default();
                            log_fixups_v2(format!(
                                "[fixups_v2] finished {name} iter={} changed={} dropped={} added={} warnings={} diagnostics={} elapsed_ms={} status_report={} scope={}{}",
                                report.iteration,
                                report.records_changed,
                                report.records_dropped,
                                report.records_added,
                                report.warnings.len(),
                                report.diagnostics.len(),
                                report.elapsed_ms,
                                report.status.as_str(),
                                report.scope.as_str(),
                                message
                            ));
                            emit_fixup_warning_logs(
                                &event_tx,
                                "fixups_v2",
                                name,
                                report.iteration,
                                report,
                                interner,
                            );
                            emit_fixup_diagnostic_logs(
                                &event_tx,
                                "fixups_v2",
                                name,
                                report.iteration,
                                report,
                                interner,
                            );
                        }
                        for name in sweep_names {
                            if !reports.iter().any(|(reported, _)| reported == name) {
                                log_fixups_v2(format!(
                                    "[fixups_v2] skipped {name} segment={label} reason=not_applicable"
                                ));
                            }
                        }
                        drop(session);
                        regen_taps::tap_with("fixup", label, regen_taps::When::After, None, &tap_handles, Some(&|dir: &std::path::Path| mapper.state().to_table(interner).write(dir)));
                        tap_prev = Some(label);
                        log_fixups_v2(format!(
                            "[fixups_v2] sweep {label} done: {} visitor reports",
                            reports.len()
                        ));
                        all_reports.extend(reports);
                        ("sweep", *label)
                    }
                } };
                let segment_reports = &all_reports[reports_before..];
                let total = |field: fn(&FixupReport) -> u32| segment_reports.iter().map(|(_, report)| u64::from(field(report))).sum::<u64>();
                let cache_nanos = crate::session::SESSION_CACHE_BUILD_NANOS
                    .load(std::sync::atomic::Ordering::Relaxed)
                    .saturating_sub(cache_before);
                event_tx.timing(
                    format!("fixup:{segment_name}"),
                    segment_started.elapsed().as_secs_f64(),
                    vec![
                        ("parent".into(), serde_json::json!("apply_fixups")),
                        ("segment".into(), serde_json::json!(segment_kind)),
                        ("rules".into(), serde_json::json!(segment_reports.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>())),
                        ("changed".into(), serde_json::json!(total(|r| r.records_changed))),
                        ("dropped".into(), serde_json::json!(total(|r| r.records_dropped))),
                        ("added".into(), serde_json::json!(total(|r| r.records_added))),
                        ("session_cache_build_seconds".into(), serde_json::json!(cache_nanos as f64 / 1e9)),
                    ],
                );
            }
            all_reports
        };

        // Harvest AddonNode index reassignments into the decision channel for the NIF phase.
        for (_name, report) in &all_reports {
            for &(old, new) in &report.addon_index_remap {
                let kind = self.interner.intern("addon_node_index_remap");
                self.decisions.push(crate::game::Decision {
                    kind,
                    message: format!("{old}->{new}"),
                });
            }
        }

        if self.source.is_legacy_fallout()
            && self.target == Game::Fo4
            && !self.legacy.fnv_quest_runtime_component_plans.is_empty()
        {
            self.reconcile_fnv_quest_runtime_post_fixup_receipts()
                .map_err(|error| FixupError::HandleError(error.to_string()))?;
        }

        if self.source == Game::SkyrimSe
            && self.target == Game::Fo4
            && self.legacy.skyrim_runtime_capability_plan.is_some()
        {
            self.finalize_skyrim_runtime_receipt()
                .map_err(|error| FixupError::HandleError(error.to_string()))?;
        }

        Ok(all_reports)
    }

    /// Resolves the LCTN placed-ref-target classes the pre-copy `null_dangling_own_plugin_refs` and raw-LCTN passes deferred.
    /// Runs after the cell copy paths re-insert exterior placed children; keeps refs whose target is present, nulls or prunes the rest.
    pub fn repair_placed_child_refs(&mut self) -> Result<FixupReport, FixupError> {
        // Taken so a repeated repair cannot move XTEL destinations twice.
        self.world_state = conv_core::world_state::WorldState {
            interior_placed_refs: std::mem::take(&mut self.world_state.interior_placed_refs),
            recentre_offsets: std::mem::take(&mut self.world_state.recentre_offsets),
            story_manager_routes: self.world_state.story_manager_routes.take(),
            ..Default::default()
        };
        let mapper_opts = MapperOptions {
            output_plugin_name: self.config.output_plugin_name.clone(),
            source_plugin_name: String::new(),
            source_master_names: Vec::new(),
            target_master_names: self.config.target_master_names.clone(),
            use_base_game_assets: self.config.use_base_game_assets,
            vanilla_remap_blocked_signatures: editor_id_vanilla_remap_blocked_sigs(
                self.source,
                self.target,
            ),
            vanilla_remap_blocked_source_form_keys: FxHashSet::default(),
            shared_dna_remap_signatures: editor_id_shared_dna_remap_sigs(self.source, self.target),
            preserve_source_ids: self.config.preserve_source_ids,
            generated_object_id_floor: self.config.generated_object_id_floor,
            resolution_mode: if self.config.strict_mapper {
                conv_legacy_model::formkey_mapper::ResolutionMode::Strict
            } else {
                conv_legacy_model::formkey_mapper::ResolutionMode::DeferAndFixup
            },
        };
        if self.mapper_state.is_none() {
            self.mapper_state = Some(MapperState::new([], mapper_opts));
        }

        log_repair_memory("begin");
        let repair_fo4_placed_ref_targets =
            needs_fo4_placed_ref_target_repair(self.source, self.target);
        let fo76 = self.source == Game::Fo76 && self.target == Game::Fo4;
        let mut passes = (None, crate::rules_bridge::RuleInputs::default());
        let omitted_creatures = if self.source == Game::Oblivion && self.target == Game::Fo4 {
            Some(self.repair_rules_pass(&mut passes, conv_rules_fo76::sweeps::FIX_INVALID_TARGET_FORMKEYS)?)
        } else { None };
        let placed_normalize = if fo76 {
            self.repair_rules_pass(&mut passes, conv_rules_fo76::placed_world::NORMALIZE_COPIED_PLACED_RECORDS)?.records_changed
        } else {
            0
        };
        let (last, inputs) = &mut passes;
        inputs.target_changed();
        let mut report = self.repair_pass(last, conv_rules_fo76::placed_world::REPAIR_RAW_LCTN_FORMIDS.name, |run| {
            let mapper = run.mapper_state.as_ref().expect("made above");
            let source = Some(run.source_handle_id).filter(|id| *id != 0);
            let started = std::time::Instant::now();
            let report = crate::rules_bridge::repair_lctn_in_place(run.target_handle_id, source, mapper, &run.interner)?;
            Ok(rules_total(&report, started.elapsed().as_millis() as u64, &run.interner))
        })?;
        report.records_changed = report.records_changed.saturating_add(placed_normalize);
        if let Some(omitted) = omitted_creatures {
            report.records_changed = report.records_changed.saturating_add(omitted.records_changed);
            report.warnings.extend(omitted.warnings);
        }
        if fo76 {
            let gated_refs = self.repair_rules_pass(&mut passes, conv_world::runtime_gates::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(gated_refs.records_changed);
            report.warnings.extend(gated_refs.warnings);

            let placed_lod = self.repair_rules_pass(&mut passes, conv_world::placed_lod_flags::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(placed_lod.records_changed);
            report.warnings.extend(placed_lod.warnings);
        }
        let placed_child = self.repair_rules_pass(&mut passes, conv_rules_fo76::sweeps::REPAIR_PLACED_CHILD_OWN_PLUGIN_REFS)?;
        report.records_changed = report
            .records_changed
            .saturating_add(placed_child.records_changed);
        report.records_dropped = report
            .records_dropped
            .saturating_add(placed_child.records_dropped);
        report.warnings.extend(placed_child.warnings);
        let placed_record_vmad = self.repair_rules_pass(&mut passes, conv_world::placed_record_vmad::FACTORY)?;
        report.records_changed = report
            .records_changed
            .saturating_add(placed_record_vmad.records_changed);
        report.warnings.extend(placed_record_vmad.warnings);
        report.diagnostics.extend(placed_record_vmad.diagnostics);
        let two_state = self.repair_rules_pass(&mut passes, conv_world::two_state_initial_state::FACTORY)?;
        report.records_changed = report.records_changed.saturating_add(two_state.records_changed);
        let terminal_doors = self.repair_rules_pass(&mut passes, conv_rules_fo76::placed_world::RESTORE_TERMINAL_NATIVE_DOOR_CONTROLS)?;
        report.records_changed = report.records_changed.saturating_add(terminal_doors.records_changed);
        let holotape_listener = self.repair_rules_pass(&mut passes, conv_rules_fo76::quests::ATTACH_HOLOTAPE_STAGE_LISTENER)?;
        report.records_changed = report
            .records_changed
            .saturating_add(holotape_listener.records_changed);
        report.warnings.extend(holotape_listener.warnings);
        report.diagnostics.extend(holotape_listener.diagnostics);
        // Unconditional: interior and projected copies can add placed children even when the deferral flag was unset.
        let vmad = self.repair_rules_pass(&mut passes, conv_rules_fo76::quests::REPAIR_DANGLING_VMAD_REFS)?;
        report.records_changed = report.records_changed.saturating_add(vmad.records_changed);
        report.warnings.extend(vmad.warnings);
        // REFR is in skip_records, so the pre-copy ValidateReferenceTargetTypesFixup never sees these placed-child Class C
        // subrecords (XRFG/XLYR/XASP); strip them post-copy.
        let refr_strip = self.repair_rules_pass(&mut passes, conv_world::strip_refr_placed_child::FACTORY)?;
        report.records_changed = report
            .records_changed
            .saturating_add(refr_strip.records_changed);
        if fo76 {
            let material_swaps = self.repair_rules_pass(&mut passes, conv_world::material_swaps::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(material_swaps.records_changed);
        }
        // Only interior children carried from emit need this serial pass; scanning the whole output to find them dominated
        // whole-plugin regen time.
        let lvli_resolve = self.repair_rules_pass(&mut passes, conv_world::leveled_bases::FACTORY)?;
        report.records_changed = report
            .records_changed
            .saturating_add(lvli_resolve.records_changed);
        report.records_dropped = report
            .records_dropped
            .saturating_add(lvli_resolve.records_dropped);
        if repair_fo4_placed_ref_targets {
            let linked_ref_repair = self.repair_rules_pass(&mut passes, conv_world::linked_refs::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(linked_ref_repair.records_changed);
        }
        if fo76 {
            let vault79_reactor = self.repair_rules_pass(&mut passes, conv_world::vault79_reactor::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(vault79_reactor.records_changed);
            report.warnings.extend(vault79_reactor.warnings);
            report.diagnostics.extend(vault79_reactor.diagnostics);

            let security_bars = self.repair_rules_pass(&mut passes, conv_world::security_bars::FACTORY)?;
            report.records_changed += security_bars.records_changed;

            let water_primitives = self.repair_rules_pass(&mut passes, conv_world::water_primitives::FACTORY)?;
            report.records_changed += water_primitives.records_changed;
            report.records_added += water_primitives.records_added;

            let workshop_boundaries = self.repair_rules_pass(&mut passes, conv_world::workshop_boundaries::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(workshop_boundaries.records_changed);
            report.records_added = report
                .records_added
                .saturating_add(workshop_boundaries.records_added);
            report.warnings.extend(workshop_boundaries.warnings);
        }
        // Backfill ref-side XLRT from LCTN LCSR rows. Must stay after synthesize_workshop_boundaries, which strips workshop
        // Boss rows so defender spawns do not get Boss XLRT.
        if fo76 {
            let xlrt_backfill = self.repair_rules_pass(&mut passes, conv_world::loc_ref_types::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(xlrt_backfill.records_changed);
        }
        // Repair source-local raw XTEL/XOWN targets after the FO4 masters shift the output's own records off load index zero.
        if repair_fo4_placed_ref_targets {
            let door_repair = self.repair_rules_pass(&mut passes, conv_world::teleport_doors::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(door_repair.records_changed);
        }
        // Door FormIDs in XTEL name the output plugin only after the teleport repair.
        let door_shift = self.repair_rules_pass(&mut passes, conv_world::xtel_recentre::FACTORY)?;
        report.records_changed = report
            .records_changed
            .saturating_add(door_shift.records_changed);
        if fo76 {
            // FO76's runtime light radii and matching FNAM, and placed overrides whose meaning differs (XRDS, XLIG fade).
            let light_radius = self.repair_rules_pass(&mut passes, conv_world::light_radii::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(light_radius.records_changed);
        }
        // WRLD.RNAM is the large-reference table. This repair stays late for any FO4-native or legacy RNAM table that survives.
        let wrld_large_refs = self.repair_rules_pass(&mut passes, conv_rules_fo76::placed_world::REWRITE_RAW_WRLD_LARGE_REFS)?;
        report.records_changed = report
            .records_changed
            .saturating_add(wrld_large_refs.records_changed);
        if fo76 {
            let xezn_finalize = self.repair_rules_pass(&mut passes, conv_world::xezn_finalize::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(xezn_finalize.records_changed);
            report.records_dropped = report
                .records_dropped
                .saturating_add(xezn_finalize.records_dropped);
            report.warnings.extend(xezn_finalize.warnings);
            self.repair_rules_pass(&mut passes, conv_world::placed_locations::FACTORY)?;
        }
        // Must stay after every placed-child repair above: only then can REFR persistence be proven from its record flag and
        // CELL persistent-group topology.
        if fo76 {
            let quest_conditions = self.repair_rules_pass(&mut passes, conv_world::quest_reference_conditions::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(quest_conditions.records_changed);
            report.warnings.extend(quest_conditions.warnings);

            // Last, so no earlier dangling-reference pass re-nulls the hardcoded actor values this restores.
            let record_dependencies = self.repair_rules_pass(&mut passes, conv_world::record_dependencies::FACTORY)?;
            report.records_changed = report
                .records_changed
                .saturating_add(record_dependencies.records_changed);
            report.warnings.extend(record_dependencies.warnings);
        }
        // The route seed (quest runtime inventory) and the placed-actor locations (leveled catalog) outlive the stage.
        self.world_state = conv_core::world_state::WorldState {
            story_manager_routes: self.world_state.story_manager_routes.take(),
            placed_actor_locations: std::mem::take(&mut self.world_state.placed_actor_locations),
            ..Default::default()
        };
        self.warnings.extend(report.warnings.iter().copied());
        Ok(report)
    }

    /// A ported sub-pass of "Repair Placed-Child Refs" (`world_stages::REPAIR_PASSES`), between its `world:` taps.
    fn repair_rules_pass(
        &mut self,
        passes: &mut (Option<&'static str>, crate::rules_bridge::RuleInputs),
        factory: conv_core::engine::RuleFactory,
    ) -> Result<FixupReport, FixupError> {
        let (last, inputs) = passes;
        self.repair_pass(last, factory.name, |run| run.run_world_rules_with(factory, inputs).map_err(ConversionError::external))
    }

    /// [`Self::repair_rules_pass`] for a sub-pass `body` runs.
    fn repair_pass(
        &mut self,
        last: &mut Option<&'static str>,
        name: &'static str,
        body: impl FnOnce(&mut Self) -> Result<FixupReport, ConversionError>,
    ) -> Result<FixupReport, FixupError> {
        self.tap_stage("world", name, regen_taps::When::Before, *last);
        let started = std::time::Instant::now();
        let warnings = self.warnings.len();
        let report = body(self).map_err(|err| FixupError::HandleError(format!("repair_placed_child_refs:{name}: {err}")))?;
        // The stage adds its report's warnings to the run once, at its end.
        self.warnings.truncate(warnings);
        eprintln!("[repair_timing] {name} elapsed_ms={}", started.elapsed().as_millis());
        log_repair_memory(name);
        self.tap_stage("world", name, regen_taps::When::After, None);
        *last = Some(name);
        Ok(report)
    }

    /// "Synthesize Encounter Zones" (FO76→FO4 only). Runs after the cell-slice copy and persistent-cell synthesis, with the source plugin open.
    pub fn synthesize_encounter_zones(&mut self) -> Result<FixupReport, FixupError> {
        self.run_world_rules(conv_world::encounter_zones::FACTORY)
    }

    /// "Sync Projected Cell Locations" (FO76→FO4 only). Runs before encounter-zone synthesis, which links cells through `XLCN`.
    pub fn sync_cell_locations_from_lctn(&mut self) -> Result<FixupReport, FixupError> {
        self.run_world_rules(conv_world::cell_locations::FACTORY)
    }

    /// "Synthesize Interior Sky Regions" (FO76→FO4 only). Runs after interior-cell emit and encounter-zone synthesis, with the source plugin open.
    pub fn synthesize_sky_regions(&mut self) -> Result<FixupReport, FixupError> {
        self.run_world_rules(conv_world::sky_regions::FACTORY)
    }

    /// "Synthesize Vendor Dialogue" (FO76→FO4 only). Runs after `repair_placed_child_refs` finalizes `FACT.VENC`, while the mapper state is alive.
    pub fn synthesize_vendor_dialogue(&mut self) -> Result<FixupReport, FixupError> {
        self.run_world_rules(conv_world::vendor_dialogue::FACTORY)
    }

    /// Runs the FNV legacy-scripting translation pass for records deferred by `translate_all`. Translated payloads are written
    /// straight to the target plugin; the result carries only counts, PSC texts, voice paths and warnings. Each `*_records` slice
    /// holds `(record_dict, source_form_key)` pairs.
    pub fn run_fnv_legacy_scripting(
        &mut self,
        mod_prefix: &str,
        source_plugin: &str,
        mod_path: &str,
        script_records: &[(serde_json::Value, String)],
        quest_records: &[(serde_json::Value, String)],
        scene_records: &[(serde_json::Value, String)],
        info_records: &[(serde_json::Value, String)],
        dial_records: &[(serde_json::Value, String)],
        term_records: &[(serde_json::Value, String)],
        pack_records: &[(serde_json::Value, String)],
        record_identities: &[LegacyRecordIdentity],
        // `(target_form_key, source_scpt_form_key)` pairs for non-scripting records, from their SCRI subrecords and the FormKey mapper.
        scri_links: &[(String, String)],
    ) -> Result<FnvLegacyScriptingResult, FnvScriptingError> {
        let mut ctx =
            FnvLegacyScriptingContext::new(mod_prefix, source_plugin, self.config.strict_mapper);
        let source_plugin_sym = self.interner.intern(source_plugin);
        let mapper_state = self.mapper_state.as_ref().ok_or_else(|| {
            FnvScriptingError::Setup("SCPT attachment inference requires mapper state".to_string())
        })?;
        let mut lap = std::time::Instant::now();
        let mut attachment_evidence = HashMap::<
            String,
            Vec<crate::fnv_legacy_scripting::script_synthesizer::ScptAttachmentEvidence>,
        >::new();
        // Sources of each linked target in one pass over the mapper, not one ~1.5M-entry scan per link.
        let linked_targets: FxHashSet<FormKey> = scri_links.iter().filter_map(|(target, _)| parse_legacy_form_key_text(target, &self.interner).ok()).collect();
        let mut sources_of_target = FxHashMap::<FormKey, Vec<FormKey>>::default();
        for (source, mapped) in &mapper_state.source_to_target {
            if linked_targets.contains(mapped) && (self.source == Game::Oblivion || self.config.user_mod || source.plugin == source_plugin_sym) {
                sources_of_target.entry(*mapped).or_default().push(*source);
            }
        }
        for (target_text, source_scpt_text) in scri_links {
            let target =
                parse_legacy_form_key_text(target_text, &self.interner).map_err(|error| {
                    FnvScriptingError::Setup(format!(
                        "SCPT attachment target {target_text} is invalid: {error}"
                    ))
                })?;
            let all_targets = sources_of_target.get(&target).map(Vec::as_slice).unwrap_or_default();
            let own: Vec<FormKey> = all_targets.iter().copied().filter(|source| source.plugin == source_plugin_sym).collect();
            let source_targets = if own.is_empty() { all_targets } else { own.as_slice() };
            let [source_target] = source_targets else {
                return Err(FnvScriptingError::Setup(format!(
                    "SCPT attachment target {target_text} has {} exact source identities",
                    source_targets.len()
                )));
            };
            let source_target_text = form_key_to_legacy_str(*source_target, &self.interner)
                .ok_or_else(|| {
                    FnvScriptingError::Setup(format!(
                        "SCPT attachment source {:06X} cannot be rendered",
                        source_target.local
                    ))
                })?;
            let source_target_record = crate::source_read::read_record_relayout_by_form_key(
                self.source_handle_id,
                source_target,
                &self.schema_source,
                &self.interner,
                None,
            )
            .map_err(|error| {
                FnvScriptingError::Setup(format!(
                    "read SCPT attachment source {source_target_text}: {error}"
                ))
            })?;
            attachment_evidence
                .entry(source_scpt_text.to_ascii_uppercase())
                .or_default()
                .push(
                    crate::fnv_legacy_scripting::script_synthesizer::ScptAttachmentEvidence {
                        source_target_form_key: source_target_text,
                        target_signature: source_target_record.sig.as_str().to_string(),
                    },
                );
        }
        // FNV/FO3 creatures become NPCs in the creature corpus phase, after scripting, so their SCRI never reaches
        // scri_links; without this the script is typed ObjectReference and Actor calls fail to compile.
        if self.source != Game::Oblivion {
            for reservation in &self.legacy.creature_primary_npc_reservations {
                let creature = crate::source_read::read_record_relayout_by_form_key(
                    self.source_handle_id, &reservation.source, &self.schema_source, &self.interner, None,
                ).map_err(|error| FnvScriptingError::Setup(format!("read reserved creature {:06X}: {error}", reservation.source.local)))?;
                let Some(script) = creature.fields.iter().find(|field| field.sig.as_str() == "SCRI").and_then(|field| match &field.value {
                    conv_legacy_model::record::FieldValue::FormKey(key) => form_key_to_legacy_str(*key, &self.interner),
                    _ => None,
                }) else { continue };
                let Some(creature_text) = form_key_to_legacy_str(reservation.source, &self.interner) else { continue };
                let evidence = attachment_evidence.entry(script.to_ascii_uppercase()).or_default();
                if !evidence.iter().any(|known| known.source_target_form_key.eq_ignore_ascii_case(&creature_text)) {
                    evidence.push(crate::fnv_legacy_scripting::script_synthesizer::ScptAttachmentEvidence {
                        source_target_form_key: creature_text,
                        target_signature: creature.sig.as_str().to_string(),
                    });
                }
            }
        }
        self.fnv_scripting_lap("scri_attachments", &mut lap);
        let quest_delays: FxHashMap<String, f32> = if self.source == Game::Oblivion {
            FxHashMap::default()
        } else {
            quest_records.iter().filter_map(|(record, key)| {
                Some((key.to_ascii_uppercase(), crate::fnv_legacy_scripting::quest_ir::quest_script_delay(record)?))
            }).collect()
        };
        for (record, form_key) in script_records {
            let attachments = attachment_evidence
                .get(&form_key.to_ascii_uppercase())
                .map(Vec::as_slice)
                .unwrap_or_default();
            let oblivion_record = (self.source == Game::Oblivion).then(|| self.oblivion_scpt_payload(record));
            let delayed_record = attachments.iter().find(|attachment| attachment.target_signature == "QUST").and_then(|attachment| {
                let delay = quest_delays.get(&attachment.source_target_form_key.to_ascii_uppercase())?;
                let mut payload = record.clone();
                payload[crate::fnv_legacy_scripting::script_synthesizer::QUEST_DELAY_KEY] = serde_json::json!(delay);
                Some(payload)
            });
            match crate::fnv_legacy_scripting::script_synthesizer::translate_scpt_record_with_attachments(
                oblivion_record.as_ref().or(delayed_record.as_ref()).unwrap_or(record),
                &ctx.mod_prefix,
                form_key,
                attachments,
            ) {
                Ok(translated) => ctx.translated_scripts.push(translated),
                Err(error) => {
                    let source_key = parse_legacy_form_key_text(form_key, &self.interner).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
                    // A required creature script that does not translate is a receipt too; its family loses it.
                    let reason = if self.is_admitted_creature_dependency(source_key, SigCode::from_str("SCPT").unwrap()) {
                        self.legacy.fnv_skipped_creature_scripts.push(source_key);
                        self.record_creature_dependency_terminal(source_key);
                        format!("required creature script {form_key}: {error}")
                    } else {
                        error.to_string()
                    };
                    ctx.skipped_records.push((
                    "SCPT".to_string(),
                    record
                        .get("eid")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("<unknown>")
                        .to_string(),
                    reason,
                    ));
                }
            }
        }
        self.fnv_scripting_lap("translate_scpt", &mut lap);
        let mut ordinary_quests = Vec::new();
        for (record, source_key) in quest_records {
            let source = parse_legacy_form_key_text(source_key, &self.interner).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
            let projected = if self.is_deferred_creature_script_dependency(source, SigCode::from_str("QUST").unwrap()) {
                crate::fnv_legacy_scripting::creature_callbacks::nellis_callback_quest(record, source_key).map_err(|error| FnvScriptingError::Setup(error.to_string()))?
            } else { None };
            if let Some(translated_record) = projected {
                ctx.translated_record_payloads.push(crate::fnv_legacy_scripting::TranslatedRecordPayload {
                    source_form_key: source_key.clone(), signature: "QUST".into(), translated_record,
                    warnings: vec!["creature_callback_projection: retained source quest storage and objective states; quest stages and dialogue are outside this creature callback projection".into()],
                });
            } else {
                ordinary_quests.push((record.clone(), source_key.clone()));
            }
        }
        let variable_scripts = self.fnv_variable_scripts(script_records, &ctx.translated_scripts)?;
        let condition_state = self.prepare_fnv_condition_state(&mut ctx.translated_scripts, &variable_scripts)?;
        let runner_script = self.prepare_fnv_runner(mod_prefix, source_plugin)?;
        self.bake_user_mod_descriptions()?;
        self.name_used_talking_activators()?;
        let udf_scripts = self.prepare_fnv_udfs(mod_prefix, source_plugin)?;
        let mut unlowered_variable_rows = BTreeMap::new();
        let quest_counts = self.lower_fnv_info_and_quest_variable_conditions(&mut [], &[], &mut ordinary_quests, &variable_scripts, &mut unlowered_variable_rows)?;
        self.fnv_scripting_lap("condition_state", &mut lap);
        let oblivion = if self.source == Game::Oblivion {
            let corpus = self.translate_oblivion_quests(&mut ctx, &ordinary_quests, script_records, record_identities)?;
            Some(self.prepare_oblivion_dialogue(&mut ctx, &corpus, info_records, dial_records, record_identities)?)
        } else {
            self.lower_fnv_quests(&mut ctx, &ordinary_quests, record_identities);
            None
        };
        self.fnv_scripting_lap("translate_quests", &mut lap);
        let (info_records, dial_records) = match &oblivion {
            Some(dialogue) => (dialogue.infos.as_slice(), dialogue.dials.as_slice()),
            None => (info_records, dial_records),
        };
        translate_all_scen(&mut ctx, scene_records);
        translate_all_dial(&mut ctx, info_records);
        if self.source != Game::Oblivion {
            self.gate_radio_station_fragments(&mut ctx.translated_infos)?;
        }
        self.fnv_scripting_lap("translate_scen_info", &mut lap);
        if let Some(dialogue) = &oblivion {
            self.attach_oblivion_info_fragments(&mut ctx, dialogue, record_identities);
        }
        let info_counts = self.lower_fnv_info_and_quest_variable_conditions(&mut ctx.translated_record_payloads, info_records, &mut [], &variable_scripts, &mut unlowered_variable_rows)?;
        for (signature, (rows, lowered)) in quest_counts.into_iter().chain(info_counts) {
            ctx.warnings.push(format!("fnv_script_variable_conditions: {signature} {lowered} of {rows} GetScriptVariable/GetQuestVariable rows read their scripts; the rest fail closed"));
        }
        for (reason, rows) in unlowered_variable_rows {
            ctx.warnings.push(format!("fnv_script_variable_conditions: {rows} rows fail closed: {reason}"));
        }
        let (talking, asked) = self.lower_fnv_talking_activator_conditions(&mut ctx.translated_record_payloads)?;
        if talking > 0 {
            ctx.warnings.push(format!("fnv_talking_activator_conditions: {asked} of {talking} INFOs for talking activators ask the talking activator for its actor; the rest fold it as before (== 1 never holds)"));
        }
        if let Some(state) = self.mapper_state.as_mut() {
            let mut mapper = FormKeyMapper::from_state(state, &self.interner);
            let family = crate::fnv_legacy_scripting::fnv_conditions::LegacyConditionFamily::for_source_game(self.source.as_str());
            crate::fnv_legacy_scripting::dialogue::lower_translated_info_conditions(&mut ctx, family, &mut mapper);
        }
        if self.source != Game::Oblivion {
            self.queue_fnv_info_fragments(&ctx, record_identities);
            crate::fnv_legacy_scripting::translate_all_term(&mut ctx, term_records);
            crate::fnv_legacy_scripting::translate_all_pack(&mut ctx, pack_records);
            self.queue_fnv_terminal_fragments(&ctx);
        }
        self.fnv_scripting_lap("info_conditions_and_fragments", &mut lap);

        // Group the DIAL records by quest owner once, then re-emit each as a payload with the legacy-scripting subrecords stripped.
        let dial_only: Vec<serde_json::Value> =
            dial_records.iter().map(|(v, _)| v.clone()).collect();
        let dialogue_groups = crate::fnv_legacy_scripting::dialogue::group_dial_records(&dial_only);
        crate::fnv_legacy_scripting::dialogue::accumulate_dial_records(&mut ctx, dial_records);

        // Refs to records translated in this run (fresh local ids, on no master table) must be remapped before encoding.
        // No-op without mapper state.
        let mut identities = record_identities
            .iter()
            .map(|identity| (identity.source_form_key_text.clone(), identity.clone()))
            .collect::<HashMap<_, _>>();
        let mut payloads = std::mem::take(&mut ctx.translated_record_payloads)
            .into_iter()
            .map(|payload| {
                let identity = identities.remove(&payload.source_form_key).ok_or_else(|| {
                    FnvScriptingError::Setup(format!(
                        "translated {} {} has no deferred identity",
                        payload.signature, payload.source_form_key
                    ))
                })?;
                PreparedLegacyRecordPayload::from_translated(payload, identity)
            })
            .collect::<Result<Vec<_>, _>>()?;
        // A deferred record with no payload failed translation (its receipt is in `skipped_records`); records
        // placed under it go too, and fixups null every remaining reference to their ids.
        let translation_skips = ctx.skipped_records.len();
        let skipped_sources = identities.values().filter(|identity| identity.signature != "SCPT").map(|identity| identity.source_form_key).collect::<Vec<_>>();
        let (skipped_targets, orphaned) = skipped_fnv_scripting_targets(
            identities.values().filter(|identity| identity.signature != "SCPT").map(|identity| identity.target_form_key),
            payloads.iter().map(|payload| &payload.identity),
        );
        for index in orphaned.into_iter().rev() {
            let identity = payloads.remove(index).identity;
            self.record_creature_dependency_terminal(identity.source_form_key);
            let parent = match identity.topology {
                LegacyRecordTopology::QuestChild { target_parent, .. } | LegacyRecordTopology::TopicChild { target_parent, .. } => target_parent.local,
                LegacyRecordTopology::TopLevel => 0,
            };
            ctx.skipped_records.push((identity.signature, identity.source_form_key_text, format!("parent {parent:06X} was skipped")));
        }
        let mut by_signature = BTreeMap::<&str, usize>::new();
        for (signature, _, _) in &ctx.skipped_records {
            *by_signature.entry(signature.as_str()).or_default() += 1;
        }
        let summary = format!(
            "fnv_legacy_scripting_skipped:{} ({} failed translation, {} under a skipped parent): {}",
            ctx.skipped_records.len(),
            translation_skips,
            ctx.skipped_records.len() - translation_skips,
            by_signature.iter().map(|(signature, count)| format!("{signature}={count}")).collect::<Vec<_>>().join(" ")
        );
        let sym = self.interner.intern(&summary);
        self.warnings.push(sym);
        for line in skipped_reason_lines(&ctx.skipped_records) {
            let sym = self.interner.intern(&line);
            self.warnings.push(sym);
        }
        // A skipped admission's receipt is its terminal.
        for source in skipped_sources {
            self.record_creature_dependency_terminal(source);
        }
        self.legacy.fnv_skipped_targets = skipped_targets;
        payloads.sort_by_key(PreparedLegacyRecordPayload::write_rank);
        self.fnv_scripting_lap("prepare_payloads", &mut lap);
        let mut formkeys_rewritten: u32 = 0;
        let mut scene_pnam_dropped: u32 = 0;
        let mut info_animations_dropped: u32 = 0;
        let mut info_previous_dropped: u32 = 0;
        if let Some(state) = self.mapper_state.as_mut() {
            let mapper = FormKeyMapper::from_state(state, &mut self.interner);
            for payload in payloads.iter_mut() {
                // FNV/FO3 speaker IDLEs are skipped records (no FO4 behavior graph); an EditorID remap is kept.
                if payload.identity.signature == "INFO" {
                    let source_plugin = payload.identity.source_form_key_text.rsplit_once(':').map_or("", |(_, plugin)| plugin);
                    // Speaker (SNAM) and listener (LNAM) idles: an unresolved one makes FO4's ResponseWarn sprintf the
                    // response text into a 260-byte buffer, which fast-fails the game on a long line.
                    for sig in ["SNAM", "LNAM"] {
                        info_animations_dropped += crate::fnv_legacy_scripting::fk_rewrite::drop_unmapped_source_links(&mut payload.translated_record, sig, source_plugin, &mapper);
                    }
                    // An unconverted voice sound fails the same ResponseWarn check.
                    info_animations_dropped += crate::fnv_legacy_scripting::fk_rewrite::drop_unmapped_response_sounds(&mut payload.translated_record, source_plugin, &mapper);
                    // An unconverted previous INFO would leave a source-plugin reference that makes it an output master.
                    info_previous_dropped += crate::fnv_legacy_scripting::fk_rewrite::drop_unmapped_source_links(&mut payload.translated_record, "PNAM", source_plugin, &mapper);
                }
                formkeys_rewritten +=
                    crate::fnv_legacy_scripting::fk_rewrite::rewrite_payload_formkeys(
                        &mut payload.translated_record,
                        &mapper,
                    );
                if payload.identity.signature == "SCEN" {
                    scene_pnam_dropped +=
                        crate::fnv_legacy_scripting::fk_rewrite::drop_unmapped_scene_parent(
                            &mut payload.translated_record,
                            &mapper,
                        );
                }
            }
        }
        if scene_pnam_dropped > 0 {
            return Err(FnvScriptingError::Setup(format!(
                "{scene_pnam_dropped} translated SCEN parent reference(s) were unmapped"
            )));
        }
        if info_animations_dropped > 0 {
            let sym = self.interner.intern(&format!("fnv_legacy_scripting:info_speaker_animation_dropped:{info_animations_dropped} (null or skipped IDLE)"));
            self.warnings.push(sym);
        }
        if info_previous_dropped > 0 {
            let sym = self.interner.intern(&format!("fnv_legacy_scripting:info_previous_info_dropped:{info_previous_dropped} (previous INFO did not convert)"));
            self.warnings.push(sym);
        }
        if formkeys_rewritten > 0 {
            let warning = format!(
                "fnv_legacy_scripting:fk_rewrite: rewrote {} ref(s)",
                formkeys_rewritten,
            );
            let sym = self.interner.intern(&warning);
            self.warnings.push(sym);
        }

        // `insert_authoring_record_value` resolves FormKey strings against the target's master table, so cross-plugin references
        // in a payload become master references when the source plugin is on that list.
        self.fnv_scripting_lap("rewrite_formkeys", &mut lap);
        let mut records_written: u32 = 0;
        let records_failed: u32 = 0;
        let mut written_infos = Vec::new();
        let mut written_dialogue = Vec::new();
        let mut written_targets = FxHashSet::default();
        let corpus = self.source != Game::Oblivion;
        let outcomes = self.write_fnv_legacy_records(&payloads)?;
        for (payload, outcome) in payloads.into_iter().zip(outcomes) {
            // A record the target schema or topology refuses is a receipt: it and its children are skipped and fixups null
            // references to them, instead of failing every quest in the run.
            if let Err(error) = outcome {
                ctx.skipped_records.push((payload.identity.signature.clone(), payload.identity.source_form_key_text.clone(), error.to_string()));
                self.legacy.fnv_skipped_targets.push(payload.identity.target_form_key);
                continue;
            }
            records_written += 1;
            written_targets.insert(payload.identity.target_form_key_text.to_ascii_lowercase());
            if payload.identity.signature == "INFO" {
                written_infos.push((payload.identity.source_form_key, payload.identity.target_form_key));
            }
            if matches!(payload.identity.signature.as_str(), "DIAL" | "INFO") {
                written_dialogue.push(payload.identity.clone());
            }
            for warning in &payload.warnings {
                let symbol = self.interner.intern(warning);
                self.warnings.push(symbol);
            }
            self.record_creature_dependency_terminal(payload.identity.source_form_key);
        }
        self.legacy.fnv_pending_quest_fragments.retain(|binding| written_targets.contains(&binding.target_form_key.to_ascii_lowercase()));
        self.legacy.fnv_pending_info_fragments.retain(|binding| written_targets.contains(&binding.target_form_key.to_ascii_lowercase()));
        self.fnv_scripting_lap("write_records", &mut lap);
        let dialogue_menu = self.synthesize_fnv_dialogue_menu(&written_dialogue, mod_prefix)?;
        let oblivion_runtime = if corpus { None } else { Some(self.synthesize_oblivion_runtime()?) };
        if let Some(runtime) = &oblivion_runtime {
            let sym = self.interner.intern(&format!("oblivion_runtime: {} script-package aliases, {} quest items held by the QuestItems Quest Object alias", runtime.packages, runtime.quest_items));
            self.warnings.push(sym);
            if !runtime.unconverted_quest_items.is_empty() {
                let sym = self.interner.intern(&format!("oblivion_quest_items_unconverted: {} quest items did not convert (their record receipts give the reason): {}",
                    runtime.unconverted_quest_items.len(), runtime.unconverted_quest_items.join(", ")));
                self.warnings.push(sym);
            }
        }
        for warning in dialogue_menu.iter().flatten() {
            let symbol = self.interner.intern(warning);
            self.warnings.push(symbol);
        }
        self.fnv_scripting_lap("dialogue_menu_and_runtime", &mut lap);
        let written_sources: FxHashSet<FormKey> = written_infos.iter().map(|(source, _)| *source).collect();
        let info_receipts: HashMap<&str, &str> =
            ctx.skipped_records.iter().filter(|(signature, ..)| signature == "INFO").map(|(_, key, reason)| (key.as_str(), reason.as_str())).collect();
        let unwritten_infos: Vec<(FormKey, FormKey, String)> = record_identities
            .iter()
            .filter(|identity| identity.signature == "INFO" && !written_sources.contains(&identity.source_form_key))
            .map(|identity| {
                let reason = info_receipts.get(identity.source_form_key_text.as_str()).copied().unwrap_or("its topic or topology was refused");
                (identity.source_form_key, identity.target_form_key, reason.to_string())
            })
            .collect();
        let (voice_manifest, voice_stats) = self.fnv_voice_manifest(&written_infos, &unwritten_infos)?;
        let voice_summary = format!(
            "fnv_voice_manifest: {} of {} written INFOs have voice entries ({} entries, {} without transcript); unresolved {:?}",
            voice_stats.infos_with_entries, voice_stats.infos, voice_stats.entries, voice_stats.entries_without_transcript, voice_stats.unresolved
        );
        let sym = self.interner.intern(&voice_summary);
        self.warnings.push(sym);
        // With an empty `mod_path` (handle-only tests) PSC emission is a no-op and every candidate counts as skipped.
        // Emission errors end the legacy scripting phase.
        self.fnv_scripting_lap("voice_manifest", &mut lap);
        self.mark_unique_actor_bases(&ctx)?;
        let mut psc_report = crate::fnv_legacy_scripting::psc_emission::emit_psc_files(
            std::path::Path::new(mod_path),
            &ctx.translated_scripts,
            &ctx.translated_quests,
            &ctx.translated_infos,
            &ctx.translated_scenes,
        );
        for terminal in &ctx.translated_terminals {
            crate::fnv_legacy_scripting::psc_emission::emit_generated_psc(
                std::path::Path::new(mod_path), &terminal.fragment_class_name, &terminal.fragment_psc_text, "terminal-fragment", &mut psc_report,
            );
        }
        crate::fnv_legacy_scripting::psc_emission::emit_generated_pscs(
            std::path::Path::new(mod_path),
            ctx.translated_packages.iter().map(|package| (package.fragment_class_name.as_str(), package.fragment_psc_text.as_str())),
            "package-fragment",
            &mut psc_report,
        );
        use crate::fnv_legacy_scripting::package::{evaluate_package_class, evaluate_package_script};
        crate::fnv_legacy_scripting::psc_emission::emit_generated_psc(
            std::path::Path::new(mod_path), &evaluate_package_class(mod_prefix), &evaluate_package_script(mod_prefix), "fnv-evaluate-package", &mut psc_report,
        );
        if self.source != Game::Oblivion {
            use conv_rules_legacy::translate::hit_effects;
            crate::fnv_legacy_scripting::psc_emission::emit_generated_psc(
                std::path::Path::new(mod_path), hit_effects::ON_ATTACKER_SCRIPT, hit_effects::ON_ATTACKER_SOURCE, "fnv-hit-effect", &mut psc_report,
            );
        }
        if let Some(source) = &condition_state {
            crate::fnv_legacy_scripting::psc_emission::emit_generated_psc(
                std::path::Path::new(mod_path), &self.condition_state_script(), source, "fnv-condition-state", &mut psc_report,
            );
        }
        if let Some((class, source)) = &runner_script {
            crate::fnv_legacy_scripting::psc_emission::emit_generated_psc(
                std::path::Path::new(mod_path), class, source, "fnv-runner", &mut psc_report,
            );
        }
        crate::fnv_legacy_scripting::psc_emission::emit_generated_pscs(
            std::path::Path::new(mod_path), udf_scripts.iter().map(|(class, source)| (class.as_str(), source.as_str())), "fnv-udf", &mut psc_report,
        );
        if let Some(runtime) = &oblivion_runtime {
            crate::fnv_legacy_scripting::psc_emission::emit_generated_psc(
                std::path::Path::new(mod_path), oblivion_scripting::RUNTIME_SCRIPT, &runtime.script_source, "oblivion-runtime", &mut psc_report,
            );
        }
        if !psc_report.errors.is_empty() {
            return Err(FnvScriptingError::Setup(format!(
                "PSC emission failed: {}",
                psc_report.errors.join("; ")
            )));
        }

        for warning in &ctx.warnings {
            let sym = self.interner.intern(warning.as_str());
            self.warnings.push(sym);
        }

        // Retain SCRI links and translated SCPT records until the compile phase supplies positive PEX evidence.
        self.legacy.fnv_pending_vmad_targets = scri_links.iter().filter(|(target, _)| {
            parse_legacy_form_key_text(target, &self.interner)
                .is_ok_and(|key| !self.legacy.fnv_skipped_targets.contains(&key)
                    && !(self.source == Game::Oblivion && self.legacy.creature_primary_npc_reservations.iter().any(|creature| creature.target == key)))
        }).cloned().collect();
        self.legacy.fnv_pending_vmad_scripts = ctx.translated_scripts.clone();
        self.fnv_scripting_lap("emit_psc_and_vmad_targets", &mut lap);
        let vmad_intents = Vec::new();
        let vmad_attached_in_rust = false;

        Ok(FnvLegacyScriptingResult {
            translated_scripts: ctx.translated_scripts,
            translated_quests: ctx.translated_quests,
            translated_infos: ctx.translated_infos,
            translated_scenes: ctx.translated_scenes,
            dialogue_groups,
            records_written,
            records_failed,
            psc_files_written: psc_report.files_written,
            psc_files_skipped: psc_report.files_skipped,
            generated_psc_classes: psc_report.generated_psc_classes,
            voice_manifest,
            skipped_records: ctx.skipped_records,
            warnings: ctx.warnings,
            condition_findings: Vec::new(),
            vmad_intents,
            vmad_attached_in_rust,
            quest_runtime_component_plans: Vec::new(),
            quest_runtime_expected_receipts: Vec::new(),
            quest_runtime_synthetic_targets: Default::default(),
        })
    }

    /// One `fnv_legacy_scripting:<step>` row under translate_and_write; restarts `lap`.
    fn fnv_scripting_lap(&self, step: &str, lap: &mut std::time::Instant) {
        let parent = ("parent".to_string(), serde_json::json!("fnv_legacy_scripting:translate_and_write"));
        self.event_tx.timing(format!("fnv_legacy_scripting:{step}"), lap.elapsed().as_secs_f64(), vec![parent]);
        *lap = std::time::Instant::now();
    }

    pub fn reconcile_fnv_compiled_scripts(
        &mut self,
        evidence: &[crate::fnv_legacy_scripting::vmad::CompiledScriptEvidence],
    ) -> Result<
        (
            Vec<crate::fnv_legacy_scripting::vmad::ScriptBindingIntent>,
            bool,
            u32,
            u32,
        ),
        FnvScriptingError,
    > {
        let targets = self
            .legacy.fnv_pending_vmad_targets
            .iter()
            .map(|(target_form_key, source_scpt_form_key)| {
                crate::fnv_legacy_scripting::vmad::VmadTarget {
                    target_form_key: target_form_key.clone(),
                    source_scpt_form_key: source_scpt_form_key.clone(),
                }
            })
            .collect::<Vec<_>>();
        let mut intents =
            crate::fnv_legacy_scripting::vmad::build_scpt_vmad_intents_with_compiled_evidence(
                &targets,
                &self.legacy.fnv_pending_vmad_scripts,
                evidence,
            )
            .map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
        // A script or property that cannot be synthesized costs only that record's binding, with a receipt.
        let mut receipts = Vec::new();
        for intent in &mut intents {
            for reason in crate::fnv_legacy_scripting::vmad::drop_unbuildable_properties(&mut intent.properties) {
                receipts.push(format!("fnv_vmad_property_dropped:{}:{}: {reason}", intent.target_form_key, intent.script_class_name));
            }
        }
        intents.retain(|intent| crate::fnv_legacy_scripting::vmad::synthesize_vmad(intent)
            .map_err(|error| receipts.push(format!("fnv_vmad_script_dropped:{}:{}: {error}", intent.target_form_key, intent.script_class_name)))
            .is_ok());
        let successful = evidence
            .iter()
            .filter(|item| item.compiled_success && !item.relative_pex_path.trim().is_empty())
            .map(|item| (item.class_name.to_ascii_lowercase(), item))
            .collect::<HashMap<_, _>>();
        let mut required_creature_scripts = Vec::new();
        let mut uncompiled_creature_scripts = Vec::new();
        // A required creature script the scripting pass skipped has its receipt there; it has no PEX to require.
        for admission in self.legacy.creature_dependency_admissions.values().filter(|admission| {
            admission.source_signature.as_str() == "SCPT" && !self.legacy.fnv_skipped_creature_scripts.contains(&admission.source_form_key)
        }) {
            let source_text = form_key_to_legacy_str(admission.source_form_key, &self.interner).ok_or_else(|| FnvScriptingError::Setup("required creature script has no source plugin identity".into()))?;
            let script = self.legacy.fnv_pending_vmad_scripts.iter().find(|script| script.source_form_key.eq_ignore_ascii_case(&source_text))
                .ok_or_else(|| FnvScriptingError::Setup(format!("required creature script {source_text} has no translated source")))?;
            let targets = self.legacy.fnv_pending_vmad_targets.iter().filter(|(_, source)| source.eq_ignore_ascii_case(&source_text)).collect::<Vec<_>>();
            if !successful.contains_key(&script.script_class_name.to_ascii_lowercase()) || targets.iter().any(|(target, _)| !intents.iter().any(|intent|
                intent.target_form_key.eq_ignore_ascii_case(target) && intent.script_class_name.eq_ignore_ascii_case(&script.script_class_name))) {
                // A receipt, not a run failure: the creature corpus blocks each creature that needs this script.
                uncompiled_creature_scripts.push(admission.source_form_key);
                continue;
            }
            required_creature_scripts.push(admission.source_form_key);
        }
        let mut fragment_payloads = Vec::new();
        for mut binding in self.legacy.fnv_pending_quest_fragments.clone() {
            let Some(compiled) = successful.get(&binding.script_class_name.to_ascii_lowercase()) else { continue };
            for reason in crate::fnv_legacy_scripting::vmad::drop_unbuildable_properties(&mut binding.fragment_properties) {
                receipts.push(format!("fnv_vmad_property_dropped:{}:{}: {reason}", binding.target_form_key, binding.script_class_name));
            }
            match crate::fnv_legacy_scripting::vmad::synthesize_quest_vmad_with_properties(
                &binding.script_class_name, &binding.fragments, &binding.fragment_properties, &binding.aliases, compiled,
            ) {
                Ok(mut payload) => {
                    crate::fnv_legacy_scripting::vmad::attach_self_bound_scripts(
                        &mut payload, &binding.target_form_key, &binding.fragment_properties,
                        |class| successful.contains_key(&class.to_ascii_lowercase()),
                    );
                    fragment_payloads.push((binding.target_form_key, payload));
                }
                Err(error) => receipts.push(format!("fnv_vmad_script_dropped:{}:{}: {error}", binding.target_form_key, binding.script_class_name)),
            }
        }
        for mut binding in self.legacy.fnv_pending_info_fragments.clone() {
            let compiled = match successful.get(&binding.script_class_name.to_ascii_lowercase()) {
                Some(compiled) => *compiled,
                None => continue,
            };
            for reason in crate::fnv_legacy_scripting::vmad::drop_unbuildable_properties(&mut binding.fragment_properties) {
                receipts.push(format!("fnv_vmad_property_dropped:{}:{}: {reason}", binding.target_form_key, binding.script_class_name));
            }
            match crate::fnv_legacy_scripting::vmad::synthesize_topic_info_vmad_with_properties(
                &binding.script_class_name,
                &binding.phases,
                &binding.fragment_properties,
                compiled,
            ) {
                Ok(mut payload) => {
                    if binding.barter {
                        crate::fnv_legacy_scripting::vmad::attach_vendor_info_script(&mut payload);
                    }
                    fragment_payloads.push((binding.target_form_key, payload));
                }
                Err(error) => receipts.push(format!("fnv_vmad_script_dropped:{}:{}: {error}", binding.target_form_key, binding.script_class_name)),
            }
        }
        for mut binding in self.legacy.fnv_pending_term_fragments.clone() {
            let Some(compiled) = successful.get(&binding.script_class_name.to_ascii_lowercase()) else { continue };
            for reason in crate::fnv_legacy_scripting::vmad::drop_unbuildable_properties(&mut binding.fragment_properties) {
                receipts.push(format!("fnv_vmad_property_dropped:{}:{}: {reason}", binding.target_form_key, binding.script_class_name));
            }
            match crate::fnv_legacy_scripting::vmad::synthesize_terminal_vmad(&binding.script_class_name, &binding.fragments, &binding.fragment_properties, compiled) {
                Ok(payload) => fragment_payloads.push((binding.target_form_key, payload)),
                Err(error) => receipts.push(format!("fnv_vmad_script_dropped:{}:{}: {error}", binding.target_form_key, binding.script_class_name)),
            }
        }
        for mut binding in self.legacy.fnv_pending_pack_fragments.clone() {
            let Some(compiled) = successful.get(&binding.script_class_name.to_ascii_lowercase()) else { continue };
            for reason in crate::fnv_legacy_scripting::vmad::drop_unbuildable_properties(&mut binding.fragment_properties) {
                receipts.push(format!("fnv_vmad_property_dropped:{}:{}: {reason}", binding.target_form_key, binding.script_class_name));
            }
            match crate::fnv_legacy_scripting::vmad::synthesize_package_vmad(&binding.script_class_name, &binding.events, &binding.fragment_properties, compiled) {
                Ok(payload) => fragment_payloads.push((binding.target_form_key, payload)),
                Err(error) => receipts.push(format!("fnv_vmad_script_dropped:{}:{}: {error}", binding.target_form_key, binding.script_class_name)),
            }
        }
        for binding in self.legacy.fnv_pending_scene_fragments.clone() {
            let compiled = match successful.get(&binding.script_class_name.to_ascii_lowercase()) {
                Some(compiled) => *compiled,
                None => continue,
            };
            match crate::fnv_legacy_scripting::vmad::synthesize_scene_vmad(&binding.script_class_name, binding.action_count, compiled) {
                Ok(payload) => fragment_payloads.push((binding.target_form_key, payload)),
                Err(error) => receipts.push(format!("fnv_vmad_script_dropped:{}:{}: {error}", binding.target_form_key, binding.script_class_name)),
            }
        }
        let output_plugin_name = crate::source_read::plugin_name_for_handle(self.target_handle_id)
            .map_err(|error| {
                FnvScriptingError::Setup(format!(
                    "inspect output plugin identity before VMAD reconciliation: {error}"
                ))
            })?;
        for intent in &mut intents {
            let (_, canonical) = canonicalize_fnv_vmad_target(
                &intent.target_form_key,
                &output_plugin_name,
                &self.interner,
            )?;
            intent.target_form_key = canonical;
        }
        for (target_form_key, _) in &mut fragment_payloads {
            let (_, canonical) =
                canonicalize_fnv_vmad_target(target_form_key, &output_plugin_name, &self.interner)?;
            *target_form_key = canonical;
        }
        let copy_payloads = fragment_copy_payloads(&fragment_payloads, &self.legacy.fnv_info_fragment_copies, &output_plugin_name);
        let mut existing_records = Vec::new();
        let mut seen_targets = FxHashSet::default();
        let mut missing_targets = FxHashSet::default();
        for target_form_key in intents
            .iter()
            .map(|intent| intent.target_form_key.as_str())
            .chain(fragment_payloads.iter().chain(&copy_payloads).map(|(target, _)| target.as_str()))
        {
            if !seen_targets.insert(target_form_key.to_ascii_lowercase()) {
                continue;
            }
            let (typed_target, canonical_target) =
                canonicalize_fnv_vmad_target(target_form_key, &output_plugin_name, &self.interner)?;
            match esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_value_json(
                self.target_handle_id,
                &canonical_target,
            ) {
                Ok(Some(mut record)) => {
                    let signature = crate::source_read::read_record_relayout_by_form_key(
                        self.target_handle_id,
                        &typed_target,
                        &self.schema_target,
                        &self.interner,
                        None,
                    )
                    .map_err(|error| {
                        FnvScriptingError::Setup(format!(
                            "inspect VMAD target {canonical_target} signature: {error}"
                        ))
                    })?
                    .sig
                    .as_str()
                    .to_string();
                    let record_object = record.as_object_mut().ok_or_else(|| {
                        FnvScriptingError::Setup(format!(
                            "VMAD target {canonical_target} authoring payload is not an object"
                        ))
                    })?;
                    if let Some(existing) = record_object.get("signature") {
                        if existing.as_str() != Some(signature.as_str()) {
                            return Err(FnvScriptingError::Setup(format!(
                                "VMAD target {canonical_target} signature changed from {signature} to {existing}"
                            )));
                        }
                    } else {
                        record_object.insert(
                            "signature".to_string(),
                            serde_json::Value::String(signature.clone()),
                        );
                    }
                    // FO4 AMMO/ALCH carry no VMAD: the writer would emit the authoring key as a bogus subrecord.
                    if self.schema_target.record_def(&signature).is_none_or(|def| def.subrecord_def("VMAD").is_none()) {
                        receipts.push(format!("fnv_vmad_target_unscriptable:{canonical_target}: target {signature} has no VMAD, its scripts stay unattached"));
                        missing_targets.insert(canonical_target.to_ascii_lowercase());
                        continue;
                    }
                    existing_records.push((canonical_target, record));
                }
                Ok(None) => {
                    receipts.push(format!("fnv_vmad_target_missing:{canonical_target}: the target record was not written, its scripts stay unattached"));
                    missing_targets.insert(canonical_target.to_ascii_lowercase());
                }
                Err(error) => {
                    return Err(FnvScriptingError::Setup(format!(
                        "prevalidate VMAD target {canonical_target}: {error}"
                    )));
                }
            }
        }
        intents.retain(|intent| !missing_targets.contains(&intent.target_form_key.to_ascii_lowercase()));
        fragment_payloads.retain(|(target, _)| !missing_targets.contains(&target.to_ascii_lowercase()));
        let all_payloads: Vec<_> = fragment_payloads.iter().chain(&copy_payloads).filter(|(target, _)| !missing_targets.contains(&target.to_ascii_lowercase())).cloned().collect();
        let values: Vec<_> = prebuild_fnv_vmad_record_updates(existing_records, &intents, &all_payloads)?
            .into_iter()
            .map(|(_, record)| record)
            .collect();
        esp_authoring_core::plugin_runtime::plugin_handle_replace_authoring_record_values(self.target_handle_id, &values)
            .map_err(|error| FnvScriptingError::Setup(format!("vmad replace: {error}")))?;
        let standalone_attached = !intents.is_empty();
        if standalone_attached {
            let warning = format!("fnv_legacy_scripting:vmad_attached:{}", intents.len());
            let sym = self.interner.intern(&warning);
            self.warnings.push(sym);
        }
        let fragment_bindings_attached = fragment_payloads.len() as u32;
        let fragment_bindings_expected = (self.legacy.fnv_pending_info_fragments.len()
            + self.legacy.fnv_pending_term_fragments.len()
            + self.legacy.fnv_pending_pack_fragments.len()
            + self.legacy.fnv_pending_scene_fragments.len() + self.legacy.fnv_pending_quest_fragments.len())
            as u32;
        let mut routed_plans = self.legacy.fnv_quest_runtime_component_plans.clone();
        crate::fnv_legacy_scripting::component::apply_fnv_start_routes(&mut routed_plans)
            .map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
        let routed_receipts = routed_plans
            .iter()
            .map(|plan| plan.expected_receipt.clone())
            .collect::<Vec<_>>();
        if routed_receipts != self.legacy.fnv_quest_runtime_expected_receipts {
            return Err(FnvScriptingError::Setup(
                "FNV quest start-route receipt changed after compiler/VMAD evidence".to_string(),
            ));
        }
        self.legacy.fnv_quest_runtime_component_plans = routed_plans;
        self.legacy.fnv_quest_runtime_compiler_evidence = evidence.to_vec();
        self.legacy.fnv_quest_runtime_receipts_finalized = false;
        for source in uncompiled_creature_scripts {
            self.legacy.fnv_skipped_creature_scripts.push(source);
            self.record_creature_dependency_terminal(source);
            self.warnings.push(self.interner.intern(&format!("{}_creature_script_uncompiled:{:06X}; dependent creatures require compiled PEX/VMAD evidence", self.source.as_str(), source.local)));
        }
        for source in required_creature_scripts {
            self.record_creature_dependency_terminal(source);
        }
        for receipt in receipts {
            self.warnings.push(self.interner.intern(&receipt));
        }
        Ok((
            intents,
            standalone_attached || fragment_bindings_attached > 0,
            fragment_bindings_attached,
            fragment_bindings_expected,
        ))
    }

    /// Rewrites form-key references in the target handle using `mappings`. Returns the number of records changed.
    pub fn apply_registry_mappings(
        &mut self,
        mappings: &std::collections::HashMap<String, String>,
    ) -> Result<usize, RunError> {
        if mappings.is_empty() {
            return Ok(0);
        }
        esp_authoring_core::plugin_runtime::plugin_handle_rewrite_references(
            self.target_handle_id,
            mappings,
        )
        .map_err(|e| RunError::InvalidConfig(format!("apply_registry_mappings: {e}")))
    }
}




fn allocate_skyrim_creature_ancillary_reservations(
    state: &mut MapperState,
    interner: &StringInterner,
    record_reservations: &[SkyrimCreatureRecordReservation],
    mut requests: Vec<SkyrimCreatureAncillaryReservationRequest>,
) -> Result<Vec<SkyrimCreatureAncillaryReservationReceipt>, ConversionError> {
    let source_sort_key = |source: FormKey| {
        (
            interner
                .resolve(source.plugin)
                .unwrap_or_default()
                .to_ascii_lowercase(),
            source.local,
        )
    };
    let candidate_races = record_reservations
        .iter()
        .filter(|reservation| reservation.kind == SkyrimCreatureReservedRecordKind::Race)
        .map(|reservation| reservation.source)
        .collect::<FxHashSet<_>>();
    if candidate_races.is_empty() && !requests.is_empty() {
        return Err(
            ConversionError::InvalidData("Skyrim creature ancillary requests require installed RACE reservations".to_string()),
        );
    }
    requests.sort_by(|left, right| {
        source_sort_key(left.source_race)
            .cmp(&source_sort_key(right.source_race))
            .then_with(|| {
                left.event
                    .to_ascii_lowercase()
                    .cmp(&right.event.to_ascii_lowercase())
            })
            .then_with(|| left.ordinal.cmp(&right.ordinal))
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.event.cmp(&right.event))
    });

    let mut prior_key: Option<(FormKey, String, u32, SkyrimCreatureAncillaryRecordKind)> = None;
    for request in &requests {
        if !candidate_races.contains(&request.source_race) {
            return Err(ConversionError::InvalidData(format!(
                "Skyrim creature ancillary request names unreserved RACE {:06X}",
                request.source_race.local
            )));
        }
        if request.event.trim().is_empty() || request.event != request.event.trim() {
            return Err(ConversionError::InvalidData(format!(
                "Skyrim creature ancillary request for RACE {:06X} has a non-canonical event",
                request.source_race.local
            )));
        }
        let normalized_key = (
            request.source_race,
            request.event.to_ascii_lowercase(),
            request.ordinal,
            request.kind,
        );
        if prior_key.as_ref() == Some(&normalized_key) {
            return Err(ConversionError::Conflict(format!(
                "duplicate Skyrim creature ancillary request {:06X}:{}:{}:{:?}",
                request.source_race.local, request.event, request.ordinal, request.kind
            )));
        }
        prior_key = Some(normalized_key);
    }

    let mut staged_state = state.clone();
    let mut mapper = FormKeyMapper::from_state(&mut staged_state, interner);
    let mut receipts = Vec::with_capacity(requests.len());
    let mut attack_repeats = FxHashMap::<(FormKey, String), u32>::default();
    for request in requests {
        use SkyrimCreatureAncillaryRecordKind as Kind;
        let event = request.event.to_ascii_lowercase();
        // A weapon's ordinal is its attack's place in the RACE's list, so only an event the RACE repeats takes its
        // rank among the repeats; every other ordinal is 0 or a variant's source object id.
        let slot = if request.kind == Kind::Weapon {
            let repeat = attack_repeats.entry((request.source_race, event.clone())).or_default();
            *repeat += 1;
            *repeat - 1
        } else {
            request.ordinal
        };
        let sig = match request.kind {
            Kind::SyntheticNpc | Kind::NpcVariant => "NPC_",
            Kind::ArmorVariant => "ARMO",
            Kind::ArmorAddonVariant => "ARMA",
            Kind::BodyPartDataVariant => "BPTD",
            Kind::Weapon => "WEAP",
            Kind::MovementType | Kind::FlyMovementType => "MOVT",
            Kind::GroundRace => "RACE",
            #[cfg(test)]
            Kind::Projectile => "PROJ",
        };
        let race = conv_core::converter_ids::form(interner.resolve(request.source_race.plugin).unwrap_or(""), request.source_race.local);
        let target = crate::fixups::allocate_keyed(
            &mut mapper,
            &format!("{sig}.sky_ancillary"),
            format_args!("{race}|{event}|{:?}|{slot:X}", request.kind),
        )
        .map_err(|error| ConversionError::InvalidData(error.to_string()))?;
        if target.local == 0 {
            return Err(ConversionError::InvalidData("Skyrim creature ancillary allocation produced a null target".to_string()));
        }
        receipts.push(SkyrimCreatureAncillaryReservationReceipt {
            source_race: request.source_race,
            event: request.event,
            ordinal: request.ordinal,
            kind: request.kind,
            target,
        });
    }
    drop(mapper);
    lease_generated_creature_record_ids(
        &mut staged_state,
        interner,
        receipts.iter().map(|receipt| receipt.target),
    )?;
    *state = staged_state;
    Ok(receipts)
}

fn allocate_creature_actor_action_reservations(
    state: &mut MapperState,
    interner: &StringInterner,
    mut requests: Vec<CreatureActorActionReservationRequest>,
) -> Result<Vec<CreatureActorActionReservationReceipt>, ConversionError> {
    requests.sort_by(|left, right| {
        left.family_id
            .to_ascii_lowercase()
            .cmp(&right.family_id.to_ascii_lowercase())
            .then_with(|| left.requirement.cmp(&right.requirement))
            .then_with(|| {
                left.editor_id
                    .to_ascii_lowercase()
                    .cmp(&right.editor_id.to_ascii_lowercase())
            })
            .then_with(|| left.family_id.cmp(&right.family_id))
            .then_with(|| left.editor_id.cmp(&right.editor_id))
    });
    let mut normalized_keys = BTreeSet::new();
    let mut editor_ids = BTreeSet::new();
    for request in &requests {
        if request.family_id.trim().is_empty()
            || request.family_id != request.family_id.trim()
            || request.requirement.behavior_path.trim().is_empty()
            || request.requirement.animation_event.trim().is_empty()
            || request.requirement.parent_form_id == 0
            || request.requirement.parent_form_id > 0x00ff_ffff
            || request.editor_id.trim().is_empty()
            || !request
                .editor_id
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            return Err(ConversionError::InvalidData(format!(
                "invalid creature Actor Action reservation request for family {:?}",
                request.family_id
            )));
        }
        let key = (
            request.family_id.to_ascii_lowercase(),
            request.requirement.clone(),
        );
        if !normalized_keys.insert(key) {
            return Err(ConversionError::Conflict(format!(
                "duplicate creature Actor Action reservation for family {:?}, event {:?}",
                request.family_id, request.requirement.animation_event
            )));
        }
        if !editor_ids.insert(request.editor_id.to_ascii_lowercase()) {
            return Err(ConversionError::Conflict(format!(
                "duplicate creature Actor Action EditorID {:?}",
                request.editor_id
            )));
        }
    }

    let mut staged_state = state.clone();
    let mut mapper = FormKeyMapper::from_state(&mut staged_state, interner);
    let mut receipts = Vec::with_capacity(requests.len());
    for request in requests {
        let key = conv_rules_legacy::translate::creatures::live::actor_action_key(&request.family_id, &request.requirement);
        let target = crate::fixups::allocate_key(&mut mapper, &key).map_err(|error| ConversionError::InvalidData(error.to_string()))?;
        if target.local == 0 {
            return Err(ConversionError::InvalidData("creature Actor Action allocation produced a null target".to_string()));
        }
        receipts.push(CreatureActorActionReservationReceipt {
            family_id: request.family_id,
            requirement: request.requirement,
            editor_id: request.editor_id,
            target,
        });
    }
    drop(mapper);
    lease_generated_creature_record_ids(
        &mut staged_state,
        interner,
        receipts.iter().map(|receipt| receipt.target),
    )?;
    *state = staged_state;
    Ok(receipts)
}

fn lease_generated_creature_record_ids(
    state: &mut MapperState,
    interner: &StringInterner,
    targets: impl IntoIterator<Item = FormKey>,
) -> Result<(), ConversionError> {
    FormKeyMapper::from_state(state, interner)
        .lease_allocated_object_ids(targets.into_iter().map(|target| target.local))
        .map_err(|local| ConversionError::Conflict(format!("generated creature record {local:06X} was not freshly allocated")))
}

/// One warning per distinct skip reason (signature, count, up to three records), most frequent first.
fn skipped_reason_lines(skipped: &[(String, String, String)]) -> Vec<String> {
    let mut groups = BTreeMap::<(&str, &str), Vec<&str>>::new();
    for (signature, record, reason) in skipped {
        groups.entry((signature.as_str(), reason.as_str())).or_default().push(record.as_str());
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    groups
        .into_iter()
        .map(|((signature, reason), records)| {
            format!("fnv_legacy_scripting_skip_reason: {signature} x{}: {reason} (e.g. {})", records.len(), records.iter().take(3).copied().collect::<Vec<_>>().join(", "))
        })
        .collect()
}

/// The output ids of skipped deferred records (`missing`: no payload) closed over quest/topic children, and
/// the indices of `payloads` whose parent is among them (ascending). Sorted, so the result is deterministic.
fn skipped_fnv_scripting_targets<'a>(
    missing: impl Iterator<Item = FormKey>,
    payloads: impl Iterator<Item = &'a LegacyRecordIdentity>,
) -> (Vec<FormKey>, Vec<usize>) {
    let payloads = payloads.collect::<Vec<_>>();
    let mut skipped = missing.collect::<FxHashSet<_>>();
    let mut orphaned = BTreeSet::new();
    loop {
        let before = orphaned.len();
        for (index, identity) in payloads.iter().enumerate() {
            let parent = match identity.topology {
                LegacyRecordTopology::QuestChild { target_parent, .. } | LegacyRecordTopology::TopicChild { target_parent, .. } => target_parent,
                LegacyRecordTopology::TopLevel => continue,
            };
            if skipped.contains(&parent) && orphaned.insert(index) {
                skipped.insert(identity.target_form_key);
            }
        }
        if orphaned.len() == before {
            break;
        }
    }
    let mut skipped = skipped.into_iter().collect::<Vec<_>>();
    skipped.sort_by_key(|key| key.local);
    (skipped, orphaned.into_iter().collect())
}

fn canonicalize_fnv_vmad_target(
    target_form_key: &str,
    output_plugin_name: &str,
    interner: &StringInterner,
) -> Result<(FormKey, String), FnvScriptingError> {
    let parse_local = |value: &str| {
        u32::from_str_radix(
            value
                .trim()
                .trim_start_matches("0x")
                .trim_start_matches("0X"),
            16,
        )
    };
    let (plugin_name, object_id) = if let Some((local, plugin)) = target_form_key.split_once('@') {
        let object_id = parse_local(local).map_err(|error| {
            FnvScriptingError::Setup(format!(
                "VMAD target FormKey has invalid object identity {target_form_key:?}: {error}"
            ))
        })?;
        (plugin.trim(), object_id)
    } else {
        let (left, right) = target_form_key.split_once(':').ok_or_else(|| {
            FnvScriptingError::Setup(format!(
                "VMAD target FormKey is missing ':' or '@': {target_form_key:?}"
            ))
        })?;
        match (parse_local(left), parse_local(right)) {
            (Ok(object_id), Err(_)) => (right.trim(), object_id),
            (Err(_), Ok(object_id)) => (left.trim(), object_id),
            _ => {
                return Err(FnvScriptingError::Setup(format!(
                    "VMAD target FormKey has ambiguous plugin/object identity: {target_form_key}"
                )));
            }
        }
    };
    if plugin_name.is_empty() {
        return Err(FnvScriptingError::Setup(format!(
            "VMAD target {target_form_key} is not owned by output plugin {output_plugin_name}"
        )));
    }
    if object_id > 0x00FF_FFFF {
        return Err(FnvScriptingError::Setup(format!(
            "VMAD target FormKey is outside 24-bit output bounds: {target_form_key}"
        )));
    }
    // A master's record (a user mod's override of a FNV.esm quest) keeps its plugin: the output holds the override,
    // and a target it does not hold is reported missing, not written.
    let plugin_name = if plugin_name.eq_ignore_ascii_case(output_plugin_name) { output_plugin_name } else { plugin_name };
    let target = FormKey {
        local: object_id,
        plugin: interner.intern(plugin_name),
    };
    Ok((target, format!("{plugin_name}:{object_id:06X}")))
}

/// The fragment of each talk-scene copy's original, keyed by the copy (canonical `plugin:object` keys).
fn fragment_copy_payloads(payloads: &[(String, serde_json::Value)], copies: &[(u32, u32)], output_plugin_name: &str) -> Vec<(String, serde_json::Value)> {
    let key = |object: u32| format!("{output_plugin_name}:{object:06X}").to_ascii_lowercase();
    let by_target: HashMap<String, &serde_json::Value> = payloads.iter().map(|(target, payload)| (target.to_ascii_lowercase(), payload)).collect();
    copies.iter().filter_map(|&(copy, original)| by_target.get(&key(original)).map(|payload| (format!("{output_plugin_name}:{copy:06X}"), (*payload).clone()))).collect()
}

fn prebuild_fnv_vmad_record_updates(
    records: Vec<(String, serde_json::Value)>,
    intents: &[crate::fnv_legacy_scripting::vmad::ScriptBindingIntent],
    fragment_payloads: &[(String, serde_json::Value)],
) -> Result<Vec<(String, serde_json::Value)>, FnvScriptingError> {
    let mut order = Vec::with_capacity(records.len());
    let mut updates = HashMap::with_capacity(records.len());
    for (target_form_key, record) in records {
        let key = target_form_key.to_ascii_lowercase();
        if updates.insert(key.clone(), record).is_some() {
            return Err(FnvScriptingError::Setup(format!(
                "duplicate VMAD target during reconciliation: {target_form_key}"
            )));
        }
        order.push((key, target_form_key));
    }

    for intent in intents {
        let record = updates
            .get_mut(&intent.target_form_key.to_ascii_lowercase())
            .ok_or_else(|| {
                FnvScriptingError::Setup(format!(
                    "prevalidated VMAD target is absent: {}",
                    intent.target_form_key
                ))
            })?;
        crate::fnv_legacy_scripting::vmad::attach_vmad_to_record(record, intent)
            .map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
    }
    for (target_form_key, payload) in fragment_payloads {
        let record = updates
            .get_mut(&target_form_key.to_ascii_lowercase())
            .ok_or_else(|| {
                FnvScriptingError::Setup(format!(
                    "prevalidated fragment VMAD target is absent: {target_form_key}"
                ))
            })?;
        crate::fnv_legacy_scripting::vmad::attach_vmad_payload_to_record(record, payload.clone())
            .map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
    }

    Ok(order
        .into_iter()
        .map(|(key, target_form_key)| {
            (
                target_form_key,
                updates
                    .remove(&key)
                    .expect("VMAD update order and payload map stay aligned"),
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use smallvec::SmallVec;

    #[test]
    fn target_store_ignores_files_only_in_the_extracted_tree() {
        let root = tempfile::tempdir().unwrap();
        let (data, extracted) = (root.path().join("Data"), root.path().join("extracted"));
        std::fs::create_dir_all(extracted.join("textures/sky")).unwrap();
        std::fs::write(extracted.join("textures/sky/phantom.dds"), b"dds").unwrap();
        let staging = root.path().join("staging/textures");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("real.dds"), b"dds").unwrap();
        std::fs::create_dir_all(&data).unwrap();
        bsarchive_native::archive_api::pack_archive_impl(
            &root.path().join("staging"), &data.join("Fallout4 - Textures1.ba2"), "fo4", true, 6, false, None, None, vec![], vec![],
        )
        .unwrap();
        let mut config = RunConfig { target_data_dir: Some(data), target_extracted_dir: Some(extracted.clone()), ..Default::default() };

        let store = open_target_assets(Game::Fo4, &mut config).unwrap().expect("store");

        assert!(store.has_asset("textures/real.dds"));
        assert!(!store.has_asset("textures/sky/phantom.dds"));
        assert_eq!(config.target_extracted_dir.as_deref(), Some(extracted.as_path()), "an extraction stays the root");
    }

    #[test]
    fn fnv_scripting_skips_cascade_to_children_of_skipped_parents() {
        let plugin = StringInterner::new().intern("Out.esp");
        let key = |local| FormKey { local, plugin };
        let identity = |local, topology| LegacyRecordIdentity {
            signature: "INFO".into(),
            source_form_key: key(local),
            target_form_key: key(local),
            source_form_key_text: String::new(),
            target_form_key_text: String::new(),
            topology,
        };
        let under = |parent| LegacyRecordTopology::TopicChild { source_parent: key(parent), target_parent: key(parent) };
        let payloads = [
            identity(0x20, LegacyRecordTopology::QuestChild { source_parent: key(0x10), target_parent: key(0x10) }),
            identity(0x30, under(0x20)),
            identity(0x40, under(0x50)),
            identity(0x60, LegacyRecordTopology::TopLevel),
        ];
        let (skipped, orphaned) = skipped_fnv_scripting_targets([key(0x10)].into_iter(), payloads.iter());
        assert_eq!(skipped.iter().map(|key| key.local).collect::<Vec<_>>(), [0x10, 0x20, 0x30]);
        assert_eq!(orphaned, [0, 1]);
    }

    #[test]
    fn a_vmad_target_in_a_master_keeps_its_plugin() {
        let interner = StringInterner::new();
        assert_eq!(canonicalize_fnv_vmad_target("0x800@The Frontier.esm", "The Frontier.esm", &interner).unwrap().1, "The Frontier.esm:000800");
        let (key, text) = canonicalize_fnv_vmad_target("60EDE7:FNV.esm", "The Frontier.esm", &interner).unwrap();
        assert_eq!((text.as_str(), interner.resolve(key.plugin)), ("FNV.esm:60EDE7", Some("FNV.esm")));
    }

    fn skyrim_runtime_test_field(signature: &str, value: FieldValue) -> FieldEntry {
        FieldEntry {
            sig: SubrecordSig::from_str(signature).unwrap(),
            value,
        }
    }

    fn skyrim_runtime_test_vmad() -> SmallVec<[u8; 32]> {
        fn push_string(bytes: &mut Vec<u8>, value: &str) {
            bytes.extend_from_slice(&(value.len() as u16).to_le_bytes());
            bytes.extend_from_slice(value.as_bytes());
        }

        let class_name = "QF_SourceQuest_070224";
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&5_u16.to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&0_u16.to_le_bytes());
        bytes.push(1);
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        push_string(&mut bytes, class_name);
        bytes.push(0);
        bytes.extend_from_slice(&0_u16.to_le_bytes());
        bytes.extend_from_slice(&10_u16.to_le_bytes());
        bytes.extend_from_slice(&0_u16.to_le_bytes());
        bytes.extend_from_slice(&0_i32.to_le_bytes());
        bytes.push(0);
        push_string(&mut bytes, class_name);
        push_string(&mut bytes, "Fragment_0");
        SmallVec::from_vec(bytes)
    }

    fn skyrim_runtime_test_record(
        signature: &str,
        form_key: FormKey,
        editor_id: &str,
        interner: &StringInterner,
    ) -> Record {
        let mut record = Record::new(SigCode::from_str(signature).unwrap(), form_key);
        record.eid = Some(interner.intern(editor_id));
        record.fields.push(skyrim_runtime_test_field(
            "EDID",
            FieldValue::String(interner.intern(editor_id)),
        ));
        record
    }

    #[test]
    fn skyrim_live_hack_story_manager_survives_save_reopen() {
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_load_no_py,
            plugin_handle_new_native, plugin_handle_save_no_py, plugin_handle_store_ref,
        };

        let source = plugin_handle_new_native("Dawnguard.esm", Some("skyrimse")).unwrap();
        let target = plugin_handle_new_native("SkyrimStoryPort.esp", Some("fo4")).unwrap();
        let fallout4 = plugin_handle_new_native("Fallout4.esm", Some("fo4")).unwrap();
        plugin_handle_add_master_native(source, "Skyrim.esm", None).unwrap();
        plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
        plugin_handle_store_ref()
            .lock()
            .unwrap()
            .get_mut(&target)
            .unwrap()
            .parsed
            .header
            .flags |= crate::source_read::TES4_FLAG_LOCALIZED;
        let owned = create_run(RunParams {
            source: Game::SkyrimSe,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![fallout4],
            config: RunConfig {
                output_plugin_name: "SkyrimStoryPort.esp".to_string(),
                target_master_names: vec!["Fallout4.esm".to_string()],
                preserve_source_ids: true,
                ..Default::default()
            },
        })
        .unwrap();
        let output = tempfile::tempdir().unwrap();
        let compiler_output = tempfile::tempdir().unwrap();

        owned.with(|run| {
            let plugin = run.interner.intern("Dawnguard.esm");
            let source_root = FormKey {
                local: 0x070221,
                plugin,
            };
            let source_branch = FormKey {
                local: 0x070222,
                plugin,
            };
            let source_node = FormKey {
                local: 0x070223,
                plugin,
            };
            let source_quest = FormKey {
                local: 0x070224,
                plugin,
            };
            let source_reference = FormKey {
                local: 0x070225,
                plugin: run.interner.intern("Skyrim.esm"),
            };
            let target_root = FormKey {
                local: 0x1244D0,
                plugin: run.interner.intern("Fallout4.esm"),
            };
            let target_reference = FormKey {
                local: 0x070225,
                plugin: run.interner.intern("Fallout4.esm"),
            };

            let mut canonical_root =
                skyrim_runtime_test_record("SMEN", target_root, "HackComputer", &run.interner);
            canonical_root.fields.push(skyrim_runtime_test_field(
                "ENAM",
                FieldValue::Uint(u32::from_le_bytes(*b"HACK") as u64),
            ));
            add_record_native(
                fallout4,
                canonical_root,
                &run.schema_target,
                &run.interner,
            )
            .unwrap();
            add_record_native(
                fallout4,
                skyrim_runtime_test_record(
                    "REFR",
                    target_reference,
                    "PortedStoryAliasReference",
                    &run.interner,
                ),
                &run.schema_target,
                &run.interner,
            )
            .unwrap();

            let reference = skyrim_runtime_test_record(
                "REFR",
                source_reference,
                "StoryAliasReference",
                &run.interner,
            );
            add_record_native(
                run.source_handle_id,
                reference,
                &run.schema_source,
                &run.interner,
            )
            .unwrap();

            let mut quest = skyrim_runtime_test_record(
                "QUST",
                source_quest,
                "StoryRuntimeQuest",
                &run.interner,
            );
            quest.fields.extend([
                skyrim_runtime_test_field(
                    "FULL",
                    FieldValue::String(run.interner.intern("A Story Runtime Quest")),
                ),
                skyrim_runtime_test_field(
                    "DNAM",
                    FieldValue::Struct(vec![
                        (run.interner.intern("flags"), FieldValue::Uint(5)),
                        (run.interner.intern("priority"), FieldValue::Uint(50)),
                    ]),
                ),
                skyrim_runtime_test_field(
                    "VMAD",
                    FieldValue::Bytes(skyrim_runtime_test_vmad()),
                ),
                skyrim_runtime_test_field("INDX", FieldValue::Uint(10)),
                skyrim_runtime_test_field(
                    "CNAM",
                    FieldValue::String(run.interner.intern("The story has begun.")),
                ),
                skyrim_runtime_test_field("QOBJ", FieldValue::Uint(10)),
                skyrim_runtime_test_field(
                    "NNAM",
                    FieldValue::String(
                        run.interner.intern("Complete the story objective."),
                    ),
                ),
                skyrim_runtime_test_field("QSTA", FieldValue::Uint(0)),
                skyrim_runtime_test_field("ANAM", FieldValue::Uint(1)),
                skyrim_runtime_test_field("ALST", FieldValue::Uint(0)),
                skyrim_runtime_test_field(
                    "ALID",
                    FieldValue::String(run.interner.intern("StoryReference")),
                ),
                skyrim_runtime_test_field("FNAM", FieldValue::Uint(0)),
                skyrim_runtime_test_field("ALFR", FieldValue::FormKey(source_reference)),
                skyrim_runtime_test_field("ALED", FieldValue::Bool(true)),
            ]);

            let mut root = skyrim_runtime_test_record(
                "SMEN",
                source_root,
                "StoryRuntimeHackRoot",
                &run.interner,
            );
            root.fields.push(skyrim_runtime_test_field(
                "ENAM",
                FieldValue::Uint(u32::from_le_bytes(*b"HACK") as u64),
            ));
            let mut branch = skyrim_runtime_test_record(
                "SMBN",
                source_branch,
                "StoryRuntimeBranch",
                &run.interner,
            );
            branch.fields.push(skyrim_runtime_test_field(
                "PNAM",
                FieldValue::FormKey(source_root),
            ));
            let mut node = skyrim_runtime_test_record(
                "SMQN",
                source_node,
                "StoryRuntimeQuestNode",
                &run.interner,
            );
            node.fields.extend([
                skyrim_runtime_test_field("PNAM", FieldValue::FormKey(source_branch)),
                skyrim_runtime_test_field("QNAM", FieldValue::Uint(1)),
                skyrim_runtime_test_field("NNAM", FieldValue::FormKey(source_quest)),
            ]);

            run.mapper_state = Some(MapperState::new(
                [],
                MapperOptions {
                    source_plugin_name: "Dawnguard.esm".to_string(),
                    output_plugin_name: "SkyrimStoryPort.esp".to_string(),
                    preserve_source_ids: true,
                    ..Default::default()
                },
            ));
            run.mapper_state
                .as_mut()
                .unwrap()
                .source_to_target
                .insert(source_reference, target_reference);
            let manifest =
                crate::skyrimse_fo4_runtime::planner::minimal_quest_candidate_manifest(
                    &quest,
                    &run.interner,
                )
                .unwrap();
            run.install_skyrim_minimal_quest_actions(
                "B21",
                vec![
                    crate::skyrimse_fo4_runtime::planner::SkyrimMinimalQuestActionRequest {
                        component_id: manifest.component_id,
                        actions: vec![
                            crate::skyrimse_fo4_runtime::planner::SkyrimMinimalQuestActionSpec::SetObjectiveDisplayed {
                                index: 10,
                                displayed: true,
                            },
                        ],
                    },
                ],
            )?;
            run.plan_skyrim_runtime_records(vec![quest, root, branch, node])?;
            let component = run
                .legacy.skyrim_runtime_capability_plan
                .as_ref()
                .unwrap()
                .minimal_quests
                .values()
                .next()
                .unwrap();
            assert_eq!(component.plan.provenance.source_plugin, "Dawnguard.esm");
            assert!(
                component
                    .plan
                    .shared_records
                    .iter()
                    .any(|record| record.form_key.ends_with("@Skyrim.esm"))
            );
            assert!(component.plan.mappings.iter().any(|mapping| {
                mapping.source.form_key.ends_with("@Skyrim.esm")
                    && mapping.target.form_key == "070225@Fallout4.esm"
            }));
            let projected_quest = run.legacy.skyrim_minimal_quest_projections[0].clone();
            let compiled = papyrus_core::compiler::compile_source(
                &projected_quest.psc_artifact.source,
                &[],
                papyrus_core::profile::Game::Fo4,
                None,
            );
            assert!(compiled.ok, "compiler diagnostics: {:?}", compiled.diagnostics);
            let pex_bytes = compiled.pex_bytes.unwrap();
            let pex_artifact_path = compiler_output
                .path()
                .join("data")
                .join("Scripts")
                .join(format!("{}.pex", projected_quest.psc_manifest.class_name));
            std::fs::create_dir_all(pex_artifact_path.parent().unwrap()).unwrap();
            std::fs::write(&pex_artifact_path, &pex_bytes).unwrap();
            let compiler_evidence =
                crate::skyrimse_fo4_runtime::papyrus::SkyrimPscCompilerEvidence {
                    manifest_id: projected_quest.psc_manifest.manifest_id.clone(),
                    class_name: projected_quest.psc_manifest.class_name.clone(),
                    relative_source_path: projected_quest
                        .psc_manifest
                        .relative_source_path
                        .clone(),
                    source_blake3: projected_quest.psc_manifest.source_blake3.clone(),
                    relative_pex_path: format!(
                        "data/Scripts/{}.pex",
                        projected_quest.psc_manifest.class_name
                    ),
                    pex_artifact_path,
                    pex_blake3: blake3::hash(&pex_bytes).to_hex().to_string(),
                    target_game: "fo4".to_string(),
                    compile_run_id: "run-level-hack-fixture".to_string(),
                    compiled_success: true,
                };

            let mut quest_stats = run.emit_skyrim_minimal_quest_projections()?;
            assert_eq!(quest_stats.signature_entry(SigCode(*b"QUST")).translated, 1);
            assert_eq!(
                run.reconcile_skyrim_minimal_quest_compiler_evidence(vec![compiler_evidence])?,
                1
            );
            let story_stats = run.emit_story_manager_subset()?;
            assert_eq!(story_stats.selected_nodes, 3);
            assert_eq!(story_stats.translate.records_translated, 2);
            run.reconcile_skyrim_minimal_quest_post_fixup_receipts()?;

            let projection = run.legacy.skyrim_story_manager_projections[0]
                .projection
                .as_ref()
                .unwrap();
            assert_eq!(
                projection.route_receipt.route.producer_evidence_id,
                "fo4-native-event:HACK"
            );
            assert_eq!(
                projection.route_receipt.route.node_chain[0].form_key,
                "1244D0@Fallout4.esm"
            );
            assert_eq!(projection.records.len(), 2);
            assert!(projection.records.iter().all(|record| record.sig.0 != *b"SMEN"));
            Ok::<_, RunError>(())
        })
        .unwrap();

        let plugin_path = output.path().join("SkyrimStoryPort.esp");
        plugin_handle_save_no_py(target, plugin_path.to_str().unwrap()).unwrap();
        drop(owned);
        plugin_handle_close_native(source);
        plugin_handle_close_native(target);
        plugin_handle_close_native(fallout4);

        let reopened =
            plugin_handle_load_no_py(plugin_path.to_str().unwrap(), Some("fo4"), None, None, true)
                .unwrap();
        let mut interner = StringInterner::new();
        let smen =
            iter_form_keys_of_sig(reopened, SigCode::from_str("SMEN").unwrap(), &mut interner)
                .unwrap();
        assert!(smen.is_empty());
        let branches =
            iter_form_keys_of_sig(reopened, SigCode::from_str("SMBN").unwrap(), &mut interner)
                .unwrap();
        let nodes =
            iter_form_keys_of_sig(reopened, SigCode::from_str("SMQN").unwrap(), &mut interner)
                .unwrap();
        let quests =
            iter_form_keys_of_sig(reopened, SigCode::from_str("QUST").unwrap(), &mut interner)
                .unwrap();
        assert_eq!(branches.len(), 1);
        assert_eq!(nodes.len(), 1);
        assert_eq!(quests.len(), 1);
        let schema = conv_legacy_model::schema::AuthoringSchema::for_game("fo4").unwrap();
        let mut session = crate::session::open_session(reopened, None).unwrap();
        let branch = session
            .record_decoded(&branches[0], &schema, &interner)
            .unwrap();
        assert!(branch.fields.iter().any(|field| {
            field.sig.0 == *b"PNAM"
                && matches!(
                    &field.value,
                    FieldValue::FormKey(parent)
                        if parent.local == 0x1244D0
                            && interner.resolve(parent.plugin) == Some("Fallout4.esm")
                )
        }));
        let quest = session
            .record_decoded(&quests[0], &schema, &interner)
            .unwrap();
        assert!(quest.fields.iter().any(|field| {
            field.sig.0 == *b"ALFR"
                && matches!(
                    &field.value,
                    FieldValue::FormKey(reference)
                        if reference.local == 0x070225
                            && interner.resolve(reference.plugin) == Some("Fallout4.esm")
                )
        }));
        let starts_enabled = quest
            .fields
            .iter()
            .find(|field| field.sig.0 == *b"DNAM")
            .map(|field| match &field.value {
                FieldValue::Struct(fields) => fields
                    .iter()
                    .find_map(|(name, value)| {
                        (interner.resolve(*name) == Some("flags")).then_some(value)
                    })
                    .is_some_and(
                        |value| matches!(value, FieldValue::Uint(flags) if flags & 1 != 0),
                    ),
                FieldValue::Bytes(bytes) if bytes.len() >= 2 => {
                    u16::from_le_bytes([bytes[0], bytes[1]]) & 1 != 0
                }
                _ => true,
            })
            .unwrap();
        assert!(!starts_enabled);
        drop(session);
        plugin_handle_close_native(reopened);
    }

    #[test]
    fn skyrim_story_manager_target_root_requires_loaded_matching_smen() {
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_new_native,
        };

        let source = plugin_handle_new_native("SkyrimStorySource.esm", Some("skyrimse")).unwrap();
        let target = plugin_handle_new_native("SkyrimStoryPort.esp", Some("fo4")).unwrap();
        let fallout4 = plugin_handle_new_native("Fallout4.esm", Some("fo4")).unwrap();
        plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
        let owned = create_run(RunParams {
            source: Game::SkyrimSe,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![fallout4],
            config: RunConfig {
                output_plugin_name: "SkyrimStoryPort.esp".to_string(),
                target_master_names: vec!["Fallout4.esm".to_string()],
                ..Default::default()
            },
        })
        .unwrap();

        owned.with(|run| {
            let event =
                crate::skyrimse_fo4_runtime::story_manager::SkyrimFo4StoryEvent::HackComputer;
            let target_root = FormKey {
                local: 0x1244D0,
                plugin: run.interner.intern("Fallout4.esm"),
            };
            let missing = run
                .validate_skyrim_story_manager_target_event_root(event, target_root)
                .unwrap_err()
                .to_string();
            assert!(
                missing.contains("absent from the loaded target master"),
                "{missing}"
            );

            let mut wrong =
                skyrim_runtime_test_record("SMEN", target_root, "NotHackComputer", &run.interner);
            wrong.fields.push(skyrim_runtime_test_field(
                "ENAM",
                FieldValue::Uint(event.code() as u64),
            ));
            add_record_native(fallout4, wrong, &run.schema_target, &run.interner).unwrap();
            let mismatch = run
                .validate_skyrim_story_manager_target_event_root(event, target_root)
                .unwrap_err()
                .to_string();
            assert!(
                mismatch.contains("does not match SMEN/HACK/HackComputer"),
                "{mismatch}"
            );
            Ok::<_, RunError>(())
        })
        .unwrap();

        drop(owned);
        plugin_handle_close_native(source);
        plugin_handle_close_native(target);
        plugin_handle_close_native(fallout4);
    }

    #[test]
    fn fo76_kill_story_manager_fails_before_allocation_and_reopens_without_sm_records() {
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_load_no_py,
            plugin_handle_new_native, plugin_handle_save_no_py,
        };

        let source = plugin_handle_new_native("SeventySix.esm", Some("fo76")).unwrap();
        let target = plugin_handle_new_native("SeventySixPort.esp", Some("fo4")).unwrap();
        plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "SeventySixPort.esp".to_string(),
                target_master_names: vec!["Fallout4.esm".to_string()],
                preserve_source_ids: true,
                ..Default::default()
            },
        })
        .unwrap();
        let output = tempfile::tempdir().unwrap();

        owned.with(|run| {
            let source_plugin = run.interner.intern("SeventySix.esm");
            let output_plugin = run.interner.intern("SeventySixPort.esp");
            let root = FormKey {
                local: 0x4100,
                plugin: source_plugin,
            };
            let branch = FormKey {
                local: 0x4101,
                plugin: source_plugin,
            };
            let node = FormKey {
                local: 0x4102,
                plugin: source_plugin,
            };
            let quest = FormKey {
                local: 0x4103,
                plugin: source_plugin,
            };

            let mut root_record =
                skyrim_runtime_test_record("SMEN", root, "UnsupportedKillEvent", &run.interner);
            root_record.fields.push(skyrim_runtime_test_field(
                "ENAM",
                FieldValue::Uint(u32::from_le_bytes(*b"KILL") as u64),
            ));
            let mut branch_record =
                skyrim_runtime_test_record("SMBN", branch, "UnsupportedKillBranch", &run.interner);
            branch_record
                .fields
                .push(skyrim_runtime_test_field("PNAM", FieldValue::FormKey(root)));
            let mut node_record =
                skyrim_runtime_test_record("SMQN", node, "UnsupportedKillQuestNode", &run.interner);
            node_record.fields.extend([
                skyrim_runtime_test_field("PNAM", FieldValue::FormKey(branch)),
                skyrim_runtime_test_field("NNAM", FieldValue::FormKey(quest)),
            ]);
            let quest_record =
                skyrim_runtime_test_record("QUST", quest, "UnsupportedKillQuest", &run.interner);
            for record in [root_record, branch_record, node_record, quest_record] {
                add_record_native(
                    run.source_handle_id,
                    record,
                    &run.schema_source,
                    &run.interner,
                )
                .unwrap();
            }

            let mut mapper = MapperState::new(
                [],
                MapperOptions {
                    source_plugin_name: "SeventySix.esm".to_string(),
                    output_plugin_name: "SeventySixPort.esp".to_string(),
                    preserve_source_ids: true,
                    ..Default::default()
                },
            );
            mapper.source_to_target.insert(
                quest,
                FormKey {
                    local: 0x5103,
                    plugin: output_plugin,
                },
            );
            run.mapper_state = Some(mapper);

            let error = run.emit_story_manager_subset().unwrap_err().to_string();
            assert!(
                error.contains("story_manager_event_unsupported_no_fo4_root:004100:KILL"),
                "{error}"
            );
            let state = run.mapper_state.as_ref().unwrap();
            assert_eq!(state.source_to_target.len(), 1);
            assert!(!state.source_to_target.contains_key(&root));
            Ok::<_, RunError>(())
        })
        .unwrap();

        let plugin_path = output.path().join("SeventySixPort.esp");
        plugin_handle_save_no_py(target, plugin_path.to_str().unwrap()).unwrap();
        drop(owned);
        plugin_handle_close_native(source);
        plugin_handle_close_native(target);

        let reopened =
            plugin_handle_load_no_py(plugin_path.to_str().unwrap(), Some("fo4"), None, None, true)
                .unwrap();
        let mut interner = StringInterner::new();
        for signature in ["SMEN", "SMBN", "SMQN"] {
            let sig = SigCode::from_str(signature).unwrap();
            assert!(
                iter_form_keys_of_sig(reopened, sig, &mut interner)
                    .unwrap()
                    .is_empty()
            );
        }
        plugin_handle_close_native(reopened);
    }




    #[test]
    fn skyrim_creature_ancillary_reservations_are_canonical_distinct_and_collision_safe() {
        let interner = StringInterner::new();
        let source_plugin = interner.intern("Skyrim.esm");
        let output_plugin = interner.intern("Output.esm");
        let source_race = |local| FormKey {
            local,
            plugin: source_plugin,
        };
        let race_a = source_race(0x100);
        let race_b = source_race(0x101);
        let record_reservations = [race_a, race_b]
            .into_iter()
            .map(|source| SkyrimCreatureRecordReservation {
                source,
                target: FormKey {
                    local: source.local + 0x1000,
                    plugin: output_plugin,
                },
                kind: SkyrimCreatureReservedRecordKind::Race,
                owners: Vec::new(),
            })
            .collect::<Vec<_>>();
        let requests = vec![
            SkyrimCreatureAncillaryReservationRequest {
                source_race: race_b,
                event: "attackStartB".to_string(),
                ordinal: 2,
                kind: SkyrimCreatureAncillaryRecordKind::Projectile,
            },
            SkyrimCreatureAncillaryReservationRequest {
                source_race: race_a,
                event: "attackStartA".to_string(),
                ordinal: 1,
                kind: SkyrimCreatureAncillaryRecordKind::Weapon,
            },
            SkyrimCreatureAncillaryReservationRequest {
                source_race: race_a,
                event: "attackStartA".to_string(),
                ordinal: 1,
                kind: SkyrimCreatureAncillaryRecordKind::Projectile,
            },
        ];
        let mut state = MapperState::new(
            [],
            MapperOptions {
                output_plugin_name: "Output.esm".to_string(),
                ..Default::default()
            },
        );

        let receipts = allocate_skyrim_creature_ancillary_reservations(
            &mut state,
            &interner,
            &record_reservations,
            requests,
        )
        .expect("ancillary reservations");

        assert_eq!(
            receipts
                .iter()
                .map(|receipt| (receipt.source_race.local, receipt.kind))
                .collect::<Vec<_>>(),
            vec![
                (0x100, SkyrimCreatureAncillaryRecordKind::Weapon),
                (0x100, SkyrimCreatureAncillaryRecordKind::Projectile),
                (0x101, SkyrimCreatureAncillaryRecordKind::Projectile),
            ]
        );
        assert!(receipts.iter().all(|receipt| {
            receipt.target.local != 0 && receipt.target.plugin == output_plugin
        }));
        let targets = receipts
            .iter()
            .map(|receipt| receipt.target)
            .collect::<FxHashSet<_>>();
        assert_eq!(targets.len(), receipts.len());
        assert!(
            receipts
                .iter()
                .all(|receipt| !state.source_to_target.contains_key(&receipt.source_race))
        );

        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        let next_target = mapper.allocate_generated();
        assert_ne!(next_target.local, 0);
        assert!(!targets.contains(&next_target));
    }

    #[test]
    fn skyrim_creature_ancillary_invalid_requests_roll_back_allocator_state() {
        let interner = StringInterner::new();
        let source_plugin = interner.intern("Skyrim.esm");
        let output_plugin = interner.intern("Output.esm");
        let source_race = FormKey {
            local: 0x100,
            plugin: source_plugin,
        };
        let record_reservations = vec![SkyrimCreatureRecordReservation {
            source: source_race,
            target: FormKey {
                local: 0x1000,
                plugin: output_plugin,
            },
            kind: SkyrimCreatureReservedRecordKind::Race,
            owners: Vec::new(),
        }];
        let mut state = MapperState::new(
            [],
            MapperOptions {
                output_plugin_name: "Output.esm".to_string(),
                ..Default::default()
            },
        );
        let before = state.clone();

        let error = allocate_skyrim_creature_ancillary_reservations(
            &mut state,
            &interner,
            &record_reservations,
            vec![
                SkyrimCreatureAncillaryReservationRequest {
                    source_race,
                    event: "attackStart".to_string(),
                    ordinal: 1,
                    kind: SkyrimCreatureAncillaryRecordKind::Weapon,
                },
                SkyrimCreatureAncillaryReservationRequest {
                    source_race,
                    event: "ATTACKSTART".to_string(),
                    ordinal: 1,
                    kind: SkyrimCreatureAncillaryRecordKind::Weapon,
                },
            ],
        )
        .expect_err("case-insensitive duplicate must block");

        assert!(error.to_string().contains("duplicate Skyrim creature ancillary request"));
        assert_eq!(state.source_to_target, before.source_to_target);
        assert_eq!(state.next_object_id, before.next_object_id);
        assert_eq!(state.used_object_ids, before.used_object_ids);

        let interner = StringInterner::new();
        let source_plugin = interner.intern("Skyrim.esm");
        let mut state = MapperState::new(
            [],
            MapperOptions {
                output_plugin_name: "Output.esm".to_string(),
                ..Default::default()
            },
        );
        let before = state.clone();

        let error = allocate_skyrim_creature_ancillary_reservations(
            &mut state,
            &interner,
            &[],
            vec![SkyrimCreatureAncillaryReservationRequest {
                source_race: FormKey {
                    local: 0x100,
                    plugin: source_plugin,
                },
                event: "attackStart".to_string(),
                ordinal: 1,
                kind: SkyrimCreatureAncillaryRecordKind::Weapon,
            }],
        )
        .expect_err("unreserved source RACE must block");

        assert!(error.to_string().contains("require installed RACE reservations"));
        assert_eq!(state.source_to_target, before.source_to_target);
        assert_eq!(state.next_object_id, before.next_object_id);
        assert_eq!(state.used_object_ids, before.used_object_ids);
    }

    #[test]
    fn creature_actor_action_reservations_are_family_canonical_and_leased() {
        let interner = StringInterner::new();
        let mut state = MapperState::new(
            [],
            MapperOptions {
                output_plugin_name: "Output.esm".to_string(),
                ..Default::default()
            },
        );
        let requirement = |kind, parent_editor_id: &str, parent_form_id, event: &str| {
            crate::source_rig::ActorActionRequirement {
                kind,
                parent_editor_id: parent_editor_id.to_string(),
                parent_form_id,
                behavior_path: "Actors\\Fixture\\Behaviors\\FixtureRootBehavior.hkx".to_string(),
                animation_event: event.to_string(),
            }
        };
        let requests = vec![
            CreatureActorActionReservationRequest {
                family_id: "wolf".to_string(),
                requirement: requirement(
                    crate::source_rig::ActorActionKind::Melee,
                    "ActionMelee",
                    0x004A59,
                    "meleeWolf",
                ),
                editor_id: "B21_WolfActionMelee".to_string(),
            },
            CreatureActorActionReservationRequest {
                family_id: "wolf".to_string(),
                requirement: requirement(
                    crate::source_rig::ActorActionKind::Idle,
                    "ActionIdle",
                    0x013002,
                    "Idle",
                ),
                editor_id: "B21_WolfActionIdle".to_string(),
            },
        ];

        let receipts =
            allocate_creature_actor_action_reservations(&mut state, &interner, requests.clone())
                .expect("Actor Action reservations");
        assert_eq!(receipts.len(), 2);
        assert_eq!(
            receipts
                .iter()
                .map(|receipt| receipt.requirement.kind)
                .collect::<Vec<_>>(),
            vec![
                crate::source_rig::ActorActionKind::Idle,
                crate::source_rig::ActorActionKind::Melee,
            ]
        );
        assert!(receipts.iter().all(|receipt| {
            state
                .reserved_generated_object_ids
                .contains(&receipt.target.local)
                && !state.used_object_ids.contains(&receipt.target.local)
                && receipt.record_plan(&interner).is_ok()
        }));
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        let next = mapper.allocate_generated();
        assert!(
            receipts
                .iter()
                .all(|receipt| receipt.target.local != next.local)
        );

        let before = state.clone();
        let duplicate = vec![
            requests[0].clone(),
            CreatureActorActionReservationRequest {
                editor_id: "B21_WolfActionMeleeOther".to_string(),
                ..requests[0].clone()
            },
        ];
        assert!(
            allocate_creature_actor_action_reservations(&mut state, &interner, duplicate,).is_err()
        );
        assert_eq!(state.next_object_id, before.next_object_id);
        assert_eq!(state.used_object_ids, before.used_object_ids);
        assert_eq!(
            state.reserved_generated_object_ids,
            before.reserved_generated_object_ids
        );
    }

    #[test]
    fn creature_reservations_keep_their_ids_by_source_keys() {
        use conv_core::converter_ids::{ConverterIds, Registry};
        let interner = StringInterner::new();
        let race = |local| FormKey { local, plugin: interner.intern("Skyrim.esm") };
        let races = [race(0x100), race(0x101)].map(|source| SkyrimCreatureRecordReservation {
            source,
            target: FormKey { local: source.local + 0x1000, plugin: interner.intern("Output.esm") },
            kind: SkyrimCreatureReservedRecordKind::Race,
            owners: Vec::new(),
        });
        let ancillary = |source_race, event: &str, ordinal, kind| SkyrimCreatureAncillaryReservationRequest { source_race, event: event.into(), ordinal, kind };
        let ancillaries = vec![
            ancillary(race(0x100), "attackStart", 3, SkyrimCreatureAncillaryRecordKind::Weapon),
            ancillary(race(0x100), "attackStart", 1, SkyrimCreatureAncillaryRecordKind::Weapon),
            ancillary(race(0x100), "record_variant:skyrim.esm", 0x2345, SkyrimCreatureAncillaryRecordKind::ArmorVariant),
            ancillary(race(0x101), "synthetic_npc", 0, SkyrimCreatureAncillaryRecordKind::SyntheticNpc),
        ];
        let action = |event: &str| CreatureActorActionReservationRequest {
            family_id: "Wolf".into(),
            requirement: crate::source_rig::ActorActionRequirement {
                kind: crate::source_rig::ActorActionKind::Melee,
                parent_editor_id: "ActionMelee".into(),
                parent_form_id: 0x004A59,
                behavior_path: "Actors\\Wolf\\Behaviors\\WolfRootBehavior.hkx".into(),
                animation_event: event.into(),
            },
            editor_id: format!("B21_Wolf_{event}"),
        };
        let run = |registry: Option<&str>, extra_first: bool, ancillaries: Vec<SkyrimCreatureAncillaryReservationRequest>, actions| {
            let mut state = MapperState::new([], MapperOptions { output_plugin_name: "Output.esm".into(), ..Default::default() });
            if let Some(text) = registry {
                let registry = std::sync::Arc::new(Registry::parse(text).unwrap());
                state.next_object_id = registry.cursor_start("Output.esm");
                state.converter_ids = ConverterIds::new(registry);
            }
            if extra_first {
                FormKeyMapper::from_state(&mut state, &interner).allocate_generated();
            }
            let mut ids: Vec<(String, u32)> = allocate_skyrim_creature_ancillary_reservations(&mut state, &interner, &races, ancillaries)
                .unwrap()
                .into_iter()
                .map(|r| (format!("{:06X}|{}|{}|{:?}", r.source_race.local, r.event, r.ordinal, r.kind), r.target.local))
                .collect();
            ids.extend(allocate_creature_actor_action_reservations(&mut state, &interner, actions).unwrap().into_iter().map(|r| (r.editor_id, r.target.local)));
            ids.sort();
            (ids, state.converter_ids.next_registry_text())
        };
        let (first, registry) = run(None, false, ancillaries.clone(), vec![action("meleeA"), action("meleeB")]);
        assert_eq!(first.len(), 6);
        assert_eq!(run(None, false, ancillaries.clone(), vec![action("meleeA"), action("meleeB")]).0, first, "a second run");
        let (again, _) = run(Some(&registry), true, ancillaries.into_iter().rev().collect(), vec![action("meleeB"), action("meleeA")]);
        assert_eq!(again, first, "an extra record ahead and another order, over the shipped registry");
        for key in [
            "WEAP.sky_ancillary|skyrim.esm:000100|attackstart|Weapon|1",
            "ARMO.sky_ancillary|skyrim.esm:000100|record_variant:skyrim.esm|ArmorVariant|2345",
            "IDLE.creature_action|wolf|Melee|ActionMelee|004A59|actors\\wolf\\behaviors\\wolfrootbehavior.hkx|meleea",
        ] {
            assert!(registry.contains(&format!("\t{key}\n")), "{key} in {registry}");
        }
    }

    #[test]
    fn production_relayout_scri_formkeys_capture_npc_and_deferred_quest_attachments() {
        let interner = StringInterner::new();
        let source_plugin = interner.intern("FalloutNV.esm");
        let target_plugin = interner.intern("Output.esm");
        let scri_sig = SubrecordSig::from_str("SCRI").unwrap();
        let cases = [
            ("NPC_", 0x1300F0, 0x166305, 0x2300F0),
            ("QUST", 0x11F935, 0x11FC64, 0x21F935),
        ];
        let mut links = Vec::new();
        for (signature, source_owner, source_script, target_owner) in cases {
            let mut record = Record::new(
                SigCode::from_str(signature).unwrap(),
                FormKey {
                    local: source_owner,
                    plugin: source_plugin,
                },
            );
            record.fields.push(FieldEntry {
                sig: scri_sig,
                value: FieldValue::FormKey(FormKey {
                    local: source_script,
                    plugin: source_plugin,
                }),
            });
            let raw_form_id_resolver = |raw: u32| {
                Some(FormKey {
                    local: raw & 0x00FF_FFFF,
                    plugin: source_plugin,
                })
            };
            let source_scpt =
                capture_fnv_scri_target_text(&record, &interner, &raw_form_id_resolver)
                    .unwrap()
                    .unwrap();
            assert_eq!(source_scpt, format!("{source_script:06X}:FalloutNV.esm"));
            append_fnv_scri_link(
                &mut links,
                FormKey {
                    local: target_owner,
                    plugin: target_plugin,
                },
                &source_scpt,
                &interner,
            )
            .unwrap();
        }
        assert_eq!(
            links,
            [
                FnvScriLink {
                    target_form_key: "2300F0:Output.esm".into(),
                    source_scpt_form_key: "166305:FalloutNV.esm".into(),
                },
                FnvScriLink {
                    target_form_key: "21F935:Output.esm".into(),
                    source_scpt_form_key: "11FC64:FalloutNV.esm".into(),
                },
            ]
        );

        let mut invalid = Record::new(
            SigCode::from_str("NPC_").unwrap(),
            FormKey {
                local: 0x1300F0,
                plugin: source_plugin,
            },
        );
        invalid.fields.push(FieldEntry {
            sig: scri_sig,
            value: FieldValue::Int(0x166305),
        });
        assert!(
            capture_fnv_scri_target_text(&invalid, &interner, &|_| None)
                .unwrap_err()
                .to_string().contains("unsupported decoded value")
        );

        invalid.fields[0].value = FieldValue::Bytes(smallvec::smallvec![0x05, 0x63, 0x16]);
        assert!(
            capture_fnv_scri_target_text(&invalid, &interner, &|_| None)
                .unwrap_err()
                .to_string().contains("has 3 bytes, expected 4")
        );

        invalid.fields[0].value = FieldValue::Bytes(smallvec::smallvec![0x05, 0x63, 0x16, 0x00]);
        assert_eq!(
            capture_fnv_scri_target_text(&invalid, &interner, &|raw| {
                (raw == 0x0016_6305).then_some(FormKey {
                    local: raw & 0x00FF_FFFF,
                    plugin: source_plugin,
                })
            })
            .unwrap(),
            Some("166305:FalloutNV.esm".into())
        );

        let compatibility = interner.intern("166305:FalloutNV.esm");
        invalid.fields[0].value = FieldValue::String(compatibility);
        assert_eq!(
            capture_fnv_scri_target_text(&invalid, &interner, &|_| None).unwrap(),
            Some("166305:FalloutNV.esm".into())
        );
    }

    #[test]
    fn malformed_later_vmad_prevents_every_reconciliation_update() {
        use crate::fnv_legacy_scripting::vmad::{
            CompiledScriptEvidence, FragmentKind, ScriptBindingIntent,
        };

        let original = vec![
            (
                "000001:Output.esm".to_string(),
                serde_json::json!({ "fields": [{ "EDID": "First" }] }),
            ),
            (
                "000002:Output.esm".to_string(),
                serde_json::json!({
                    "fields": [{ "VirtualMachineAdapter": "malformed" }]
                }),
            ),
        ];
        let intent = |target_form_key: &str, class_name: &str| ScriptBindingIntent {
            target_form_key: target_form_key.to_string(),
            script_class_name: class_name.to_string(),
            properties: Vec::new(),
            fragment_kind: FragmentKind::Object,
            compiled_evidence: CompiledScriptEvidence {
                class_name: class_name.to_string(),
                relative_pex_path: format!("data/Scripts/{class_name}.pex"),
                compiled_success: true,
            },
        };
        let intents = vec![
            intent("000001:Output.esm", "FirstScript"),
            intent("000002:Output.esm", "SecondScript"),
        ];

        let error = prebuild_fnv_vmad_record_updates(original.clone(), &intents, &[])
            .expect_err("later malformed VMAD must abort the full update set");

        assert!(
            error
                .to_string()
                .contains("existing VMAD payload is not an object")
        );
        assert_eq!(
            original[0].1,
            serde_json::json!({ "fields": [{ "EDID": "First" }] })
        );
    }

    #[test]
    fn info_under_local_dial_does_not_vanilla_remap_by_editor_id() {
        let interner = StringInterner::new();
        let editor_id = interner.intern("InaccessibleLinesContainer");
        let output_plugin = interner.intern("SeventySix.esm");
        let master_plugin = interner.intern("Fallout4.esm");
        let local_parent = FormKey {
            local: 0x048015,
            plugin: output_plugin,
        };
        let vanilla_parent = FormKey {
            local: 0x048015,
            plugin: master_plugin,
        };

        assert_eq!(
            allocation_editor_id_for_parent(
                Some(editor_id),
                RecordWriteMode::TopicChildInfo,
                Some(local_parent),
                output_plugin,
            ),
            None
        );
        assert_eq!(
            allocation_editor_id_for_parent(
                Some(editor_id),
                RecordWriteMode::TopicChildInfo,
                Some(vanilla_parent),
                output_plugin,
            ),
            Some(editor_id)
        );

        let info_sig = SigCode::from_str("INFO").unwrap();
        let source_header = FormKey {
            local: 0x046CFE,
            plugin: output_plugin,
        };
        let vanilla_header = FormKey {
            local: 0x046CFE,
            plugin: master_plugin,
        };
        let mut state = MapperState::new(
            [(editor_id, vanilla_header, info_sig)],
            MapperOptions {
                output_plugin_name: "SeventySix.esm".into(),
                source_plugin_name: "SeventySix.esm".into(),
                use_base_game_assets: true,
                preserve_source_ids: true,
                ..Default::default()
            },
        );
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        let local_header = mapper.allocate_or_resolve(
            source_header,
            allocation_editor_id_for_parent(
                Some(editor_id),
                RecordWriteMode::TopicChildInfo,
                Some(local_parent),
                output_plugin,
            ),
            info_sig,
        );
        assert_eq!(local_header, source_header);

        let vanilla_mapped_header = mapper.allocate_or_resolve(
            FormKey {
                local: 0x046CFD,
                plugin: output_plugin,
            },
            allocation_editor_id_for_parent(
                Some(editor_id),
                RecordWriteMode::TopicChildInfo,
                Some(vanilla_parent),
                output_plugin,
            ),
            info_sig,
        );
        assert_eq!(vanilla_mapped_header, vanilla_header);

        let mut response = Record::new(
            info_sig,
            FormKey {
                local: 0x046CFF,
                plugin: output_plugin,
            },
        );
        response.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("GNAM").unwrap(),
            value: FieldValue::FormKey(source_header),
        });
        mapper.rewrite_record(&mut response).unwrap();
        assert_eq!(response.fields[0].value, FieldValue::FormKey(local_header));
    }

    #[test]
    fn owned_run_releases_handles_once_and_keeps_target_live_until_drop() {
        let source = OwnedPluginHandle::new("OwnedSource.esm", "fo4");
        let target = OwnedPluginHandle::new("OwnedTarget.esm", "fo4");
        let master = OwnedPluginHandle::new("OwnedMaster.esm", "fo4");
        let source_id = source.id();
        let target_id = target.id();
        let master_id = master.id();
        let owned = create_owned_run(
            Game::Fo4,
            Game::Fo4,
            RunConfig::default(),
            OwnedRunHandles {
                source: Some(source),
                target,
                masters: vec![master],
            },
            PathBuf::from("OwnedTarget.esm"),
            TargetMode::CreateNew,
        )
        .unwrap();

        owned.with(|run| {
            assert!(run.release_source_handle());
            assert!(!run.release_source_handle());
            assert_eq!(run.release_master_handles(), 1);
            assert_eq!(run.release_master_handles(), 0);
            Ok::<_, RunError>(())
        })
        .unwrap();
        {
            let store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref()
                .lock()
                .unwrap();
            assert!(!store.contains_key(&source_id));
            assert!(!store.contains_key(&master_id));
            assert!(store.contains_key(&target_id));
        }

        drop(owned);
        assert!(
            !esp_authoring_core::plugin_runtime::plugin_handle_store_ref()
                .lock()
                .unwrap()
                .contains_key(&target_id)
        );
    }

    #[test]
    fn set_nvnm_parent_interior_preserves_own_master_index_and_clears_exterior() {
        // The interior NAVM parent must carry the cell's file FormID (own master index applied). The mapper's `form_key.local` has
        // master index 0x00, which resolves the parent to the wrong master and crashes the engine's NavMeshInfoMap lookup.
        use esp_authoring_core::nvnm::{NvnmGrid, NvnmParent, NvnmPayload, parse_nvnm, write_nvnm};

        let payload = NvnmPayload {
            version: 15,
            flags: 0,
            parent: NvnmParent::Exterior {
                world: 0x0001_0023,
                grid_x: 1,
                grid_y: 2,
            },
            vertices: Vec::new(),
            triangles: Vec::new(),
            edge_links: Vec::new(),
            door_refs: Vec::new(),
            cover_array: Vec::new(),
            cover_triangle_mappings: Vec::new(),
            waypoints: Vec::new(),
            grid: NvnmGrid::default(),
        };

        let mut record = conv_translate::rec::TRec {
            sig: *b"NAVM",
            key: conv_translate::site::FormKey { plugin: 0, local: 0x0056_8668 },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![conv_core::plugin::Sub { sig: *b"NVNM", data: write_nvnm(&payload) }],
            sites: Vec::new(),
            warnings: Vec::new(),
        };

        let cell_file_form_id = 0x0756_61B4_u32;
        set_nvnm_parent_interior(&mut record, cell_file_form_id);

        let bytes = &record.subs[0].data;
        let parsed = parse_nvnm(bytes.as_slice()).expect("re-parse NVNM");
        assert_eq!(
            parsed.parent,
            NvnmParent::Interior {
                cell: cell_file_form_id
            }
        );
        let NvnmParent::Interior { cell } = parsed.parent else {
            unreachable!();
        };
        assert_eq!(cell >> 24, 0x07, "own master index must survive the stamp");
    }

    #[test]
    fn preflight_source_mappings_rewrite_refs_before_duplicate_record_seen() {
        use conv_legacy_model::ids::{SigCode, SubrecordSig};
        use conv_legacy_model::record::{FieldEntry, FieldValue, Record};

        let mut interner = StringInterner::new();
        let ammo_sig = SigCode::from_str("AMMO").unwrap();
        let weap_sig = SigCode::from_str("WEAP").unwrap();
        let source_ammo = FormKey::parse("01F276@SeventySix.esm", &mut interner).unwrap();
        let source_weap = FormKey::parse("000800@SeventySix.esm", &mut interner).unwrap();
        let target_ammo = FormKey::parse("01F276@Fallout4.esm", &mut interner).unwrap();
        let source_eid = interner.intern("ammo10MM");
        let target_eid = interner.intern("ammo10mm");

        let mappings = source_target_mappings_from_preflight(
            [(source_eid, source_ammo, ammo_sig)],
            &[(target_eid, target_ammo, ammo_sig)],
            &interner,
            Game::Fo76,
            Game::Fo4,
        );
        assert_eq!(mappings, vec![(source_ammo, target_ammo)]);

        let mut state = MapperState::new(
            [(target_eid, target_ammo, ammo_sig)],
            MapperOptions {
                output_plugin_name: "Output.esm".into(),
                use_base_game_assets: true,
                ..Default::default()
            },
        );
        for (source_form_key, target_form_key) in mappings {
            state
                .source_to_target
                .insert(source_form_key, target_form_key);
        }

        let mut record = Record::new(weap_sig, source_weap);
        let ammo_field = interner.intern("ammo");
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("DNAM").unwrap(),
            value: FieldValue::Struct(vec![(ammo_field, FieldValue::FormKey(source_ammo))]),
        });

        let mut mapper = FormKeyMapper::from_state(&mut state, &mut interner);
        mapper.rewrite_record(&mut record).unwrap();

        if let FieldValue::Struct(fields) = &record.fields[0].value {
            assert_eq!(fields[0].1, FieldValue::FormKey(target_ammo));
        } else {
            panic!("expected Struct field");
        }
    }

    #[test]
    fn fo76_fo4_preflight_editor_id_remap_policy_by_signature() {
        for (name, signature, source_key, target_key, source_editor_id, target_editor_id, mapped) in [
            (
                "weap_cr_prefix",
                "WEAP",
                "0DF259",
                "0DF259@Fallout4.esm",
                "crAssaultronRightClaw",
                "assaultronrightclaw",
                true,
            ),
            (
                "weap_zzz_prefix",
                "WEAP",
                "0AB6AE",
                "0AB6AE@Fallout4.esm",
                "zzz_TutorialDummy10mm",
                "tutorialdummy10mm",
                true,
            ),
            (
                "weap_cr_prefix_same_local_id",
                "WEAP",
                "09F24D",
                "09F24D@Fallout4.esm",
                "crMirelurkHunterSpitWeapon",
                "weapmirelurkhunter01",
                true,
            ),
            (
                "custom_projectile_collision_layer",
                "COLL",
                "5B74D0",
                "088768@Fallout4.esm",
                "L_PROJ_NO_COLLIDE_PROJ",
                "l_spell",
                true,
            ),
            (
                "super_mutant_voice_01",
                "VTYP",
                "06D7B7",
                "06D7B7@Fallout4.esm",
                "CrSuperMutant01",
                "crsupermutant",
                true,
            ),
            (
                "super_mutant_voice_02",
                "VTYP",
                "0C7203",
                "0C7203@Fallout4.esm",
                "CrSuperMutant02",
                "crsupermutant02",
                true,
            ),
            (
                "unrelated_voice_at_same_local_id",
                "VTYP",
                "06D7B7",
                "06D7B7@Fallout4.esm",
                "CustomSuperMutantVoice",
                "crsupermutant",
                false,
            ),
            (
                "same_local_id_without_weap_alias_prefix",
                "WEAP",
                "123456",
                "123456@Fallout4.esm",
                "SomeDifferentWeapon",
                "otherweapon",
                false,
            ),
            (
                "package",
                "PACK",
                "407F9F",
                "02A105@Fallout4.esm",
                "followplayer",
                "followplayer",
                false,
            ),
            (
                "unrelated_omod",
                "OMOD",
                "04F21D",
                "04F21D@Fallout4.esm",
                "mod_Null_Muzzle",
                "mod_null_muzzle",
                true,
            ),
            (
                "static",
                "STAT",
                "012345",
                "012345@Fallout4.esm",
                "TerrainShelfRocks01",
                "TerrainShelfRocks01",
                false,
            ),
            (
                "static_marker",
                "STAT",
                "00003B",
                "00003B@Fallout4.esm",
                "XMarker",
                "xmarker",
                true,
            ),
            (
                "movable_static",
                "MSTT",
                "196D46",
                "196D46@Fallout4.esm",
                "Vehicle_ShuttleBus01",
                "Vehicle_ShuttleBus01",
                false,
            ),
            (
                "wearable_armor",
                "ARMO",
                "210000",
                "220000@Fallout4.esm",
                "Armor_Raider_Chest",
                "armor_raider_chest",
                true,
            ),
            (
                "wearable_armor_addon",
                "ARMA",
                "210001",
                "220001@Fallout4.esm",
                "Armor_Raider_Chest_AA",
                "armor_raider_chest_aa",
                true,
            ),
            (
                "reused_cell_editor_id",
                "CELL",
                "261548",
                "00DFF7@Fallout4.esm",
                "RelayTower04Ext",
                "relaytower04ext",
                false,
            ),
            (
                "info_defers_to_topic_parent",
                "INFO",
                "046CFE",
                "046CFE@Fallout4.esm",
                "PlayerCantPickMasterContainer",
                "playercantpickmastercontainer",
                false,
            ),
        ] {
            let mut interner = StringInterner::new();
            let sig = SigCode::from_str(signature).unwrap();
            let source =
                FormKey::parse(&format!("{source_key}@SeventySix.esm"), &mut interner).unwrap();
            let target = FormKey::parse(target_key, &mut interner).unwrap();
            let source_eid = interner.intern(source_editor_id);
            let target_eid = interner.intern(target_editor_id);

            let mappings = source_target_mappings_from_preflight(
                [(source_eid, source, sig)],
                &[(target_eid, target, sig)],
                &interner,
                Game::Fo76,
                Game::Fo4,
            );

            let expected = if mapped {
                vec![(source, target)]
            } else {
                Vec::new()
            };
            assert_eq!(mappings, expected, "{name}");
        }
    }

    #[test]
    fn fo76_enemy_npcs_keep_source_stats_instead_of_fo4_templates() {
        for (local, editor_id, player) in [
            (0x088F14, "LvlSupermutantMelee", false),
            (0x0948B3, "LvlMutantHound", false),
            (0x10924D, "LvlSupermutantMinigun", false),
            (0x117D85, "LvlSupermutantMinigunBoss", false),
            (0x14AE58, "LvlSupermutantSuicider", false),
            (0x000007, "Player", true),
        ] {
            let interner = StringInterner::new();
            let sig = SigCode::from_str("NPC_").unwrap();
            let source = FormKey::parse(&format!("{local:06X}@SeventySix.esm"), &interner).unwrap();
            let vanilla = FormKey::parse(&format!("{local:06X}@Fallout4.esm"), &interner).unwrap();
            let eid = interner.intern(editor_id);
            let normalized_eid = interner.intern(&normalized_editor_id(editor_id));
            let targets = [(normalized_eid, vanilla, sig)];
            let preflight = source_target_mappings_from_preflight(
                [(eid, source, sig)],
                &targets,
                &interner,
                Game::Fo76,
                Game::Fo4,
            );
            assert_eq!(
                preflight,
                if player { vec![(source, vanilla)] } else { vec![] },
                "{editor_id}"
            );
            let mut mapper = FormKeyMapper::new(
                targets,
                MapperOptions {
                    output_plugin_name: "SeventySix.esm".into(),
                    source_plugin_name: "SeventySix.esm".into(),
                    use_base_game_assets: true,
                    preserve_source_ids: true,
                    vanilla_remap_blocked_signatures: editor_id_vanilla_remap_blocked_sigs(
                        Game::Fo76,
                        Game::Fo4,
                    ),
                    ..Default::default()
                },
                &interner,
            );
            assert_eq!(
                mapper.allocate_or_resolve(source, Some(normalized_eid), sig),
                if player { vanilla } else { source },
                "{editor_id}"
            );
            let mut record = Record::new(sig, source);
            record.eid = Some(eid);
            let index = targets
                .into_iter()
                .map(|(name, key, kind)| (name, vec![(key, kind)]))
                .collect();
            assert!(target_collision_donor_form_key(&index, &[], &interner, editor_id, sig).is_none());
            let renamed = rename_fo76_target_editor_id_collision(
                &mut record,
                &index,
                &FxHashSet::default(),
                &[],
                &interner,
                is_editor_id_collision_rename_forced(Game::Fo76, Game::Fo4, sig),
            );
            assert_eq!(
                renamed.map(|(_, name)| name),
                (!player).then(|| format!("{editor_id}fo76"))
            );
        }
    }

    #[test]
    fn generated_first_person_armor_variant_uses_original_relocation_membership() {
        let interner = StringInterner::new();
        let mut record = Record::new(SigCode::from_str("ARMA").unwrap(), FormKey {
            local: 0x800, plugin: interner.intern("Starfield.esm"),
        });
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("MOD4").unwrap(),
            value: FieldValue::String(interner.intern("FirstPerson\\Clothes\\Gloves.nif")),
        });
        let members = ["meshes/clothes/gloves.nif".to_string()].into_iter().collect();
        assert_eq!(namespace_base_asset_model_paths(&mut record, &members, "Starfield", &interner), 1);
        let FieldValue::String(path) = record.fields[0].value else { panic!() };
        assert_eq!(interner.resolve(path), Some("Starfield\\FirstPerson\\Clothes\\Gloves.nif"));
        assert!(!is_relocated_mesh_variant("FirstPerson\\Clothes\\Missing.nif", &members));
    }

    #[test]
    fn fnv_fo3_fo4_preflight_keeps_world_objects_source_owned_and_reuses_consumables() {
        for source_game in [Game::Fnv, Game::Fo3] {
            let interner = StringInterner::new();
            let cases = conv_translate::driver::policy::CROSS_GAME_BLOCKED_SIGS
                .iter()
                .map(|signature| (std::str::from_utf8(*signature).unwrap(), false))
                .chain([("ALCH", false), ("AMMO", true)]);
            for (index, (signature, reuses_fo4)) in cases.enumerate() {
                let sig = SigCode::from_str(signature).unwrap();
                let source = FormKey {
                    local: 0x0010_0000 + index as u32,
                    plugin: interner.intern(match source_game {
                        Game::Fnv => "FalloutNV.esm",
                        Game::Fo3 => "Fallout3.esm",
                        _ => unreachable!(),
                    }),
                };
                let target = FormKey {
                    local: 0x0020_0000 + index as u32,
                    plugin: interner.intern("Fallout4.esm"),
                };
                let editor_id = format!("Shared{signature}Object");
                let source_editor_id = interner.intern(&editor_id);
                let target_editor_id = interner.intern(&editor_id.to_ascii_lowercase());

                let mappings = source_target_mappings_from_preflight(
                    [(source_editor_id, source, sig)],
                    &[(target_editor_id, target, sig)],
                    &interner,
                    source_game,
                    Game::Fo4,
                );

                let expected = if reuses_fo4 {
                    vec![(source, target)]
                } else {
                    Vec::new()
                };
                assert_eq!(mappings, expected, "{source_game:?} {signature}");
            }
        }
    }

    #[test]
    fn legacy_fo4_mapper_reuses_markers_but_keeps_visible_world_records_source_owned() {
        for (name, signature, source_key, target_key, editor_id, reuses_fo4) in [
            (
                "static_marker",
                "STAT",
                "00003B@FalloutNV.esm",
                "00003B@Fallout4.esm",
                "xmarker",
                true,
            ),
            (
                "visible_static",
                "STAT",
                "0C387F@Fallout3.esm",
                "0C387F@Fallout4.esm",
                "JunkWall01",
                false,
            ),
            (
                "wilderness_cell",
                "CELL",
                "0DDCAB@FalloutNV.esm",
                "000D8A@DLCCoast.esm",
                "wilderness",
                false,
            ),
        ] {
            let mut interner = StringInterner::new();
            let sig = SigCode::from_str(signature).unwrap();
            let source = FormKey::parse(source_key, &mut interner).unwrap();
            let target = FormKey::parse(target_key, &mut interner).unwrap();
            let editor_id = interner.intern(editor_id);
            let mut mapper = FormKeyMapper::new(
                [(editor_id, target, sig)],
                MapperOptions {
                    output_plugin_name: "FalloutNV.esm".into(),
                    source_plugin_name: source_key.split_once('@').unwrap().1.into(),
                    use_base_game_assets: true,
                    preserve_source_ids: true,
                    vanilla_remap_blocked_signatures: editor_id_vanilla_remap_blocked_sigs(
                        Game::Fnv,
                        Game::Fo4,
                    ),
                    ..Default::default()
                },
                &interner,
            );

            let mapped = mapper.allocate_or_resolve(source, Some(editor_id), sig);

            if reuses_fo4 {
                assert_eq!(mapped, target, "{name}");
            } else {
                assert_eq!(mapped.local, source.local, "{name}");
                assert_eq!(
                    interner.resolve(mapped.plugin),
                    Some("FalloutNV.esm"),
                    "{name}"
                );
                assert_ne!(mapped, target, "{name}");
            }
        }
        assert!(!allows_source_target_preflight_remap(
            Game::Fnv,
            Game::Fo4,
            SigCode::from_str("CELL").unwrap(),
            "Wilderness",
        ));
    }

    #[test]
    fn fo76_fo4_skin_race_exact_target_match_does_not_need_protection() {
        let mut interner = StringInterner::new();
        let race_sig = SigCode::from_str("RACE").unwrap();
        let source_protectron_race =
            FormKey::parse("0DFB33@SeventySix.esm", &mut interner).unwrap();
        let target_protectron_race = FormKey::parse("0DFB33@Fallout4.esm", &mut interner).unwrap();
        let source_protectron_eid = interner.intern("ProtectronRace");
        let target_protectron_eid = interner.intern("protectronrace");

        assert!(source_race_has_same_editor_id_target(
            source_protectron_race,
            &[(source_protectron_eid, source_protectron_race, race_sig)],
            &[(target_protectron_eid, target_protectron_race, race_sig)],
            &interner,
        ));

        let source_rad_ant_race = FormKey::parse("112BEC@SeventySix.esm", &mut interner).unwrap();
        let target_rad_ant_race = FormKey::parse("00CE5E@DLCNukaWorld.esm", &mut interner).unwrap();
        let source_rad_ant_eid = interner.intern("RadAntRace");
        let target_rad_ant_eid = interner.intern("dlc04_radantrace");

        assert!(!source_race_has_same_editor_id_target(
            source_rad_ant_race,
            &[(source_rad_ant_eid, source_rad_ant_race, race_sig)],
            &[(target_rad_ant_eid, target_rad_ant_race, race_sig)],
            &interner,
        ));
    }

    #[test]
    fn fo76_fo4_editor_id_collisions_get_fo76_suffix_unless_vanilla_remap_candidate() {
        for (
            name,
            source_sig,
            source_key,
            target_sig,
            target_key,
            editor_id,
            force_same_signature,
            renamed_to,
        ) in [
            (
                "cell",
                "CELL",
                "261548@SeventySix.esm",
                "CELL",
                "00DFF7@Fallout4.esm",
                "RelayTower04Ext",
                false,
                Some("RelayTower04Extfo76"),
            ),
            (
                "cross_signature",
                "ALCH",
                "0330FB@SeventySix.esm",
                "NPC_",
                "01D15C@Fallout4.esm",
                "Dogmeat",
                false,
                Some("Dogmeatfo76"),
            ),
            (
                "blocked_same_signature",
                "ARMO",
                "112BED@SeventySix.esm",
                "ARMO",
                "00CE5F@DLCNukaWorld.esm",
                "DLC04_SkinRadAnt01",
                true,
                Some("DLC04_SkinRadAnt01fo76"),
            ),
            (
                "same_signature_candidate",
                "ALCH",
                "0330FB@SeventySix.esm",
                "ALCH",
                "0330FB@Fallout4.esm",
                "Dogmeat",
                false,
                None,
            ),
            (
                "decal_txst",
                "TXST",
                "061880@SeventySix.esm",
                "TXST",
                "061880@Fallout4.esm",
                "DecalGrossStain02",
                false,
                Some("DecalGrossStain02fo76"),
            ),
            (
                "non_decal_txst_candidate",
                "TXST",
                "061880@SeventySix.esm",
                "TXST",
                "061880@Fallout4.esm",
                "LandscapeDirt01",
                false,
                None,
            ),
            (
                "static_marker_candidate",
                "STAT",
                "00003B@SeventySix.esm",
                "STAT",
                "00003B@Fallout4.esm",
                "XMarker",
                true,
                None,
            ),
        ] {
            let mut interner = StringInterner::new();
            let source_sig = SigCode::from_str(source_sig).unwrap();
            let target_sig = SigCode::from_str(target_sig).unwrap();
            let source = FormKey::parse(source_key, &mut interner).unwrap();
            let target = FormKey::parse(target_key, &mut interner).unwrap();
            let original_eid = interner.intern(editor_id);
            let normalized_eid = interner.intern(&editor_id.to_ascii_lowercase());
            let edid_sig = SubrecordSig::from_str("EDID").unwrap();
            let mut target_eid_index: FxHashMap<Sym, Vec<(FormKey, SigCode)>> =
                FxHashMap::default();
            target_eid_index.insert(normalized_eid, vec![(target, target_sig)]);

            let mut record = Record::new(source_sig, source);
            record.eid = Some(original_eid);
            record.fields.push(FieldEntry {
                sig: edid_sig,
                value: FieldValue::String(original_eid),
            });

            let renamed = rename_fo76_target_editor_id_collision(
                &mut record,
                &target_eid_index,
                &FxHashSet::default(),
                &[],
                &interner,
                force_same_signature,
            );

            assert_eq!(
                renamed,
                renamed_to.map(|new| (editor_id.to_string(), new.to_string())),
                "{name}"
            );
            let expected_eid = renamed_to.unwrap_or(editor_id);
            assert_eq!(
                record.eid.and_then(|eid| interner.resolve(eid)),
                Some(expected_eid),
                "{name}"
            );
            assert_eq!(record.fields.len(), 1, "{name}");
            assert_eq!(record.fields[0].sig, edid_sig, "{name}");
            assert_eq!(
                match record.fields[0].value {
                    FieldValue::String(sym) => interner.resolve(sym),
                    _ => None,
                },
                Some(expected_eid),
                "{name}"
            );
        }

        let txst_sig = SigCode::from_str("TXST").unwrap();
        assert!(!allows_source_target_preflight_remap(
            Game::Fo76,
            Game::Fo4,
            txst_sig,
            "DecalGrossStain02",
        ));
        assert!(allows_source_target_preflight_remap(
            Game::Fo76,
            Game::Fo4,
            txst_sig,
            "LandscapeDirt01",
        ));
    }

    #[test]
    fn fo76_fo4_relocation_member_asset_paths_are_namespaced() {
        for (name, signature, source_key, model, member, expected) in [
            (
                "static",
                "STAT",
                "012345@SeventySix.esm",
                "Landscape\\DirtCliffs\\TerrainShelfRocks01.nif",
                "Landscape\\DirtCliffs\\TerrainShelfRocks01.nif",
                "FO76\\Landscape\\DirtCliffs\\TerrainShelfRocks01.nif",
            ),
            (
                "movable_static",
                "MSTT",
                "196D46@SeventySix.esm",
                "vehicles\\whitespring\\Vehicle_ShuttleBus_WhitePlain.nif",
                "vehicles\\whitespring\\Vehicle_ShuttleBus_WhitePlain.nif",
                "FO76\\vehicles\\whitespring\\Vehicle_ShuttleBus_WhitePlain.nif",
            ),
            (
                "forced_flagwall_static",
                "STAT",
                "17FE29@SeventySix.esm",
                "SetDressing\\Minutemen\\FlagWallMinutemen01.nif",
                "SetDressing\\Minutemen\\FlagWallMinutemen01.nif",
                "FO76\\SetDressing\\Minutemen\\FlagWallMinutemen01.nif",
            ),
            (
                "non_member_untouched",
                "STAT",
                "012345@SeventySix.esm",
                "Landscape\\DirtCliffs\\TerrainShelfRocks01.nif",
                "Landscape\\Rocks\\SomeOtherRock.nif",
                "Landscape\\DirtCliffs\\TerrainShelfRocks01.nif",
            ),
        ] {
            let mut interner = StringInterner::new();
            let source = FormKey::parse(source_key, &mut interner).unwrap();
            let mut record = Record::new(SigCode::from_str(signature).unwrap(), source);
            record.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("MODL").unwrap(),
                value: FieldValue::String(interner.intern(model)),
            });
            let members: std::collections::HashSet<String> =
                [relocation_modl_key(member)].into_iter().collect();

            let changed =
                namespace_base_asset_model_paths(&mut record, &members, "FO76", &interner);

            assert_eq!(changed, usize::from(model != expected), "{name}");
            let FieldValue::String(sym) = record.fields[0].value else {
                panic!("{name}: expected string MODL");
            };
            assert_eq!(interner.resolve(sym), Some(expected), "{name}");
        }

        let mut interner = StringInterner::new();
        let source_txst = FormKey::parse("112A13@SeventySix.esm", &mut interner).unwrap();
        let mut record = Record::new(SigCode::from_str("TXST").unwrap(), source_txst);
        let material = "DLC04\\DECALS\\DLC04_ParkingSpaceDecal_SWSingle03.BGSM";
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("MNAM").unwrap(),
            value: FieldValue::String(interner.intern(material)),
        });
        let members = [relocation_material_key(material)].into_iter().collect();

        let changed =
            namespace_base_asset_decal_material_path(&mut record, &members, "FO76", &interner);

        assert_eq!(changed, 1);
        let FieldValue::String(sym) = record.fields[0].value else {
            panic!("expected string MNAM");
        };
        assert_eq!(
            interner.resolve(sym),
            Some("FO76\\DLC04\\DECALS\\DLC04_ParkingSpaceDecal_SWSingle03.BGSM")
        );
    }

    #[test]
    fn imagespace_lut_points_at_relocated_copy_only_for_members() {
        let mut interner = StringInterner::new();
        let imgs = |interner: &mut StringInterner, lut: &str| {
            let form_key = FormKey::parse("52ED9A@SeventySix.esm", interner).unwrap();
            let mut record = Record::new(SigCode::from_str("IMGS").unwrap(), form_key);
            record.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("TX00").unwrap(),
                value: FieldValue::String(interner.intern(lut)),
            });
            record
        };
        let lut = |record: &Record, interner: &StringInterner| {
            let FieldValue::String(sym) = record.fields[0].value else {
                panic!("expected string TX00");
            };
            interner.resolve(sym).unwrap().to_string()
        };
        let members = ["textures/effects/luts/colorlut.dds".to_string()]
            .into_iter()
            .collect();

        let mut colliding = imgs(&mut interner, "Effects\\LUTs\\ColorLUT.dds");
        assert_eq!(
            namespace_imagespace_lut_path(&mut colliding, &members, "FO76", &interner),
            1
        );
        assert_eq!(lut(&colliding, &interner), "FO76\\Effects\\LUTs\\ColorLUT.dds");
        assert_eq!(
            namespace_imagespace_lut_path(&mut colliding, &members, "FO76", &interner),
            0
        );

        let mut unique = imgs(&mut interner, "Effects\\LUTs\\newlut_clear_day.dds");
        assert_eq!(
            namespace_imagespace_lut_path(&mut unique, &members, "FO76", &interner),
            0
        );
        assert_eq!(lut(&unique, &interner), "Effects\\LUTs\\newlut_clear_day.dds");
    }

    #[test]
    fn create_run_builds_relocation_members_from_extracted_dirs() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        let fo76 = tmp.join("fo76");
        let fo4 = tmp.join("fo4");
        for d in [&fo76, &fo4] {
            std::fs::create_dir_all(d.join("meshes/landscape/rocks")).unwrap();
            std::fs::write(d.join("meshes/landscape/rocks/rock01.nif"), b"x").unwrap();
        }

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                source_extracted_dir: Some(fo76.clone()),
                target_extracted_dir: Some(fo4.clone()),
                base_asset_relocation_mesh_roots: vec!["meshes/landscape".to_string()],
                base_asset_namespace: "FO76".to_string(),
                ..Default::default()
            },
        })
        .expect("create_run failed");

        owned.with(|run| {
            // The 1-byte placeholder won't parse as a NIF, so the cascade is empty.
            assert!(
                run.relocation_members
                    .contains("meshes/landscape/rocks/rock01.nif")
            );
            Ok::<_, RunError>(())
        })
        .unwrap();

        // An asset run created without the scan gets the record run's plan, even once the record run is dropped.
        let plan = crate::api::run::relocation_plan(&owned).unwrap();
        drop(owned);
        let asset = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 0,
            target_handle_id: 9997,
            master_handle_ids: vec![],
            config: RunConfig { base_asset_namespace: "FO76".to_string(), ..Default::default() },
        })
        .expect("create asset run");
        assert!(asset.with(|run| Ok::<_, RunError>(run.relocation_members.is_empty())).unwrap());
        crate::api::run::apply_relocation(&plan, &asset).unwrap();
        asset.with(|run| {
            assert!(run.relocation_members.contains("meshes/landscape/rocks/rock01.nif"));
            assert_eq!(run.config.source_extracted_dir.as_deref(), Some(fo76.as_path()));
            Ok::<_, RunError>(())
        })
        .unwrap();

        drop(asset);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn create_run_builds_native_overwrite_paths_only_with_both_options() {
        let tmp = tempfile::tempdir().unwrap();
        let fo76 = tmp.path().join("fo76");
        let fo4 = tmp.path().join("fo4");
        let mut material = materials_native::bgsm::BgsmData::default();
        material.header.signature = materials_native::bgsm::BGSM_SIGNATURE;
        material.header.version = 22;
        material.DiffuseTexture = "Rocks\\Rock01_d.dds\0".into();
        for dir in [&fo76, &fo4] {
            std::fs::create_dir_all(dir.join("Materials/Rocks")).unwrap();
            std::fs::write(
                dir.join("Materials/Rocks/Rock01.bgsm"),
                materials_native::bgsm::write(&material),
            )
            .unwrap();
            std::fs::create_dir_all(dir.join("Textures/Rocks")).unwrap();
            std::fs::write(dir.join("Textures/Rocks/Rock01_d.dds"), b"dds").unwrap();
        }

        let overwrite_paths = |native_assets: bool, replace_fo4_materials: bool| {
            let owned = create_run(RunParams {
                source: Game::Fo76,
                target: Game::Fo4,
                source_handle_id: 9999,
                target_handle_id: 9998,
                master_handle_ids: vec![],
                config: RunConfig {
                    source_extracted_dir: Some(fo76.clone()),
                    target_extracted_dir: Some(fo4.clone()),
                    base_asset_relocation_mesh_roots: vec!["meshes/landscape".to_string()],
                    base_asset_namespace: "FO76".to_string(),
                    native_assets,
                    replace_fo4_materials,
                    ..Default::default()
                },
            })
            .unwrap();
            let mut paths: Vec<String> = owned.with(|run| {
                Ok::<_, RunError>(run.native_overwrite_paths.iter().cloned().collect())
            })
            .unwrap();
            drop(owned);
            paths.sort();
            paths
        };

        assert_eq!(
            overwrite_paths(true, true),
            ["materials/rocks/rock01.bgsm", "textures/rocks/rock01_d.dds"]
        );
        assert!(overwrite_paths(true, false).is_empty());
        assert!(overwrite_paths(false, true).is_empty());
    }

    #[test]
    fn skyrim_actor_accounting_requires_every_race_npc_and_placement() {
        let interner = StringInterner::new();
        let plugin = interner.intern("Skyrim.esm");
        let mut plan = crate::skyrimse_fo4_runtime::planner::SkyrimCapabilityPlan::default();
        for (local, signature) in [(1, "RACE"), (2, "NPC_"), (3, "ACHR")] {
            plan.record_signatures
                .insert(FormKey { local, plugin }, signature.to_string());
        }
        let complete = TranslateStats {
            by_signature: [
                (
                    "RACE".to_string(),
                    SignatureTranslateStats {
                        vanilla_remapped: 1,
                        ..Default::default()
                    },
                ),
                (
                    "NPC_".to_string(),
                    SignatureTranslateStats {
                        translated: 1,
                        ..Default::default()
                    },
                ),
                (
                    "ACHR".to_string(),
                    SignatureTranslateStats {
                        translated: 1,
                        ..Default::default()
                    },
                ),
            ]
            .into(),
            ..Default::default()
        };

        assert!(
            validate_total_skyrim_actor_translation(&plan, &complete, &FxHashSet::default())
                .is_ok()
        );

        let mut incomplete = complete;
        incomplete.by_signature.insert(
            "NPC_".to_string(),
            SignatureTranslateStats {
                dropped: 1,
                ..Default::default()
            },
        );
        let error =
            validate_total_skyrim_actor_translation(&plan, &incomplete, &FxHashSet::default())
                .unwrap_err();
        assert!(error.to_string().contains("NPC_: expected=1 completed=0"));

        let creature_projection_owned =
            FxHashSet::from_iter([FormKey { local: 1, plugin }, FormKey { local: 2, plugin }]);
        let dedicated_projection = TranslateStats {
            by_signature: [(
                "ACHR".to_string(),
                SignatureTranslateStats {
                    translated: 1,
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        };
        assert!(
            validate_total_skyrim_actor_translation(
                &plan,
                &dedicated_projection,
                &creature_projection_owned,
            )
            .is_ok()
        );

        for signature in ["RACE", "NPC_", "ACHR"] {
            assert!(is_mandatory_skyrim_actor_record(
                Game::SkyrimSe,
                Game::Fo4,
                SigCode::from_str(signature).unwrap(),
            ));
        }
        assert!(!is_mandatory_skyrim_actor_record(
            Game::SkyrimSe,
            Game::Fo4,
            SigCode::from_str("PACK").unwrap(),
        ));
        assert!(!is_mandatory_skyrim_actor_record(
            Game::Fo76,
            Game::Fo4,
            SigCode::from_str("NPC_").unwrap(),
        ));
    }


    #[test]
    fn legacy_same_name_output_keeps_generated_targets_outside_the_source_domain() {
        let interner = StringInterner::new();
        let plugin = interner.intern("FalloutNV.esm");
        let low_source = FormKey {
            local: 0x100,
            plugin,
        };
        let source_at_default_floor = FormKey {
            local: FIRST_ALLOCATION_ID,
            plugin,
        };
        let next = legacy_output_allocation_floor(
            Game::Fnv,
            Game::Fo4,
            "FalloutNV.esm",
            "falloutnv.ESM",
            true,
            FIRST_ALLOCATION_ID,
            [low_source.local, source_at_default_floor.local],
        )
        .unwrap()
        .expect("same-name legacy output needs a disjoint generated domain");
        assert_eq!(next, source_at_default_floor.local + 1);
        assert_eq!(
            legacy_output_allocation_floor(
                Game::Fnv,
                Game::Fo4,
                "FalloutNV.esm",
                "Converted.esm",
                true,
                FIRST_ALLOCATION_ID,
                [low_source.local, source_at_default_floor.local],
            )
            .unwrap(),
            None,
            "distinct source/output plugin namespaces need no raised floor"
        );
        assert_eq!(
            legacy_output_allocation_floor(
                Game::Fo76,
                Game::Fo4,
                "SeventySix.esm",
                "SeventySix.esm",
                true,
                FIRST_ALLOCATION_ID,
                [low_source.local, source_at_default_floor.local],
            )
            .unwrap(),
            None,
            "FO76 allocation policy must remain isolated"
        );
        assert_eq!(
            legacy_output_allocation_floor(
                Game::Fnv,
                Game::Fo4,
                "FalloutNV.esm",
                "FalloutNV.esm",
                true,
                0xA000,
                [low_source.local, source_at_default_floor.local],
            )
            .unwrap(),
            Some(0xA000),
            "an existing higher allocation floor must win"
        );
        assert!(
            legacy_output_allocation_floor(
                Game::Fnv,
                Game::Fo4,
                "FalloutNV.esm",
                "FalloutNV.esm",
                true,
                FIRST_ALLOCATION_ID,
                [low_source.local, 0x00FF_FFFF],
            )
            .is_err(),
            "fresh legacy IDs require free 24-bit local-ID space"
        );
        let mut state = MapperState::new(
            [],
            MapperOptions {
                source_plugin_name: "FalloutNV.esm".into(),
                output_plugin_name: "FalloutNV.esm".into(),
                preserve_source_ids: true,
                resolution_mode: ResolutionMode::Strict,
                ..Default::default()
            },
        );
        state.options.generated_object_id_floor = next;
        let sig = SigCode::from_str("MGEF").unwrap();
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);

        let generated_target = mapper.allocate_or_resolve(low_source, None, sig);
        let preserved_target = mapper.allocate_or_resolve(source_at_default_floor, None, sig);
        mapper.add_mapping(generated_target, generated_target);

        assert_eq!(generated_target.local, 0x00FF_FFFF, "fresh ids come top-down from the window");
        assert_eq!(preserved_target, source_at_default_floor);
        assert_eq!(
            mapper.lookup(source_at_default_floor),
            Some(preserved_target)
        );

        let seeded_source = FormKey {
            local: 0x200,
            plugin,
        };
        let seeded_target = FormKey {
            local: 0x00FF_FFFE,
            plugin,
        };
        mapper.add_mapping(seeded_source, seeded_target);
        let later_low_source = FormKey {
            local: 0x300,
            plugin,
        };
        let later_target = mapper.allocate_or_resolve(later_low_source, None, sig);
        assert_eq!(later_target.local, seeded_target.local - 1);
    }

    #[test]
    fn seeded_legacy_race_substitutions_rewrite_npc_refs_and_prevent_local_races() {
        use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions, MapperState};
        use conv_legacy_model::record::{FieldEntry, FieldValue, Record};

        let interner = StringInterner::new();
        let source_plugin = interner.intern("FalloutNV.esm");
        let race_sig = SigCode::from_str("RACE").unwrap();
        let source_entries = [
            ("Caucasian", 0x000019, FO4_HUMAN_RACE_LOCAL),
            ("HispanicChild", 0x0042C4, FO4_HUMAN_CHILD_RACE_LOCAL),
            ("MarkedMenGhoul", 0x187FEC, FO4_GHOUL_RACE_LOCAL),
        ]
        .map(|(editor_id, local, target_local)| {
            (
                (
                    interner.intern(editor_id),
                    FormKey {
                        local,
                        plugin: source_plugin,
                    },
                    race_sig,
                ),
                target_local,
            )
        });
        let catalog = source_entries.map(|(entry, _)| entry);
        let mappings = fnv_fo3_fo4_humanoid_race_substitution_mappings(
            &catalog,
            &interner,
            Game::Fnv,
            Game::Fo4,
        );
        let mut state = MapperState::new(
            [],
            MapperOptions {
                output_plugin_name: "FalloutNV.esm".into(),
                preserve_source_ids: true,
                ..Default::default()
            },
        );
        state.source_to_target.extend(mappings.iter().copied());

        for ((_, source_race, _), expected_local) in source_entries {
            let expected = FormKey {
                local: expected_local,
                plugin: interner.intern("Fallout4.esm"),
            };
            let resolved_identity = {
                let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
                mapper.allocate_or_resolve(source_race, None, race_sig)
            };
            assert_eq!(resolved_identity, expected);
            let target_masters = FxHashSet::from_iter([interner.intern("Fallout4.esm")]);
            assert!(is_target_master_remap(resolved_identity, &target_masters));

            let mut npc = Record::new(
                SigCode::from_str("NPC_").unwrap(),
                FormKey {
                    local: source_race.local + 1,
                    plugin: source_plugin,
                },
            );
            npc.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("RNAM").unwrap(),
                value: FieldValue::FormKey(source_race),
            });
            let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
            mapper.rewrite_record(&mut npc).unwrap();
            assert_eq!(npc.fields[0].value, FieldValue::FormKey(expected));
        }

        let source_race = catalog[2].1;
        let expected = FormKey {
            local: FO4_GHOUL_RACE_LOCAL,
            plugin: interner.intern("Fallout4.esm"),
        };
        let mut quest = Record::new(
            SigCode::from_str("QUST").unwrap(),
            FormKey {
                local: 0x2000,
                plugin: source_plugin,
            },
        );
        quest.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("CTDA").unwrap(),
            value: FieldValue::List(vec![FieldValue::Struct(vec![(
                interner.intern("Parameter1"),
                FieldValue::FormKey(source_race),
            )])]),
        });
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        mapper.rewrite_record(&mut quest).unwrap();
        let FieldValue::List(rows) = &quest.fields[0].value else {
            panic!("expected condition rows");
        };
        let FieldValue::Struct(fields) = &rows[0] else {
            panic!("expected condition row");
        };
        assert_eq!(fields[0].1, FieldValue::FormKey(expected));
    }

    // rewrite_record must run after allocate_or_resolve so cross-plugin FK refs are updated before add_record_native.
    #[test]
    fn cross_record_formkey_reference_is_rewritten() {
        use conv_legacy_model::formkey_mapper::FormKeyMapper;
        use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
        use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
        use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
        use conv_legacy_model::sym::StringInterner;

        let mut interner = StringInterner::new();
        let opts = MapperOptions {
            output_plugin_name: "Output.esp".into(),
            ..Default::default()
        };
        let mut state = MapperState::new([], opts);
        let weap = SigCode::from_str("WEAP").unwrap();

        let src_weap = FormKey::parse("001000@Source.esm", &mut interner).unwrap();
        let src_ammo = FormKey::parse("002000@Source.esm", &mut interner).unwrap();

        let tgt_ammo = {
            let mut mapper = FormKeyMapper::from_state(&mut state, &mut interner);
            mapper.allocate_or_resolve(src_ammo, None, SigCode::from_str("AMMO").unwrap())
        };

        let mut weap_record = Record::new(weap, src_weap);
        let ammo_sym = interner.intern("ammo");
        weap_record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("DNAM").unwrap(),
            value: FieldValue::Struct(vec![(ammo_sym, FieldValue::FormKey(src_ammo))]),
        });

        {
            let mut mapper = FormKeyMapper::from_state(&mut state, &mut interner);
            let tgt_weap = mapper.allocate_or_resolve(src_weap, None, weap);
            weap_record.form_key = tgt_weap;
            mapper.rewrite_record(&mut weap_record).unwrap();
        }

        if let FieldValue::Struct(fields) = &weap_record.fields[0].value {
            assert_eq!(
                fields[0].1,
                FieldValue::FormKey(tgt_ammo),
                "cross-plugin FK must be rewritten to target-plugin FK"
            );
        } else {
            panic!("expected Struct field");
        }

        assert_eq!(
            interner.resolve(tgt_ammo.plugin).unwrap(),
            "Output.esp",
            "target FK must be in the output plugin"
        );
    }

    // Without plugin handles, checked indirectly: `mapper_state` resets to None after `translate_all` fails and fixups don't panic.
    #[test]
    fn apply_fixups_v2_preserves_mapper_state_and_logs_each_fixup() {
        {
            let owned = create_run(RunParams {
                source: Game::Fo4,
                target: Game::Fo4,
                source_handle_id: 9999,
                target_handle_id: 9998,
                master_handle_ids: vec![],
                config: RunConfig {
                    output_plugin_name: "Output.esp".into(),
                    ..Default::default()
                },
            })
            .unwrap();

            owned.with(|run| {
                let source_fk = FormKey::parse("000800@Source.esm", &mut run.interner).unwrap();
                let target_fk = FormKey::parse("000900@Output.esp", &mut run.interner).unwrap();
                let mut state = MapperState::new(
                    [],
                    MapperOptions {
                        output_plugin_name: "Output.esp".into(),
                        ..Default::default()
                    },
                );
                state.source_to_target.insert(source_fk, target_fk);
                run.mapper_state = Some(state);

                let _ = run.apply_fixups_v2();

                let state = run
                    .mapper_state
                    .as_ref()
                    .expect("apply_fixups_v2 must restore mapper_state");
                assert_eq!(state.source_to_target.get(&source_fk), Some(&target_fk));
                Ok::<_, RunError>(())
            })
            .unwrap();

            drop(owned);
        }
        {
            let source = esp_authoring_core::plugin_runtime::plugin_handle_new_native(
                "Source.esm",
                Some("fo4"),
            )
            .unwrap();
            let target = esp_authoring_core::plugin_runtime::plugin_handle_new_native(
                "Output.esp",
                Some("fo4"),
            )
            .unwrap();
            let owned = create_run(RunParams {
                source: Game::Fo4,
                target: Game::Fo4,
                source_handle_id: source,
                target_handle_id: target,
                master_handle_ids: vec![],
                config: RunConfig {
                    output_plugin_name: "Output.esp".into(),
                    is_whole_plugin: true,
                    ..Default::default()
                },
            })
            .unwrap();

            owned.with(|run| {
                run.apply_fixups_v2().map_err(RunError::from)?;
                let messages: Vec<String> = run
                    .event_rx
                    .try_iter()
                    .filter_map(|event| match event {
                        crate::phase::PhaseEvent::Log {
                            phase: "fixups_v2",
                            message,
                            ..
                        } => Some(message),
                        _ => None,
                    })
                    .collect();

                assert!(
                    messages
                        .iter()
                        .any(|message| message.contains("queued apply_weapon_sound_defaults")),
                    "missing sweep fixup log event: {messages:?}"
                );
                assert!(
                    messages.iter().any(|message| message
                        .contains("queued normalize_creature_lvln_template_chains")),
                    "missing creature normalizer log event: {messages:?}"
                );
                Ok::<_, RunError>(())
            })
            .unwrap();

            drop(owned);
        }
    }

    #[test]
    fn fixups_leave_hkx_to_the_postprocess_stage() {
        use crate::phase::{DispatchParams, run_phase};
        use esp_authoring_core::plugin_runtime::plugin_handle_new_native;
        let root = tempfile::tempdir().unwrap();
        let behaviors = root.path().join("data/Meshes/Actors/Deathclaw/Behaviors");
        std::fs::create_dir_all(&behaviors).unwrap();
        let filtered = behaviors.join("ambushbehavior.hkx");
        std::fs::write(&filtered, b"dummy").unwrap();
        let owned = create_run(RunParams {
            source: Game::Fo4,
            target: Game::Fo4,
            source_handle_id: plugin_handle_new_native("Source.esm", Some("fo4")).unwrap(),
            target_handle_id: plugin_handle_new_native("Output.esp", Some("fo4")).unwrap(),
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                is_whole_plugin: true,
                mod_path: Some(root.path().to_path_buf()),
                asset_phases: crate::full_plugin::AssetPhaseFlags {
                    havok: true,
                    animations: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        })
        .unwrap();
        let dispatch = |params| DispatchParams {
            mod_path: root.path().to_path_buf(),
            source_extracted_dir: root.path().to_path_buf(),
            target_extracted_dir: None,
            target_data_dir: None,
            params,
        };
        run_phase(&owned, crate::phase::PhaseId::FixupsV2, dispatch(serde_json::json!({}))).unwrap();
        assert!(filtered.exists());
        run_phase(
            &owned,
            crate::phase::PhaseId::PostprocessHavokAssets,
            dispatch(serde_json::json!({})),
        )
        .unwrap();
        assert!(!filtered.exists());
        drop(owned);
    }

    #[test]
    fn fnv_quest_vmad_receipt_collects_exact_script_properties() {
        let authoring = serde_json::json!({
            "VMAD": {
                "Scripts": [
                    {
                        "ScriptName": "QF_FNV_FO3_11F935",
                        "Properties": [
                            {"propertyName": "QuestRef"},
                            {"propertyName": "StageIndex"},
                            {"propertyName": "QuestRef"}
                        ]
                    },
                    {
                        "ScriptName": "FNV_FO3_FnvSliceCompat",
                        "Properties": []
                    }
                ]
            }
        });

        assert_eq!(
            authoring_script_attachments(&authoring),
            vec![
                (
                    "QF_FNV_FO3_11F935".to_string(),
                    ["QuestRef".to_string(), "StageIndex".to_string()]
                        .into_iter()
                        .collect()
                ),
                ("FNV_FO3_FnvSliceCompat".to_string(), BTreeSet::new())
            ]
        );
    }
}
