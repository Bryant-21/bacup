use conv_core::error::ConversionError;
use super::{ApiError, ApiResult, conversion_worker_count, with_conversion_worker_pool};
use conv_legacy_model::ids::SigCode;
use crate::phase::{self, DispatchParams, PhaseError, PhaseEvent, PhaseReport};
use conv_legacy_model::record::{FieldValue, Record};
use crate::run::{OwnedPluginHandle, OwnedRun, OwnedRunHandles, RunConfig, RunError, TargetMode, create_owned_run};
use crate::source_read::{form_key_to_read_str, iter_form_keys_of_sig, read_record};
use conv_legacy_model::sym::StringInterner;
use crate::target_write::{NavmeshFinalizeStats, diagnose_navmesh_links_in_slot_native};
use crate::game::Game;
use rayon::prelude::*;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub fn diagnose_navmesh_links(
    plugin_path: &Path,
    game: &str,
    workers: Option<usize>,
) -> ApiResult<NavmeshFinalizeStats> {
    crate::worker_pool::install(workers, || {
        let handle =
            OwnedPluginHandle::load(plugin_path, game, None).map_err(ConversionError::external)?;
        diagnose_navmesh_links_in_slot_native(handle.id()).map_err(ConversionError::external)
    })
    .map_err(|error| ConversionError::context(format!("navmesh diagnostic rayon pool: {error}"), error))
    .and_then(|result| result)
    .map_err(|error| ApiError::Value(error.to_string()))
}

pub fn merge_sources(
    opts: &crate::merge_sources::MergeOptions,
) -> ApiResult<crate::merge_sources::MergeReport> {
    crate::worker_pool::install(opts.conversion_workers, || crate::merge_sources::run(opts))
        .map_err(|error| {
            crate::merge_sources::MergeError::Load(format!("merge rayon pool: {error}"))
        })
        .and_then(|result| result)
        .map_err(|error| ApiError::runtime(error.to_string()))
}

pub(crate) fn hash_files_blake3_core(
    paths: &[String],
    workers: Option<usize>,
) -> Result<Vec<String>, ConversionError> {
    let hash_one = |path: &String| -> Result<String, ConversionError> {
        let file = source_vfs::open(path).map_err(|e| ConversionError::context(format!("{path}: {e}"), e))?;
        let mut reader = std::io::BufReader::with_capacity(1 << 20, file);
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n =
                std::io::Read::read(&mut reader, &mut buf).map_err(|e| ConversionError::context(format!("{path}: {e}"), e))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hasher.finalize().to_hex().to_string())
    };
    let hash_all = || {
        paths
            .par_iter()
            .map(hash_one)
            .collect::<Result<Vec<_>, _>>()
    };
    crate::worker_pool::install(workers, hash_all)
        .map_err(|error| ConversionError::context(format!("rayon pool: {error}"), error))?
}

/// Hex blake3 digests of `paths`, in input order.
pub fn hash_files_blake3(paths: &[String], workers: Option<usize>) -> ApiResult<Vec<String>> {
    hash_files_blake3_core(paths, workers).map_err(|error| ApiError::Runtime(error.to_string()))
}

pub enum RunTarget {
    New { plugin_name: String },
    /// An existing plugin opened from disk and saved back to the same path.
    Existing { path: PathBuf },
    /// A plugin already in memory (`detach_target`), saved to `path`.
    Held { handle: OwnedPluginHandle, path: PathBuf },
}

pub struct CreateRunParams {
    pub source: Game,
    pub target: Game,
    pub source_plugin_path: Option<PathBuf>,
    pub target_plugin: RunTarget,
    pub master_plugin_paths: Vec<PathBuf>,
    pub source_strings_dir: Option<PathBuf>,
    pub config: RunConfig,
}

fn normalize_fo76_font_aliases_for_fo4(
    strings: &mut esp_authoring_core::plugin_runtime::LocalizedStringsState,
) {
    for (language, table) in strings.by_language.iter_mut() {
        for text in table.values_mut() {
            if let Some(rewritten) =
                conv_rules_fo76::translate::strings::rewritten_text_markup(text, language)
            {
                *text = rewritten;
            }
        }
    }
}

fn seed_target_localization(
    source_handle_id: u64,
    target_handle_id: u64,
    source: Game,
    target: Game,
) -> Result<(), RunError> {
    let mut store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref()
        .lock()
        .map_err(|_| RunError::LockPoisoned)?;
    let mut strings = store
        .get(&source_handle_id)
        .ok_or_else(|| RunError::InvalidConfig("source plugin handle disappeared".to_string()))?
        .strings_ref()
        .clone();
    if source == Game::Fo76 && target == Game::Fo4 {
        normalize_fo76_font_aliases_for_fo4(&mut strings);
    }
    let target = store
        .get_mut(&target_handle_id)
        .ok_or_else(|| RunError::InvalidConfig("target plugin handle disappeared".to_string()))?;
    if !strings.by_language.is_empty() {
        target.parsed.header.flags |= 0x0000_0080;
        target.parsed.header.raw_subrecords.clear();
    }
    *target.strings_mut() = strings;
    Ok(())
}

fn mark_master_target(target_handle_id: u64) -> Result<(), RunError> {
    let mut store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref()
        .lock()
        .map_err(|_| RunError::LockPoisoned)?;
    let target = store
        .get_mut(&target_handle_id)
        .ok_or_else(|| RunError::InvalidConfig("target plugin handle disappeared".to_string()))?;
    target.parsed.header.flags |= 1;
    target.parsed.header.raw_subrecords.clear();
    target.invalidate_sections();
    Ok(())
}

/// Puts the converter id floor just above the source's highest object id (fresh ids count down and stay above it).
/// Errors once the source growth reaches the output registry's window; warns within 1.5M ids of it.
fn converter_id_floor(source_handle_id: u64, config: &mut RunConfig) -> Result<Option<String>, RunError> {
    use conv_core::converter_ids::{CEILING, Registry, check_source_growth};
    let max = esp_authoring_core::plugin_runtime::plugin_handle_max_object_id_no_py(source_handle_id).map_err(RunError::InvalidConfig)?;
    let output = &config.output_plugin_name;
    let lowest = Registry::shipped(output).lowest(output).unwrap_or(CEILING);
    let warning = check_source_growth(max, lowest).map_err(|error| RunError::InvalidConfig(format!("{output}: {error}")))?;
    config.generated_object_id_floor = max + 1;
    Ok(warning.map(|warning| format!("{output}: {warning}")))
}

pub fn create_run_from_paths(params: CreateRunParams) -> ApiResult<OwnedRun> {
    let CreateRunParams {
        source,
        target,
        source_plugin_path,
        target_plugin,
        master_plugin_paths,
        source_strings_dir,
        mut config,
    } = params;
    let worker_count = config.conversion_workers;
    let is_new = matches!(target_plugin, RunTarget::New { .. });
    crate::worker_pool::install(worker_count, move || {
        let load_started = std::time::Instant::now();
        let source_handle = source_plugin_path
            .as_deref()
            .map(|path| {
                OwnedPluginHandle::load_source(path, source.as_str(), source_strings_dir.as_deref())
            })
            .transpose()?;
        let (target_handle, default_target_path) = match target_plugin {
            RunTarget::New { plugin_name } => {
                let default_path = config
                    .mod_path
                    .as_deref()
                    .unwrap_or_else(|| Path::new(""))
                    .join(&plugin_name);
                (OwnedPluginHandle::new(&plugin_name, target.as_str()), default_path)
            }
            RunTarget::Existing { path } => (
                OwnedPluginHandle::load(&path, target.as_str(), None)?,
                path,
            ),
            RunTarget::Held { handle, path } => (handle, path),
        };

        if is_new
            && default_target_path
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(".esm")
        {
            mark_master_target(target_handle.id())?;
        }
        if is_new && let Some(source_handle) = source_handle.as_ref() {
            seed_target_localization(source_handle.id(), target_handle.id(), source, target)?;
        }

        let mut masters = Vec::with_capacity(master_plugin_paths.len());
        let mut master_names = Vec::with_capacity(master_plugin_paths.len());
        for path in &master_plugin_paths {
            let master_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "master path has no filename: {}",
                        path.display()
                    ))
                })?
                .to_string();
            let size = std::fs::metadata(path).ok().map(|metadata| metadata.len());
            if is_new {
                esp_authoring_core::plugin_runtime::plugin_handle_add_master_no_py(
                    target_handle.id(),
                    &master_name,
                    size,
                )
                .map_err(RunError::InvalidConfig)?;
            }
            master_names.push(master_name);
            masters.push(OwnedPluginHandle::load_index(path, target.as_str())?);
        }
        eprintln!(
            "[run_open_timing] load_plugins elapsed_ms={}",
            load_started.elapsed().as_millis()
        );
        config.target_master_names = master_names;
        if config.output_plugin_name.is_empty() {
            config.output_plugin_name = default_target_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Output.esp")
                .to_string();
        }
        let growth_warning = match source_handle.as_ref() {
            Some(source_handle) if config.generated_object_id_floor == 0 => {
                converter_id_floor(source_handle.id(), &mut config)?
            }
            _ => None,
        };
        let builds_relocation = config.source_extracted_dir.is_some();
        let owned = create_owned_run(
            source,
            target,
            config,
            OwnedRunHandles {
                source: source_handle,
                target: target_handle,
                masters,
            },
            default_target_path,
            if is_new {
                TargetMode::CreateNew
            } else {
                TargetMode::OpenExisting
            },
        )?;
        if builds_relocation && source_plugin_path.is_some() {
            owned.with(|run| {
                run.relocation_source_plugin = source_plugin_path.clone();
                Ok::<_, RunError>(())
            })?;
        }
        if let Some(warning) = growth_warning {
            eprintln!("[converter_ids] {warning}");
            owned.with(|run| {
                let warning = run.interner.intern(&warning);
                run.warnings.push(warning);
                Ok::<_, RunError>(())
            })?;
        }
        Ok::<_, RunError>(owned)
    })
    .map_err(|error| RunError::InvalidConfig(format!("create run rayon pool: {error}")))?
    .map_err(ApiError::from)
}

pub struct SaveTargetParams {
    /// Defaults to the run's target path.
    pub output_path: Option<PathBuf>,
    pub emit_authoring_yaml: bool,
    pub run_nvnm_validator: bool,
    pub preserve_target_identity: bool,
}

/// Takes the run's target plugin out of the run, for a later run created with [`RunTarget::Held`] to save. Does everything
/// `save_target` does except write (header normalization, NVNM validator); drop the run afterwards without touching its target.
pub fn detach_target(owned: &OwnedRun, run_nvnm_validator: bool) -> ApiResult<OwnedPluginHandle> {
    with_conversion_worker_pool(owned, "conversion_run_detach_target", || {
        owned.with(|run| {
            if run.target_mode == TargetMode::CreateNew {
                crate::plugin_header::normalize_target_plugin_header(
                    run.target_handle_id,
                    run.target.as_str(),
                )?;
            }
            crate::plugin_header::list_quest_children_for_scripts(run.target_handle_id, run.target.as_str())?;
            if run_nvnm_validator {
                crate::phase::build_esp::emit_navmesh_validation_warnings(
                    run.target_handle_id,
                    "save_target",
                    &run.event_tx,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            }
            run.take_target()
                .ok_or_else(|| RunError::InvalidConfig("run owns no target plugin".into()))
        })
    })
    .map_err(ApiError::from)
}

/// Carries each worldspace's WRLD header and exterior cell `MHDT` from the source plugin file onto the target handle.
pub fn carry_worldspace_headers(
    target_handle: u64,
    source_plugin: &Path,
    worldspaces: Vec<String>,
) -> ApiResult<conv_core::engine::Report> {
    let source = conv_core::plugin::Plugin::open(source_plugin)
        .map_err(|e| ApiError::Runtime(format!("{}: {e}", source_plugin.display())))?;
    let source_strings = if source.is_localized() {
        let tables = |only| conv_core::strings::StringTables::for_master(source_plugin, only);
        // Try English first; read every language only when that yields nothing.
        Some(tables(Some("en")).ok().filter(|t| !t.is_empty()).map_or_else(|| tables(None), Ok).map_err(|e| ApiError::Runtime(e.to_string()))?)
    } else {
        None
    };
    use conv_world::worldspace_carry::{Rules, TARGET_SIGS};
    // The world holds only what the carry reads (WRLD, CELL, link targets); REFRs are a FormID set.
    let target_refrs = Some(crate::rules_bridge::handle_form_ids(target_handle, *b"REFR").map_err(|error| ApiError::Runtime(error.to_string()))?);
    let rules = Rules { worldspaces, source_strings, target_refrs };
    crate::rules_bridge::run_on_handle(target_handle, Some(&TARGET_SIGS), Some(std::sync::Arc::new(source)), &rules)
        .map_err(|error| ApiError::Runtime(error.to_string()))
}

pub fn index_target(owned: &OwnedRun) -> ApiResult<crate::phase::final_plugin::FinalPluginIndex> {
    owned.with(|run| {
        crate::phase::final_plugin::FinalPluginIndex::from_handle(run.target_handle_id)
            .map_err(|error| RunError::InvalidConfig(error.to_string()))
    })
    .map_err(ApiError::from)
}

/// Returns the number of CELLs replaced.
pub fn apply_esm_patch(owned: &OwnedRun, patch: &crate::phase::final_plugin::EsmPatch) -> ApiResult<usize> {
    owned.with(|run| {
        crate::phase::final_plugin::apply_esm_patch(run.target_handle_id, patch).map_err(|error| RunError::InvalidConfig(error.to_string()))
    })
    .map_err(ApiError::from)
}

pub fn lod_records(owned: &OwnedRun, groups: &[[u8; 4]]) -> ApiResult<esp_authoring_core::plugin_runtime::ParsedPlugin> {
    owned.with(|run| {
        crate::phase::final_plugin::lod_records(run.target_handle_id, groups).map_err(|error| RunError::InvalidConfig(error.to_string()))
    })
    .map_err(ApiError::from)
}

fn gate_fo4_formlinks(run: &crate::run::ConversionRun) -> Result<(), RunError> {
    use crate::phase::{LogLevel, PhaseEvent};
    use crate::target_write::formlink_gate::{Action, gate_fo4_target_handle};
    let report = gate_fo4_target_handle(run.target_handle_id, &run.master_handle_ids).map_err(RunError::InvalidConfig)?;
    for message in report.lines() {
        let _ = run.event_tx.try_send(PhaseEvent::Log { phase: "save_target", level: LogLevel::Warn, message });
    }
    let message = format!(
        "formlink_gate: {} nulled, {} wrong-typed and not nullable, {} unresolved",
        report.total(Action::Nulled),
        report.total(Action::Reported),
        report.total(Action::Unresolved)
    );
    let _ = run.event_tx.try_send(PhaseEvent::Log { phase: "save_target", level: LogLevel::Info, message });
    Ok(())
}

/// Runs after the formlink gate and catches its nulls too: NULL in a no-NULL slot ([`crate::target_write::null_slot_gate`]).
fn gate_fo4_null_slots(run: &crate::run::ConversionRun) -> Result<(), RunError> {
    use crate::phase::{LogLevel, PhaseEvent};
    let report = crate::target_write::null_slot_gate::gate_fo4_null_slots_handle(run.target_handle_id).map_err(RunError::InvalidConfig)?;
    for message in report.lines() {
        let _ = run.event_tx.try_send(PhaseEvent::Log { phase: "save_target", level: LogLevel::Warn, message });
    }
    Ok(())
}

/// Class A for non-FO76 FO4 targets ([`crate::target_write::enum_gate`]). Each (record, field) class logs one warning.
fn gate_fo4_enums(run: &crate::run::ConversionRun) -> Result<(), RunError> {
    use crate::phase::{LogLevel, PhaseEvent};
    let report = crate::target_write::enum_gate::gate_fo4_enums_handle(run.target_handle_id).map_err(RunError::InvalidConfig)?;
    for message in report.lines() {
        let _ = run.event_tx.try_send(PhaseEvent::Log { phase: "save_target", level: LogLevel::Warn, message });
    }
    let message = format!("enum_gate: {} values changed in {} records", report.total(), report.changed_records.len());
    let _ = run.event_tx.try_send(PhaseEvent::Log { phase: "save_target", level: LogLevel::Info, message });
    Ok(())
}

pub fn save_target(owned: &OwnedRun, params: SaveTargetParams) -> ApiResult<()> {
    save_target_impl(owned, params, false).map(|_| ())
}

pub fn save_target_rebuilding_offsets(owned: &OwnedRun, output_path: &std::path::Path) -> ApiResult<PhaseReport> {
    save_target_impl(owned, SaveTargetParams {
        output_path: Some(output_path.to_path_buf()), emit_authoring_yaml: false,
        run_nvnm_validator: false, preserve_target_identity: false,
    }, true)
}

fn save_target_impl(owned: &OwnedRun, params: SaveTargetParams, rebuild_offsets: bool) -> ApiResult<PhaseReport> {
    let SaveTargetParams {
        output_path,
        emit_authoring_yaml,
        run_nvnm_validator,
        preserve_target_identity,
    } = params;
    with_conversion_worker_pool(owned, "conversion_run_save_target", || {
        owned.with(|run| {
            let output_path = output_path
                .or_else(|| run.default_target_path.clone())
                .ok_or_else(|| RunError::InvalidConfig("run has no default target path".into()))?;
            if run.target_mode == TargetMode::CreateNew {
                crate::plugin_header::normalize_target_plugin_header(
                    run.target_handle_id,
                    run.target.as_str(),
                )?;
            }
            if run.target == crate::game::Game::Fo4 {
                // FO76 runs the full class A in translate, on structs already FO4-laid.
                if !matches!(run.source, crate::game::Game::Fo76 | crate::game::Game::Fo4) {
                    gate_fo4_enums(run)?;
                }
                gate_fo4_formlinks(run)?;
                gate_fo4_null_slots(run)?;
            }
            crate::plugin_header::list_quest_children_for_scripts(run.target_handle_id, run.target.as_str())?;
            if let Some(parent) = output_path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    RunError::InvalidConfig(format!("create output directory: {error}"))
                })?;
            }
            let output_path_text = output_path.to_string_lossy();
            let report = if rebuild_offsets {
                esp_authoring_core::plugin_runtime::plugin_handle_save_rebuilding_offsets_no_py(run.target_handle_id, &output_path_text)
                    .map(|payload| phase::rebuild_cell_offsets::offset_report(&run.event_tx, payload))
            } else {
                let save = if preserve_target_identity {
                    esp_authoring_core::plugin_runtime::plugin_handle_save_preserving_identity_no_py
                } else {
                    esp_authoring_core::plugin_runtime::plugin_handle_save_no_py
                };
                save(run.target_handle_id, &output_path_text).map(|_| PhaseReport::default())
            }.map_err(RunError::InvalidConfig)?;
            if emit_authoring_yaml {
                let yaml_dir = run
                    .config
                    .mod_path
                    .clone()
                    .or_else(|| output_path.parent().map(Path::to_path_buf))
                    .unwrap_or_default()
                    .join("yaml");
                esp_authoring_core::plugin_runtime::export_authoring_dir_from_handle_no_py(
                    run.target_handle_id,
                    &yaml_dir,
                    "yaml",
                )
                .map_err(RunError::InvalidConfig)?;
            }
            if run_nvnm_validator {
                crate::phase::build_esp::emit_navmesh_validation_warnings(
                    run.target_handle_id,
                    "save_target",
                    &run.event_tx,
                )
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            }
            Ok::<_, RunError>(report)
        })
    })
    .map_err(ApiError::from)
}

pub fn set_target_description(owned: &OwnedRun, text: &str) -> ApiResult<()> {
    owned.with(|run| {
        crate::plugin_header::set_tes4_snam(run.target_handle_id, run.target.as_str(), text)
    })
    .map_err(ApiError::from)
}

/// Called by the FO76 record driver after the final projected navmesh translation, before interior conversion.
pub fn finish_world_translation(owned: &OwnedRun, release_tree: bool) -> ApiResult<()> {
    owned.with(|run| {
        if (run.source, run.target) != (Game::Fo76, Game::Fo4) { return Ok(()); }
        run.full_plugin_state = Default::default();
        if release_tree && crate::rules_bridge::file_of(run.source_handle_id).is_some() {
            let mut store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref()
                .lock().map_err(|_| RunError::LockPoisoned)?;
            if let Some(source) = store.get_mut(&run.source_handle_id) {
                // Water flow walks WRLD/CELL ancestry. Object LOD reads the top-level LAYR children.
                source.retain_source_topology(|r, parent| {
                    matches!(r.signature.as_str(), "WRLD" | "CELL") ||
                        parent.is_some_and(|(label, ty)| (ty == 0 && label == *b"WRLD") || label == *b"LAYR")
                });
            }
        }
        Ok::<_, RunError>(())
    }).map_err(ApiError::from)
}

pub fn release_source_handle(owned: &OwnedRun) -> ApiResult<bool> {
    owned.with(|run| Ok::<_, RunError>(run.release_source_handle())).map_err(ApiError::from)
}

pub fn release_master_handles(owned: &OwnedRun) -> ApiResult<usize> {
    owned.with(|run| Ok::<_, RunError>(run.release_master_handles()))
        .map_err(ApiError::from)
}

/// Releases the run's `MapperState` (source→target FormID map and EID index).
/// Call only after fixups: asset phases and ESP serialization don't use the mapper.
pub fn release_remap_state(owned: &OwnedRun) -> ApiResult<()> {
    owned.with(|run| {
        run.release_remap_state();
        Ok::<_, RunError>(())
    })
    .map_err(ApiError::from)
}

/// Takes the run's keyed converter ids; the driver writes the registry files once at the end of the regen.
pub fn take_converter_ids(owned: &OwnedRun) -> ApiResult<Option<conv_core::converter_ids::ConverterIds>> {
    owned.with(|run| Ok::<_, RunError>(run.take_converter_ids())).map_err(ApiError::from)
}

/// Gives a run the regen's keyed converter ids, so a post run over the written plugin takes its keyed ids from them.
pub fn give_converter_ids(owned: &OwnedRun, ids: conv_core::converter_ids::ConverterIds) -> ApiResult<()> {
    owned
        .with(|run| {
            run.give_converter_ids(ids);
            Ok::<_, RunError>(())
        })
        .map_err(ApiError::from)
}

/// Relocation plan from a record run, held apart from the run so asset runs can take it after the record run is dropped.
#[derive(Debug)]
pub struct RelocationPlan {
    members: std::collections::HashSet<String>,
    mesh_only: std::collections::HashSet<String>,
    overwrite: std::collections::HashSet<String>,
    dependencies: crate::relocation::NifDependencyCache,
    plugin: Option<PathBuf>,
    extracted: Option<PathBuf>,
}

pub fn relocation_plan(source_run: &OwnedRun) -> ApiResult<RelocationPlan> {
    source_run
        .with(|run| {
            Ok::<_, RunError>(RelocationPlan {
                members: run.relocation_members.clone(),
                mesh_only: run.relocation_mesh_only_members.clone(),
                overwrite: run.native_overwrite_paths.clone(),
                dependencies: run.nif_dependencies.fork(),
                plugin: run.relocation_source_plugin.clone(),
                extracted: run.config.source_extracted_dir.clone(),
            })
        })
        .map_err(ApiError::from)
}

pub fn apply_relocation(plan: &RelocationPlan, target_run: &OwnedRun) -> ApiResult<()> {
    target_run
        .with(|run| {
            run.relocation_members.clone_from(&plan.members);
            run.relocation_mesh_only_members.clone_from(&plan.mesh_only);
            run.native_overwrite_paths.clone_from(&plan.overwrite);
            run.nif_dependencies = std::sync::Arc::new(plan.dependencies.fork());
            run.relocation_source_plugin.clone_from(&plan.plugin);
            run.config.source_extracted_dir.clone_from(&plan.extracted);
            Ok::<_, RunError>(())
        })
        .map_err(ApiError::from)
}

pub fn share_output_nif_dependencies(source_run: &OwnedRun, target_run: &OwnedRun) -> ApiResult<()> {
    let dependencies = source_run.with(|run| {
        Ok::<_, RunError>(run.output_nif_dependencies.clone())
    })?;
    target_run.with(|run| {
        run.output_nif_dependencies = dependencies;
        Ok::<_, RunError>(())
    })
    .map_err(ApiError::from)
}

pub fn drain_decisions(owned: &OwnedRun) -> ApiResult<Vec<(String, String)>> {
    owned.with(|run| {
        Ok::<_, RunError>(
            std::mem::take(&mut run.decisions)
                .into_iter()
                .map(|decision| {
                    let kind = run
                        .interner
                        .resolve(decision.kind)
                        .unwrap_or("unknown")
                        .to_string();
                    (kind, decision.message)
                })
                .collect(),
        )
    })
    .map_err(ApiError::from)
}

pub fn drain_warnings(owned: &OwnedRun) -> ApiResult<Vec<String>> {
    owned.with(|run| {
        Ok::<_, RunError>(
            std::mem::take(&mut run.warnings)
                .into_iter()
                .map(|s| run.interner.resolve(s).unwrap_or("?").to_string())
                .collect(),
        )
    })
    .map_err(ApiError::from)
}

/// Sorted data-relative keys (`materials/...`, `textures/...`) the run writes over FO4's files.
pub fn native_overwrite_paths(owned: &OwnedRun) -> ApiResult<Vec<String>> {
    owned.with(|run| {
        let mut paths: Vec<String> = run.native_overwrite_paths.iter().cloned().collect();
        paths.sort();
        Ok::<_, RunError>(paths)
    })
    .map_err(ApiError::from)
}

pub fn collect_lod_closures(
    owned: &OwnedRun,
    root_form_keys: &[String],
) -> ApiResult<Vec<(String, String, String)>> {
    owned.with(|run| {
        let source_handle = run.require_source_handle()?;
        let source_dir = run.config.source_extracted_dir.as_deref().ok_or_else(|| {
            RunError::InvalidConfig(
                "LOD closure collection requires source_extracted_dir".to_string(),
            )
        })?;
        crate::phase::lod_assets::enumerate_lod_closures(source_handle, source_dir, root_form_keys)
            .map_err(|error| RunError::InvalidConfig(error.to_string()))
    })
    .map_err(ApiError::from)
}

pub fn apply_placed_record_position_offset(
    owned: &OwnedRun,
    x: f64,
    y: f64,
    z: f64,
) -> ApiResult<usize> {
    if [x, y, z] == [0.0; 3] {
        return Ok(0);
    }
    owned.with(|run| {
        run.world_state.placed_position_offset = Some([x as f32, y as f32, z as f32]);
        let report = run.run_world_rules(conv_world::placed_offset::FACTORY).map_err(RunError::from)?;
        Ok::<_, RunError>(report.records_changed as usize)
    })
    .map_err(ApiError::from)
}

/// Returns cells changed and the stage summary line.
pub fn sync_cell_locations_from_lctn(owned: &OwnedRun) -> ApiResult<(u32, String)> {
    with_conversion_worker_pool(owned, "conversion_run_sync_cell_locations_from_lctn", || {
        owned.with(|run| {
            let report = run.sync_cell_locations_from_lctn().map_err(RunError::from)?;
            let summary = report.message.and_then(|m| run.interner.resolve(m)).unwrap_or_default().to_string();
            Ok::<_, RunError>((report.records_changed, summary))
        })
    })
    .map_err(ApiError::from)
}

pub struct ScriptReferenceReport {
    pub plugin_name: String,
    pub references: Vec<crate::script_references::ScriptReference>,
    pub counters: crate::script_references::ScriptReferenceCounters,
    pub candidate_count: usize,
    pub alias_records_changed: usize,
    pub alias_bindings_changed: usize,
    pub warnings: Vec<String>,
}

/// Scans the target's VMAD/CTDA records, keeps the reconciliation state on the run, and returns the references.
pub fn inspect_script_references(owned: &OwnedRun) -> ApiResult<ScriptReferenceReport> {
    use esp_authoring_core::plugin_runtime::{
        plugin_handle_record_form_ids_with_subrecords_no_py, plugin_handle_record_subrecords_no_py,
        plugin_handle_record_summary_no_py, plugin_handle_set_record_subrecords_no_py,
    };

    let total_started = std::time::Instant::now();
    let (target_handle, plugin_name, apply_fo76_aliases) = owned.with(|run| {
        run.script_reference_state = None;
        Ok::<_, RunError>((
            run.target_handle_id,
            run.config.output_plugin_name.clone(),
            run.source == Game::Fo76 && run.target == Game::Fo4,
        ))
    })?;
    let scan_started = std::time::Instant::now();
    let form_ids = plugin_handle_record_form_ids_with_subrecords_no_py(
        target_handle,
        vec!["VMAD".to_string(), "CTDA".to_string()],
    )?;
    let scan_elapsed = scan_started.elapsed();
    let inspect_started = std::time::Instant::now();
    let inspection = crate::script_references::inspect_script_references(
        form_ids,
        &plugin_name,
        apply_fo76_aliases,
        |form_id| {
            let Some((form_id, signature, editor_id)) =
                plugin_handle_record_summary_no_py(target_handle, form_id)
                    .map_err(ConversionError::external)?
            else {
                return Ok(None);
            };
            let Some(subrecords) = plugin_handle_record_subrecords_no_py(target_handle, form_id)
                .map_err(ConversionError::external)?
            else {
                return Ok(None);
            };
            Ok(Some(crate::script_references::ScriptRecord {
                form_id,
                signature,
                editor_id: editor_id.unwrap_or_default(),
                subrecords,
            }))
        },
        |form_id, subrecords| {
            plugin_handle_set_record_subrecords_no_py(target_handle, form_id, subrecords)
                .map_err(ConversionError::external)
        },
    )
    .map_err(|error| ApiError::Runtime(error.to_string()))?;
    let inspect_elapsed = inspect_started.elapsed();
    let crate::script_references::ScriptReferenceInspection {
        references,
        state,
        counters,
        alias_records_changed,
        alias_bindings_changed,
        warnings,
    } = inspection;
    let candidate_count = state.candidate_count();
    owned.with(|run| {
        run.script_reference_state = Some(state);
        Ok::<_, RunError>(())
    })?;
    eprintln!(
        "[script_reference_timing] total_ms={} scan_index_ms={} inspect_ms={} rows={} vmad_rows={} ctda_rows={} subrecords={} raw_bytes={} authoring_bytes=0",
        total_started.elapsed().as_millis(),
        scan_elapsed.as_millis(),
        inspect_elapsed.as_millis(),
        counters.native_rows,
        counters.vmad_rows,
        counters.ctda_rows,
        counters.subrecords,
        counters.raw_bytes,
    );
    Ok(ScriptReferenceReport {
        plugin_name,
        references,
        counters,
        candidate_count,
        alias_records_changed,
        alias_bindings_changed,
        warnings,
    })
}

/// Applies resolution evidence to the state `inspect_script_references` left on the run; on failure the state is put back for a retry.
pub fn reconcile_script_references(
    owned: &OwnedRun,
    evidence: Vec<crate::script_references::ScriptResolutionEvidence>,
) -> ApiResult<crate::script_references::ScriptReconcileResult> {
    let (target_handle, state) = owned.with(|run| {
        let state = run.script_reference_state.take().ok_or_else(|| {
            RunError::InvalidConfig(
                "script references must be inspected before reconciliation".to_string(),
            )
        })?;
        Ok::<_, RunError>((run.target_handle_id, state))
    })?;
    let reconciled =
        crate::script_references::reconcile_script_references(&state, evidence, |form_id, subrecords| {
            esp_authoring_core::plugin_runtime::plugin_handle_set_record_subrecords_no_py(
                target_handle,
                form_id,
                subrecords,
            )
            .map_err(ConversionError::external)
        });
    match reconciled {
        Ok(result) => Ok(result),
        Err(message) => {
            owned.with(|run| {
                run.script_reference_state = Some(state);
                Ok::<_, RunError>(())
            })?;
            Err(ApiError::Runtime(message.to_string()))
        }
    }
}

/// Parses a "PluginName:XXXXXX" form_key string.
fn parse_form_key_str(s: &str, interner: &StringInterner) -> ApiResult<conv_legacy_model::ids::FormKey> {
    if let Some((plugin, hex)) = s.rsplit_once(':') {
        if let Ok(local) = u32::from_str_radix(hex.trim(), 16) {
            let sym = interner.intern(plugin.trim());
            return Ok(conv_legacy_model::ids::FormKey { local, plugin: sym });
        }
    }
    Err(ApiError::value(format!(
        "cannot parse form_key: {s:?} (expected 'PluginName:XXXXXX')"
    )))
}



pub fn preflight_legacy_packs(owned: &OwnedRun) -> ApiResult<()> {
    with_conversion_worker_pool(owned, "conversion_run_preflight_legacy_packs", || {
        owned.with(|run| crate::translate_stage::preflight_packs(run))
    })
    .map_err(ApiError::from)
}

pub(crate) const SKYRIM_WEAP_DNAM_SIZE: usize = 100;
pub(crate) const FNV_WEAP_DNAM_SIZE: usize = 204;
pub(crate) const FO3_WEAP_DNAM_SIZE: usize = 136;
const LEGACY_WEAP_DNAM_ANIMATION_TYPE_OFFSET: usize = 0;
const LEGACY_WEAP_DNAM_ANIMATION_TYPE_WIDTH: usize = 4;

fn field_value_string(value: &FieldValue, interner: &StringInterner) -> Option<String> {
    match value {
        FieldValue::String(sym) => interner.resolve(*sym).map(str::to_string),
        FieldValue::Struct(fields) => fields.iter().find_map(|(key, value)| {
            let key = interner.resolve(*key).unwrap_or_default();
            if key.eq_ignore_ascii_case("filename") || key.to_ascii_lowercase().contains("filename")
            {
                field_value_string(value, interner)
            } else {
                None
            }
        }),
        _ => None,
    }
}

fn raw_weapon_animation_type(bytes: &[u8], source_game: Game) -> Option<u32> {
    if matches!(source_game, Game::Skyrim | Game::SkyrimSe) {
        if bytes.len() != SKYRIM_WEAP_DNAM_SIZE {
            return None;
        }
        let value = u32::from(bytes[0]);
        return (value <= 9).then_some(value);
    }

    // A merged FNV_FO3 source keeps FO3's 136-byte DNAM on the FO3 records it carries.
    let (sizes, maximum_value): (&[usize], u32) = match source_game {
        Game::Fnv => (&[FNV_WEAP_DNAM_SIZE, FO3_WEAP_DNAM_SIZE], 13),
        Game::Fo3 => (&[FO3_WEAP_DNAM_SIZE], 12),
        _ => return None,
    };
    if !sizes.contains(&bytes.len()) {
        return None;
    }
    let end = LEGACY_WEAP_DNAM_ANIMATION_TYPE_OFFSET
        .checked_add(LEGACY_WEAP_DNAM_ANIMATION_TYPE_WIDTH)?;
    let value = u32::from_le_bytes(
        bytes
            .get(LEGACY_WEAP_DNAM_ANIMATION_TYPE_OFFSET..end)?
            .try_into()
            .ok()?,
    );
    (value <= maximum_value).then_some(value)
}

fn field_value_scalar_text(
    value: &FieldValue,
    interner: &StringInterner,
    source_game: Game,
) -> Option<String> {
    match value {
        FieldValue::String(sym) => interner.resolve(*sym).map(str::to_string),
        FieldValue::Int(value) => Some(value.to_string()),
        FieldValue::Uint(value) => Some(value.to_string()),
        FieldValue::Float(value) => Some(value.to_string()),
        FieldValue::Bool(value) => Some(value.to_string()),
        FieldValue::Bytes(bytes) => {
            raw_weapon_animation_type(bytes, source_game).map(|value| value.to_string())
        }
        FieldValue::Struct(fields) => fields.iter().find_map(|(key, value)| {
            let key = interner.resolve(*key).unwrap_or_default();
            let normalized = key.to_ascii_lowercase();
            if normalized.contains("animationtype") || normalized == "animtype" {
                field_value_scalar_text(value, interner, source_game)
            } else {
                None
            }
        }),
        _ => None,
    }
}

fn classify_weapon_role(anim_type: &str, source_game: Game) -> String {
    let raw = anim_type.trim();
    if raw.is_empty() {
        return String::new();
    }

    if let Ok(value) = raw.parse::<u64>() {
        // FNV/FO3 grenade, mine and thrown models already lie blade-along-+Y; the gun role would rotate them.
        if matches!(source_game, Game::Fnv | Game::Fo3) && value > 9 {
            return String::new();
        }
        let is_melee = match source_game {
            Game::Fnv | Game::Fo3 => value <= 2,
            Game::Skyrim | Game::SkyrimSe | Game::Fo4 | Game::Fo76 => value <= 6,
            _ => value == 1,
        };
        return if is_melee { "melee" } else { "gun" }.to_string();
    }

    let normalized = raw
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect::<String>();
    if normalized.contains("melee")
        || matches!(
            normalized.as_str(),
            "unarmed"
                | "handtohand"
                | "onehandsword"
                | "onehanddagger"
                | "onehandaxe"
                | "onehandmace"
                | "twohandsword"
                | "twohandaxe"
        )
    {
        "melee".to_string()
    } else {
        "gun".to_string()
    }
}

/// A source WEAP as the asset stages read it: its models and the role that seats them on the hand.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct WeaponMetadataRow {
    pub source_form_key: String,
    pub editor_id: String,
    pub base_model: String,
    /// The single-mod variants.
    pub model_mod1: String,
    pub model_mod2: String,
    pub model_mod3: String,
    /// A melee weapon's first-person `STAT` model.
    pub first_person_model: String,
    pub weapon_role: String,
    pub ammo_decision: String,
    pub anim_type: String,
    /// The combination variants and the ground object, all models of this same gun.
    pub other_models: Vec<String>,
}

fn weapon_metadata_from_record(
    source_form_key: String,
    record: &Record,
    interner: &StringInterner,
    source_game: Game,
) -> WeaponMetadataRow {
    let editor_id = record
        .eid
        .and_then(|eid| interner.resolve(eid))
        .unwrap_or_default()
        .to_string();
    let mut base_model = String::new();
    let mut model_mod1 = String::new();
    let mut model_mod2 = String::new();
    let mut model_mod3 = String::new();
    let mut other_models = Vec::new();
    let mut anim_type = String::new();
    let mut has_ammo = false;

    // FNV/FO3 WEAP: MOD2 is the shell casing and MOD3 the HUD scope overlay, not gun models;
    // MOD4 is the ground object. MWD1/MWD2/MWD4 hold mod 1, 2 and 3 alone, the rest combinations.
    for field in &record.fields {
        let path = || field_value_string(&field.value, interner).unwrap_or_default();
        match field.sig.as_str() {
            "MODL" => base_model = path(),
            "MWD1" => model_mod1 = path(),
            "MWD2" => model_mod2 = path(),
            "MWD4" => model_mod3 = path(),
            "MOD4" | "MWD3" | "MWD5" | "MWD6" | "MWD7" => other_models.push(path()),
            "AMMO" => has_ammo = true,
            "DATA" | "DNAM" => {
                if anim_type.is_empty() {
                    anim_type = field_value_scalar_text(&field.value, interner, source_game)
                        .unwrap_or_default();
                }
            }
            _ => {}
        }
    }

    WeaponMetadataRow {
        source_form_key,
        editor_id,
        base_model,
        model_mod1,
        model_mod2,
        model_mod3,
        first_person_model: String::new(),
        weapon_role: classify_weapon_role(&anim_type, source_game),
        ammo_decision: if has_ammo { "unknown" } else { "no_ammo_field" }.to_string(),
        anim_type,
        other_models,
    }
}

/// Every source WEAP.
pub fn weapon_metadata(owned: &OwnedRun) -> ApiResult<Vec<WeaponMetadataRow>> {
    owned.with(|run| {
        let weap_sig = SigCode::from_str("WEAP")
            .map_err(|e| RunError::InvalidConfig(format!("WEAP signature: {e}")))?;
        let form_keys = iter_form_keys_of_sig(run.source_handle_id, weap_sig, &run.interner)
            .map_err(RunError::from)?;
        let read = |fk: &conv_legacy_model::ids::FormKey| {
            let key = form_key_to_read_str(fk, &run.interner);
            let record = (!key.is_empty())
                .then(|| read_record(run.source_handle_id, &key, &run.schema_source, &run.interner).ok())??;
            Some((key, record))
        };
        let mut out = Vec::with_capacity(form_keys.len());
        for (source_key, record) in form_keys.iter().filter_map(read) {
            let mut row = weapon_metadata_from_record(source_key, &record, &run.interner, run.source);
            if row.weapon_role == "melee"
                && let Some(FieldValue::FormKey(stat)) = record.fields.iter().find(|f| f.sig.as_str() == "WNAM").map(|f| &f.value)
                && let Some((_, stat)) = read(stat).filter(|(_, stat)| stat.sig.as_str() == "STAT")
                && let Some(model) = stat.fields.iter().find(|f| f.sig.as_str() == "MODL")
            {
                row.first_person_model = field_value_string(&model.value, &run.interner).unwrap_or_default();
            }
            out.push(row);
        }
        Ok::<_, RunError>(out)
    })
    .map_err(ApiError::from)
}

pub struct FnvLegacyScriptingReport {
    pub result: crate::fnv_legacy_scripting::FnvLegacyScriptingResult,
    pub voice_manifest_json: String,
    pub quest_runtime_components_json: String,
}

pub fn fnv_legacy_scripting_report(
    result: crate::fnv_legacy_scripting::FnvLegacyScriptingResult,
) -> ApiResult<FnvLegacyScriptingReport> {
    if result.quest_runtime_component_plans.len() != result.quest_runtime_expected_receipts.len() {
        return Err(ApiError::value(
            "FNV quest runtime component plan/receipt counts differ",
        ));
    }
    let quest_runtime_components = result
        .quest_runtime_component_plans
        .iter()
        .zip(&result.quest_runtime_expected_receipts)
        .map(|(plan, receipt)| {
            let target_root = plan
                .mappings
                .iter()
                .find(|mapping| mapping.source == plan.root_quest)
                .map(|mapping| mapping.target.clone())
                .ok_or_else(|| {
                    ApiError::value(format!(
                        "FNV quest runtime component {} has no root mapping",
                        plan.component_id
                    ))
                })?;
            Ok(serde_json::json!({
                "component_id": plan.component_id,
                "source_root": plan.root_quest,
                "target_root": target_root,
                "provenance": plan.provenance,
                "start_disposition": plan.start_disposition,
                "inbound_producers": plan.inbound_producers,
                "start_routes": receipt.routes,
            }))
        })
        .collect::<ApiResult<Vec<_>>>()?;
    let voice_manifest_json = serde_json::to_value(&result.voice_manifest)
        .map_err(|error| ApiError::value(format!("voice manifest: {error}")))?
        .to_string();
    let quest_runtime_components_json = serde_json::to_string(&quest_runtime_components)
        .map_err(|error| ApiError::value(format!("FNV quest runtime components: {error}")))?;
    Ok(FnvLegacyScriptingReport {
        result,
        voice_manifest_json,
        quest_runtime_components_json,
    })
}

pub fn fnv_legacy_scripting_from_run(
    owned: &OwnedRun,
    mod_prefix: &str,
    source_plugin: &str,
    mod_path: &str,
) -> ApiResult<FnvLegacyScriptingReport> {
    let result = owned.with(|run| {
        run.run_fnv_legacy_scripting_from_deferred(mod_prefix, source_plugin, mod_path)
            .map_err(RunError::from)
    })?;
    fnv_legacy_scripting_report(result)
}

pub struct FnvReconcileReport {
    pub intents_built: usize,
    pub vmad_attached: bool,
    pub fragment_bindings_attached: u32,
    pub fragment_bindings_expected: u32,
}

pub fn fnv_reconcile_compiled_scripts(
    owned: &OwnedRun,
    evidence: &[crate::fnv_legacy_scripting::vmad::CompiledScriptEvidence],
) -> ApiResult<FnvReconcileReport> {
    let (intents, vmad_attached, fragment_bindings_attached, fragment_bindings_expected) =
        owned.with(|run| {
            run.reconcile_fnv_compiled_scripts(evidence)
                .map_err(RunError::from)
        })?;
    Ok(FnvReconcileReport {
        intents_built: intents.len(),
        vmad_attached,
        fragment_bindings_attached,
        fragment_bindings_expected,
    })
}

/// Mapped target FormKeys for `source_form_keys`, parallel to the input with
/// `None` for unmapped keys. Keys use the "OBJID:Plugin" form.
pub fn target_form_keys(
    owned: &OwnedRun,
    source_form_keys: &[String],
) -> ApiResult<Vec<Option<String>>> {
    let mapping_table: HashMap<String, String> = owned.with(|run| {
        let state = match run.mapper_state.as_ref() {
            Some(s) => s,
            None => return Ok::<_, RunError>(HashMap::new()),
        };
        let mut out: HashMap<String, String> = HashMap::with_capacity(state.source_to_target.len());
        for (&src, &tgt) in state.source_to_target.iter() {
            let src_plugin = run.interner.resolve(src.plugin).unwrap_or("");
            let tgt_plugin = run.interner.resolve(tgt.plugin).unwrap_or("");
            if src_plugin.is_empty() || tgt_plugin.is_empty() {
                continue;
            }
            let src_key = format!("{:06X}:{}", src.local, src_plugin);
            let tgt_key = format!("{:06X}:{}", tgt.local, tgt_plugin);
            out.insert(src_key, tgt_key);
        }
        Ok(out)
    })?;
    Ok(source_form_keys
        .iter()
        .map(|source| mapping_table.get(source.trim()).cloned())
        .collect())
}

pub fn form_key_map(owned: &OwnedRun, source_form_keys: Vec<String>) -> ApiResult<Vec<(String, String)>> {
    owned.with(|run| {
        let Some(state) = run.mapper_state.as_ref() else {
            return Ok::<_, RunError>(Vec::new());
        };
        let mut out = Vec::with_capacity(source_form_keys.len());
        for source_text in source_form_keys {
            let Ok(source_fk) = parse_form_key_str(source_text.as_str(), &run.interner) else {
                continue;
            };
            let Some(target_fk) = state.source_to_target.get(&source_fk) else {
                continue;
            };
            let source_key = form_key_to_read_str(&source_fk, &run.interner);
            let target_key = form_key_to_read_str(target_fk, &run.interner);
            if !source_key.is_empty() && !target_key.is_empty() {
                out.push((source_key, target_key));
            }
        }
        Ok(out)
    })
    .map_err(ApiError::from)
}

pub fn apply_registry_mappings(owned: &OwnedRun, mappings: &HashMap<String, String>) -> ApiResult<usize> {
    with_conversion_worker_pool(owned, "conversion_run_apply_registry_mappings", || {
        owned.with(|run| run.apply_registry_mappings(mappings))
    })
    .map_err(ApiError::from)
}

/// Post-copy repair of the deferred placed-ref-target class: resolves LCTN LCUN/LCEP/ACEP once the cell-slice copy and cell-location sync
/// have re-inserted the exterior placed children. Keeps refs whose target exists and nulls the rest (LCUN drops the row in lockstep).
/// No-op unless `RunConfig::defer_placed_child_ref_class` deferred the class. Returns the number of records changed.
pub fn repair_placed_child_refs(owned: &OwnedRun) -> ApiResult<u32> {
    with_conversion_worker_pool(owned, "conversion_run_repair_placed_child_refs", || {
        owned.with(|run| {
            let report = run.repair_placed_child_refs().map_err(RunError::from)?;
            Ok::<_, RunError>(report.records_changed)
        })
    })
    .map_err(ApiError::from)
}

/// Returns records added + changed.
pub fn synthesize_encounter_zones(owned: &OwnedRun) -> ApiResult<u32> {
    with_conversion_worker_pool(owned, "conversion_run_synthesize_encounter_zones", || {
        owned.with(|run| {
            let report = run
                .synthesize_encounter_zones()
                .map_err(RunError::from)?;
            Ok::<_, RunError>(report.records_added + report.records_changed)
        })
    })
    .map_err(ApiError::from)
}

/// Returns records added + changed.
pub fn synthesize_sky_regions(owned: &OwnedRun) -> ApiResult<u32> {
    with_conversion_worker_pool(owned, "conversion_run_synthesize_sky_regions", || {
        owned.with(|run| {
            let report = run.synthesize_sky_regions().map_err(RunError::from)?;
            Ok::<_, RunError>(report.records_added + report.records_changed)
        })
    })
    .map_err(ApiError::from)
}

/// Returns records added + changed.
pub fn synthesize_vendor_dialogue(owned: &OwnedRun) -> ApiResult<u32> {
    with_conversion_worker_pool(owned, "conversion_run_synthesize_vendor_dialogue", || {
        owned.with(|run| {
            let report = run.synthesize_vendor_dialogue().map_err(RunError::from)?;
            Ok::<_, RunError>(report.records_added + report.records_changed)
        })
    })
    .map_err(ApiError::from)
}

pub use conv_core::world_state::ProjectedWorld;

/// Runs a projected-world stage (a `world_stages::STAGES` label) over the terrain worldspaces. Returns its (info, warnings) log lines.
pub fn run_projected_world_stage(
    owned: &OwnedRun,
    label: &str,
    worlds: Vec<ProjectedWorld>,
) -> ApiResult<(Vec<String>, Vec<String>)> {
    let factory = crate::world_stages::find(label)
        .ok_or_else(|| ApiError::value(format!("no projected-world stage named {label:?}")))?;
    with_conversion_worker_pool(owned, "conversion_run_projected_world_stage", || {
        owned.with(|run| {
            run.set_projected_worlds(worlds);
            let report = run.run_world_rules(factory).map_err(RunError::from)?;
            let text = |syms: &[conv_legacy_model::sym::Sym]| -> Vec<String> {
                syms.iter().filter_map(|s| run.interner.resolve(*s)).map(str::to_string).collect()
            };
            Ok::<_, RunError>((text(&report.diagnostics), text(&report.warnings)))
        })
    })
    .map_err(ApiError::from)
}

pub fn terrain_texture_jobs(
    owned: &OwnedRun,
) -> ApiResult<Vec<crate::terrain_textures::manifest::TerrainTextureJob>> {
    owned.with(|run| Ok::<_, RunError>(run.terrain_texture_jobs.clone()))
        .map_err(ApiError::from)
}

pub fn story_manager_route_seed(
    owned: &OwnedRun,
) -> ApiResult<crate::phase::story_manager::StoryManagerRouteSeedReport> {
    owned.with(|run| Ok::<_, RunError>(run.story_manager_route_seed()))
        .map_err(ApiError::from)
}

pub fn skyrim_minimal_quest_candidates_json(owned: &OwnedRun) -> ApiResult<String> {
    owned.with(|run| run.skyrim_minimal_quest_candidate_manifest_json()).map_err(ApiError::from)
}

pub fn install_skyrim_minimal_quest_actions(
    owned: &OwnedRun,
    class_prefix: &str,
    requests: Vec<crate::skyrimse_fo4_runtime::planner::SkyrimMinimalQuestActionRequest>,
) -> ApiResult<()> {
    owned.with(|run| run.install_skyrim_minimal_quest_actions(class_prefix, requests))
        .map_err(ApiError::from)
}

pub fn skyrim_race_markers(owned: &OwnedRun) -> ApiResult<Vec<(String, u32)>> {
    owned.with(|run| crate::skyrimse_fo4_runtime::race_origins::race_markers(run).map_err(|error| RunError::InvalidConfig(error.to_string())))
        .map_err(ApiError::from)
}

pub fn emit_skyrim_minimal_quest_psc_manifest_json(owned: &OwnedRun, mod_path: &Path) -> ApiResult<String> {
    owned.with(|run| run.emit_skyrim_minimal_quest_psc_manifest_json(mod_path))
        .map_err(ApiError::from)
}

pub fn reconcile_skyrim_minimal_quest_compiler_evidence(
    owned: &OwnedRun,
    evidence: Vec<crate::skyrimse_fo4_runtime::papyrus::SkyrimPscCompilerEvidence>,
) -> ApiResult<u32> {
    owned.with(|run| run.reconcile_skyrim_minimal_quest_compiler_evidence(evidence))
        .map_err(ApiError::from)
}

pub fn skyrim_quest_runtime_asset_requirements_json(owned: &OwnedRun) -> ApiResult<String> {
    owned.with(|run| run.skyrim_quest_runtime_asset_requirements_json()).map_err(ApiError::from)
}

pub fn install_skyrim_quest_runtime_asset_manifest_json(
    owned: &OwnedRun,
    manifest_json: &str,
) -> ApiResult<String> {
    owned.with(|run| run.install_skyrim_quest_runtime_asset_manifest_json(manifest_json))
        .map_err(ApiError::from)
}

pub fn reconcile_skyrim_quest_runtime_asset_copy_receipt_json(
    owned: &OwnedRun,
    receipt_json: &str,
) -> ApiResult<u32> {
    owned.with(|run| {
        run.reconcile_skyrim_quest_runtime_asset_copy_receipt_json(receipt_json)
    })
    .map_err(ApiError::from)
}

pub fn quest_runtime_inventory(
    owned: &OwnedRun,
    options: &crate::quest_runtime_inventory::QuestRuntimeInventoryOptions,
) -> ApiResult<crate::quest_runtime_inventory::QuestRuntimeInventoryReport> {
    owned.with(|run| Ok::<_, RunError>(run.quest_runtime_inventory(options)))
        .map_err(ApiError::from)
}

pub(crate) fn skin_policy_from_phase_params(
    params: &Value,
) -> Result<nif_core_native::skin::LegacySkinPolicy, ConversionError> {
    use nif_core_native::skin::LegacySkinPolicy;

    match params.get("skin_policy") {
        None | Some(Value::Null) => Ok(LegacySkinPolicy::TranslateSkeleton),
        Some(Value::String(value)) if value == "translate_skeleton" => {
            Ok(LegacySkinPolicy::TranslateSkeleton)
        }
        Some(Value::String(value)) if value == "preserve_source_rig" => {
            Ok(LegacySkinPolicy::PreserveSourceRig)
        }
        Some(value) => Err(ConversionError::InvalidData(format!(
            "invalid skin_policy {value}; expected 'translate_skeleton' or 'preserve_source_rig'"
        ))),
    }
}

fn phase_error_to_api(error: PhaseError) -> ApiError {
    match error {
        PhaseError::Cancelled => ApiError::runtime("cancelled"),
        PhaseError::BadParams(s) => ApiError::Value(s),
        PhaseError::Internal(s) => ApiError::Runtime(s),
    }
}

pub fn run_phase(owned: &OwnedRun, phase: phase::PhaseId, dispatch: DispatchParams) -> ApiResult<PhaseReport> {
    skin_policy_from_phase_params(&dispatch.params).map_err(|error| ApiError::Value(error.to_string()))?;
    let worker_count =
        conversion_worker_count(owned).map_err(|e| PhaseError::Internal(format!("{e}")));
    worker_count
        .and_then(|worker_count| {
            let run_phase = || phase::run_phase(owned, phase, dispatch);
            crate::worker_pool::install(Some(worker_count), run_phase)
                .map_err(|err| PhaseError::Internal(format!("rayon pool error: {err}")))?
        })
        .map_err(phase_error_to_api)
}

/// Pulls up to `max` pending events. Drains without the run lock, so it works while a phase holds the run.
pub fn drain_events(owned: &OwnedRun, max: usize) -> ApiResult<Vec<PhaseEvent>> {
    let mut out = Vec::with_capacity(max.min(64));
    for _ in 0..max {
        match owned.events.try_recv() {
            Ok(ev) => out.push(ev),
            Err(_) => break,
        }
    }
    Ok(out)
}

/// WARN/ERROR logs since the last call, in send order. Unlike `drain_events`, none are ever
/// dropped, so the failed-asset reports are built from these.
pub fn drain_failure_logs(owned: &OwnedRun) -> ApiResult<Vec<crate::phase::FailureLog>> {
    Ok(owned.event_tx.drain_failure_logs())
}

/// Timing rows the run's phases measured since the last call, in the order they were recorded.
pub fn drain_timings(owned: &OwnedRun) -> Vec<crate::phase::TimingRow> {
    owned.event_tx.drain_timings()
}

/// Sets the run's cancel flag without taking the run lock, so cancel reaches a running phase.
pub fn cancel_run(owned: &OwnedRun) -> ApiResult<()> {
    owned.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::run::{RunParams, create_run};
    use bytes::Bytes;
    use esp_authoring_core::plugin_runtime::{
        ParsedItem, ParsedRecord, ParsedSubrecord, insert_parsed_record_in_slot,
        plugin_handle_store_ref,
    };
    use smol_str::SmolStr;

    pub(crate) fn write_empty_plugin(dir: &Path, name: &str, game: &str) -> PathBuf {
        let path = dir.join(name);
        let handle = esp_authoring_core::plugin_runtime::plugin_handle_new_no_py(name, Some(game));
        esp_authoring_core::plugin_runtime::plugin_handle_save_no_py(
            handle,
            path.to_str().unwrap(),
        )
        .expect("save plugin");
        assert!(esp_authoring_core::plugin_runtime::plugin_handle_close_native(handle));
        path
    }

    pub(crate) fn store_contains_path(path: &Path) -> bool {
        let expected = path.to_string_lossy();
        plugin_handle_store_ref()
            .lock()
            .unwrap()
            .values()
            .any(|slot| slot.parsed.file_path == expected)
    }

    fn test_vmad(names: &[&str]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&6i16.to_le_bytes());
        bytes.extend_from_slice(&2i16.to_le_bytes());
        bytes.extend_from_slice(&(names.len() as u16).to_le_bytes());
        for name in names {
            bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
            bytes.extend_from_slice(name.as_bytes());
            bytes.extend_from_slice(&[0, 0, 0]);
        }
        bytes
    }

    fn take_test_record(items: &mut Vec<ParsedItem>, form_id: u32) -> Option<ParsedRecord> {
        let mut index = 0;
        while index < items.len() {
            match &mut items[index] {
                ParsedItem::Record(record) if record.form_id == form_id => {
                    let ParsedItem::Record(record) = items.remove(index) else {
                        unreachable!()
                    };
                    return Some(record);
                }
                ParsedItem::Group(group) => {
                    if let Some(record) = take_test_record(&mut group.children, form_id) {
                        return Some(record);
                    }
                }
                ParsedItem::Record(_) => {}
            }
            index += 1;
        }
        None
    }

    fn test_record_vmad(items: &[ParsedItem], form_id: u32) -> Option<Vec<u8>> {
        for item in items {
            match item {
                ParsedItem::Record(record) if record.form_id == form_id => {
                    return record
                        .subrecords
                        .iter()
                        .find(|subrecord| subrecord.signature.as_str() == "VMAD")
                        .map(|subrecord| subrecord.data.to_vec());
                }
                ParsedItem::Group(group) => {
                    if let Some(bytes) = test_record_vmad(&group.children, form_id) {
                        return Some(bytes);
                    }
                }
                ParsedItem::Record(_) => {}
            }
        }
        None
    }

    fn evidence(
        rows: &[(&str, &str, &str)],
    ) -> Vec<crate::script_references::ScriptResolutionEvidence> {
        rows.iter()
            .map(|(script_key, script_name, status)| {
                crate::script_references::ScriptResolutionEvidence {
                    script_key: script_key.to_string(),
                    script_name: script_name.to_string(),
                    status: status.to_string(),
                    pex_path: None,
                }
            })
            .collect()
    }

    #[test]
    fn script_reconcile_api_restores_state_after_partial_write_for_retry() {
        let source = esp_authoring_core::plugin_runtime::plugin_handle_new_no_py(
            "Source.esm",
            Some("fo76"),
        );
        let target = esp_authoring_core::plugin_runtime::plugin_handle_new_no_py(
            "ScriptRetry.esp",
            Some("fo4"),
        );
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&target).unwrap();
            for (form_id, editor_id) in [(0x800, "First"), (0x801, "Second")] {
                insert_parsed_record_in_slot(
                    slot,
                    ParsedRecord {
                        signature: SmolStr::new("PERK"),
                        form_id,
                        flags: 0,
                        version_control: 0,
                        form_version: None,
                        version2: None,
                        subrecords: vec![
                            ParsedSubrecord {
                                signature: SmolStr::new("EDID"),
                                data: Bytes::from(format!("{editor_id}\0")),
                                semantic_type: None,
                            },
                            ParsedSubrecord {
                                signature: SmolStr::new("VMAD"),
                                data: Bytes::from(test_vmad(&["Broken", "Working"])),
                                semantic_type: Some("PERK".to_string()),
                            },
                        ],
                        raw_payload: None,
                        parse_error: None,
                    },
                );
            }
        }
        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: Vec::new(),
            config: RunConfig {
                output_plugin_name: "ScriptRetry.esp".to_string(),
                ..Default::default()
            },
        })
        .unwrap();
        let rows = [
            ("broken", "Broken", "compile_failed"),
            ("working", "Working", "target"),
        ];

        inspect_script_references(&owned).unwrap();
        let removed = {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&target).unwrap();
            let removed = take_test_record(&mut slot.parsed.root_items, 0x801).unwrap();
            slot.invalidate_sections();
            removed
        };
        let error = reconcile_script_references(&owned, evidence(&rows))
            .err()
            .expect("missing second record must fail after the first write");
        assert!(
            error
                .to_string()
                .contains("unknown record form_id: 00000801")
        );
        owned.with(|run| {
            assert!(run.script_reference_state.is_some());
            Ok::<_, RunError>(())
        })
        .unwrap();

        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&target).unwrap();
            insert_parsed_record_in_slot(slot, removed);
            slot.invalidate_sections();
        }
        reconcile_script_references(&owned, evidence(&rows)).unwrap();
        owned.with(|run| {
            assert!(run.script_reference_state.is_none());
            Ok::<_, RunError>(())
        })
        .unwrap();

        let store = plugin_handle_store_ref().lock().unwrap();
        for form_id in [0x800, 0x801] {
            let vmad = test_record_vmad(&store[&target].parsed.root_items, form_id).unwrap();
            assert!(
                !vmad
                    .windows(b"Broken".len())
                    .any(|bytes| bytes == b"Broken")
            );
            assert!(
                vmad.windows(b"Working".len())
                    .any(|bytes| bytes == b"Working")
            );
        }
        drop(store);
        drop(owned);
        assert!(esp_authoring_core::plugin_runtime::plugin_handle_close_native(source));
        assert!(esp_authoring_core::plugin_runtime::plugin_handle_close_native(target));
    }

    #[test]
    fn fo76_font_aliases_are_rewritten_for_fo4_in_every_language() {
        let mut strings = esp_authoring_core::plugin_runtime::LocalizedStringsState::default();
        strings.by_language.insert(
            "en".to_string(),
            HashMap::from([(
                1,
                "<font face='$Typewriter_Font'>typed</font> <font face='$76HandwrittenNeat_Font'>neat</font>"
                    .to_string(),
            )]),
        );
        strings.by_language.insert(
            "de".to_string(),
            HashMap::from([(
                1,
                "<font face='$76HandwrittenIlliterate'>gekritzelt</font>".to_string(),
            )]),
        );

        normalize_fo76_font_aliases_for_fo4(&mut strings);

        assert_eq!(
            strings.by_language["en"][&1],
            "<font face='$Terminal_Font'>typed</font> <font face='$HandwrittenFont'>neat</font>"
        );
        assert_eq!(
            strings.by_language["de"][&1],
            "<font face='$HandwrittenFont'>gekritzelt</font>"
        );
    }

    #[test]
    fn hash_files_blake3_matches_direct_hash() {
        let tmp = std::env::temp_dir().join(format!(
            "conv-blake3-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let a = tmp.join("a.bin");
        let b = tmp.join("b.bin");
        std::fs::write(&a, b"alpha bytes").unwrap();
        std::fs::write(&b, vec![7u8; 3 << 20]).unwrap(); // multi-buffer read
        let paths = vec![
            a.to_string_lossy().to_string(),
            b.to_string_lossy().to_string(),
        ];
        let hashes = hash_files_blake3_core(&paths, Some(2)).unwrap();
        assert_eq!(hashes[0], blake3::hash(b"alpha bytes").to_hex().to_string());
        assert_eq!(
            hashes[1],
            blake3::hash(&vec![7u8; 3 << 20]).to_hex().to_string()
        );
        let err =
            hash_files_blake3_core(&[tmp.join("missing").to_string_lossy().to_string()], None)
                .unwrap_err();
        assert!(err.to_string().contains("missing"), "got: {err}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn raw_weapon_metadata(source_game: Game, dnam: Vec<u8>) -> (String, String) {
        let interner = StringInterner::new();
        let mut record = Record::new(
            SigCode::from_str("WEAP").unwrap(),
            conv_legacy_model::ids::FormKey {
                local: 0x11_A8E4,
                plugin: interner.intern("FalloutNV.esm"),
            },
        );
        record.fields.push(conv_legacy_model::record::FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig(*b"DNAM"),
            value: FieldValue::Bytes(dnam.into()),
        });
        let metadata = weapon_metadata_from_record(
            "11A8E4@FalloutNV.esm".to_string(),
            &record,
            &interner,
            source_game,
        );
        (metadata.weapon_role, metadata.anim_type)
    }

    fn raw_fnv_hatchet_dnam() -> Vec<u8> {
        let mut dnam = vec![0_u8; FNV_WEAP_DNAM_SIZE];
        dnam[0..4].copy_from_slice(&1_u32.to_le_bytes());
        dnam[4..8].copy_from_slice(&1.0_f32.to_le_bytes());
        dnam[8..12].copy_from_slice(&0.7_f32.to_le_bytes());
        dnam[13] = 255;
        dnam[14] = 1;
        dnam[40] = 12;
        dnam[41] = 255;
        dnam[42] = 1;
        dnam[44..48].copy_from_slice(&500.0_f32.to_le_bytes());
        dnam[48..52].copy_from_slice(&2000.0_f32.to_le_bytes());
        dnam[52..56].copy_from_slice(&1_u32.to_le_bytes());
        dnam[56..60].copy_from_slice(&10_u32.to_le_bytes());
        dnam[60..64].copy_from_slice(&1.1_f32.to_le_bytes());
        dnam[68..72].copy_from_slice(&22.0_f32.to_le_bytes());
        dnam[88..92].copy_from_slice(&2.538_461_2_f32.to_le_bytes());
        dnam[104..108].copy_from_slice(&38_i32.to_le_bytes());
        dnam[116..120].copy_from_slice(&1.5_f32.to_le_bytes());
        dnam[120..124].copy_from_slice(&(-1_i32).to_le_bytes());
        dnam[164..168].copy_from_slice(&99_u32.to_le_bytes());
        dnam[168..172].copy_from_slice(&2_u32.to_le_bytes());
        dnam[200..204].copy_from_slice(&25_u32.to_le_bytes());
        dnam
    }

    #[test]
    fn raw_weapon_metadata_reads_animation_type_and_rejects_wrong_layout_or_unknown_values() {
        let melee = |value: &str| ("melee".to_string(), value.to_string());
        let rejected = (String::new(), String::new());

        let mut skyrim_battleaxe = vec![0_u8; SKYRIM_WEAP_DNAM_SIZE];
        skyrim_battleaxe[0] = 6;
        let mut unknown_fnv = raw_fnv_hatchet_dnam();
        unknown_fnv[0..4].copy_from_slice(&14_u32.to_le_bytes());
        let mut unknown_skyrim = vec![0_u8; SKYRIM_WEAP_DNAM_SIZE];
        unknown_skyrim[0] = 10;
        let mut fo3 = vec![0_u8; FO3_WEAP_DNAM_SIZE];
        fo3[0..4].copy_from_slice(&2_u32.to_le_bytes());
        let mut fo3_rifle_in_fnv = vec![0_u8; FO3_WEAP_DNAM_SIZE];
        fo3_rifle_in_fnv[0..4].copy_from_slice(&6_u32.to_le_bytes());

        for (name, game, dnam, expected) in [
            (
                "fo3 136-byte automatic rifle merged into an fnv source",
                Game::Fnv,
                fo3_rifle_in_fnv,
                ("gun".to_string(), "6".to_string()),
            ),
            (
                "fnv 204-byte hatchet",
                Game::Fnv,
                raw_fnv_hatchet_dnam(),
                melee("1"),
            ),
            (
                "skyrim 100-byte battleaxe",
                Game::SkyrimSe,
                skyrim_battleaxe,
                melee("6"),
            ),
            ("fo3 two-hand melee", Game::Fo3, fo3, melee("2")),
            (
                "fnv unknown value",
                Game::Fnv,
                unknown_fnv,
                rejected.clone(),
            ),
            (
                "fnv wrong layout",
                Game::Fnv,
                vec![1, 0, 0],
                rejected.clone(),
            ),
            (
                "skyrim unknown value",
                Game::SkyrimSe,
                unknown_skyrim,
                rejected.clone(),
            ),
        ] {
            assert_eq!(raw_weapon_metadata(game, dnam), expected, "{name}");
        }
    }
}
