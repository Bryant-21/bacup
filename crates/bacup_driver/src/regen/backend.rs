//! Test seam for every heavy or external step of the regen pipeline: tests use a recording fake. Filesystem work (deploy
//! copies, INI edits, land-cache copies, clears) is not behind this trait.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use bsarchive_native::archive_api::{extract_archive_impl, extract_one_impl, list_archive_files};
use conversion_native::api::run::{self as native_run, SaveTargetParams};
use conversion_native::api::sinks::SinkConfig;
use conversion_native::run::OwnedRun;
use conversion_native::merge_sources::{MergeOptions, MergeReport};
use lodgen_native::audit::{AuditSummary, TileAudit, audit_dir};
use lodgen_native::objects::fo76_bto::enumerate_source_bto_tiles;
use lodgen_native::progress::{LodGenStats, LodJobs, LodPaths, Progress};
use lodgen_native::LodWorldSource;
use lodgen_native::settings::LodSettings;

use crate::model::models::PluginPortRequest;
use crate::regen::billboards::{BillboardError, generate_fo76_bto_tree_billboards};
use crate::regen::deploy::deploy_post_steps;
use crate::regen::existing_post::{
    DeployPostArgs, ExistingLodgen, ExistingPostStage};
use crate::regen::hydrate::bsarchive_error;
use crate::regen::invariants::check_run_invariants;
use crate::regen::model_check::{leave_out_faulty_models, output_models};
use crate::regen::lod::run_existing_lodgen;
use crate::regen::reports::write_conversion_reports;
use crate::regen::sources::native_merge;
use crate::regen::{RegenError, RegenPaths, SharedTiming};
use crate::system::memory_report::MemoryReport;
use crate::tales_ui::menu_presentation;
use crate::unified::driver::{NativeBackend, UnifiedBackend};
use crate::unified::events::{PhaseFailures, PostPhasePolicy, run_post_phase_with};
use crate::unified::pack::PackProgressEvent;
use crate::unified::post::plugin_finalize::{FinalizeEnv, check_unique_form_ids, rebuild_cell_offsets, regenerate_modt, write_esm};
use crate::unified::post::precombine_previs::PrecombineState;
use crate::unified::post::tales_ui::finalize_pipboy_map;
use crate::unified::record::scripts::run_convert_scripts_phase;
use crate::unified::record::setup::{build_context_for, native_run_config};
use crate::unified::record::world::{WorldBuildOptions, WorldEnv, repair_term_marker_parameters_final};
use crate::unified::{
    PackOptions, Runner, UnifiedCtx, UnifiedError, UnifiedOptions, UnifiedResult, UnifiedRunResult, finalize_sinks_for_mod,
    restore_fo76_curve_tables, snapshot_fo76_source_plugins,
};

pub trait RegenBackend: Send + Sync {
    fn run_unified(
        &self,
        request: &mut PluginPortRequest,
        runner: &Runner,
        options: UnifiedOptions,
    ) -> Result<UnifiedRunResult, RegenError>;
    fn merge_sources(&self, options: &MergeOptions) -> Result<MergeReport, RegenError>;
    fn preflight_legacy_packs(&self, request: &PluginPortRequest, runner: &Runner) -> Result<(), RegenError>;
    fn generate_lod(
        &self,
        world_id: &str,
        settings: &LodSettings,
        working_esm: Option<&Path>,
        object_lod_overlay: Option<&Path>,
        held: Option<&dyn LodWorldSource>,
        paths: &LodPaths,
        jobs: &LodJobs,
        progress: &mut dyn Progress,
    ) -> Result<LodGenStats, RegenError>;
    fn count_fo76_bto_tiles(&self, source_root: &Path, world_editor_id: &str) -> Result<usize, RegenError>;
    /// The default is "no renderer", so recording fakes never touch the GPU.
    fn generate_fo76_bto_tree_billboards(
        &self,
        _world: &str,
        _settings: &LodSettings,
        _source_data_dir: &Path,
        _data_dirs: &[PathBuf],
        _out_dir: &Path,
        _progress: &mut dyn Progress,
    ) -> Result<Option<(PathBuf, usize)>, BillboardError> {
        Err(BillboardError::Unavailable("renderer not available".to_owned()))
    }
    fn audit_object_lod_tiles(&self, dir: &Path) -> Result<(AuditSummary, Vec<TileAudit>), RegenError>;
    fn discover_worldspaces(&self, plugin_path: &Path, game: &str) -> Result<Vec<String>, RegenError>;
    fn extract_archive(&self, archive: &Path, output_dir: &Path, file_workers: usize) -> Result<usize, RegenError>;
    fn list_archive(&self, archive: &Path) -> Result<Vec<String>, RegenError>;
    fn extract_one(&self, archive: &Path, member: &str, output_dir: &Path) -> Result<PathBuf, RegenError>;
    fn save_target(&self, run: &OwnedRun, output: &Path) -> Result<(), RegenError>;
    fn write_always_loose(&self, mod_dir: &Path) -> Result<usize, RegenError>;
    /// Snapshotting the FO76 source plugins may rewrite `request.source_plugins`.
    fn open_session(
        &self,
        request: &mut PluginPortRequest,
        plugin_name: &str,
        mod_root: &Path,
        runner: &Runner,
    ) -> Result<(), RegenError>;
    /// Events carry `phase: 0`; failures go to `request.phase_failures` under the policy of `request.options.continue_on_error`.
    /// `Err` only when the phase aborts the run. `force_native` matters for `AnimText` only.
    fn post_phase(
        &self,
        stage: ExistingPostStage,
        request: &mut PluginPortRequest,
        mod_root: &Path,
        runner: &Runner,
        force_native: bool,
    ) -> Result<(), RegenError>;
    /// Runs outside any phase.
    fn repair_term_markers(&self, request: &PluginPortRequest, runner: &Runner) -> Result<(), RegenError>;
    fn close_session(&self, request: &PluginPortRequest);
    fn run_existing_lodgen(&self, args: &ExistingLodgen<'_>, runner: &Runner) -> Result<(), RegenError>;
    fn create_sink(&self, config: SinkConfig) -> Result<u64, RegenError>;
    fn finalize_sinks(
        &self,
        sink_id: u64,
        mod_root: &Path,
        mod_name: &str,
        unified: &UnifiedOptions,
        pack: &PackOptions,
        progress: &mut dyn FnMut(&PackProgressEvent) -> bool,
    ) -> Result<(), RegenError>;
    /// `false` when the drop failed; the caller ignores it.
    fn drop_sink(&self, sink_id: u64) -> bool;
    fn check_run_invariants(
        &self,
        output_root: &Path,
        records_only: bool,
        plugin_names: &[String],
        invariant_workers: usize,
        skip_pack: bool,
    ) -> Result<(Vec<String>, Vec<String>), RegenError>;
    /// `(failures, warnings)` for output that would replace a vanilla FO4 asset.
    fn check_no_vanilla_replacements(&self, _output_root: &Path, _paths: &RegenPaths) -> Result<(Vec<String>, Vec<String>), RegenError> {
        Ok((Vec::new(), Vec::new()))
    }
    /// Replaces the converted models that would crash or hang FO4 and returns `(failures, warnings)` about them. `archive_dir`
    /// holds the run's packed archives.
    fn leave_out_faulty_models(&self, _paths: &RegenPaths, _archive_dir: &Path, _workers: usize) -> Result<(Vec<String>, Vec<String>), RegenError> {
        Ok((Vec::new(), Vec::new()))
    }
    /// The plugin a resume rewrote gives each FormID to one record only. The default checks nothing, so recording
    /// fakes never read their stand-in plugins; `NativeRegenBackend` walks the file.
    fn check_unique_form_ids(&self, _plugin: &Path) -> Result<(), RegenError> {
        Ok(())
    }
    fn deploy_post_steps(
        &self,
        paths: &RegenPaths,
        plugin_names: &[String],
        timing: &SharedTiming,
        args: &DeployPostArgs,
    ) -> Result<(), RegenError>;
    fn write_conversion_reports(
        &self,
        timing: &SharedTiming,
        memory: Option<&MemoryReport>,
        diagnostics_root: &Path,
        elapsed_seconds: f64,
    ) -> Result<(), RegenError>;
    fn convert_scripts(&self, ctx: &mut UnifiedCtx, request: &PluginPortRequest, runner: &Runner) -> Result<(), RegenError>;
    fn finalize_pipboy_map(&self, request: &PluginPortRequest, ctx: &UnifiedCtx, runner: &Runner) -> Result<(), RegenError>;
}

struct Session {
    ctx: UnifiedCtx,
    precombine: PrecombineState,
}

#[derive(Default)]
pub struct NativeRegenBackend {
    session: Mutex<Option<Session>>,
}

impl NativeRegenBackend {
    fn session(&self) -> MutexGuard<'_, Option<Session>> {
        self.session.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn native_error(error: impl std::fmt::Display) -> RegenError {
    RegenError::Native(error.to_string())
}

fn no_session() -> RegenError {
    RegenError::Invalid("no existing-output session is open".into())
}

fn missing_source_plugin() -> RegenError {
    RegenError::Invalid("request has no source plugins".into())
}

impl RegenBackend for NativeRegenBackend {
    fn run_unified(
        &self,
        request: &mut PluginPortRequest,
        runner: &Runner,
        options: UnifiedOptions,
    ) -> Result<UnifiedRunResult, RegenError> {
        Ok(crate::unified::run_unified(request, runner, options)?)
    }
    fn merge_sources(&self, options: &MergeOptions) -> Result<MergeReport, RegenError> {
        native_merge(options)
    }
    fn preflight_legacy_packs(&self, request: &PluginPortRequest, runner: &Runner) -> Result<(), RegenError> {
        Ok(crate::unified::sources::preflight_legacy_packs(request, runner)?)
    }
    fn generate_lod(
        &self,
        world_id: &str,
        settings: &LodSettings,
        working_esm: Option<&Path>,
        object_lod_overlay: Option<&Path>,
        held: Option<&dyn LodWorldSource>,
        paths: &LodPaths,
        jobs: &LodJobs,
        progress: &mut dyn Progress,
    ) -> Result<LodGenStats, RegenError> {
        if let Some(source) = held {
            return lodgen_native::generate_world(world_id, settings, source, paths, jobs, progress).map_err(native_error);
        }
        match working_esm {
            Some(esm) => {
                let source = lodgen_native::BuiltPlugin { esm, overlay: object_lod_overlay, master_dirs: &[] };
                lodgen_native::generate_world(world_id, settings, &source, paths, jobs, progress)
            }
            // Standalone discovery in `paths.data_dirs` (no regen passes this): its tiles keep a local sink.
            None => lodgen_native::run_with_object_lod_overlay(world_id, settings, None, object_lod_overlay, paths, progress),
        }
        .map_err(native_error)
    }
    fn count_fo76_bto_tiles(&self, source_root: &Path, world_editor_id: &str) -> Result<usize, RegenError> {
        enumerate_source_bto_tiles(source_root, world_editor_id).map(|tiles| tiles.len()).map_err(native_error)
    }
    fn generate_fo76_bto_tree_billboards(
        &self,
        world: &str,
        settings: &LodSettings,
        source_data_dir: &Path,
        data_dirs: &[PathBuf],
        out_dir: &Path,
        progress: &mut dyn Progress,
    ) -> Result<Option<(PathBuf, usize)>, BillboardError> {
        generate_fo76_bto_tree_billboards(world, settings, source_data_dir, data_dirs, out_dir, progress)
    }
    fn audit_object_lod_tiles(&self, dir: &Path) -> Result<(AuditSummary, Vec<TileAudit>), RegenError> {
        audit_dir(dir).map_err(native_error)
    }
    fn discover_worldspaces(&self, plugin_path: &Path, game: &str) -> Result<Vec<String>, RegenError> {
        lodgen_native::input::discover_worldspaces(plugin_path, game).map_err(native_error)
    }
    fn extract_archive(&self, archive: &Path, output_dir: &Path, file_workers: usize) -> Result<usize, RegenError> {
        extract_archive_impl(archive, output_dir, file_workers.max(1), None).map_err(bsarchive_error)
    }
    fn list_archive(&self, archive: &Path) -> Result<Vec<String>, RegenError> {
        list_archive_files(archive).map_err(RegenError::Native)
    }
    fn extract_one(&self, archive: &Path, member: &str, output_dir: &Path) -> Result<PathBuf, RegenError> {
        let payload = extract_one_impl(archive, member).map_err(RegenError::Native)?;
        let destination = output_dir.join(member.replace('\\', "/"));
        crate::util::named_fs::create_dir_all(destination.parent().unwrap_or(output_dir))?;
        crate::util::named_fs::write(&destination, payload)?;
        Ok(destination)
    }
    fn save_target(&self, run: &OwnedRun, output: &Path) -> Result<(), RegenError> {
        let params = SaveTargetParams {
            output_path: Some(output.to_path_buf()),
            emit_authoring_yaml: false,
            run_nvnm_validator: false,
            preserve_target_identity: true,
        };
        native_run::save_target(run, params).map_err(native_error)
    }
    fn write_always_loose(&self, mod_dir: &Path) -> Result<usize, RegenError> {
        menu_presentation::deploy::write_always_loose(mod_dir).map_err(native_error)
    }
    fn open_session(
        &self,
        request: &mut PluginPortRequest,
        plugin_name: &str,
        mod_root: &Path,
        runner: &Runner,
    ) -> Result<(), RegenError> {
        snapshot_fo76_source_plugins(request, runner)?;
        restore_fo76_curve_tables(request, runner)?;
        let source_plugin = request.source_plugins.first().ok_or_else(missing_source_plugin)?;
        let ctx = build_context_for(request, source_plugin, plugin_name, mod_root, runner)?;
        *self.session() = Some(Session { ctx, precombine: PrecombineState::default() });
        Ok(())
    }
    fn post_phase(
        &self,
        stage: ExistingPostStage,
        request: &mut PluginPortRequest,
        mod_root: &Path,
        runner: &Runner,
        force_native: bool,
    ) -> Result<(), RegenError> {
        use ExistingPostStage::*;
        let label = stage.label();
        let mut guard = self.session();
        let Session { ctx, precombine } = guard.as_mut().ok_or_else(no_session)?;
        let failures = PhaseFailures::new();
        let policy = PostPhasePolicy::from_options(&request.options);
        let result = {
            let request: &PluginPortRequest = request;
            let run_config = match stage {
                Modt | CellOffsets | Precombines | Previs => Some(native_run_config(request, ctx)?),
                PipboyMap | AnimText => None,
            };
            let ctx: &UnifiedCtx = ctx;
            let body = |runner: &Runner| -> UnifiedResult<()> {
                let finalize_env = || -> UnifiedResult<FinalizeEnv<'_>> {
                    let run_config = run_config.as_ref().ok_or_else(|| UnifiedError::Invalid(format!("{label}: no run config")))?;
                    Ok(FinalizeEnv { request, ctx, run_config, nif_run: None, progress_label: Some(label), keep_lod_records: false, sink_id: None })
                };
                match stage {
                    Modt => regenerate_modt(&finalize_env()?, runner, mod_root),
                    CellOffsets => rebuild_cell_offsets(&finalize_env()?, runner, mod_root),
                    // Each stage writes its stamps: a resumed run may stop after either.
                    Precombines => {
                        let env = finalize_env()?;
                        *precombine = NativeBackend.build_precombines(&env, runner, mod_root)?;
                        write_esm(&env, runner, mod_root)
                    }
                    Previs => {
                        let env = finalize_env()?;
                        let previs = NativeBackend.generate_previs(&env, runner, mod_root, std::mem::take(precombine));
                        write_esm(&env, runner, mod_root).and(previs)
                    }
                    AnimText => NativeBackend.anim_text(ctx, runner, force_native, None),
                    PipboyMap => finalize_pipboy_map(request, ctx, runner),
                }
            };
            run_post_phase_with(ctx, runner, &policy, Some(&failures), label, body)
        };
        request.phase_failures.extend(failures.snapshot());
        result.map_err(RegenError::Unified)
    }
    fn repair_term_markers(&self, request: &PluginPortRequest, runner: &Runner) -> Result<(), RegenError> {
        let guard = self.session();
        let session = guard.as_ref().ok_or_else(no_session)?;
        let source_plugin = request.source_plugins.first().ok_or_else(missing_source_plugin)?;
        let (x, y, z) = request.options.placed_record_position_offset;
        let env = WorldEnv {
            runner,
            ctx: &session.ctx.conversion,
            summary: &session.ctx.summary,
            run: None,
            placed_record_position_offset: [x, y, z],
        };
        let options = WorldBuildOptions { build_esp: request.options.build_esp, convert_terrain: request.options.convert_terrain };
        repair_term_marker_parameters_final(&env, source_plugin, None, options)?;
        Ok(())
    }
    fn close_session(&self, _: &PluginPortRequest) {
        // The native run owns the master parse trees; dropping the context releases the session.
        *self.session() = None;
    }
    fn run_existing_lodgen(&self, args: &ExistingLodgen<'_>, runner: &Runner) -> Result<(), RegenError> {
        run_existing_lodgen(
            args.paths,
            args.options,
            args.plugin_names,
            runner,
            args.lod_settings,
            args.lod_worldspaces,
            args.resolved_workers,
            args.pair_id.as_str(),
            self,
        )
    }
    fn create_sink(&self, config: SinkConfig) -> Result<u64, RegenError> {
        Ok(NativeBackend.create_sink(config)?)
    }
    fn finalize_sinks(
        &self,
        sink_id: u64,
        mod_root: &Path,
        mod_name: &str,
        unified: &UnifiedOptions,
        pack: &PackOptions,
        progress: &mut dyn FnMut(&PackProgressEvent) -> bool,
    ) -> Result<(), RegenError> {
        finalize_sinks_for_mod(sink_id, mod_root, mod_name, unified, pack, progress)?;
        Ok(())
    }
    fn drop_sink(&self, sink_id: u64) -> bool {
        NativeBackend.drop_sink(sink_id)
    }
    fn check_run_invariants(
        &self,
        output_root: &Path,
        records_only: bool,
        plugin_names: &[String],
        invariant_workers: usize,
        skip_pack: bool,
    ) -> Result<(Vec<String>, Vec<String>), RegenError> {
        Ok(check_run_invariants(output_root, records_only, plugin_names, invariant_workers, true, skip_pack))
    }
    fn leave_out_faulty_models(&self, paths: &RegenPaths, archive_dir: &Path, workers: usize) -> Result<(Vec<String>, Vec<String>), RegenError> {
        let models = output_models(&paths.output_root, archive_dir, paths.archive_name());
        leave_out_faulty_models(&models, paths.diagnostics_root.as_deref().unwrap_or(&paths.output_root), workers).map_err(RegenError::Native)
    }
    fn check_unique_form_ids(&self, plugin: &Path) -> Result<(), RegenError> {
        Ok(check_unique_form_ids(plugin)?)
    }
    fn check_no_vanilla_replacements(&self, output_root: &Path, paths: &RegenPaths) -> Result<(Vec<String>, Vec<String>), RegenError> {
        let store = match &paths.target_archives.0 {
            Some(store) => Ok(std::sync::Arc::clone(store)),
            None => conversion_native::target_assets::TargetAssetStore::open_shared(
                &paths.target_data_dir,
                &conversion_native::target_assets::mount_root(paths.target_extracted_dir.as_deref(), &paths.target_data_dir),
            ),
        };
        Ok(match store {
            Ok(store) => crate::regen::invariants::check_no_vanilla_replacements(output_root, &|path| store.has_asset(path)),
            Err(error) => (vec![format!("vanilla asset guard has no FO4 archives: {error}")], Vec::new()),
        })
    }
    fn deploy_post_steps(
        &self,
        paths: &RegenPaths,
        plugin_names: &[String],
        timing: &SharedTiming,
        args: &DeployPostArgs,
    ) -> Result<(), RegenError> {
        let mut timing = timing.lock().unwrap_or_else(|e| e.into_inner());
        deploy_post_steps(paths, plugin_names, &mut timing, args, self)
    }
    fn write_conversion_reports(
        &self,
        timing: &SharedTiming,
        memory: Option<&MemoryReport>,
        diagnostics_root: &Path,
        elapsed_seconds: f64,
    ) -> Result<(), RegenError> {
        let timing = timing.lock().unwrap_or_else(|e| e.into_inner());
        Ok(write_conversion_reports(&timing, memory, diagnostics_root, elapsed_seconds)?)
    }
    fn convert_scripts(&self, ctx: &mut UnifiedCtx, request: &PluginPortRequest, runner: &Runner) -> Result<(), RegenError> {
        run_convert_scripts_phase(ctx, runner, request)?;
        Ok(())
    }
    fn finalize_pipboy_map(&self, request: &PluginPortRequest, ctx: &UnifiedCtx, runner: &Runner) -> Result<(), RegenError> {
        finalize_pipboy_map(request, ctx, runner)?;
        Ok(())
    }
}
