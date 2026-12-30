use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use conversion_native::api::sinks::{self, SinkConfig, StreamArchivesConfig};
use conversion_native::run::{OwnedRun, RunConfig};
use conversion_native::game::Game;
use esp_authoring_core::plugin_runtime::ParsedPlugin;
use regen_core::{Access, BoxError, Graph, Hooks, Outcome, Resource, StageCx, StageId, StageSpec, StageStatus};
use serde_json::{Value, json};

use crate::api::{FinalReport, LogLevel, PhaseProgress, PhaseStatus};
use crate::model::models::{ConversionContext, ConversionSummary, PluginPortOptions, PluginPortRequest, RunResult};
use crate::unified::context::UnifiedCtx;
use crate::unified::delete_packed::DeleteWhilePacking;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::{PhaseFailures, PostPhasePolicy, Runner, run_post_phase_with};
use crate::unified::pack::{
    DEFAULT_ARCHIVE_MAX_BYTES, PackOptions, PackProgressEvent, STREAM_ARCHIVES_MARKER, STREAM_LOOSE_PREFIXES,
    SPILL_RESERVED_FILES, STREAM_PREFIXES, STREAM_RESERVED_FILES, StarfieldPackOptions, finalize_sinks_for_mod, finalize_streamed_archives,
    pack_fo4_starfield_archives,
};
use crate::unified::post::collision::{collision_meshes_root, run_collision_validation};
use crate::unified::post::inputs::PostInputs;
use crate::unified::post::plugin_finalize::FinalizeEnv;
use crate::unified::post::precombine_previs::PrecombineState;
use crate::unified::post::table::{
    Body, DriverStage, PostEnv, PostGate, PostPhase, Step, is_tales_stage, planned_labels, post_steps, run_body,
};
use crate::unified::post::{anim_text, catalogs, plugin_finalize, precombine_previs};
use crate::unified::record::setup::{build_context, native_run_config};
use crate::unified::record::summary::merge_summary;
use crate::unified::record::track::NativeSeams;
use crate::unified::signals::TrackSignals;
use crate::unified::sources::{
    preflight_legacy_packs, resolved_mod_root, restore_fo76_curve_tables, snapshot_fo76_source_plugins,
};
use crate::unified::timing::record_timing;
use crate::unified::waves::mirror::RunStateMirror;
use crate::asset_plan::pair::{AssetWaveToggles, requires_fo76_behavior_animtext, wave_plan_for};
use crate::unified::waves::runs::AssetRuns;
use crate::unified::waves::summary::merge_asset_failure_logs;
use crate::unified::waves::track::{AssetAggregate, AssetTrackArgs, AssetTrackParams, planned_asset_phases_for, run_native_asset_track};

const MIRROR_HEARTBEAT: Duration = Duration::from_secs(30);

/// Gets the final plugin's LOD records when Finalize Plugin Records kept them (LOD then reads no ESM).
/// The last argument is the run's archive: LOD files go to it as they are written.
pub type LodHook<'a> =
    Box<dyn FnOnce(&Path, &Runner, Option<Arc<ParsedPlugin>>, Option<Arc<dyn regen_core::ArchiveSink>>) -> Result<(), String> + Send + Sync + 'a>;
/// Receives the live record run, when there is one (`save_target` needs it).
pub type LandCacheFn<'a> = dyn Fn(&ConversionContext, Option<&OwnedRun>) -> bool + Send + Sync + 'a;
pub type LandCacheHook<'a> = Box<LandCacheFn<'a>>;

pub struct UnifiedOptions<'a> {
    pub enable_ba2: bool,
    pub archive_max_bytes: u64,
    pub ba2_compression_level: Option<i32>,
    pub ba2_lz4: bool,
    pub ba2_faster_archives: bool,
    pub max_asset_failures: Option<usize>,
    pub serialize_tracks: bool,
    pub asset_conversion_workers: Option<usize>,
    pub expanded_archives: bool,
    pub archive_output_dir: Option<PathBuf>,
    /// `true` packs OG (v1) archives, `false` (default) next-gen ones.
    pub fo4_ba2_target: bool,
    /// `None` = every archive label; `Some(vec![])` packs none.
    pub archive_labels: Option<Vec<String>>,
    pub lod_hook: Option<LodHook<'a>>,
    pub land_cache_hook: Option<LandCacheHook<'a>>,
    pub record_preflight_complete: bool,
    pub stream_archives: bool,
    pub asset_cache: regen_core::CacheMode,
    /// Before packing, deletes stored outputs no stage of this run stored; set only for a run of the whole plan.
    pub remove_stale_outputs: bool,
    pub delete_while_packing: Option<Arc<DeleteWhilePacking>>,
}

impl Default for UnifiedOptions<'_> {
    fn default() -> Self {
        Self {
            enable_ba2: true,
            archive_max_bytes: DEFAULT_ARCHIVE_MAX_BYTES,
            ba2_compression_level: None,
            ba2_lz4: false,
            ba2_faster_archives: false,
            max_asset_failures: None,
            serialize_tracks: true,
            asset_conversion_workers: None,
            expanded_archives: true,
            archive_output_dir: None,
            fo4_ba2_target: false,
            archive_labels: None,
            lod_hook: None,
            land_cache_hook: None,
            record_preflight_complete: false,
            stream_archives: false,
            asset_cache: regen_core::CacheMode::Off,
            remove_stale_outputs: false,
            delete_while_packing: None,
        }
    }
}

impl UnifiedOptions<'_> {
    /// The sink archives every write as it lands (loose copy kept) and the pack join finalizes from the spills.
    /// Starfield LZ4, custom compression levels, the Starfield tail and Delete While Packing pack from the loose tree (spills
    /// hold every file twice); stream mode has its own in-place archives.
    pub fn spill_archives(&self, target_game: Game) -> bool {
        self.enable_ba2 && self.delete_while_packing.is_none() && !self.stream_archives && !self.ba2_lz4 && self.ba2_compression_level.is_none() && target_game == Game::Fo4
    }
}

pub struct UnifiedRunResult {
    pub summary: ConversionSummary,
    pub run_result: RunResult,
    pub planned_archives: Vec<PathBuf>,
}

pub struct RecordTrackArgs<'a> {
    pub request: &'a PluginPortRequest,
    pub ctx: &'a mut UnifiedCtx,
    pub signals: &'a TrackSignals,
    pub failures: &'a PhaseFailures,
    pub sink_id: u64,
    pub land_cache_hook: Option<&'a LandCacheFn<'a>>,
    pub runner: &'a Runner<'a>,
}

pub struct PackJob<'a> {
    pub sink_id: u64,
    pub mod_root: &'a Path,
    pub mod_name: &'a str,
    pub target_game: Game,
    pub conversion_workers: Option<usize>,
    pub opts: &'a UnifiedOptions<'a>,
}

pub trait UnifiedBackend: Sync {
    fn snapshot_sources(&self, request: &mut PluginPortRequest, runner: &Runner) -> UnifiedResult<()> {
        snapshot_fo76_source_plugins(request, runner)
    }
    fn preflight_legacy_packs(&self, request: &PluginPortRequest, runner: &Runner) -> UnifiedResult<()> {
        preflight_legacy_packs(request, runner)
    }
    fn restore_curve_tables(&self, request: &PluginPortRequest, runner: &Runner) -> UnifiedResult<()> {
        restore_fo76_curve_tables(request, runner)
    }
    fn create_sink(&self, config: SinkConfig) -> UnifiedResult<u64> {
        sinks::create_sink(config).map_err(native)
    }
    fn seal_streamed(&self, sink_id: u64) -> UnifiedResult<()> {
        sinks::sink_seal_streamed(sink_id).map_err(native)
    }
    fn spill_archive(&self, sink_id: u64) -> Option<Arc<dyn regen_core::ArchiveSink>> {
        sinks::sink_spill_archive(sink_id).ok().flatten()
    }
    fn abort_sink(&self, sink_id: u64) {
        let _ = sinks::sink_abort(sink_id);
    }
    fn drop_sink(&self, sink_id: u64) -> bool {
        sinks::drop_sink(sink_id).is_ok()
    }
    fn build_context(&self, request: &PluginPortRequest, runner: &Runner) -> UnifiedResult<UnifiedCtx> {
        build_context(request, runner)
    }
    /// Must release every gate (`TrackSignals::release_record_failed`) before returning an error.
    fn run_record_track(&self, args: RecordTrackArgs) -> UnifiedResult<()> {
        crate::unified::record::track::run_native_record_track(args, &NativeSeams::default())
    }
    fn run_asset_track(&self, args: &AssetTrackArgs) -> UnifiedResult<Option<AssetRuns>> {
        run_native_asset_track(args)
    }
    fn drop_asset_runs(&self, runs: AssetRuns) {
        drop(runs);
    }
    fn run_config(&self, request: &PluginPortRequest, ctx: &mut UnifiedCtx) -> UnifiedResult<RunConfig> {
        native_run_config(request, ctx)
    }
    fn post_body(&self, phase: &PostPhase, env: &PostEnv) -> UnifiedResult<()> {
        run_body(phase, env)
    }
    fn finalize_plugin_records(
        &self,
        env: &FinalizeEnv,
        runner: &Runner,
        mod_root: &Path,
        source_plugin: &Path,
    ) -> UnifiedResult<()> {
        plugin_finalize::finalize_plugin_records(env, runner, mod_root, source_plugin)
    }
    fn build_precombines(&self, env: &FinalizeEnv, runner: &Runner, mod_root: &Path) -> UnifiedResult<PrecombineState> {
        precombine_previs::build_precombines(env, runner, mod_root)
    }
    fn generate_previs(
        &self,
        env: &FinalizeEnv,
        runner: &Runner,
        mod_root: &Path,
        state: PrecombineState,
    ) -> UnifiedResult<()> {
        precombine_previs::generate_previs(env, runner, mod_root, state)
    }
    fn anim_text(
        &self,
        ctx: &UnifiedCtx,
        runner: &Runner,
        force_native: bool,
        archive: Option<Arc<dyn regen_core::ArchiveSink>>,
    ) -> UnifiedResult<()> {
        anim_text::run_anim_text_data_generation(ctx, runner, force_native, archive)
    }
    fn write_esm(&self, env: &FinalizeEnv, runner: &Runner, mod_root: &Path) -> UnifiedResult<()> {
        plugin_finalize::write_esm(env, runner, mod_root)
    }
    fn remove_legacy_catalogs(&self, mod_root: &Path) {
        catalogs::remove_legacy_tales_catalogs(mod_root);
    }
    fn collision_validation(&self, meshes_root: &Path, report_dir: &Path, runner: &Runner, workers: Option<usize>) {
        run_collision_validation(meshes_root, report_dir, runner, workers);
    }
    /// `progress(message, completed, total)` per native pack event.
    fn pack(&self, job: &PackJob, progress: &mut dyn FnMut(&str, usize, usize)) -> UnifiedResult<Vec<PathBuf>> {
        let opts = job.opts;
        let mut forward = |event: &PackProgressEvent| {
            progress(&event.message, event.completed, event.total);
            true
        };
        if opts.stream_archives {
            let plans =
                finalize_streamed_archives(job.sink_id, job.mod_root, job.mod_name, "fo4", job.conversion_workers, &mut forward)?;
            // The sink keeps these archives open until the run ends.
            if let Some(delete) = &opts.delete_while_packing {
                plans.iter().for_each(|plan| delete.queue(&job.mod_root.join(&plan.output_name), &plan.entries));
            }
            return Ok(plans.into_iter().map(|plan| job.mod_root.join(plan.output_name)).collect());
        }
        if job.target_game == Game::Starfield {
            let starfield = StarfieldPackOptions {
                mod_name: Some(job.mod_name.to_string()),
                archive_max_bytes: opts.archive_max_bytes,
                archive_output_dir: opts.archive_output_dir.clone(),
                expanded_archives: opts.expanded_archives,
                ba2_compression_level: opts.ba2_compression_level.map(|level| level.max(0) as u32),
            };
            let archive_root = opts.archive_output_dir.as_deref().unwrap_or(job.mod_root);
            let plans = pack_fo4_starfield_archives(job.mod_root, &starfield, &mut forward)?;
            if let Some(delete) = &opts.delete_while_packing {
                plans.iter().for_each(|plan| delete.queue(&archive_root.join(&plan.output_name), &plan.entries));
            }
            return Ok(plans.into_iter().map(|plan| archive_root.join(plan.output_name)).collect());
        }
        let spill = opts.spill_archives(job.target_game);
        let pack = PackOptions {
            game: "fo4".to_owned(),
            direct_pack_textures: !spill,
            direct_pack_all: job.opts.enable_ba2 && !spill,
            texture_pack_workers: job.conversion_workers,
            reconcile_workers: job.conversion_workers,
        };
        finalize_sinks_for_mod(job.sink_id, job.mod_root, job.mod_name, opts, &pack, &mut forward)
    }
}

pub struct NativeBackend;
impl UnifiedBackend for NativeBackend {}

fn native(err: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(err.to_string())
}

pub fn run_unified(request: &mut PluginPortRequest, runner: &Runner, opts: UnifiedOptions) -> UnifiedResult<UnifiedRunResult> {
    run_unified_with(request, runner, opts, &NativeBackend)
}

pub fn toggles_from_options(options: &PluginPortOptions) -> AssetWaveToggles {
    AssetWaveToggles {
        nifs: options.convert_nifs,
        textures: options.convert_textures,
        materials: options.convert_materials,
        havok: options.convert_havok,
        drivers: options.synthesize_drivers,
        sounds: options.copy_sounds,
        animations: options.convert_animations,
    }
}

pub fn apply_pack_progress(progress: &mut PhaseProgress, message: &str, completed: usize, total: usize) {
    let before_files = |rest: &str| rest.split(" files=").next().unwrap_or_default().to_string();
    progress.current_item = if let Some(rest) = message.strip_prefix("Packing archive ") {
        before_files(rest)
    } else if let Some(rest) = message.strip_prefix("Archive packed native: name=") {
        format!("Packed {}", before_files(rest))
    } else {
        format!("Packing {total} BA2 archives")
    };
    if completed > 0 {
        progress.total_items = total as u64;
        progress.completed_items = if total > 0 { completed.min(total) } else { completed } as u64;
    } else {
        progress.total_items = 0;
        progress.completed_items = 0;
    }
}

fn detail_timing(ctx: Option<&UnifiedCtx>, name: &str, elapsed: f64, extra: &[(&str, Value)]) {
    let Some(ctx) = ctx else { return };
    let mut fields = vec![("scope", json!("detail")), ("parent", json!("run_unified"))];
    fields.extend_from_slice(extra);
    record_timing(ctx, name, elapsed, &fields);
}

fn status(value: &str) -> (&'static str, Value) {
    ("status", json!(value))
}

/// Releases every gate if the record track unwinds, so the asset thread is never left waiting.
struct ReleaseOnUnwind<'a>(&'a TrackSignals);

impl Drop for ReleaseOnUnwind<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.release_record_failed();
        }
    }
}

/// Stops the mirror loop on every exit (a panic included), else the thread scope never joins.
struct FinishMirror<'m, 'a>(&'m RunStateMirror<'a>, bool);

impl FinishMirror<'_, '_> {
    fn finish(&mut self, status: &str) {
        self.1 = true;
        self.0.finish(status);
    }
}

impl Drop for FinishMirror<'_, '_> {
    fn drop(&mut self) {
        if !self.1 {
            self.0.finish("failed");
        }
    }
}

fn record_track(backend: &dyn UnifiedBackend, args: RecordTrackArgs) -> UnifiedResult<()> {
    let signals = args.signals;
    let _guard = ReleaseOnUnwind(signals);
    let result = backend.run_record_track(args);
    match &result {
        Err(_) => signals.release_record_failed(),
        Ok(()) => {
            signals.record_done.publish(());
            signals.release_pending();
        }
    }
    result
}

pub fn run_unified_with(
    request: &mut PluginPortRequest,
    runner: &Runner,
    mut opts: UnifiedOptions,
    backend: &dyn UnifiedBackend,
) -> UnifiedResult<UnifiedRunResult> {
    if opts.stream_archives
        && (!opts.enable_ba2
            || opts.expanded_archives
            || opts.archive_labels.is_some()
            || opts.archive_output_dir.is_some()
            || opts.ba2_compression_level.is_some()
            || opts.ba2_lz4
            || (request.source_game, request.target_game) != (Game::Fo76, Game::Fo4))
    {
        return Err(UnifiedError::Invalid(
            "stream_archives needs a fo76->fo4 full build packing next-gen packed archives into the mod root \
             (no expanded archives, label swap, direct deploy or custom compression)"
                .into(),
        ));
    }
    backend.snapshot_sources(request, runner)?;
    let preflight_started = Instant::now();
    if !opts.record_preflight_complete {
        backend.preflight_legacy_packs(request, runner)?;
    }
    let preflight_elapsed = preflight_started.elapsed().as_secs_f64();
    if request.nif_record_inputs.is_none() {
        backend.restore_curve_tables(request, runner)?;
    }
    let toggles = toggles_from_options(&request.options);
    let mod_root = resolved_mod_root(request)?;
    crate::util::named_fs::create_dir_all(&mod_root)?;
    let diagnostics_root = request.diagnostics_root.clone().unwrap_or_else(|| mod_root.clone());
    crate::util::named_fs::create_dir_all(&diagnostics_root)?;
    if opts.asset_cache != regen_core::CacheMode::Off || opts.remove_stale_outputs {
        regen_core::cache::begin_run(&mod_root)?;
    }
    let run_start = if opts.remove_stale_outputs { Some(regen_core::cache::snapshot_receipts(&mod_root)?) } else { None };
    let sink_started = Instant::now();

    let archive_base_name = request
        .archive_base_name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| mod_root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let stream_files =
        [mod_root.join(format!("{archive_base_name} - Main.ba2")), mod_root.join(format!("{archive_base_name} - Textures.ba2"))];
    let stream_config = if opts.stream_archives {
        // Tells repack/upgrade paths that data/ is not the whole output.
        let marker = json!({"streamed": STREAM_PREFIXES, "loose": STREAM_LOOSE_PREFIXES});
        crate::util::named_fs::write(mod_root.join(STREAM_ARCHIVES_MARKER), marker.to_string())?;
        Some(StreamArchivesConfig {
            gnrl_archive: stream_files[0].clone(),
            dx10_archive: stream_files[1].clone(),
            reserved_files: STREAM_RESERVED_FILES,
            stream_prefixes: STREAM_PREFIXES.iter().map(|s| s.to_string()).collect(),
            loose_prefixes: STREAM_LOOSE_PREFIXES.iter().map(|s| s.to_string()).collect(),
            og: opts.fo4_ba2_target,
            keep_loose: false,
        })
    } else if opts.spill_archives(request.target_game) && !opts.expanded_archives && opts.archive_labels.is_none() {
        // One archive of each kind: written where it ends up, so packing needs no second copy of it.
        let archive_root = opts.archive_output_dir.as_deref().unwrap_or(&mod_root);
        Some(StreamArchivesConfig {
            gnrl_archive: archive_root.join(format!("{archive_base_name} - Main.ba2.spill")),
            dx10_archive: archive_root.join(format!("{archive_base_name} - Textures.ba2.spill")),
            reserved_files: SPILL_RESERVED_FILES,
            stream_prefixes: Vec::new(),
            loose_prefixes: Vec::new(),
            og: opts.fo4_ba2_target,
            keep_loose: true,
        })
    } else {
        None
    };
    let sink_id = backend.create_sink(SinkConfig {
        mod_root: mod_root.clone(),
        spill_dir: Some(mod_root.join("_sink_spills")),
        emit_loose: true,
        enable_ba2: opts.spill_archives(request.target_game),
        stream_archives: stream_config,
        lz4_frames: opts.ba2_faster_archives,
        asset_cache: opts.asset_cache,
    })?;
    let sink_elapsed = sink_started.elapsed().as_secs_f64();

    let lod_hook = opts.lod_hook.take();
    // Gates that need the finished record track (anim-text from converted profiles) are settled by `JoinTracks`.
    let mut early_gate = PostGate::for_request(request, true, lod_hook.is_some(), opts.enable_ba2);
    early_gate.anim_text = request.options.generate_anim_text_data;
    runner.plan_phases("post", planned_labels(&post_steps(), &early_gate, &request.options).len());
    // The asset track refines this once its waves are built; planning it now keeps the overall total steady.
    let wave_plan = wave_plan_for(request.source_game.as_str(), request.target_game.as_str());
    runner.plan_phases("assets", planned_asset_phases_for(toggles, &wave_plan));
    let land_cache_hook = opts.land_cache_hook.take();
    let failures = PhaseFailures::new();
    let signals = TrackSignals::new();
    let mut ctx_slot: Option<UnifiedCtx> = None;
    let mut asset_runs: Option<AssetRuns> = None;
    let mut plans: Vec<PathBuf> = Vec::new();
    let mirror = RunStateMirror::new(diagnostics_root.join("run_state.json"), || signals.record_label(), MIRROR_HEARTBEAT);
    mirror.start();

    let result = std::thread::scope(|scope| {
        scope.spawn(|| mirror.run_loop());
        let mut finish = FinishMirror(&mirror, false);
        let run = Run {
            request: &*request,
            runner,
            opts: &opts,
            backend,
            signals: &signals,
            failures: &failures,
            mirror: &mirror,
            toggles,
            mod_root: &mod_root,
            diagnostics_root: &diagnostics_root,
            archive_base_name: &archive_base_name,
            sink_id,
            land_cache_hook: land_cache_hook.as_deref(),
            run_start: run_start.as_ref(),
        };
        let result = run.execute(lod_hook, &mut ctx_slot, &mut asset_runs, &mut plans, preflight_elapsed, sink_elapsed, &mut finish);
        if result.is_err() {
            backend.abort_sink(sink_id);
            let started = Instant::now();
            finish.finish("failed");
            detail_timing(
                ctx_slot.as_ref(),
                "unified_mirror_finish_failed",
                started.elapsed().as_secs_f64(),
                &[status("failed")],
            );
        }
        result
    });

    let ctx = ctx_slot.as_ref();
    if let Some(runs) = asset_runs.take() {
        let started = Instant::now();
        backend.drop_asset_runs(runs);
        detail_timing(ctx, "unified_final_asset_runs_drop", started.elapsed().as_secs_f64(), &[]);
    }
    let started = Instant::now();
    let dropped = backend.drop_sink(sink_id);
    if opts.stream_archives {
        // After the drop closes them: a failed run's archives are partial, and one no plan sealed is stale.
        let sealed: Vec<&std::ffi::OsStr> =
            if result.is_ok() { plans.iter().filter_map(|p| p.file_name()).collect() } else { Vec::new() };
        for archive in &stream_files {
            if !archive.file_name().is_some_and(|name| sealed.contains(&name)) {
                let _ = std::fs::remove_file(archive);
            }
        }
    }
    detail_timing(
        ctx,
        "unified_final_sink_drop",
        started.elapsed().as_secs_f64(),
        &[status(if dropped { "ok" } else { "failed" })],
    );
    request.phase_failures.extend(failures.snapshot());
    result
}

struct Run<'a> {
    request: &'a PluginPortRequest,
    runner: &'a Runner<'a>,
    opts: &'a UnifiedOptions<'a>,
    backend: &'a dyn UnifiedBackend,
    signals: &'a TrackSignals,
    failures: &'a PhaseFailures,
    mirror: &'a RunStateMirror<'a>,
    toggles: AssetWaveToggles,
    mod_root: &'a Path,
    diagnostics_root: &'a Path,
    archive_base_name: &'a str,
    sink_id: u64,
    land_cache_hook: Option<&'a LandCacheFn<'a>>,
    run_start: Option<&'a regen_core::cache::RunStart>,
}

struct Shared<'a, 's> {
    run: Run<'a>,
    ctx: RwLock<UnifiedCtx>,
    aggregate: AssetAggregate,
    asset_runs: Mutex<&'s mut Option<AssetRuns>>,
    plans: Mutex<&'s mut Vec<PathBuf>>,
    has_lod_hook: bool,
    /// Opened by the first post stage that reads a plugin; closed before LOD.
    post_inputs: Mutex<Option<Arc<PostInputs>>>,
    /// Tales stages that failed; the run stops at Pack BA2 with all of them, not at the first.
    tales_failures: PhaseFailures,
}

struct PostPlan {
    run_config: RunConfig,
    gate: PostGate,
    policy: PostPhasePolicy,
    weapon_profiles: bool,
    requested: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// `stage:<label>` asset taps around every graph stage; off unless `MK_REGEN_TAP_ASSETS` names them.
struct StageTaps<'r>(&'r Path);

impl<C> Hooks<C> for StageTaps<'_> {
    fn around(&self, _: &C, id: StageId, run: &mut dyn FnMut() -> StageStatus) -> StageStatus {
        if !regen_taps::assets::wants(&format!("stage:{}", id.label())) {
            return run();
        }
        let tap = regen_taps::assets::stage("stage", id.label(), self.0, || json!({"stage": id.label()}));
        let status = run();
        tap.finish(status != StageStatus::Failed);
        status
    }
}

type StageResult = Result<Outcome, BoxError>;

impl Run<'_> {
    #[allow(clippy::too_many_arguments)] // out-slots; they go when the run owns its state
    fn execute(
        self,
        lod_hook: Option<LodHook<'_>>,
        ctx_slot: &mut Option<UnifiedCtx>,
        asset_runs: &mut Option<AssetRuns>,
        plans: &mut Vec<PathBuf>,
        preflight_elapsed: f64,
        sink_elapsed: f64,
        finish: &mut FinishMirror,
    ) -> UnifiedResult<UnifiedRunResult> {
        let (request, runner, mod_root) = (self.request, self.runner, self.mod_root);
        let ctx = self.backend.build_context(request, runner)?;
        let preflight_status = if self.opts.record_preflight_complete { "skipped" } else { "ok" };
        detail_timing(Some(&ctx), "unified_initial_preflight", preflight_elapsed, &[status(preflight_status)]);
        detail_timing(Some(&ctx), "unified_sink_creation", sink_elapsed, &[status("ok")]);

        let shared = Shared {
            has_lod_hook: lod_hook.is_some(),
            run: self,
            ctx: RwLock::new(ctx),
            aggregate: AssetAggregate::default(),
            asset_runs: Mutex::new(asset_runs),
            plans: Mutex::new(plans),
            post_inputs: Mutex::new(None),
            tales_failures: PhaseFailures::new(),
        };
        let ran = graph(&shared, lod_hook).and_then(|graph| match graph.run(&shared, &StageTaps(shared.run.mod_root)) {
            Ok(_) => Ok(()),
            Err(error) => Err(error.downcast::<UnifiedError>().unwrap_or_else(UnifiedError::Stage)),
        });
        let Shared { ctx, plans, run, tales_failures, .. } = shared;
        let ctx: &UnifiedCtx = ctx_slot.insert(ctx.into_inner().unwrap_or_else(|e| e.into_inner()));
        plugin_finalize::write_unfinalized_plugin(ctx, runner);
        // Once, after every step that can take a keyed id (the post steps add records to the written plugin).
        if let Some(ids) = lock(&ctx.converter_ids).as_ref()
            && let Err(error) = conversion_native::window_ids::write_run_ids(&ctx.mod_path, ids)
        {
            runner.emit_log(LogLevel::Warn, &format!("converter ids: {}: {error}", conversion_native::window_ids::RUN_IDS_FILE));
        }
        ran?;
        plugin_finalize::check_unique_form_ids(&mod_root.join(&ctx.conversion.output_plugin_name))?;
        // Loose-file runs have no Pack BA2 stage to stop at.
        tales_failed(&tales_failures)?;
        if request.source_game == Game::Fo76 && request.target_game == Game::Fo4
            && request.options.translate_records && request.options.build_esp && request.options.convert_nifs
            && run.failures.snapshot().is_empty() && lock(&ctx.summary).esp_built
            && let Some(products) = run.signals.fixups_done.get()
            && let Some(conversion) = &products.conversion
        {
            let converted = mod_root.join(&conversion.output_plugin_name);
            if source_vfs::is_file(&converted) {
                crate::unified::nif_record_inputs::NifRecordInputs::save(
                    mod_root, &ctx.source_plugin_path, &converted, &conversion.addon_index_map, &products.decisions,
                )?;
            }
        }
        let plans = plans.into_inner().unwrap_or_else(|e| e.into_inner());

        let started = Instant::now();
        let summary = ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).clone();
        runner.emit_complete(
            &request.output_root.to_string_lossy(),
            &FinalReport { conversion_summary: Some(summary), ..Default::default() },
        );
        finish.finish("done");
        detail_timing(
            Some(ctx),
            "unified_completion_emit_and_mirror_finish",
            started.elapsed().as_secs_f64(),
            &[status("done")],
        );
        Ok(UnifiedRunResult {
            summary: ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            run_result: ctx.run_result.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            planned_archives: plans.clone(),
        })
    }
}

/// Tracks stay serial unless the run asked for concurrent tracks (the asset track then waits on the record track's
/// gates itself). Post phases may size their work to the whole pool and have no memory budget yet, so they hold
/// `Workers` and run one at a time in table order.
fn graph<'g, 'a, 's>(
    shared: &'g Shared<'a, 's>,
    lod_hook: Option<LodHook<'a>>,
) -> UnifiedResult<Graph<'g, Shared<'a, 's>>> {
    let invalid = |error: regen_core::GraphError| UnifiedError::Invalid(error.to_string());
    let mut graph: Graph<'g, Shared<'a, 's>> = Graph::new();
    let serialize = shared.run.opts.serialize_tracks;
    graph
        .add(StageSpec::new(StageId::RecordTrack).uses(Resource::TargetPlugin, Access::Write), |cx: &StageCx<Shared>| {
            cx.ctx.record_stage(cx)
        })
        .map_err(invalid)?;
    let asset_inputs: &[StageId] = if serialize { &[StageId::RecordTrack] } else { &[] };
    graph
        .add(StageSpec::new(StageId::AssetTrack).reads(asset_inputs).uses(Resource::Sink, Access::Write), |cx: &StageCx<Shared>| {
            cx.ctx.asset_stage()
        })
        .map_err(invalid)?;
    graph
        .add(StageSpec::new(StageId::JoinTracks).reads(&[StageId::RecordTrack, StageId::AssetTrack]), |cx: &StageCx<Shared>| {
            cx.ctx.join_stage(cx)
        })
        .map_err(invalid)?;
    let mut lod_hook = lod_hook;
    let mut post_ids = Vec::new();
    for step in post_steps() {
        let id = step.id();
        let mut spec =
            StageSpec::new(id).reads(&[StageId::JoinTracks]).reads(step.reads()).uses(Resource::Workers, Access::Write);
        if id == StageId::GeneratePrevis {
            spec = spec.reads(&[StageId::BuildPrecombines]);
        }
        if id == StageId::PackBa2 {
            spec = spec.reads(&post_ids);
        }
        let hook = if id == StageId::GenerateLod { lod_hook.take() } else { None };
        graph.add(spec, move |cx: &StageCx<Shared>| cx.ctx.post_stage(cx, step, hook)).map_err(invalid)?;
        post_ids.push(id);
    }
    Ok(graph)
}

impl Shared<'_, '_> {
    fn record_stage(&self, cx: &StageCx<Shared>) -> StageResult {
        let run = &self.run;
        let mut ctx = self.ctx.write().unwrap_or_else(|e| e.into_inner());
        let args = RecordTrackArgs {
            request: run.request,
            ctx: &mut ctx,
            signals: run.signals,
            failures: run.failures,
            sink_id: run.sink_id,
            land_cache_hook: run.land_cache_hook,
            runner: run.runner,
        };
        record_track(run.backend, args)?;
        cx.publish(Instant::now());
        Ok(Outcome::Done)
    }

    fn asset_stage(&self) -> StageResult {
        let run = &self.run;
        let args = AssetTrackArgs {
            signals: run.signals,
            runner: run.runner,
            params: AssetTrackParams {
                toggles: run.toggles,
                defer: !run.opts.serialize_tracks,
                diagnostics_root: run.diagnostics_root,
                max_asset_failures: run.opts.max_asset_failures,
                asset_conversion_workers: run.opts.asset_conversion_workers,
                continue_on_error: run.request.options.continue_on_error,
            },
            sink_id: Some(run.sink_id),
            failures: run.failures,
            aggregate: &self.aggregate,
            mirror: Some(run.mirror),
        };
        let runs = if run.opts.serialize_tracks {
            run.backend.run_asset_track(&args)?
        } else {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run.backend.run_asset_track(&args)))
                .unwrap_or_else(|_| Err(UnifiedError::AssetTrack("asset track thread panicked".into())))?
        };
        // Concurrent tracks: a failed record track discards the asset runs unseen.
        if !run.signals.record_failed() {
            **lock(&self.asset_runs) = runs;
        }
        Ok(Outcome::Done)
    }

    fn join_stage(&self, cx: &StageCx<Shared>) -> StageResult {
        let run = &self.run;
        let (request, runner, backend) = (run.request, run.runner, run.backend);
        let mut ctx = self.ctx.write().unwrap_or_else(|e| e.into_inner());
        if !run.opts.serialize_tracks
            && let Some(record_end) = cx.input::<Instant>(StageId::RecordTrack)?
        {
            let join_elapsed = record_end.elapsed().as_secs_f64();
            detail_timing(Some(&ctx), "unified_asset_thread_join_wait", join_elapsed, &[("overlaps", json!("asset_track"))]);
        }
        let aggregate = &self.aggregate;
        merge_summary(&mut ctx.summary.lock().unwrap_or_else(|e| e.into_inner()), &aggregate.summary.lock().unwrap_or_else(|e| e.into_inner()));
        merge_asset_failure_logs(
            &mut ctx.run_result.lock().unwrap_or_else(|e| e.into_inner()),
            &aggregate.failure_lines.lock().unwrap_or_else(|e| e.into_inner()),
        );
        let asset_timing = std::mem::take(&mut aggregate.timing.lock().unwrap_or_else(|e| e.into_inner()).events);
        ctx.timing.lock().unwrap_or_else(|e| e.into_inner()).events.extend(asset_timing);
        if run.opts.stream_archives {
            // LOD and item icons read streamed textures from these archives.
            backend.seal_streamed(run.sink_id)?;
        }

        let run_config = backend.run_config(request, &mut ctx)?;
        let options = &request.options;
        let weapon_profiles = ctx.fnv_legacy.weapon_animation_profiles.load(Ordering::SeqCst)
            || ctx.fnv_legacy.skyrim_weapon_animation_profiles.load(Ordering::SeqCst)
            || ctx.fnv_legacy.oblivion_weapon_animation_profiles.load(Ordering::SeqCst)
            || ctx.fnv_legacy.starfield_weapon_animation_profiles.load(Ordering::SeqCst);
        let corpus_policy = ctx.policies.creature_corpus_policy.as_ref();
        let requested = options.generate_anim_text_data;
        let mut gate = PostGate::for_request(request, true, self.has_lod_hook, run.opts.enable_ba2);
        gate.anim_text = requested
            || weapon_profiles
            || requires_fo76_behavior_animtext(&ctx.conversion, options.convert_havok, corpus_policy.is_some());
        runner.plan_phases("post", planned_labels(&post_steps(), &gate, options).len());
        if request.source_plugins.is_empty() {
            return Err(UnifiedError::Invalid("request has no source plugins".into()).into());
        }
        cx.publish(PostPlan { run_config, gate, policy: PostPhasePolicy::from_options(options), weapon_profiles, requested });
        Ok(Outcome::Done)
    }

    fn post_stage(&self, cx: &StageCx<Shared>, step: Step, lod_hook: Option<LodHook<'_>>) -> StageResult {
        let run = &self.run;
        let (request, runner, backend, mod_root) = (run.request, run.runner, run.backend, run.mod_root);
        let options = &request.options;
        let plan = cx.input::<PostPlan>(StageId::JoinTracks)?.ok_or_else(|| UnifiedError::Invalid("post phases have no plan".into()))?;
        let ctx = self.ctx.read().unwrap_or_else(|e| e.into_inner());
        let ctx: &UnifiedCtx = &ctx;
        let phase = match step {
            Step::RemoveLegacyTalesCatalogs => {
                backend.remove_legacy_catalogs(mod_root);
                return Ok(Outcome::Done);
            }
            Step::WriteEsm => {
                let env = FinalizeEnv {
                    request,
                    ctx,
                    run_config: &plan.run_config,
                    nif_run: None,
                    progress_label: None,
                    keep_lod_records: false,
                    sink_id: Some(run.sink_id),
                };
                backend.write_esm(&env, runner, mod_root)?;
                return Ok(Outcome::Done);
            }
            Step::CollisionValidation => {
                if plan.gate.validate_collision {
                    backend.collision_validation(
                        &collision_meshes_root(mod_root),
                        &run.diagnostics_root.join("collision_validation"),
                        runner,
                        run.opts.asset_conversion_workers,
                    );
                }
                if let Some(store) = &ctx.target_asset_store {
                    let stats = store.stats();
                    let stat = |key: &str| stats.get(key).copied().unwrap_or(0);
                    runner.emit_log(
                        LogLevel::Info,
                        &format!(
                            "Target asset cache: hits={} misses={} extracted={} bytes={} reindexed={}",
                            stat("cache_hits"),
                            stat("cache_misses"),
                            stat("files_extracted"),
                            stat("bytes_extracted"),
                            stat("archives_reindexed")
                        ),
                    );
                }
                return Ok(Outcome::Done);
            }
            Step::Phase(phase) if (phase.gate)(&plan.gate) => phase,
            Step::Phase(_) => return Ok(Outcome::Skipped),
        };
        let label = phase.label;
        let stage = match phase.body {
            Body::Driver(stage) => Some(stage),
            Body::Run(_) => None,
        };
        match stage {
            Some(DriverStage::AnimText) if !plan.requested => runner.emit_log(
                LogLevel::Info,
                "animtext: converted behavior profiles require native metadata and clip bindings before packing",
            ),
            Some(DriverStage::Lod) => {
                let started = Instant::now();
                if let Some(runs) = lock(&self.asset_runs).take() {
                    backend.drop_asset_runs(runs);
                }
                lock(&self.post_inputs).take();
                detail_timing(Some(ctx), "unified_release_asset_state_before_lod", started.elapsed().as_secs_f64(), &[]);
                runner.emit_log(LogLevel::Info, "lod: native LOD generation (pre-pack)");
            }
            Some(DriverStage::PackBa2) => runner.emit_log(LogLevel::Info, "join: reconcile + plan + finalize BA2 shards"),
            _ => {}
        }
        let inputs = lock(&self.post_inputs).get_or_insert_with(|| Arc::new(PostInputs::new(request, &ctx.conversion))).clone();
        let post_env = PostEnv {
            request,
            ctx: &ctx.conversion,
            runner,
            native_overwrite_paths: &ctx.native_stats.overwrite_paths,
            target_asset_store: ctx.target_asset_store.as_deref().map(|s| s as &dyn crate::system::target_assets::TargetAssetStore),
            inputs: &inputs,
            archive: backend.spill_archive(run.sink_id),
            converter_ids: &ctx.converter_ids,
        };
        let source_plugin = &request.source_plugins[0];
        let nif_run = lock(&self.asset_runs).as_ref().and_then(|runs| runs.nifs.as_ref()).map(|run| run.shared());
        let finalize_env = FinalizeEnv {
            request,
            ctx,
            run_config: &plan.run_config,
            nif_run: nif_run.as_deref(),
            progress_label: Some(label),
            // LOD re-reads the written ESM (seconds) instead: kept, the records are the WRLD group with its
            // LAND and NAVM decoded, ~3 GB on SeventySix held through precombines, previs and Tales.
            keep_lod_records: false,
            sink_id: Some(run.sink_id),
        };
        let body = |runner: &Runner| -> UnifiedResult<()> {
            let Some(stage) = stage else {
                return backend.post_body(&phase, &post_env);
            };
            match stage {
                DriverStage::FinalizePluginRecords => backend.finalize_plugin_records(&finalize_env, runner, mod_root, source_plugin),
                DriverStage::BuildPrecombines => {
                    cx.publish(backend.build_precombines(&finalize_env, runner, mod_root)?);
                    Ok(())
                }
                DriverStage::GeneratePrevis => {
                    let precombine = cx.take::<PrecombineState>(StageId::BuildPrecombines).map_err(stage_error)?.unwrap_or_default();
                    backend.generate_previs(&finalize_env, runner, mod_root, precombine)
                }
                DriverStage::AnimText => {
                    backend.anim_text(ctx, runner, plan.weapon_profiles || options.anim_text_data_native, post_env.archive.clone())
                }
                DriverStage::Lod => match lod_hook {
                    Some(hook) => {
                        let records = ctx.final_plugin_lod.lock().unwrap_or_else(|e| e.into_inner()).take();
                        hook(mod_root, runner, records, post_env.archive.clone()).map_err(UnifiedError::Native)
                    }
                    None => Ok(()),
                },
                DriverStage::PackBa2 => {
                    tales_failed(&self.tales_failures)?;
                    if let Some(start) = run.run_start {
                        remove_stale_outputs(mod_root, start, run.failures, runner)?;
                    }
                    if let Some(delete) = &run.opts.delete_while_packing
                        && !run.failures.snapshot().is_empty()
                    {
                        runner.emit_log(LogLevel::Warn, "Delete While Packing: loose files kept (a phase failed)");
                        delete.cancel();
                    }
                    let mut progress = PhaseProgress {
                        phase: 0,
                        phase_name: label.to_string(),
                        status: PhaseStatus::Running,
                        current_item: "Reconciling and planning BA2 archives".into(),
                        ..Default::default()
                    };
                    runner.emit_item_progress(&progress);
                    let job = PackJob {
                        sink_id: run.sink_id,
                        mod_root,
                        mod_name: run.archive_base_name,
                        target_game: request.target_game,
                        conversion_workers: options.conversion_workers,
                        opts: run.opts,
                    };
                    let packed = backend.pack(&job, &mut |message, completed, total| {
                        apply_pack_progress(&mut progress, message, completed, total);
                        runner.emit_item_progress(&progress);
                    })?;
                    lock(&self.plans).extend(packed);
                    Ok(())
                }
            }
        };
        if is_tales_stage(&phase) && !plan.policy.continue_on_error {
            let policy = PostPhasePolicy { continue_on_error: true, ..plan.policy.clone() };
            run_post_phase_with(ctx, runner, &policy, Some(&self.tales_failures), label, body)?;
        } else if stage == Some(DriverStage::FinalizePluginRecords) {
            // It writes the plugin: every later stage and the deploy need it, so carrying on only wastes hours.
            let policy = PostPhasePolicy { continue_on_error: false, ..plan.policy.clone() };
            run_post_phase_with(ctx, runner, &policy, Some(run.failures), label, body)?;
        } else {
            run_post_phase_with(ctx, runner, &plan.policy, Some(run.failures), label, body)?;
        }
        if stage == Some(DriverStage::PackBa2) {
            let plans = lock(&self.plans);
            let names: Vec<String> = plans.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
            runner.emit_log(LogLevel::Info, &format!("join: wrote {}", names.join(", ")));
        }
        Ok(Outcome::Done)
    }
}

fn tales_failed(failures: &PhaseFailures) -> UnifiedResult<()> {
    let failed = failures.snapshot();
    if failed.is_empty() {
        return Ok(());
    }
    Err(UnifiedError::Invalid(format!("{} Tales stage(s) failed: {}", failed.len(), failed.join("; "))))
}

/// A run with failed phases keeps everything.
fn remove_stale_outputs(
    mod_root: &Path,
    start: &regen_core::cache::RunStart,
    failures: &PhaseFailures,
    runner: &Runner,
) -> UnifiedResult<()> {
    if !failures.snapshot().is_empty() {
        runner.emit_log(LogLevel::Warn, "stale outputs: kept (a phase failed)");
        return Ok(());
    }
    let report = regen_core::cache::remove_stale_outputs(mod_root, start)?;
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "stale outputs: removed {} file(s) the plan no longer produces; dropped {} receipt(s) of files already gone or changed",
            report.removed.len(),
            report.dropped
        ),
    );
    Ok(())
}

fn stage_error(kind: regen_core::StageErrorKind) -> UnifiedError {
    UnifiedError::Invalid(kind.to_string())
}
