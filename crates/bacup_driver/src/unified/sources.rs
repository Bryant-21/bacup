use std::path::{Path, PathBuf};

use conversion_native::api::run as native_run;
use conversion_native::legacy_pack_preflight as native_legacy;
use conversion_native::phase::{LogLevel as NativeLogLevel, PhaseEvent};
use conversion_native::run::RunConfig;
use conversion_native::game::Game;

use crate::api::LogLevel;
use crate::assets::source_reextract::restore_missing_curve_tables;
use crate::model::models::{LegacyPackExpectedCounts, PluginPortRequest};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::record::setup::{resolve_source_strings_dir, skip_record_signatures_payload};

pub fn resolved_mod_root(request: &PluginPortRequest) -> UnifiedResult<PathBuf> {
    if let Some(name) = &request.output_plugin_name {
        let path = Path::new(name);
        if request.source_plugins.len() != 1 || name.contains(['/', '\\', ':'])
            || !path.extension().is_some_and(|ext| ["esm", "esp", "esl"].iter().any(|allowed| ext.eq_ignore_ascii_case(allowed))) {
            return Err(UnifiedError::Invalid("An output plugin override requires one source plugin and a plain ESM/ESP/ESL filename".into()));
        }
    }
    let mod_name = match request.output_mod_name.as_deref().filter(|name| !name.is_empty()) {
        Some(name) => name.to_string(),
        None => request
            .source_plugins
            .first()
            .and_then(|plugin| plugin.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .ok_or_else(|| UnifiedError::Invalid("request has no source plugins".into()))?,
    };
    Ok(request.output_root.join(mod_name))
}

/// Defaults to each source plugin's folder; the first occurrence wins.
pub fn source_archive_dirs(request: &PluginPortRequest) -> Vec<PathBuf> {
    if !request.source_archive_dirs.is_empty() {
        return request.source_archive_dirs.clone();
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for plugin in &request.source_plugins {
        let parent = plugin.parent().map(Path::to_path_buf).unwrap_or_default();
        if !dirs.contains(&parent) {
            dirs.push(parent);
        }
    }
    dirs
}

/// Resolves `path` even when it does not exist yet: the deepest existing ancestor is canonicalised.
pub fn resolve_lenient(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canonical) = std::fs::canonicalize(cursor) {
            return tail.iter().rev().fold(canonical, |acc, part| acc.join(part));
        }
        match (cursor.parent(), cursor.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                cursor = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

pub fn require_outside_source_games(destination: &Path, source_roots: &[PathBuf], label: &str) -> UnifiedResult<()> {
    let resolved = resolve_lenient(destination);
    for root in source_roots {
        if resolved.starts_with(resolve_lenient(root)) {
            return Err(UnifiedError::Invalid(format!(
                "{label} must be outside the source game installation: {}",
                root.display()
            )));
        }
    }
    Ok(())
}

/// Repoints the request at copies in BACUP's temporary folder; `source_archive_dirs` keeps the original folders.
pub fn snapshot_fo76_source_plugins(request: &mut PluginPortRequest, runner: &Runner) -> UnifiedResult<()> {
    if request.source_game != Game::Fo76 {
        return Ok(());
    }
    let mod_name = resolved_mod_root(request)?.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    let snapshot_dir = mk_core::paths::AppPaths::exe_dir().join("tmp").join("source_plugins").join(mod_name);
    let archive_dirs = source_archive_dirs(request);
    let source_roots: Vec<PathBuf> = archive_dirs
        .iter()
        .map(|dir| match dir.file_name() {
            Some(name) if name.to_string_lossy().eq_ignore_ascii_case("data") => {
                dir.parent().map(Path::to_path_buf).unwrap_or_else(|| dir.clone())
            }
            _ => dir.clone(),
        })
        .collect();
    require_outside_source_games(&snapshot_dir, &source_roots, "Temporary source folder")?;
    crate::util::named_fs::create_dir_all(&snapshot_dir)?;
    let mut snapshots = Vec::with_capacity(request.source_plugins.len());
    for source in &request.source_plugins {
        let name = source
            .file_name()
            .ok_or_else(|| UnifiedError::Invalid(format!("source plugin has no file name: {}", source.display())))?;
        let snapshot = snapshot_dir.join(name);
        if resolve_lenient(source) != resolve_lenient(&snapshot) {
            let name = name.to_string_lossy();
            runner.emit_status(&format!("Copying {name} to BACUP's temporary folder"));
            runner.emit_log(
                LogLevel::Info,
                &format!("Snapshotting source plugin: {} -> {}", source.display(), snapshot.display()),
            );
            let temporary = tempfile::Builder::new().suffix(".tmp").tempfile_in(&snapshot_dir)?.into_temp_path();
            crate::util::named_fs::source::copy(source, &temporary)?;
            temporary.persist(&snapshot).map_err(|error| UnifiedError::Io(error.error))?;
        }
        snapshots.push(snapshot);
    }
    request.source_archive_dirs = archive_dirs;
    request.source_plugins = snapshots;
    Ok(())
}

fn native_error(error: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(error.to_string())
}

fn runner_level(level: NativeLogLevel) -> LogLevel {
    match level {
        NativeLogLevel::Debug => LogLevel::Debug,
        NativeLogLevel::Info => LogLevel::Info,
        NativeLogLevel::Warn => LogLevel::Warn,
        NativeLogLevel::Error => LogLevel::Error,
    }
}

fn native_counts(counts: Option<LegacyPackExpectedCounts>) -> Option<native_legacy::LegacyPackExpectedCounts> {
    counts.map(|c| native_legacy::LegacyPackExpectedCounts { fnv: c.fnv as usize, fo3: c.fo3 as usize })
}

pub fn legacy_pack_preflight_config(request: &PluginPortRequest, source_plugin: &Path) -> UnifiedResult<RunConfig> {
    let origins = serde_json::to_value(&request.legacy_pack_origins)
        .and_then(serde_json::from_value)
        .map_err(native_error)?;
    Ok(RunConfig {
        output_plugin_name: source_plugin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        is_whole_plugin: true,
        legacy_pack_origins: origins,
        legacy_pack_raw_source_counts: native_counts(request.legacy_pack_raw_source_counts),
        legacy_pack_expected_counts: native_counts(request.legacy_pack_expected_counts),
        legacy_pack_provenance_required: request.legacy_pack_provenance_required,
        skip_record_signatures: skip_record_signatures_payload(
            request.options.convert_placed_records,
            &request.options.exclude_signatures,
        ),
        ..RunConfig::default()
    })
}

/// Fatal for FNV/FO3 -> FO4 whole-plugin runs.
pub fn preflight_legacy_packs(request: &PluginPortRequest, runner: &Runner) -> UnifiedResult<()> {
    // A user mod carries its own PACK set, not the audited base-game count the gate checks.
    if !request.options.translate_records
        || request.user_mod
        || !matches!(request.source_game, Game::Fnv | Game::Fo3)
        || request.target_game != Game::Fo4
    {
        return Ok(());
    }
    let source_plugin = request
        .source_plugins
        .first()
        .ok_or_else(|| UnifiedError::Invalid("request has no source plugins".into()))?;
    let config = legacy_pack_preflight_config(request, source_plugin)?;
    runner.emit_log(LogLevel::Info, "Running fatal legacy PACK record preflight");
    let plugin_name = config.output_plugin_name.clone();
    let strings_dir = resolve_source_strings_dir(source_plugin, &[request.source_data_dir.as_deref()]);
    let run_id = native_run::create_run_from_paths(native_run::CreateRunParams {
        source: request.source_game,
        target: request.target_game,
        source_plugin_path: Some(source_plugin.clone()),
        target_plugin: native_run::RunTarget::New { plugin_name },
        master_plugin_paths: Vec::new(),
        source_strings_dir: strings_dir,
        config,
    })
    .map_err(native_error)?;
    let outcome = native_run::preflight_legacy_packs(&run_id).map_err(native_error);
    if let Ok(events) = native_run::drain_events(&run_id, 256) {
        for event in events {
            if let PhaseEvent::Log { level, message, .. } = event {
                runner.emit_log(runner_level(level), &message);
            }
        }
    }
    drop(run_id);
    outcome
}

/// An older or partial extraction lacks some FO76 curve JSON the later phases read, so restore it from the archives.
pub fn restore_fo76_curve_tables(request: &PluginPortRequest, runner: &Runner) -> UnifiedResult<()> {
    if (request.source_game, request.target_game) != (Game::Fo76, Game::Fo4) {
        return Ok(());
    }
    let Some(data_dir) = request.source_data_dir.as_deref() else {
        return Ok(());
    };
    let result = restore_missing_curve_tables(data_dir, &source_archive_dirs(request));
    if !result.restored.is_empty() {
        runner.emit_log(
            LogLevel::Warn,
            &format!("Re-extracted {} missing FO76 curve table(s) from the game archives", result.restored.len()),
        );
    }
    for (rel, reason) in &result.failed {
        runner.emit_log(LogLevel::Warn, &format!("Could not re-extract {rel}: {reason}"));
    }
    Ok(())
}
