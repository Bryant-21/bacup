//! Heavy callees go through [`RegenBackend`], so tests drive the phase logic without a plugin session, pack or deploy.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use conversion_native::api::sinks::SinkConfig;
use conversion_native::game::Game;

use crate::api::{LogLevel, PairId, PhaseProgress, PhaseStatus, ResumePhase};
use crate::model::models::{PluginPortOptions, PluginPortRequest, auto_conversion_worker_count};
use crate::regen::options::{invariant_worker_count, should_register_runtime_archives};
use crate::regen::resume::existing_plugin_paths;
use crate::regen::sources::resolve_source_plugins;
use crate::regen::{Ba2Mode, RegenBackend, RegenError, RegenOptions, RegenPaths, RegenResult, SharedTiming};
use crate::unified::pack::PackProgressEvent;
use crate::unified::delete_packed::{DeleteWhilePacking, DeletedMarker, restore_interrupted_pack};
use crate::unified::{PackOptions, Runner, STREAM_ARCHIVES_MARKER, UnifiedOptions};
use crate::util::timing_report::TimingReport;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExistingPostStage {
    Modt,
    CellOffsets,
    Precombines,
    Previs,
    PipboyMap,
    AnimText,
}

/// The resumable stages in the normal run's order. The held finalize step stands for MODT (with its TERM repair) then
/// cell offsets. Tales stages other than the Pip-Boy map are not resumable: they need the record run's context.
fn post_order() -> Vec<ExistingPostStage> {
    use crate::unified::post::table::post_steps;
    use regen_core::StageId;
    post_steps()
        .iter()
        .flat_map(|step| match step.id() {
            StageId::FinalizePluginRecords => vec![ExistingPostStage::Modt, ExistingPostStage::CellOffsets],
            StageId::BuildPrecombines => vec![ExistingPostStage::Precombines],
            StageId::GeneratePrevis => vec![ExistingPostStage::Previs],
            StageId::FinalizePipBoyMap => vec![ExistingPostStage::PipboyMap],
            StageId::GenerateAnimText => vec![ExistingPostStage::AnimText],
            _ => vec![],
        })
        .collect()
}

/// Empty for phases after the file-based session (LOD, pack).
pub fn post_slice(start: ResumePhase) -> Vec<ExistingPostStage> {
    let first = match start {
        ResumePhase::Modt => ExistingPostStage::Modt,
        ResumePhase::Offsets => ExistingPostStage::CellOffsets,
        ResumePhase::Precombine => ExistingPostStage::Precombines,
        ResumePhase::Previs => ExistingPostStage::Previs,
        ResumePhase::Animtext => ExistingPostStage::AnimText,
        _ => return Vec::new(),
    };
    let order = post_order();
    let at = order.iter().position(|stage| *stage == first).expect("resumable stage is in the post table");
    order[at..].to_vec()
}

impl ExistingPostStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Modt => "Regenerate MODT",
            Self::CellOffsets => "Rebuild Cell Offsets",
            Self::Precombines => "Build Precombines",
            Self::Previs => "Generate Previs",
            Self::PipboyMap => "Finalize Pip-Boy Map",
            Self::AnimText => "Generate AnimTextData",
        }
    }
}

pub const LABEL_LOD: &str = "Generate LOD";
pub const LABEL_PACK: &str = "Pack BA2";
pub const LABEL_DEPLOY: &str = "Deploy Mod";

const PHASE_LOD: i32 = 90;
const PHASE_PACK: i32 = 91;
const PHASE_DEPLOY: i32 = 92;

pub use crate::regen::deploy::DeployPostArgs;

pub struct ExistingLodgen<'a> {
    pub paths: &'a RegenPaths,
    pub options: &'a RegenOptions,
    pub plugin_names: &'a [String],
    pub lod_settings: Option<&'a serde_json::Value>,
    pub lod_worldspaces: Option<&'a [String]>,
    pub resolved_workers: usize,
    pub pair_id: PairId,
}

pub struct ExistingPostArgs<'a> {
    pub start_phase: ResumePhase,
    pub plugin_names: &'a [String],
    pub pair_id: PairId,
    pub lod_settings: Option<&'a serde_json::Value>,
    pub lod_worldspaces: Option<&'a [String]>,
    pub timing: Option<SharedTiming>,
}

pub fn error_text(error: &RegenError) -> String {
    match error {
        RegenError::Invalid(msg) | RegenError::NotFound(msg) | RegenError::Native(msg) => msg.clone(),
        RegenError::Unified(err) => err.message(),
        RegenError::Io(err) => err.to_string(),
        RegenError::Build(err) => err.to_string(),
        RegenError::Cancelled => "cancelled".into(),
    }
}

/// With `continue_failures` an error is recorded there and the run carries on.
pub fn run_runner_phase(
    runner: &Runner,
    phase_no: i32,
    label: &str,
    body: impl FnOnce() -> Result<(), RegenError>,
    continue_failures: Option<&mut Vec<String>>,
) -> Result<(), RegenError> {
    let started = Instant::now();
    let mut progress = PhaseProgress {
        phase: phase_no,
        phase_name: label.to_string(),
        total_items: 1,
        completed_items: 0,
        status: PhaseStatus::Running,
        ..PhaseProgress::default()
    };
    runner.emit_phase_start(&progress);
    match body() {
        Ok(()) => {
            progress.status = PhaseStatus::Completed;
            progress.completed_items = 1;
            progress.elapsed_seconds = Some(started.elapsed().as_secs_f64());
            runner.emit_phase_complete(&progress);
            Ok(())
        }
        Err(error) => {
            let text = error_text(&error);
            progress.status = PhaseStatus::Error;
            progress.error = Some(text.clone());
            progress.elapsed_seconds = Some(started.elapsed().as_secs_f64());
            runner.emit_phase_complete(&progress);
            let Some(failures) = continue_failures else { return Err(error) };
            failures.push(format!("{label}: {text}"));
            runner.emit_log(LogLevel::Error, &format!("{label} failed; continuing: {text}"));
            Ok(())
        }
    }
}

/// Never cancels.
pub fn runner_pack_log<'a>(runner: &'a Runner<'a>) -> impl FnMut(&PackProgressEvent) -> bool + 'a {
    move |event| {
        if !event.message.is_empty() {
            runner.emit_log(LogLevel::Info, &event.message);
        }
        true
    }
}
pub fn refuse_partial_loose_tree(output_root: &Path, action: &str) -> Result<(), RegenError> {
    if source_vfs::is_file(&output_root.join(STREAM_ARCHIVES_MARKER)) {
        return Err(RegenError::Invalid(format!(
            "{} was converted with --stream-archives: its textures and sounds exist only in its BA2s, so its loose data/ tree cannot {action}. Run a full regen, or an upgrade with hydrate-from-deployed.",
            output_root.display()
        )));
    }
    refuse_deleted_loose_tree(output_root, action)
}

/// Delete While Packing left only the BA2s: anything that builds on the loose files would ship an incomplete mod.
pub fn refuse_deleted_loose_tree(output_root: &Path, action: &str) -> Result<(), RegenError> {
    if let Some(marker) = DeletedMarker::read(output_root) {
        if !marker.complete {
            return Err(RegenError::Invalid(format!(
                "Packing {} was interrupted while Delete While Packing was deleting its files, so it cannot {action}. Resume from Pack BA2 (bacup-regen --pack-only), or run a full conversion.",
                output_root.display()
            )));
        }
        return Err(RegenError::Invalid(format!(
            "{} was converted with Delete While Packing: its converted files exist only in its BA2s, so it cannot {action}. Run a full conversion.",
            output_root.display()
        )));
    }
    Ok(())
}

/// A run whose Delete While Packing was interrupted gets its loose files back before it resumes.
pub fn restore_deleted_loose_tree(paths: &RegenPaths, options: &RegenOptions, runner: &Runner) -> Result<(), RegenError> {
    let workers = options.workers.unwrap_or_else(auto_conversion_worker_count);
    if restore_interrupted_pack(&paths.output_root, workers).map_err(RegenError::Invalid)? {
        runner.emit_log(LogLevel::Info, "Delete While Packing was interrupted: unpacked its files again");
    }
    Ok(())
}

/// True when the archives went straight to the deploy dir.
pub fn pack_existing_output(
    paths: &RegenPaths,
    options: &RegenOptions,
    resolved_workers: usize,
    runner: &Runner,
    steps: &dyn RegenBackend,
    delete_while_packing: Option<Arc<DeleteWhilePacking>>,
) -> Result<bool, RegenError> {
    refuse_partial_loose_tree(&paths.output_root, "repack it")?;
    let archive_output_dir: Option<PathBuf> = (options.deploy && options.direct_deploy_archives && !options.deploy_loose)
        .then(|| paths.deploy_data_dir.clone().unwrap_or_else(|| paths.target_data_dir.clone()));

    let sink_id = steps.create_sink(SinkConfig {
        mod_root: paths.output_root.clone(),
        emit_loose: true,
        enable_ba2: false,
        spill_dir: Some(paths.output_root.join("_sink_spills")),
        stream_archives: None,
        lz4_frames: false,
        asset_cache: regen_core::CacheMode::Off,
    })?;
    let unified = UnifiedOptions {
        asset_cache: options.asset_cache,
        archive_max_bytes: options.archive_max_bytes,
        ba2_compression_level: options.ba2_compression_level.map(i32::from),
        ba2_lz4: options.ba2_lz4,
        ba2_faster_archives: options.ba2_faster_archives,
        expanded_archives: options.ba2_mode == Ba2Mode::Expanded,
        archive_output_dir: archive_output_dir.clone(),
        fo4_ba2_target: options.fo4_ba2_target == "og",
        delete_while_packing,
        ..UnifiedOptions::default()
    };
    let pack = PackOptions {
        game: "fo4".into(),
        direct_pack_textures: true,
        direct_pack_all: true,
        texture_pack_workers: Some(resolved_workers),
        reconcile_workers: Some(resolved_workers),
    };
    let mut progress = runner_pack_log(runner);
    let packed = steps.finalize_sinks(sink_id, &paths.output_root, paths.archive_name(), &unified, &pack, &mut progress);
    steps.drop_sink(sink_id);
    packed?;
    Ok(archive_output_dir.is_some())
}

fn existing_post_request(paths: &RegenPaths, source_game: Game, source_plugin: PathBuf, workers: usize) -> PluginPortRequest {
    let output_parent = paths.output_root.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut request = PluginPortRequest::new(source_game, Game::Fo4, vec![source_plugin], output_parent);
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
        convert_terrain: false,
        convert_scripts: false,
        build_esp: true,
        conversion_workers: Some(workers),
        ..PluginPortOptions::default()
    };
    request.emit_authoring_yaml = false;
    request.diagnostics_root = Some(paths.diagnostics_root.clone().unwrap_or_else(|| paths.output_root.clone()));
    request
}

struct PostState {
    failures: Vec<String>,
    warnings: Vec<String>,
    request: Option<PluginPortRequest>,
    archives_already_deployed: bool,
    deployed: bool,
}

impl PostState {
    /// One post phase; failures the session recorded on the request move to `failures` (continue) or `warnings`.
    fn post_phase(
        &mut self,
        steps: &dyn RegenBackend,
        stage: ExistingPostStage,
        mod_root: &Path,
        runner: &Runner,
        options: &RegenOptions,
        mutate: impl FnOnce(&mut PluginPortRequest),
    ) -> Result<(), RegenError> {
        let request = self.request.as_mut().expect("session request");
        mutate(request);
        let result = steps.post_phase(stage, request, mod_root, runner, options.anim_text_data_native);
        let recorded = std::mem::take(&mut request.phase_failures);
        let target = if options.continue_on_error { &mut self.failures } else { &mut self.warnings };
        target.extend(recorded);
        result
    }

    fn continue_failures(&mut self, options: &RegenOptions) -> Option<&mut Vec<String>> {
        options.continue_on_error.then_some(&mut self.failures)
    }
}

#[allow(clippy::too_many_arguments)]
fn run_phases(
    paths: &RegenPaths,
    options: &RegenOptions,
    args: &ExistingPostArgs<'_>,
    runner: &Runner,
    steps: &dyn RegenBackend,
    timing: &SharedTiming,
    workers: usize,
    state: &mut PostState,
) -> Result<(), RegenError> {
    use ResumePhase::{Animtext, Lodgen, Modt, Offsets, Pack, Precombine, Previs};
    let start = args.start_phase;
    let mod_root = paths.output_root.as_path();
    runner.emit_log(
        LogLevel::Info,
        &format!("Resuming conversion from {}; outputs from this phase onward will be overwritten", start.label()),
    );

    let slice = post_slice(start);
    if !slice.is_empty() {
        let plugin_name = &args.plugin_names[0];
        let source_plugin = resolve_source_plugins(
            std::slice::from_ref(plugin_name),
            Some(&paths.source_data_dir),
            &paths.source_extracted_dir,
        )?
        .remove(0);
        let source_game = Game::from_str(crate::model::source_pairs::get_pair(args.pair_id).source_game).unwrap_or(Game::Fo76);
        let mut request = existing_post_request(paths, source_game, source_plugin, workers);
        steps.open_session(&mut request, plugin_name, mod_root, runner)?;
        request.options.continue_on_error = options.continue_on_error;
        state.request = Some(request);

        for (index, &stage) in slice.iter().enumerate() {
            use ExistingPostStage::*;
            // The start stage always runs; later optional stages run when their option is on.
            let wanted = |option: bool| index == 0 || option;
            match stage {
                Modt => {
                    state.post_phase(steps, stage, mod_root, runner, options, |_| {})?;
                    steps.repair_term_markers(state.request.as_ref().expect("session request"), runner)?;
                }
                CellOffsets => state.post_phase(steps, stage, mod_root, runner, options, |_| {})?,
                Precombines if wanted(options.build_precombines) => {
                    state.post_phase(steps, stage, mod_root, runner, options, |r| r.options.build_precombines = true)?
                }
                Previs if wanted(options.generate_previs) => {
                    state.post_phase(steps, stage, mod_root, runner, options, |r| r.options.generate_previs = true)?
                }
                PipboyMap => state.post_phase(steps, stage, mod_root, runner, options, |r| r.options.convert_textures = true)?,
                AnimText if wanted(options.generate_anim_text_data) => {
                    state.post_phase(steps, stage, mod_root, runner, options, |_| {})?
                }
                Precombines | Previs | AnimText => {}
            }
        }
    }

    if matches!(start, Modt | Offsets | Precombine | Previs | Animtext | Lodgen)
        && options.lod_mode.is_generated()
    {
        let lodgen = ExistingLodgen {
            paths,
            options,
            plugin_names: args.plugin_names,
            lod_settings: args.lod_settings,
            lod_worldspaces: args.lod_worldspaces,
            resolved_workers: workers,
            pair_id: args.pair_id,
        };
        let failures = state.continue_failures(options);
        run_runner_phase(runner, PHASE_LOD, LABEL_LOD, || steps.run_existing_lodgen(&lodgen, runner), failures)?;
    }

    if matches!(start, Modt | Offsets | Precombine | Previs | Animtext | Lodgen | Pack) && !options.deploy_loose {
        let mut direct = false;
        let failures = state.continue_failures(options);
        run_runner_phase(
            runner,
            PHASE_PACK,
            LABEL_PACK,
            || {
                direct = pack_existing_output(paths, options, workers, runner, steps, None)?;
                Ok(())
            },
            failures,
        )?;
        state.archives_already_deployed = direct;
    }

    if start != ResumePhase::Deploy {
        let deploy_dir = paths.deploy_data_dir.as_ref().unwrap_or(&paths.target_data_dir);
        let archive_dir = if state.archives_already_deployed { deploy_dir } else { mod_root };
        let (model_failures, model_warnings) = steps.leave_out_faulty_models(paths, archive_dir, invariant_worker_count(Some(workers)))?;
        state.failures.extend(model_failures);
        for warning in model_warnings {
            runner.emit_log(LogLevel::Warn, &warning);
            state.warnings.push(warning);
        }
    }
    if options.deep_invariants {
        runner.emit_status("Verifying generated mod output");
        let (invariant_failures, invariant_warnings) = steps.check_run_invariants(
            mod_root,
            false,
            args.plugin_names,
            invariant_worker_count(Some(workers)),
            state.archives_already_deployed || options.deploy_loose,
        )?;
        state.failures.extend(invariant_failures);
        state.warnings.extend(invariant_warnings);
        let (replacement_failures, replacement_warnings) = steps.check_no_vanilla_replacements(mod_root, paths)?;
        state.failures.extend(replacement_failures);
        state.warnings.extend(replacement_warnings);
    }

    if (state.failures.is_empty() || options.continue_on_error) && options.deploy {
        for plugin in existing_plugin_paths(paths, args.plugin_names) {
            steps.check_unique_form_ids(&plugin)?;
        }
        let deploy = DeployPostArgs {
            archives_already_deployed: state.archives_already_deployed,
            update_runtime_ini: options.update_runtime_ini,
            register_runtime_archives: should_register_runtime_archives(options),
            swap_labels: None,
            deploy_loose: options.deploy_loose,
            no_plugin: false,
        };
        run_runner_phase(
            runner,
            PHASE_DEPLOY,
            LABEL_DEPLOY,
            || steps.deploy_post_steps(paths, args.plugin_names, timing, &deploy),
            None,
        )?;
        state.deployed = true;
    }
    Ok(())
}
pub fn run_existing_post_phases(
    paths: &RegenPaths,
    options: &RegenOptions,
    args: &ExistingPostArgs<'_>,
    runner: &Runner,
    steps: &dyn RegenBackend,
) -> Result<RegenResult, RegenError> {
    restore_deleted_loose_tree(paths, options, runner)?;
    refuse_deleted_loose_tree(&paths.output_root, "resume from a later phase")?;
    let started = Instant::now();
    let timing: SharedTiming = args.timing.clone().unwrap_or_else(|| Arc::new(Mutex::new(TimingReport::new())));
    let output_root = paths.output_root.clone();
    let diagnostics_root = paths.diagnostics_root.clone().unwrap_or_else(|| output_root.clone());
    crate::util::named_fs::create_dir_all(&output_root)?;
    crate::util::named_fs::create_dir_all(&diagnostics_root)?;
    let workers = options.workers.unwrap_or_else(auto_conversion_worker_count);
    let mut state = PostState {
        failures: Vec::new(),
        warnings: Vec::new(),
        request: None,
        archives_already_deployed: false,
        deployed: false,
    };

    let outcome = run_phases(paths, options, args, runner, steps, &timing, workers, &mut state);
    let reports = outcome
        .is_err()
        .then(|| steps.write_conversion_reports(&timing, None, &diagnostics_root, started.elapsed().as_secs_f64()));
    if let Some(request) = state.request.as_mut() {
        // `request.phase_failures` mirrors `failures` or `warnings`, whichever the run mode keeps.
        request.phase_failures = if options.continue_on_error { state.failures.clone() } else { state.warnings.clone() };
        steps.close_session(request);
    }
    outcome?;
    if let Some(reports) = reports {
        reports?;
    }

    let elapsed = started.elapsed().as_secs_f64();
    runner.emit_status("Writing conversion reports");
    steps.write_conversion_reports(&timing, None, &diagnostics_root, elapsed)?;
    let mut exit_code = if state.failures.is_empty() { 0 } else { 2 };
    if exit_code == 0 && options.max_seconds.is_some_and(|limit| elapsed > limit as f64) {
        exit_code = 3;
    }
    Ok(RegenResult {
        exit_code,
        output_root,
        elapsed_seconds: elapsed,
        deployed: state.deployed,
        failures: state.failures,
        warnings: state.warnings,
    })
}
