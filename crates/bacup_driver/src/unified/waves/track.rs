//! The asset track: waits on the record track's gates and runs waves A1-A4 stage by stage.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use conversion_native::phase::asset_stage::{PlanStage, run_asset_stage};
use conversion_native::phase::{PhaseError, PhaseReport};
use conversion_native::run::OwnedRun;
use conversion_native::game::Game;

use super::drainer::{DrainEvent, EventSource, MultiRunDrainer, NativeEvents, phase_report_value};
use super::mirror::RunStateMirror;
use crate::asset_plan::pair::{AssetWavePlan, AssetWaveToggles, wave_plan_for};
use crate::asset_plan::planner::{AssetPlanner, NoAssetPolicy, PlanInputs, AssetPolicy, WaveRunIds};
use crate::asset_plan::planner_late::WaveA4Inputs;
use crate::asset_plan::{PlanNode, plan_stages};
use super::runs::{AssetRuns, AssetRunsParams, WaveRunNeeds};
use super::summary::{merge_asset_planning_summary, merge_wave_report_into_summary};
use crate::api::LogLevel;
use crate::asset_phases::params::nifs::DecisionView;
use crate::asset_phases::target_dedupe::TargetDedupe;
use crate::model::models::{AssetRef, ConversionContext, ConversionSummary};
use crate::system::target_assets::TargetAssetStore;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::{PhaseFailures, Runner};
use crate::unified::signals::{AssetSeed, RecordAssetInputs, TerrainAssetInputs, TrackSignals};
use crate::util::timing_report::TimingReport;

const DRAINER_HZ: f64 = 4.0;
const CANCEL_POLL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wave {
    A1,
    A2,
    A3,
    A4,
}

impl Wave {
    pub fn name(self) -> &'static str {
        match self {
            Wave::A1 => "A1",
            Wave::A2 => "A2",
            Wave::A3 => "A3",
            Wave::A4 => "A4",
        }
    }
}

/// The record-track snapshots a wave build may read; later gates are `None` until reached.
pub struct WaveGates {
    pub seed: Arc<AssetSeed>,
    pub fixups: Option<Arc<RecordAssetInputs>>,
    pub terrain: Option<Arc<TerrainAssetInputs>>,
}

pub struct WaveRun<'a> {
    pub drainer: &'a MultiRunDrainer<'a>,
    /// Cumulative per-item failures over the wave's stages above which the wave fails.
    pub max_asset_failures: Option<u64>,
    pub cancel: &'a AtomicBool,
}

/// Production is [`NativeAssetWaves`]; tests fake it.
pub trait AssetWaves {
    /// `AssetRuns(...)` + sink attach; returns the run ids the drainer polls. Called once.
    fn ensure_runs(&mut self, seed: &AssetSeed) -> UnifiedResult<Vec<u64>>;
    fn build_wave(&mut self, wave: Wave, gates: &WaveGates) -> UnifiedResult<Vec<PlanNode>>;
    fn run_stages(&self, stages: &[PlanStage], wave: &WaveRun) -> Result<(), String>;
    fn canceller(&self) -> Box<dyn Fn() + Send + Sync>;
    fn cancel_record_run(&self, run: &OwnedRun);
    /// Where the drainer reads the runs' events; it must not keep the runs alive.
    fn event_source(&self) -> Box<dyn EventSource>;
    fn planning_summary(&self) -> ConversionSummary;
    fn take_runs(&mut self) -> Option<AssetRuns>;
    fn take_timing_rows(&mut self) -> Vec<conversion_native::phase::TimingRow> {
        Vec::new()
    }
}

/// The asset track's share of the run aggregate; the driver folds it into the context after the join.
#[derive(Default)]
pub struct AssetAggregate {
    pub summary: Mutex<ConversionSummary>,
    pub failure_lines: Mutex<Vec<String>>,
    pub timing: Arc<Mutex<TimingReport>>,
}

pub struct AssetTrackParams<'a> {
    pub toggles: AssetWaveToggles,
    /// `defer_asset_a2_until_record_done`: A3 -> (record_done) -> A1 -> A2 -> A4.
    pub defer: bool,
    pub diagnostics_root: &'a Path,
    pub max_asset_failures: Option<usize>,
    pub asset_conversion_workers: Option<usize>,
    pub continue_on_error: bool,
}

/// The stages the waves build for `t` on a whole-plugin FO76 run, before any wave sees the data (sounds, NIFs,
/// textures, materials, havok, drivers, facegen). Waves with empty inputs drop stages, so each built wave refines the figure.
pub fn planned_asset_phases(t: AssetWaveToggles) -> usize {
    planned_asset_phases_for(t, &AssetWavePlan::default())
}

/// The estimate for one pair: no material stage where the pair has none, and the A4 stages
/// (Havok, drivers, facegen) only where the pair runs wave A4. A4 replaces it with the built count.
pub fn planned_asset_phases_for(t: AssetWaveToggles, plan: &AssetWavePlan) -> usize {
    let a4 = plan.wave_a4;
    let facegen = a4 && (t.nifs || t.textures || t.havok);
    [t.sounds, t.nifs, t.textures, t.materials && plan.material_phase.is_some(), facegen, a4 && t.drivers && t.havok]
        .into_iter()
        .filter(|on| *on)
        .count()
        + 2 * usize::from(a4 && t.havok)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs a wave's stages in plan order and reports each to the drainer. The first failure, or a cancel, stops the wave.
pub fn run_stages_in_order(
    stages: &[PlanStage],
    wave: &WaveRun,
    run_stage: impl Fn(&PlanStage, &AtomicBool) -> Result<PhaseReport, PhaseError>,
) -> Result<(), String> {
    let mut failed_items = 0u64;
    for stage in stages {
        if wave.cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let name = stage.phase.clone();
        wave.drainer.dispatch(&DrainEvent::StageStarted { stage: name.clone() });
        let started = Instant::now();
        let result = run_stage(stage, wave.cancel).map_err(|error| match error {
            PhaseError::Cancelled => None,
            error => Some(error.to_string()),
        });
        wave.drainer.drain_once(true);
        let report = result.and_then(|report| {
            wave.drainer.capture_phase_report(&name, phase_report_value(&report));
            failed_items += u64::from(report.items_failed);
            match wave.max_asset_failures {
                Some(cap) if failed_items > cap => Err(Some(format!("max-asset-failures exceeded: {failed_items} > {cap}"))),
                _ => Ok(report),
            }
        });
        match report {
            Ok(report) => wave.drainer.dispatch(&DrainEvent::StageCompleted {
                stage: name,
                items_done: u64::from(report.assets_written) + u64::from(report.records_changed) + u64::from(report.records_added),
                items_failed: u64::from(report.items_failed),
                elapsed_ms: Some((started.elapsed().as_millis() as u64).into()),
            }),
            Err(None) => return Err("cancelled".into()),
            Err(Some(message)) => {
                wave.drainer.dispatch(&DrainEvent::StageFailed { stage: name.clone(), message: message.clone() });
                return Err(format!("stage {name} failed: {message}"));
            }
        }
    }
    Ok(())
}

fn fold_completed(drainer: &MultiRunDrainer, aggregate: &AssetAggregate) {
    let mut summary = lock(&aggregate.summary);
    for (phase, report) in drainer.drain_completed() {
        merge_wave_report_into_summary(&mut summary, &phase, &report);
    }
    drop(summary);
    lock(&aggregate.failure_lines).extend(drainer.drain_failure_logs());
}

/// `asset_a2_done` is published on every exit.
pub fn run_asset_track(
    signals: &TrackSignals,
    runner: &Runner,
    waves: &mut dyn AssetWaves,
    params: &AssetTrackParams,
    failures: &PhaseFailures,
    aggregate: &AssetAggregate,
    mirror: Option<&RunStateMirror>,
) -> UnifiedResult<()> {
    let a2_done = || signals.asset_a2_done.publish(());
    let Some(seed) = signals.assets_ready.wait() else {
        a2_done();
        return Ok(());
    };
    let t = params.toggles;
    let wave_plan = wave_plan_for(&seed.conversion.source_game, &seed.conversion.target_game);
    runner.plan_phases("assets", planned_asset_phases_for(t, &wave_plan));
    if !(t.nifs || t.textures || t.materials || t.havok || t.drivers || t.sounds || seed.creature_corpus_policy_present) {
        a2_done();
        return Ok(());
    }
    if let Err(err) = std::fs::create_dir_all(params.diagnostics_root) {
        a2_done();
        return Err(err.into());
    }
    let drainer: OnceLock<MultiRunDrainer> = OnceLock::new();
    let built_stages = std::sync::atomic::AtomicUsize::new(0);

    let outcome = std::thread::scope(|scope| {
        let ensure_runs = |waves: &mut dyn AssetWaves| -> UnifiedResult<()> {
            if drainer.get().is_some() {
                return Ok(());
            }
            if let Some(workers) = params.asset_conversion_workers {
                runner.emit_log(LogLevel::Info, &format!("asset waves: conversion_workers={workers}"));
            }
            let ids = waves.ensure_runs(&seed)?;
            let created = MultiRunDrainer::with_source(
                ids,
                runner,
                DRAINER_HZ,
                Some(Arc::clone(&aggregate.timing)),
                waves.event_source(),
            );
            let created = drainer.get_or_init(|| created);
            if let Some(mirror) = mirror {
                mirror.set_drainer(created.shared_state());
            }
            scope.spawn(move || created.run_loop());
            Ok(())
        };

        let run_wave = |waves: &mut dyn AssetWaves, wave: Wave, gates: &WaveGates| -> UnifiedResult<()> {
            let name = wave.name();
            let build_started = Instant::now();
            let stages = waves.build_wave(wave, gates)?;
            lock(&aggregate.timing).record_quiet(
                &format!("asset_wave_build:{name}"),
                build_started.elapsed().as_secs_f64(),
                &[("track", serde_json::json!("assets")), ("stages", serde_json::json!(stages.len()))],
            );
            for row in waves.take_timing_rows() {
                let fields: Vec<(&str, serde_json::Value)> = row.fields.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                lock(&aggregate.timing).record(&row.name, row.elapsed_seconds, &fields);
            }
            let mod_path = gates.seed.conversion.mod_path.to_string_lossy().into_owned();
            built_stages.fetch_add(stages.len(), Ordering::SeqCst);
            if wave == Wave::A4 {
                runner.plan_phases("assets", built_stages.load(Ordering::SeqCst));
            }
            if stages.is_empty() {
                return Ok(());
            }
            let drainer = drainer.get().expect("runs exist before a wave is built");
            drainer.begin_wave(stages.iter().map(|s| s.phase.name()));
            let plan = plan_stages(&stages, &mod_path);
            let phases: Vec<&str> = stages.iter().map(|s| s.phase.name()).collect();
            runner.emit_log(LogLevel::Info, &format!("asset wave {name}: {} stage(s): {}", stages.len(), phases.join(", ")));
            if runner.is_cancelled() {
                return Err(UnifiedError::Cancelled(format!("conversion cancelled before asset wave {name}")));
            }
            let started = Instant::now();
            let waves: &dyn AssetWaves = waves;
            let cancel = waves.canceller();
            let token = AtomicBool::new(false);
            let wave_run =
                WaveRun { drainer, max_asset_failures: params.max_asset_failures.map(|n| n as u64), cancel: &token };
            let (done_tx, done_rx) = mpsc::channel::<()>();
            let outcome = std::thread::scope(|watch| {
                let token = &token;
                watch.spawn(move || {
                    while let Err(RecvTimeoutError::Timeout) = done_rx.recv_timeout(CANCEL_POLL) {
                        if runner.is_cancelled() {
                            token.store(true, Ordering::SeqCst);
                            cancel();
                            return;
                        }
                    }
                });
                let outcome = waves.run_stages(&plan, &wave_run);
                drop(done_tx);
                outcome
            });
            match outcome {
                Ok(()) => {}
                Err(exc) => {
                    if runner.is_cancelled() {
                        return Err(UnifiedError::Cancelled(format!("conversion cancelled during asset wave {name}")));
                    }
                    drainer.drain_once(true);
                    let context = drainer.describe_active();
                    let message =
                        if context.is_empty() { exc } else { format!("asset wave {name} failed while {context}: {exc}") };
                    if !params.continue_on_error {
                        return Err(UnifiedError::AssetTrack(message));
                    }
                    failures.record(&format!("Asset wave {name}"), &message);
                    runner.emit_log(LogLevel::Error, &format!("asset wave {name} failed; continuing: {message}"));
                    lock(&aggregate.failure_lines).extend(drainer.drain_failure_logs());
                    return Ok(());
                }
            }
            drainer.drain_once(true);
            if runner.is_cancelled() {
                return Err(UnifiedError::Cancelled(format!("conversion cancelled during asset wave {name}")));
            }
            runner.emit_log(
                LogLevel::Info,
                &format!("asset wave {name} completed in {:.1}s", started.elapsed().as_secs_f64()),
            );
            fold_completed(drainer, aggregate);
            Ok(())
        };

        let body = |waves: &mut dyn AssetWaves| -> UnifiedResult<()> {
            let mut gates = WaveGates { seed: Arc::clone(&seed), fixups: None, terrain: None };
            if params.defer {
                let Some(terrain) = signals.terrain_done.wait() else {
                    a2_done();
                    return Ok(());
                };
                gates.terrain = Some(terrain);
                // fixups_done precedes terrain_done on the record track, so this does not block.
                gates.fixups = signals.fixups_done.wait();
                ensure_runs(waves)?;
                run_wave(waves, Wave::A3, &gates)?;
                if signals.record_done.wait().is_none() {
                    a2_done();
                    return Ok(());
                }
                run_wave(waves, Wave::A1, &gates)?;
                run_wave(waves, Wave::A2, &gates)?;
                a2_done();
                return run_wave(waves, Wave::A4, &gates);
            }
            ensure_runs(waves)?;
            run_wave(waves, Wave::A1, &gates)?;
            let Some(fixups) = signals.fixups_done.wait() else {
                a2_done();
                return Ok(());
            };
            gates.fixups = Some(fixups);
            // The NIF stage needs the terrain inputs: grass NIFs convert with every other NIF, in one pass.
            gates.terrain = signals.terrain_done.wait();
            run_wave(waves, Wave::A2, &gates)?;
            a2_done();
            if gates.terrain.is_none() {
                return Ok(());
            }
            run_wave(waves, Wave::A3, &gates)?;
            run_wave(waves, Wave::A4, &gates)
        };

        let outcome = match body(waves) {
            Ok(()) => Ok(()),
            Err(err) if params.continue_on_error => {
                failures.record("Asset track", &err.message());
                runner.emit_log(LogLevel::Error, &format!("asset track failed; continuing with records: {}", err.message()));
                a2_done();
                Ok(())
            }
            Err(err) => {
                // The flag stops the record track at its next phase boundary even before its native
                // run exists; the cancel reaches a phase already running.
                signals.asset_track_failed.store(true, Ordering::SeqCst);
                a2_done();
                if let Some(run) = signals.record_run() {
                    waves.cancel_record_run(&run);
                }
                Err(err)
            }
        };
        if let Some(drainer) = drainer.get() {
            drainer.stop();
            fold_completed(drainer, aggregate);
        }
        outcome
    });
    merge_asset_planning_summary(&mut lock(&aggregate.summary), &waves.planning_summary());
    outcome
}

fn game(name: &str) -> UnifiedResult<Game> {
    Game::from_str(&name.to_lowercase()).ok_or_else(|| UnifiedError::Invalid(format!("unknown game {name:?}")))
}

pub fn asset_runs_params(seed: &AssetSeed, conversion_workers: Option<usize>) -> UnifiedResult<AssetRunsParams> {
    let ctx = &seed.conversion;
    Ok(AssetRunsParams {
        source: game(&ctx.source_game)?,
        target: game(&ctx.target_game)?,
        output_plugin_name: ctx.output_plugin_name.clone(),
        is_whole_plugin: ctx.is_whole_plugin,
        user_mod: seed.user_mod,
        conversion_workers: conversion_workers.or(ctx.conversion_workers),
        native_assets: ctx.native_assets,
        replace_fo4_materials: ctx.replace_fo4_materials,
        base_asset_namespace: ctx.base_asset_namespace.clone(),
        base_asset_relocation_mesh_roots: ctx.base_asset_relocation_mesh_roots.clone(),
        target_data_dir: ctx.target_data_dir.clone(),
        target_extracted_dir: ctx.target_extracted_dir.clone(),
        source_data_dir: ctx.source_data_dir.clone(),
        relocation_from_record_run: seed.translate_records,
        relocation_source_plugin: seed.relocation_source_plugin.clone(),
        mod_path: Some(ctx.mod_path.clone()),
        additional_source_asset_roots: ctx.additional_source_asset_roots.clone(),
        converted_master_archives: seed.converted_master_archives.clone(),
        user_mod_asset_roots: seed.user_mod_asset_roots.clone(),
        user_mod_base_masters: seed.user_mod_base_masters.clone(),
    })
}

pub fn wave_run_needs(toggles: AssetWaveToggles) -> WaveRunNeeds {
    WaveRunNeeds {
        textures_or_materials: toggles.textures || toggles.materials,
        nifs: toggles.nifs,
        havok_or_drivers: toggles.havok || toggles.drivers,
        havok: toggles.havok,
        sounds: toggles.sounds,
    }
}

/// Production [`AssetWaves`]: native runs, [`AssetPlanner`], [`run_asset_stage`]. Build it on the
/// asset thread (its `TargetDedupe` is not `Send`).
pub struct NativeAssetWaves<'r> {
    runner: &'r Runner<'r>,
    toggles: AssetWaveToggles,
    sink_id: Option<u64>,
    conversion_workers: Option<usize>,
    runs: Option<AssetRuns>,
    builder: Option<AssetPlanner<'r>>,
    native_overwrite_applied: bool,
    dedupe: TargetDedupe,
}

impl<'r> NativeAssetWaves<'r> {
    pub fn new(runner: &'r Runner, toggles: AssetWaveToggles, sink_id: Option<u64>, conversion_workers: Option<usize>) -> Self {
        Self {
            runner,
            toggles,
            sink_id,
            conversion_workers,
            runs: None,
            builder: None,
            native_overwrite_applied: false,
            dedupe: TargetDedupe::default(),
        }
    }
}

impl AssetWaves for NativeAssetWaves<'_> {
    fn ensure_runs(&mut self, seed: &AssetSeed) -> UnifiedResult<Vec<u64>> {
        let params = asset_runs_params(seed, self.conversion_workers)?;
        let inventory = seed.inventory.clone();
        let attach = move |run: &OwnedRun| match &inventory {
            Some(inventory) => inventory.attach_run(run).map_err(|e| e.to_string()),
            None => Ok(()),
        };
        let runs = AssetRuns::create(&params, wave_run_needs(self.toggles), Some(&attach))?;
        if let Some(sink_id) = self.sink_id {
            runs.attach_sink(sink_id)?;
        }
        let ids = WaveRunIds {
            textures: runs.textures.as_ref().map(|r| r.id()),
            nifs: runs.nifs.as_ref().map(|r| r.id()),
            havok: runs.havok.as_ref().map(|r| r.id()),
            sounds: runs.sounds.as_ref().map(|r| r.id()),
        };
        let run_ids = runs.run_ids();
        self.dedupe = seed.dedupe.as_ref().map_or_else(TargetDedupe::default, |make| make());
        if !seed.translate_records && params.native_assets && params.replace_fo4_materials
            && let Some(run) = runs.nifs.as_ref().or(runs.textures.as_ref())
        {
            // Partial runs construct the native replacement set on their asset run.
            self.dedupe.native_overwrite = run.owned().with(|run| {
                Ok::<_, conversion_native::run::RunError>(run.native_overwrite_paths.clone())
            }).map_err(|error| UnifiedError::Native(error.to_string()))?;
            self.native_overwrite_applied = true;
        }
        self.runs = Some(runs);
        let ctx = &seed.conversion;
        let mut planner = AssetPlanner::new(
            &ctx.source_game,
            &ctx.target_game,
            self.toggles,
            ids,
            self.runner,
            self.conversion_workers,
            ConversionSummary { mod_path: ctx.mod_path.to_string_lossy().into_owned(), ..ConversionSummary::default() },
        );
        planner.user_mod = seed.user_mod;
        self.builder = Some(planner);
        Ok(run_ids)
    }

    fn build_wave(&mut self, wave: Wave, gates: &WaveGates) -> UnifiedResult<Vec<PlanNode>> {
        let builder = self.builder.as_mut().expect("ensure_runs before build_wave");
        let seed = &gates.seed;
        let fixups = gates.fixups.as_deref();
        if let Some(fixups) = fixups.filter(|_| !self.native_overwrite_applied) {
            self.dedupe.native_overwrite = fixups.native_overwrite.iter().map(|p| p.to_lowercase()).collect();
            if let (Some(runs), Some(plan)) = (&self.runs, &fixups.relocation) {
                runs.share_relocation(plan)?;
            }
            self.native_overwrite_applied = true;
        }
        let ctx: &ConversionContext = fixups.and_then(|f| f.conversion.as_ref()).unwrap_or(&seed.conversion);
        let assets: Vec<AssetRef> = match &gates.terrain {
            Some(terrain) if !terrain.grass_nifs.is_empty() => seed.assets.iter().chain(terrain.grass_nifs.iter()).cloned().collect(),
            _ => seed.assets.clone(),
        };
        let decisions: Vec<DecisionView> = fixups
            .map(|f| f.decisions.iter().map(|(kind, message)| DecisionView { kind, message }).collect())
            .unwrap_or_default();
        let weapon_rows = seed.weapon_metadata_rows.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut inputs = PlanInputs {
            ctx,
            assets: &assets,
            translate_records: seed.translate_records && !seed.user_mod_assets_only,
            source_extracted_dir: seed.source_extracted_dir.as_deref(),
            extracted_dir: seed.extracted_dir.as_deref(),
            decisions: &decisions,
            weapon_metadata_rows: &weapon_rows,
            skin: &seed.skin,
            target_store: seed.target_store.as_deref().map(|s| s as &dyn TargetAssetStore),
            dedupe: &mut self.dedupe,
            forced_output: seed.forced_output.as_deref().map(|f| f as &dyn Fn(&AssetRef) -> Option<String>),
            forced_base: seed.forced_base.as_deref().map(|f| f as &dyn Fn(&AssetRef) -> bool),
            policies: seed.policies.as_deref().map_or(&NoAssetPolicy as &dyn AssetPolicy, |m| m as &dyn AssetPolicy),
        };
        match wave {
            Wave::A1 => builder.build_wave_a1(&mut inputs),
            Wave::A2 => builder.build_wave_a2(&mut inputs),
            Wave::A3 => {
                let jobs = gates.terrain.as_ref().map_or(&[][..], |t| &t.texture_jobs[..]);
                builder.build_wave_a3(&mut inputs, jobs)
            }
            Wave::A4 => {
                let a4 = WaveA4Inputs {
                    creature_corpus_policy_present: seed.creature_corpus_policy_present,
                    creature_corpus_executed: fixups.is_some_and(|f| f.creature_corpus_executed),
                    fnv_weapon_animation_profiles: fixups.is_some_and(|f| f.fnv_weapon_animation_profiles),
                };
                builder.build_wave_a4(&mut inputs, &a4)
            }
        }
    }

    fn run_stages(&self, stages: &[PlanStage], wave: &WaveRun) -> Result<(), String> {
        let runs = self.runs.as_ref();
        run_stages_in_order(stages, wave, |stage, cancel| {
            let run = runs
                .and_then(|runs| runs.find(stage.run_id))
                .ok_or_else(|| PhaseError::Internal(format!("run lookup: unknown conversion run id: {}", stage.run_id)))?;
            run_asset_stage(stage, run, cancel)
        })
    }

    fn canceller(&self) -> Box<dyn Fn() + Send + Sync> {
        let flags = self.runs.as_ref().map(AssetRuns::cancel_flags).unwrap_or_default();
        Box::new(move || {
            for flag in &flags {
                flag.store(true, Ordering::Relaxed);
            }
        })
    }

    fn cancel_record_run(&self, run: &OwnedRun) {
        let _ = conversion_native::api::run::cancel_run(run);
    }

    fn event_source(&self) -> Box<dyn EventSource> {
        Box::new(NativeEvents::new(self.runs.as_ref().map(AssetRuns::event_handles).unwrap_or_default()))
    }

    fn planning_summary(&self) -> ConversionSummary {
        self.builder.as_ref().map(|b| b.planning_summary.clone()).unwrap_or_default()
    }

    fn take_runs(&mut self) -> Option<AssetRuns> {
        self.runs.take()
    }

    fn take_timing_rows(&mut self) -> Vec<conversion_native::phase::TimingRow> {
        self.builder.as_mut().map(|b| std::mem::take(&mut b.timing_rows)).unwrap_or_default()
    }
}

pub struct AssetTrackArgs<'a> {
    pub signals: &'a TrackSignals,
    pub runner: &'a Runner<'a>,
    pub params: AssetTrackParams<'a>,
    pub sink_id: Option<u64>,
    pub failures: &'a PhaseFailures,
    pub aggregate: &'a AssetAggregate,
    pub mirror: Option<&'a RunStateMirror<'a>>,
}

pub fn run_native_asset_track(args: &AssetTrackArgs) -> UnifiedResult<Option<AssetRuns>> {
    let mut waves =
        NativeAssetWaves::new(args.runner, args.params.toggles, args.sink_id, args.params.asset_conversion_workers);
    let result =
        run_asset_track(args.signals, args.runner, &mut waves, &args.params, args.failures, args.aggregate, args.mirror);
    let runs = waves.take_runs();
    result.map(|()| runs)
}
