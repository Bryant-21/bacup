use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::api::{LogLevel, PairId, PapyrusCompiler};
use crate::model::models::{
    ConversionContext, ConversionSummary, PluginPortOptions, PluginPortRequest, auto_conversion_worker_count,
};
use crate::model::source_pairs::{DEFAULT_PAIR_ID, SourcePair};
use crate::regen::{RegenBackend, RegenError, RegenOptions, RegenPaths, RegenResult};
use crate::unified::{Runner, UnifiedCtx};

fn scripts_only_request(
    paths: &RegenPaths,
    pair: &SourcePair,
    workers: usize,
    diagnostics_root: &Path,
) -> PluginPortRequest {
    let output_parent = paths.output_root.parent().map(Path::to_path_buf).unwrap_or_default();
    let (source_game, target_game) = pair.games();
    let mut request = PluginPortRequest::new(source_game, target_game, Vec::new(), output_parent);
    request.output_mod_name = Some(paths.mod_name.clone());
    request.archive_base_name = Some(paths.archive_name().to_string());
    request.target_extracted_dir = paths.target_extracted_dir.clone();
    request.target_data_dir = Some(paths.target_data_dir.clone());
    request.source_data_dir = Some(paths.source_extracted_dir.clone());
    request.additional_source_asset_roots = paths.additional_source_asset_roots.clone();
    request.skyrim_quest_runtime_converted_asset_roots = paths.skyrim_quest_runtime_converted_asset_roots.clone();
    request.options = PluginPortOptions {
        translate_records: false,
        convert_placed_records: false,
        convert_npc_faces: false,
        convert_terrain: false,
        convert_nifs: false,
        synthesize_object_lod: false,
        convert_textures: false,
        convert_materials: false,
        convert_havok: false,
        synthesize_drivers: false,
        convert_animations: false,
        generate_anim_text_data: false,
        convert_scripts: true,
        copy_sounds: false,
        build_esp: false,
        conversion_workers: Some(workers),
        ..PluginPortOptions::default()
    };
    request.emit_authoring_yaml = false;
    request.diagnostics_root = Some(diagnostics_root.to_path_buf());
    request
}

/// No plugin is loaded or written. The target asset store is opened by `RegenBackend::convert_scripts` from
/// `ctx.conversion`'s target Data and extracted folders.
pub fn run_scripts_only(
    paths: &RegenPaths,
    options: RegenOptions,
    runner: &Runner,
    pair: &'static SourcePair,
    papyrus_compiler: PapyrusCompiler,
    backend: &dyn RegenBackend,
) -> Result<RegenResult, RegenError> {
    paths.validate_source_destinations()?;
    let started = Instant::now();
    if pair.pair_id != DEFAULT_PAIR_ID && !matches!(pair.pair_id, PairId::StarfieldFo4 | PairId::Fo4Starfield) {
        return Err(RegenError::Invalid("--scripts-only supports only fo76:fo4, starfield:fo4 or fo4:starfield".into()));
    }

    let _source_mount = options
        .source_archives
        .then(|| crate::regen::source_archives::mount(paths, pair.source_install_game, runner))
        .transpose()?;
    let source_root = paths.source_extracted_dir.clone();
    if !source_vfs::is_dir(&source_root) {
        return Err(RegenError::NotFound(format!("source extracted directory not found: {}", source_root.display())));
    }
    if let Some(missing) = paths.additional_source_asset_roots.iter().find(|root| !source_vfs::is_dir(&root)) {
        return Err(RegenError::NotFound(format!("additional source asset root not found: {}", missing.display())));
    }

    let output_root = paths.output_root.clone();
    let diagnostics_root = paths.diagnostics_root.clone().unwrap_or_else(|| output_root.clone());
    crate::util::named_fs::create_dir_all(&output_root)?;
    crate::util::named_fs::create_dir_all(&diagnostics_root)?;
    let resolved_workers = options.workers.unwrap_or_else(auto_conversion_worker_count);

    let conversion = ConversionContext {
        source_game: pair.source_game.to_string(),
        target_game: pair.target_game.to_string(),
        mod_path: output_root.clone(),
        output_plugin_name: pair.output_plugin_name().to_string(),
        target_extracted_dir: paths.target_extracted_dir.clone(),
        target_data_dir: Some(paths.target_data_dir.clone()),
        summary: ConversionSummary { mod_path: output_root.display().to_string(), ..ConversionSummary::default() },
        preserve_source_ids: true,
        source_data_dir: Some(source_root),
        additional_source_asset_roots: paths.additional_source_asset_roots.clone(),
        conversion_workers: Some(resolved_workers),
        convert_precombined_nifs: true,
        diagnostics_root: Some(diagnostics_root.clone()),
        ..ConversionContext::default()
    };
    let mut ctx = UnifiedCtx::new(conversion, PathBuf::new());
    let mut request = scripts_only_request(paths, pair, resolved_workers, &diagnostics_root);
    request.options.papyrus_compiler = papyrus_compiler;

    runner.emit_log(
        LogLevel::Info,
        "scripts-only: decompile, apply script_patches, and compile; plugin and asset phases are disabled",
    );
    backend.convert_scripts(&mut ctx, &request, runner)?;

    let flagged = ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).scripts_flagged;
    let failures = if flagged > 0 {
        vec![format!(
            "script conversion reported {flagged} failure(s); see {}",
            diagnostics_root.join("script_port_report.json").display()
        )]
    } else {
        Vec::new()
    };
    Ok(RegenResult {
        exit_code: if failures.is_empty() { 0 } else { 2 },
        output_root,
        elapsed_seconds: started.elapsed().as_secs_f64(),
        deployed: false,
        failures,
        warnings: Vec::new(),
    })
}
