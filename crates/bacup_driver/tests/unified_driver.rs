//! Every run goes through `within`, so a hang fails instead of blocking.

mod unified_common;

use conversion_native::game::Game;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use unified_common::{RecordingSink, parity_dir};
use bacup_driver::model::models::{AssetRef, ConversionContext, ConversionSummary, PluginPortRequest};
use bacup_driver::unified::context::UnifiedCtx;
use bacup_driver::unified::driver::{PackJob, RecordTrackArgs, UnifiedBackend, UnifiedOptions, run_unified_with};
use bacup_driver::unified::error::{UnifiedError, UnifiedResult};
use bacup_driver::unified::events::{PhaseFailures, Runner};
use bacup_driver::unified::post::plugin_finalize::FinalizeEnv;
use bacup_driver::unified::post::precombine_previs::PrecombineState;
use bacup_driver::unified::post::table::{PostEnv, PostPhase};
use bacup_driver::unified::signals::{AssetSeed, RecordAssetInputs, TerrainAssetInputs, TrackSignals};
use bacup_driver::unified::waves::drainer::{DrainEvent, EventSource};
use bacup_driver::asset_plan::node::{NoParams, NodeParams};
use bacup_driver::asset_plan::{AssetWaveToggles, PlanNode};
use bacup_driver::unified::waves::runs::AssetRuns;
use bacup_driver::unified::waves::track::{
    AssetAggregate, AssetTrackArgs, AssetTrackParams, AssetWaves, Wave, WaveGates, WaveRun, run_asset_track,
};
use conversion_native::api::sinks::SinkConfig;
use conversion_native::phase::PhaseId;
use conversion_native::phase::asset_stage::PlanStage;
use conversion_native::run::{OwnedRun, RunConfig, RunParams, create_run};
use serde_json::{Value, json};

const DEADLINE: Duration = Duration::from_secs(10);

fn within<T: Send + 'static>(body: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(body());
    });
    rx.recv_timeout(DEADLINE).expect("deadlock: the run did not finish within 10 s")
}

type Log = Arc<Mutex<Vec<String>>>;

fn push(log: &Log, entry: impl Into<String>) {
    log.lock().unwrap().push(entry.into());
}

/// A live run for the signals' record-run slot; the fake waves only record that it was cancelled.
fn record_run() -> &'static Arc<OwnedRun> {
    static RUN: std::sync::OnceLock<Arc<OwnedRun>> = std::sync::OnceLock::new();
    RUN.get_or_init(|| {
        let params = RunParams {
            source: Game::Fo4,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: Vec::new(),
            config: RunConfig::default(),
        };
        Arc::new(create_run(params).unwrap())
    })
}

struct NoEvents;

impl EventSource for NoEvents {
    fn drain(&self, _run_id: u64, _max: usize) -> Result<Vec<DrainEvent>, String> {
        Ok(Vec::new())
    }
}

/// The golden capture's FakeBuilder + FakeNative: one `phase_<wave>` stage per wave.
#[derive(Default)]
struct FakeWaves {
    calls: Arc<Mutex<Vec<Value>>>,
    plans: Arc<Mutex<Vec<Vec<PlanStage>>>>,
    fail_on: Option<String>,
    /// The plan of this phase blocks until the asset runs are cancelled.
    block_on: Option<String>,
    on_block: Option<Arc<dyn Fn() + Send + Sync>>,
    cancelled: Arc<AtomicBool>,
    /// Per wave build: whether the terrain products (grass NIFs) were in the gates.
    terrain_seen: Arc<Mutex<Vec<(String, bool)>>>,
}

impl AssetWaves for FakeWaves {
    fn ensure_runs(&mut self, _seed: &AssetSeed) -> UnifiedResult<Vec<u64>> {
        Ok(vec![1])
    }

    fn build_wave(&mut self, wave: Wave, gates: &WaveGates) -> UnifiedResult<Vec<PlanNode>> {
        self.terrain_seen.lock().unwrap().push((wave.name().to_string(), gates.terrain.is_some()));
        self.calls.lock().unwrap().push(json!(["build_wave", wave.name()]));
        let phase = match wave {
            Wave::A1 => PhaseId::ConvertNifsV2,
            Wave::A2 => PhaseId::ConvertTexturesV2,
            Wave::A3 => PhaseId::ConvertMaterialsV2,
            Wave::A4 => PhaseId::ConvertHavok,
        };
        Ok(vec![PlanNode::new(phase, 1, "src", NodeParams::None(NoParams {}))])
    }

    fn run_stages(&self, stages: &[PlanStage], _wave: &WaveRun) -> Result<(), String> {
        let phases: Vec<String> = stages.iter().map(|s| s.phase.clone()).collect();
        self.calls.lock().unwrap().push(json!(["pipeline_run", phases]));
        self.plans.lock().unwrap().push(stages.to_vec());
        if self.block_on.as_ref().is_some_and(|p| phases.contains(p)) {
            if let Some(on_block) = &self.on_block {
                on_block();
            }
            let started = Instant::now();
            while !self.cancelled.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
            return Err("native run cancelled".into());
        }
        if let Some(fail) = self.fail_on.as_ref().filter(|p| phases.contains(p)) {
            return Err(format!("native boom in {fail}"));
        }
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Fn() + Send + Sync> {
        let (flag, calls) = (Arc::clone(&self.cancelled), Arc::clone(&self.calls));
        Box::new(move || {
            flag.store(true, Ordering::SeqCst);
            calls.lock().unwrap().push(json!(["cancel_all"]));
        })
    }

    fn cancel_record_run(&self, run: &OwnedRun) {
        assert_eq!(run.id(), record_run().id());
        self.calls.lock().unwrap().push(json!(["conversion_run_cancel", 99]));
    }

    fn event_source(&self) -> Box<dyn EventSource> {
        Box::new(NoEvents)
    }

    fn planning_summary(&self) -> ConversionSummary {
        ConversionSummary::default()
    }

    fn take_runs(&mut self) -> Option<AssetRuns> {
        None
    }
}

fn logs(sink: &RecordingSink) -> Vec<Value> {
    sink.events()
        .into_iter()
        .filter(|ev| ev["type"] == "log")
        .map(|ev| json!([ev["level"], ev["message"]]))
        .collect()
}

fn run_order_case(cfg: &Value) -> Value {
    let flag = |key: &str| cfg.get(key).and_then(Value::as_bool).unwrap_or(false);
    let signals = TrackSignals::new();
    signals.assets_ready.publish(AssetSeed::default());
    signals.fixups_done.publish(RecordAssetInputs::default());
    signals.terrain_done.publish(TerrainAssetInputs::default());
    signals.record_done.publish(());
    *signals.record_run.lock().unwrap() = Arc::downgrade(record_run());
    if cfg.get("record_failed_at").is_some() {
        signals.release_record_failed();
    }
    let toggles = if flag("toggles_off") {
        AssetWaveToggles {
            nifs: false,
            textures: false,
            materials: false,
            havok: false,
            drivers: false,
            sounds: false,
            animations: false,
        }
    } else {
        AssetWaveToggles::default()
    };
    let runner = RecordingSink::default();
    if flag("cancelled") {
        runner.cancel();
    }
    let mut waves =
        FakeWaves { fail_on: cfg.get("fail_on").and_then(Value::as_str).map(real_phase_name), ..FakeWaves::default() };
    let diag = tempfile::tempdir().unwrap();
    let params = AssetTrackParams {
        toggles,
        defer: flag("defer"),
        diagnostics_root: diag.path(),
        max_asset_failures: None,
        asset_conversion_workers: None,
        continue_on_error: flag("coe"),
    };
    let failures = PhaseFailures::new();
    let aggregate = AssetAggregate::default();
    let result = run_asset_track(&signals, &runner, &mut waves, &params, &failures, &aggregate, None);
    let calls = waves.calls.lock().unwrap().clone();
    let plans: Vec<Value> = waves
        .plans
        .lock()
        .unwrap()
        .iter()
        .map(|stages| {
            let events_run_id = stages[0].run_id;
            json!({
                "events_run_id": if events_run_id == 1 { json!("textures") } else { json!(events_run_id) },
                "stage_phases": stages.iter().map(|s| s.phase.clone()).collect::<Vec<_>>(),
                "after": stages.iter().map(|s| s.after.clone()).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "wave_order": calls.iter().filter(|c| c[0] == "build_wave").map(|c| c[1].clone()).collect::<Vec<_>>(),
        "calls": calls,
        "pipeline_plans": plans,
        "asset_track_failed_flag": signals.asset_track_failed.load(Ordering::SeqCst),
        "a2_done_set": signals.asset_a2_done.is_released(),
        "phase_failures": failures.snapshot(),
        "error": result.err().map(|e| json!({"type": "RuntimeError", "message": e.message()})),
        "logs": logs(&runner),
    })
}

/// "asset wave A1 completed in 0.0s" is wall-clock time; a loaded machine prints 0.5s.
fn mask_wave_durations(case: &mut Value) {
    for entry in case["logs"].as_array_mut().into_iter().flatten() {
        if let Some(message) = entry[1].as_str() {
            if let Some(at) = message.find(" completed in ") {
                entry[1] = json!(format!("{} completed in <T>", &message[..at]));
            }
        }
    }
}

/// The goldens were captured with made-up phase names; the fixture uses real `PhaseId`s.
const GOLDEN_PHASES: [(PhaseId, &str); 4] = [
    (PhaseId::ConvertNifsV2, "phase_A1"),
    (PhaseId::ConvertTexturesV2, "phase_A2"),
    (PhaseId::ConvertMaterialsV2, "phase_A3"),
    (PhaseId::ConvertHavok, "phase_A4"),
];

fn real_phase_name(golden: &str) -> String {
    GOLDEN_PHASES.iter().find(|(_, name)| *name == golden).map_or(golden, |(id, _)| id.name()).to_string()
}

fn golden_phase_names(value: &mut Value) {
    match value {
        Value::String(text) => {
            for (id, golden) in GOLDEN_PHASES {
                *text = text.replace(id.name(), golden);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(golden_phase_names),
        Value::Object(map) => map.values_mut().for_each(golden_phase_names),
        _ => {}
    }
}

#[test]
fn asset_track_order_goldens() {
    let Some(root) = parity_dir() else {
        eprintln!("MK_PARITY_DIR not set; skipping asset_track_order goldens");
        return;
    };
    let dir = root.join("b7").join("cases").join("wave_plans");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("asset_track_order_"))
        .collect();
    paths.sort();
    for path in &paths {
        let mut golden: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let config = golden["config"].clone();
        let mut actual = within(move || run_order_case(&config));
        actual["name"] = golden["name"].clone();
        actual["config"] = golden["config"].clone();
        mask_wave_durations(&mut actual);
        mask_wave_durations(&mut golden);
        golden_phase_names(&mut actual);
        assert_eq!(actual, golden, "{}", path.display());
    }
    assert_eq!(paths.len(), 13, "asset_track_order goldens");
}

type RecordFn = Arc<dyn Fn(&RecordTrackArgs) -> UnifiedResult<()> + Send + Sync>;

struct FakeBackend {
    calls: Log,
    record: RecordFn,
    waves: Mutex<Option<FakeWaves>>,
    preflight_error: Option<String>,
    finalize_error: Option<String>,
    stream_files: Vec<PathBuf>,
    pack_result: Vec<PathBuf>,
    collision_dirs: Mutex<Vec<PathBuf>>,
}

impl FakeBackend {
    fn new(calls: Log, record: RecordFn, waves: FakeWaves) -> Self {
        Self {
            calls,
            record,
            waves: Mutex::new(Some(waves)),
            preflight_error: None,
            finalize_error: None,
            stream_files: Vec::new(),
            pack_result: Vec::new(),
            collision_dirs: Mutex::new(Vec::new()),
        }
    }
}

impl UnifiedBackend for FakeBackend {
    fn snapshot_sources(&self, _request: &mut PluginPortRequest, _runner: &Runner) -> UnifiedResult<()> {
        Ok(())
    }
    fn preflight_legacy_packs(&self, request: &PluginPortRequest, _runner: &Runner) -> UnifiedResult<()> {
        push(&self.calls, "preflight");
        match &self.preflight_error {
            Some(msg) => {
                assert!(!request.output_root.exists(), "preflight runs before any output exists");
                Err(UnifiedError::Invalid(msg.clone()))
            }
            None => Ok(()),
        }
    }
    fn restore_curve_tables(&self, _request: &PluginPortRequest, _runner: &Runner) -> UnifiedResult<()> {
        Ok(())
    }
    fn create_sink(&self, _config: SinkConfig) -> UnifiedResult<u64> {
        push(&self.calls, "sink_create");
        for file in &self.stream_files {
            std::fs::write(file, b"BTDX").unwrap();
        }
        Ok(17)
    }
    fn seal_streamed(&self, _sink_id: u64) -> UnifiedResult<()> {
        push(&self.calls, "seal_streamed");
        Ok(())
    }
    fn abort_sink(&self, _sink_id: u64) {
        push(&self.calls, "sink_abort");
    }
    fn drop_sink(&self, _sink_id: u64) -> bool {
        push(&self.calls, "sink_drop");
        true
    }
    fn build_context(&self, request: &PluginPortRequest, _runner: &Runner) -> UnifiedResult<UnifiedCtx> {
        let conversion = ConversionContext {
            source_game: request.source_game.as_str().into(),
            target_game: request.target_game.as_str().into(),
            mod_path: request.output_root.join("Test"),
            output_plugin_name: "Test.esm".into(),
            ..ConversionContext::default()
        };
        Ok(UnifiedCtx::new(conversion, request.source_plugins[0].clone()))
    }
    fn run_record_track(&self, args: RecordTrackArgs) -> UnifiedResult<()> {
        push(&self.calls, "records");
        let result = (self.record)(&args);
        if result.is_err() {
            args.signals.release_record_failed();
        }
        result
    }
    fn run_asset_track(&self, args: &AssetTrackArgs) -> UnifiedResult<Option<AssetRuns>> {
        push(&self.calls, "assets");
        let mut waves = self.waves.lock().unwrap().take().expect("asset track runs once");
        let calls = Arc::clone(&waves.calls);
        let result =
            run_asset_track(args.signals, args.runner, &mut waves, &args.params, args.failures, args.aggregate, args.mirror);
        for call in calls.lock().unwrap().iter() {
            push(&self.calls, format!("wave:{}", call.as_array().unwrap().iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" ").replace('"', "")));
        }
        result.map(|()| Some(AssetRuns::default()))
    }
    fn drop_asset_runs(&self, _runs: AssetRuns) {
        push(&self.calls, "drop_assets");
    }
    fn run_config(&self, _request: &PluginPortRequest, _ctx: &mut UnifiedCtx) -> UnifiedResult<RunConfig> {
        Ok(RunConfig::default())
    }
    fn post_body(&self, phase: &PostPhase, _env: &PostEnv) -> UnifiedResult<()> {
        push(&self.calls, format!("post:{}", phase.label));
        Ok(())
    }
    fn finalize_plugin_records(&self, _: &FinalizeEnv, _: &Runner, _: &Path, _: &Path) -> UnifiedResult<()> {
        push(&self.calls, "final_plugin");
        match &self.finalize_error {
            Some(message) => Err(UnifiedError::Native(message.clone())),
            None => Ok(()),
        }
    }
    fn build_precombines(&self, _: &FinalizeEnv, _: &Runner, _: &Path) -> UnifiedResult<PrecombineState> {
        push(&self.calls, "precombines");
        Ok(PrecombineState::default())
    }
    fn generate_previs(&self, _: &FinalizeEnv, _: &Runner, _: &Path, _: PrecombineState) -> UnifiedResult<()> {
        push(&self.calls, "previs");
        Ok(())
    }
    fn anim_text(&self, _: &UnifiedCtx, _: &Runner, _: bool, _: Option<Arc<dyn regen_core::ArchiveSink>>) -> UnifiedResult<()> {
        push(&self.calls, "anim_text");
        Ok(())
    }
    fn remove_legacy_catalogs(&self, _mod_root: &Path) {}
    fn collision_validation(&self, _meshes_root: &Path, report_dir: &Path, _runner: &Runner, _workers: Option<usize>) {
        push(&self.calls, "collision");
        self.collision_dirs.lock().unwrap().push(report_dir.to_path_buf());
    }
    fn pack(&self, _job: &PackJob, progress: &mut dyn FnMut(&str, usize, usize)) -> UnifiedResult<Vec<PathBuf>> {
        push(&self.calls, "pack");
        progress("Packing archive SeventySix - LOD.ba2.tmp (1/24) files=6592", 0, 24);
        progress("Archive packed native: name=SeventySix - LOD.ba2.tmp files=6592", 1, 24);
        Ok(self.pack_result.clone())
    }
}

/// Publishes the record gates in order up to `upto` (0 none, 1 assets, 2 fixups, 3 terrain).
fn publish_until(signals: &TrackSignals, upto: usize) {
    if upto >= 1 {
        signals.assets_ready.publish(AssetSeed::default());
        *signals.record_run.lock().unwrap() = Arc::downgrade(record_run());
    }
    if upto >= 2 {
        signals.fixups_done.publish(RecordAssetInputs::default());
    }
    if upto >= 3 {
        signals.terrain_done.publish(TerrainAssetInputs { grass_nifs: vec![AssetRef::default()], ..Default::default() });
    }
}

fn record_ok() -> RecordFn {
    Arc::new(|args| {
        publish_until(args.signals, 3);
        Ok(())
    })
}

fn record_fails_after(upto: usize) -> RecordFn {
    Arc::new(move |args| {
        publish_until(args.signals, upto);
        Err(UnifiedError::Phase { label: "Translate Records".into(), msg: "boom".into() })
    })
}

/// Keeps converting until the asset track's failure flag stops it at a phase boundary.
fn record_until_asset_failure() -> RecordFn {
    Arc::new(|args| {
        publish_until(args.signals, 3);
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            if args.signals.asset_track_failed.load(Ordering::SeqCst) {
                return Err(UnifiedError::Invalid("asset track failed — aborting record track before Build ESP".into()));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    })
}

struct Outcome {
    calls: Vec<String>,
    result: Result<Vec<PathBuf>, String>,
    events: Vec<Value>,
    phase_failures: Vec<String>,
    diagnostics_root: PathBuf,
    mod_root: PathBuf,
    collision_dirs: Vec<PathBuf>,
    _tmp: tempfile::TempDir,
}

type Configure = Box<dyn FnOnce(&mut PluginPortRequest, &mut UnifiedOptions) + Send>;

struct Case {
    source_game: &'static str,
    serialize: bool,
    record: RecordFn,
    waves: FakeWaves,
    configure: Configure,
    preflight_error: Option<String>,
    finalize_error: Option<String>,
    stream: bool,
    cancel_hook: bool,
}

impl Case {
    fn new(serialize: bool, record: RecordFn) -> Self {
        Self {
            source_game: "fo76",
            serialize,
            record,
            waves: FakeWaves::default(),
            configure: Box::new(|_, _| {}),
            preflight_error: None,
            finalize_error: None,
            stream: false,
            cancel_hook: false,
        }
    }

    fn run(self) -> Outcome {
        within(move || {
            let tmp = tempfile::tempdir().unwrap();
            let plugin = tmp.path().join("Test.esm");
            std::fs::write(&plugin, b"TES4").unwrap();
            let mut request = PluginPortRequest::new(Game::from_str(self.source_game).unwrap(), Game::Fo4, vec![plugin], tmp.path().join("out"));
            request.diagnostics_root = Some(tmp.path().join("diagnostics"));
            request.options.convert_textures = true;
            request.options.build_precombines = false;
            request.options.generate_previs = false;
            let mut opts = UnifiedOptions { serialize_tracks: self.serialize, ..UnifiedOptions::default() };
            (self.configure)(&mut request, &mut opts);
            let mod_root = request.output_root.join("Test");
            let sink = Arc::new(RecordingSink::default());
            let mut waves = self.waves;
            if self.cancel_hook {
                let cancel_sink = Arc::clone(&sink);
                waves.on_block = Some(Arc::new(move || cancel_sink.cancel()));
            }
            let calls: Log = Arc::default();
            let mut backend = FakeBackend::new(Arc::clone(&calls), self.record, waves);
            backend.preflight_error = self.preflight_error;
            backend.finalize_error = self.finalize_error;
            if self.stream {
                backend.stream_files = vec![mod_root.join("Test - Main.ba2"), mod_root.join("Test - Textures.ba2")];
                backend.pack_result = vec![mod_root.join("Test - Main.ba2")];
            } else {
                backend.pack_result = vec![mod_root.join("Test - Main.ba2")];
            }
            let result = run_unified_with(&mut request, &*sink, opts, &backend);
            let outcome_result = result.map(|r| r.planned_archives).map_err(|e| e.message());
            let collision_dirs = backend.collision_dirs.lock().unwrap().clone();
            Outcome {
                calls: calls.lock().unwrap().clone(),
                result: outcome_result,
                events: sink.events(),
                phase_failures: request.phase_failures.clone(),
                diagnostics_root: tmp.path().join("diagnostics"),
                mod_root,
                collision_dirs,
                _tmp: tmp,
            }
        })
    }
}

fn waves_of(calls: &[String]) -> Vec<String> {
    calls.iter().filter_map(|c| c.strip_prefix("wave:build_wave ")).map(str::to_string).collect()
}

fn run_state_status(diagnostics_root: &Path) -> String {
    let text = std::fs::read_to_string(diagnostics_root.join("run_state.json")).unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["status"].as_str().unwrap().to_string()
}

fn driver_calls(calls: &[String]) -> Vec<String> {
    calls.iter().filter(|c| !c.starts_with("wave:") && !c.starts_with("post:") && *c != "preflight").cloned().collect()
}

#[test]
fn tes_weapon_profiles_require_anim_text_even_when_the_option_is_off() {
    for source in ["skyrimse", "oblivion"] {
        for profiles in [false, true] {
            let record = Arc::new(move |args: &RecordTrackArgs| {
                let flag = if source == "skyrimse" { &args.ctx.fnv_legacy.skyrim_weapon_animation_profiles }
                    else { &args.ctx.fnv_legacy.oblivion_weapon_animation_profiles };
                flag.store(profiles, Ordering::SeqCst);
                publish_until(args.signals, 3);
                Ok(())
            });
            let mut case = Case::new(true, record);
            case.source_game = source;
            case.configure = Box::new(|request, _| request.options.generate_anim_text_data = false);
            let out = case.run();
            assert!(out.result.is_ok(), "{source}: {:?}", out.result);
            assert_eq!(out.calls.iter().any(|call| call == "anim_text"), profiles, "{source}");
        }
    }
}

#[test]
fn record_fails_before_each_gate_finishes_in_every_mode() {
    let gates = ["assets_ready", "fixups_done", "terrain_done", "record_done"];
    for serialize in [true, false] {
        for (upto, gate) in gates.iter().enumerate() {
            let out = Case::new(serialize, record_fails_after(upto)).run();
            let context = format!("serialize={serialize} failed before {gate}");
            assert_eq!(out.result.as_ref().unwrap_err(), "boom", "{context}");
            let driver = driver_calls(&out.calls);
            let expected: Vec<&str> = if serialize {
                vec!["sink_create", "records", "sink_abort", "sink_drop"]
            } else {
                vec!["sink_create", "records", "assets", "sink_abort", "sink_drop"]
            };
            let mut seen = driver.clone();
            // The concurrent asset thread logs "assets" whenever the scheduler runs it.
            seen.sort_by_key(|c| expected.iter().position(|e| e == c));
            assert_eq!(seen, expected, "{context}");
            assert!(!out.calls.iter().any(|c| c.starts_with("post:")), "{context}");
            assert_eq!(run_state_status(&out.diagnostics_root), "failed", "{context}");
            // No wave runs once the record track failed, except a deferred A3 already past terrain_done.
            let waves = waves_of(&out.calls);
            assert!(waves.is_empty() || (!serialize && upto == 3 && waves == ["A3"]), "{context}: {waves:?}");
        }
    }
}

#[test]
fn asset_wave_failure_mid_record_cancels_the_record_run() {
    let mut case = Case::new(false, record_until_asset_failure());
    case.waves.fail_on = Some(PhaseId::ConvertMaterialsV2.name().into());
    let out = case.run();
    assert!(out.result.as_ref().unwrap_err().contains("asset track failed"), "{:?}", out.result);
    assert!(out.calls.iter().any(|c| c == "wave:conversion_run_cancel 99"), "{:?}", out.calls);
    assert!(out.calls.contains(&"sink_abort".to_string()));
    assert_eq!(out.calls.last().unwrap(), "sink_drop");
}

#[test]
fn serialized_wave_failure_fails_the_run_after_the_record_track() {
    let mut case = Case::new(true, record_ok());
    case.waves.fail_on = Some(PhaseId::ConvertTexturesV2.name().into());
    let out = case.run();
    assert_eq!(out.result.unwrap_err(), "native boom in convert_textures_v2");
    assert_eq!(waves_of(&out.calls), ["A1", "A2"]);
    assert!(!out.calls.iter().any(|c| c == "final_plugin"));
}

#[test]
fn cancel_during_a2_cancels_the_asset_runs() {
    let mut case = Case::new(true, record_ok());
    case.waves.block_on = Some(PhaseId::ConvertTexturesV2.name().into());
    case.cancel_hook = true;
    let out = case.run();
    assert_eq!(out.result.unwrap_err(), "conversion cancelled during asset wave A2");
    assert!(out.calls.iter().any(|c| c == "wave:cancel_all"), "{:?}", out.calls);
    assert!(out.calls.contains(&"sink_abort".to_string()));
    assert_eq!(out.calls.last().unwrap(), "sink_drop");
}

#[test]
fn sees_terrain_grass_published_before_it() {
    let case = Case::new(true, record_ok());
    let seen = Arc::clone(&case.waves.terrain_seen);
    assert!(case.run().result.is_ok());
    let seen = seen.lock().unwrap().clone();
    assert!(seen.contains(&("A2".to_string(), true)), "{seen:?}");
}

#[test]
fn serialized_and_deferred_tracks_run_every_wave() {
    for (serialize, order) in [(true, ["A1", "A2", "A3", "A4"]), (false, ["A3", "A1", "A2", "A4"])] {
        let out = Case::new(serialize, record_ok()).run();
        assert!(out.result.is_ok(), "serialize={serialize}: {:?}", out.result);
        assert_eq!(waves_of(&out.calls), order, "serialize={serialize}");
        let driver = driver_calls(&out.calls);
        assert!(!driver.contains(&"sink_abort".to_string()));
        assert_eq!(driver.last().unwrap(), "sink_drop");
        assert_eq!(run_state_status(&out.diagnostics_root), "done");
        assert!(out.events.iter().any(|e| e["type"] == "complete"));
    }
}

#[test]
fn continue_on_error_records_the_wave_failure_and_finishes() {
    let mut case = Case::new(true, record_ok());
    case.waves.fail_on = Some(PhaseId::ConvertTexturesV2.name().into());
    case.configure = Box::new(|request, _| request.options.continue_on_error = true);
    let out = case.run();
    assert!(out.result.is_ok(), "{:?}", out.result);
    assert_eq!(waves_of(&out.calls), ["A1", "A2", "A3", "A4"]);
    assert_eq!(out.phase_failures, ["Asset wave A2: native boom in convert_textures_v2"]);
}

#[test]
fn finalize_plugin_records_failure_stops_the_run_even_with_continue_on_error() {
    let mut case = Case::new(true, record_ok());
    case.finalize_error = Some("receipt store: Access denied. (os error 5)".into());
    case.configure = Box::new(|request, _| request.options.continue_on_error = true);
    let out = case.run();
    assert_eq!(out.result.unwrap_err(), "receipt store: Access denied. (os error 5)");
    let after: Vec<&String> = out.calls.iter().skip_while(|c| *c != "final_plugin").skip(1).collect();
    assert!(!after.iter().any(|c| *c == "precombines" || c.starts_with("post:")), "{after:?}");
}

#[test]
fn serialized_record_failure_starts_no_assets_or_postflight() {
    let mut case = Case::new(true, record_fails_after(0));
    case.source_game = "fnv";
    case.configure = Box::new(|_, opts| {
        opts.enable_ba2 = false;
        opts.record_preflight_complete = true;
        opts.lod_hook = Some(Box::new(|_, _, _, _| panic!("lod ran after a fatal record failure")));
        opts.land_cache_hook = Some(Box::new(|_, _| panic!("land cache ran after a fatal record failure")));
    });
    let out = case.run();
    assert_eq!(out.result.unwrap_err(), "boom");
    assert_eq!(out.calls, ["sink_create", "records", "sink_abort", "sink_drop"]);
    assert_eq!(run_state_status(&out.diagnostics_root), "failed");
}

#[test]
fn fatal_record_preflight_starts_no_output_or_asset_work() {
    for serialize in [true, false] {
        let mut case = Case::new(serialize, record_ok());
        case.source_game = "fnv";
        case.preflight_error = Some("legacy PACK preflight blocked conversion".into());
        case.configure = Box::new(|_, opts| opts.enable_ba2 = false);
        let out = case.run();
        assert_eq!(out.result.unwrap_err(), "legacy PACK preflight blocked conversion");
        assert_eq!(out.calls, ["preflight"]);
        assert!(!out.mod_root.exists());
    }
}

fn phase_events(events: &[Value], labels: &[&str]) -> Vec<(String, String, String)> {
    events
        .iter()
        .filter(|e| e["type"] == "phase_start" || e["type"] == "phase_complete")
        .filter(|e| labels.contains(&e["data"]["phase_name"].as_str().unwrap()))
        .map(|e| {
            let kind = if e["type"] == "phase_start" { "start" } else { "complete" };
            (kind.to_string(), e["data"]["phase_name"].as_str().unwrap().to_string(), e["data"]["status"].as_str().unwrap().to_string())
        })
        .collect()
}

#[test]
fn lod_hook_fires_after_assets_before_pack() {
    let lod_order: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut case = Case::new(true, record_ok());
    let seen = Arc::clone(&lod_order);
    case.configure = Box::new(move |request, opts| {
        request.options.validate_collision = true;
        opts.lod_hook = Some(Box::new(move |_, _, _, _| {
            seen.lock().unwrap().push("lod".into());
            Ok(())
        }));
    });
    let out = case.run();
    assert!(out.result.is_ok(), "{:?}", out.result);
    let driver: Vec<String> = driver_calls(&out.calls).into_iter().filter(|c| !c.starts_with("sink")).collect();
    assert_eq!(driver, ["records", "assets", "final_plugin", "drop_assets", "collision", "pack"]);
    assert_eq!(*lod_order.lock().unwrap(), ["lod"]);
    // LOD runs after the asset runs were released and before collision/pack.
    let lod_label = ["Generate LOD"];
    assert_eq!(phase_events(&out.events, &lod_label).len(), 2);
    let labels = ["Finalize Plugin Records", "Generate LOD", "Pack BA2"];
    assert_eq!(
        phase_events(&out.events, &labels),
        [
            ("start".into(), "Finalize Plugin Records".into(), "running".into()),
            ("complete".into(), "Finalize Plugin Records".into(), "completed".into()),
            ("start".into(), "Generate LOD".into(), "running".into()),
            ("complete".into(), "Generate LOD".into(), "completed".into()),
            ("start".into(), "Pack BA2".into(), "running".into()),
            ("complete".into(), "Pack BA2".into(), "completed".into()),
        ]
    );
    let items: Vec<Value> = out
        .events
        .iter()
        .filter(|e| e["type"] == "item_progress")
        .map(|e| json!([e["data"]["phase_name"], e["data"]["completed_items"], e["data"]["total_items"], e["data"]["current_item"]]))
        .collect();
    assert_eq!(
        items[items.len() - 3..],
        [
            json!(["Pack BA2", 0, 0, "Reconciling and planning BA2 archives"]),
            json!(["Pack BA2", 0, 0, "SeventySix - LOD.ba2.tmp (1/24)"]),
            json!(["Pack BA2", 1, 24, "Packed SeventySix - LOD.ba2.tmp"]),
        ]
    );
    assert!(out.diagnostics_root.join("run_state.json").is_file());
    assert_eq!(out.collision_dirs, [out.diagnostics_root.join("collision_validation")]);
    let lod_position = out.calls.iter().position(|c| c == "drop_assets").unwrap();
    let pack_position = out.calls.iter().position(|c| c == "pack").unwrap();
    assert!(lod_position < pack_position);
}

#[test]
fn lod_hook_none_skips_lod_and_collision_by_default() {
    let out = Case::new(true, record_ok()).run();
    assert!(out.result.is_ok(), "{:?}", out.result);
    let driver: Vec<String> = driver_calls(&out.calls).into_iter().filter(|c| !c.starts_with("sink")).collect();
    assert_eq!(driver, ["records", "assets", "final_plugin", "pack", "drop_assets"]);
    assert!(phase_events(&out.events, &["Generate LOD"]).is_empty());
    assert!(!out.mod_root.join("manifest.json").exists());
}

fn stream_case(record: RecordFn) -> Outcome {
    let mut case = Case::new(true, record);
    case.stream = true;
    case.configure = Box::new(|_, opts| {
        opts.stream_archives = true;
        opts.expanded_archives = false;
    });
    case.run()
}

#[test]
fn stream_archives_keep_only_sealed_archives_after_a_successful_run() {
    let out = stream_case(record_ok());
    assert!(out.result.is_ok(), "{:?}", out.result);
    assert!(out.calls.contains(&"seal_streamed".to_string()));
    assert!(out.mod_root.join(".stream_archives.json").is_file());
    assert!(out.mod_root.join("Test - Main.ba2").is_file());
    assert!(!out.mod_root.join("Test - Textures.ba2").exists());
}

#[test]
fn stream_archives_are_removed_after_a_failed_run() {
    let out = stream_case(record_fails_after(1));
    assert_eq!(out.result.unwrap_err(), "boom");
    assert!(!out.mod_root.join("Test - Main.ba2").exists());
    assert!(!out.mod_root.join("Test - Textures.ba2").exists());
    assert_eq!(out.calls.last().unwrap(), "sink_drop");
}

#[test]
fn stream_archives_reject_unsupported_layouts() {
    let mut case = Case::new(true, record_ok());
    case.configure = Box::new(|_, opts| opts.stream_archives = true);
    let out = case.run();
    assert!(out.result.unwrap_err().starts_with("stream_archives needs a fo76->fo4 full build"));
    assert!(out.calls.is_empty());
}

#[test]
fn gates_release_waiters_on_failure_and_keep_published_values() {
    let signals = Arc::new(TrackSignals::new());
    let waiter = {
        let signals = Arc::clone(&signals);
        std::thread::spawn(move || signals.terrain_done.wait().is_none())
    };
    signals.assets_ready.publish(AssetSeed::default());
    assert!(signals.assets_ready.wait().is_some());
    signals.release_record_failed();
    assert!(waiter.join().unwrap(), "a released gate wakes its waiter with None");
    assert!(signals.assets_ready.wait().is_none(), "a record failure overrides an earlier publish");

    let pending = TrackSignals::new();
    pending.assets_ready.publish(AssetSeed::default());
    pending.release_pending();
    assert!(pending.assets_ready.wait().is_some(), "release_pending keeps published gates");
    assert!(pending.fixups_done.wait().is_none());
}

#[test]
fn wave_stages_run_in_order_and_stop_at_the_first_failure_cap_or_cancel() {
    use bacup_driver::unified::waves::drainer::MultiRunDrainer;
    use bacup_driver::unified::waves::track::run_stages_in_order;
    use conversion_native::phase::{PhaseError, PhaseReport};

    let stage = |phase: &str| -> PlanStage {
        serde_json::from_value(json!({"phase": phase, "run_id": 1, "mod_path": "", "source_extracted_dir": ""})).unwrap()
    };
    let stages = [stage("a"), stage("b"), stage("c")];
    let sink = RecordingSink::default();
    let drainer = MultiRunDrainer::with_source(Vec::new(), &sink, 4.0, None, Box::new(NoEvents));
    let ran = Mutex::new(Vec::new());
    let run = |fail: &'static str, failed_items: u32| {
        let ran = &ran;
        move |s: &PlanStage, _: &AtomicBool| -> Result<PhaseReport, PhaseError> {
            ran.lock().unwrap().push(s.phase.clone());
            match s.phase.as_str() {
                p if p == fail => Err(PhaseError::Internal("boom".into())),
                _ => Ok(PhaseReport { assets_written: 2, items_failed: failed_items, ..Default::default() }),
            }
        }
    };
    let cancel = AtomicBool::new(false);
    let wave = WaveRun { drainer: &drainer, max_asset_failures: None, cancel: &cancel };

    assert_eq!(run_stages_in_order(&stages, &wave, run("b", 0)), Err("stage b failed: boom".into()));
    assert_eq!(*ran.lock().unwrap(), ["a", "b"]);
    let state = drainer.state_snapshot();
    assert_eq!(state["completed_stages"], json!(["a"]));
    assert_eq!(state["stage_errors"]["b"], "boom");

    ran.lock().unwrap().clear();
    let capped = WaveRun { max_asset_failures: Some(2), ..wave };
    let err = run_stages_in_order(&stages, &capped, run("-", 2)).unwrap_err();
    assert_eq!(err, "stage b failed: max-asset-failures exceeded: 4 > 2");
    assert_eq!(*ran.lock().unwrap(), ["a", "b"]);

    ran.lock().unwrap().clear();
    cancel.store(true, Ordering::SeqCst);
    assert_eq!(run_stages_in_order(&stages, &capped, run("-", 0)), Err("cancelled".into()));
    assert!(ran.lock().unwrap().is_empty());
}
