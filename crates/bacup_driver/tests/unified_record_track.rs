mod unified_common;

use conversion_native::game::Game;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use unified_common::{RecordingSink, parity_dir};
use bacup_driver::model::models::{
    AssetRef, ConversionContext, ConversionSummary, PluginPortOptions, PluginPortRequest,
};
use bacup_driver::system::memory_report::MemoryReport;
use bacup_driver::unified::UnifiedCtx;
use bacup_driver::unified::context::TargetAssetPreflight;
use bacup_driver::unified::error::{UnifiedError, UnifiedResult};
use bacup_driver::unified::events::Runner;
use bacup_driver::unified::record::collect_assets::NativeAssets;
use bacup_driver::unified::record::legacy::{LegacyWeaponAnimations, weapon_animation_gate};
use bacup_driver::unified::record::track::{
    PhaseSpec, RecordPhaseBodies, TrackState, UnifiedDriver, apply_raise_policy,
};
use bacup_driver::unified::signals::{AssetSeed, Gate, RecordAssetInputs, TrackSignals};
use conversion_native::run::{OwnedRun, RunConfig, RunParams, create_run};
use conversion_native::source_inventory::SourceAssetInventory;
use conversion_native::target_preflight::AssetIndex;
use conversion_native::terrain_textures::manifest::TerrainTextureJob;
use serde_json::{Value, json};

type Log = Arc<Mutex<Vec<Value>>>;

#[derive(Clone, Default)]
struct Case {
    name: &'static str,
    source: &'static str,
    target: &'static str,
    rust: bool,
    legacy: bool,
    fail_at: Option<&'static str>,
    asset_failed: bool,
    cancelled: bool,
}

impl Case {
    fn new(name: &'static str) -> Self {
        Self { name, source: "fo76", target: "fo4", rust: true, ..Self::default() }
    }
    fn pair(mut self, source: &'static str, target: &'static str) -> Self {
        self.source = source;
        self.target = target;
        self
    }
    fn no_run(mut self) -> Self {
        self.rust = false;
        self
    }
    fn legacy(mut self) -> Self {
        self.legacy = true;
        self
    }
    fn fail(mut self, at: &'static str) -> Self {
        self.fail_at = Some(at);
        self
    }
}

struct FakeBodies {
    case: Case,
    request: PluginPortRequest,
    root: PathBuf,
    log: Log,
}

impl FakeBodies {
    fn push(&self, event: Value) {
        self.log.lock().unwrap().push(event);
    }

    fn call(&self, name: &str) -> UnifiedResult<()> {
        self.push(json!({"kind": "call", "name": name}));
        match self.case.fail_at {
            Some(at) if at == name => Err(UnifiedError::Native(format!("boom in {name}"))),
            _ => Ok(()),
        }
    }

    fn native(&self, name: &str) {
        self.push(json!({"kind": "native", "name": name}));
    }
}

impl RecordPhaseBodies for FakeBodies {
    fn topo_sort(&mut self, plugins: &[PathBuf], _: &Runner) -> Vec<PathBuf> {
        let _ = self.call("_topo_sort");
        plugins.to_vec()
    }

    fn build_context(&mut self, source_plugin: &Path, plugin_name: &str, mod_path: &Path, _: &Runner) -> UnifiedResult<UnifiedCtx> {
        self.call("_build_context")?;
        let conversion = ConversionContext {
            source_game: self.case.source.into(),
            target_game: self.case.target.into(),
            mod_path: mod_path.to_path_buf(),
            output_plugin_name: plugin_name.into(),
            is_whole_plugin: true,
            source_data_dir: Some(self.root.join("source")),
            conversion_workers: Some(3),
            addon_index_map: BTreeMap::from([(3, 7)]),
            summary: ConversionSummary { mod_path: mod_path.to_string_lossy().into_owned(), ..Default::default() },
            ..Default::default()
        };
        let mut ctx = UnifiedCtx::new(conversion, source_plugin.to_path_buf());
        // RSS sampling is slow in debug builds and irrelevant to the sequence.
        ctx.memory = Some(MemoryReport::with(1.0, None, Arc::new(|| 0.0)));
        ctx.target_preflight.missing_masters = vec!["Missing.esm".into()];
        ctx.target_preflight.warnings = vec!["a preflight warning".into()];
        let mut index = TargetAssetPreflight::from_files(AssetIndex::default());
        index.warnings = vec!["an index warning".into()];
        ctx.target_asset_index = Some(Arc::new(index));
        Ok(ctx)
    }

    fn active_policies(&mut self, _: &mut UnifiedCtx) {
        // The name the goldens record for this step.
        let _ = self.call("_active_mvp_creature_profile");
    }

    fn clean_stale_authoring_for_direct_esp(&mut self, _: &Path) -> UnifiedResult<()> {
        self.call("_clean_stale_authoring_for_direct_esp")
    }

    fn collect_assets_native(&mut self, _: &Path, _: &mut UnifiedCtx, _: &Runner) -> UnifiedResult<NativeAssets> {
        self.call("_collect_assets_native")?;
        let assets = ["asset-a", "asset-b"]
            .into_iter()
            .map(|path| AssetRef { source_path: path.into(), ..Default::default() })
            .collect();
        Ok(NativeAssets { assets, inventory: None })
    }

    fn has_rust_run(&self) -> bool {
        self.case.rust
    }

    fn record_run(&self) -> Option<&OwnedRun> {
        self.case.rust.then(|| &**record_run())
    }

    fn phase(&mut self, _: &mut TrackState<'_>, spec: &PhaseSpec, _: &Runner) -> UnifiedResult<()> {
        self.push(json!({
            "kind": "phase", "phase_no": spec.phase_no, "label": spec.label, "raise_on_error": spec.raise_on_error,
        }));
        if self.case.fail_at == Some(spec.label) {
            return Err(UnifiedError::Phase { label: spec.label.into(), msg: format!("boom in {}", spec.label) });
        }
        Ok(())
    }

    fn apply_registry_mappings(&mut self, _: &UnifiedCtx) -> UnifiedResult<()> {
        self.call("_apply_registry_mappings")
    }

    fn run_optional_fnv_legacy_phase(&mut self, _: &UnifiedCtx, _: &Path, _: &Runner) -> UnifiedResult<bool> {
        self.call("_run_optional_fnv_legacy_phase")?;
        Ok(self.case.legacy)
    }

    fn run_convert_creatures_phase(&mut self, _: &UnifiedCtx, _: &Runner) -> UnifiedResult<()> {
        self.call("_run_convert_creatures_phase")
    }

    fn run_convert_equipment_phase(&mut self, _: &UnifiedCtx, _: &Runner) -> UnifiedResult<()> {
        self.call("_run_convert_equipment_phase")
    }

    fn attach_sink(&mut self, _: u64) -> UnifiedResult<()> {
        Ok(())
    }

    fn run_creature_corpus_execution(&mut self, _: &UnifiedCtx, _: &Runner) -> UnifiedResult<()> {
        self.call("_run_mvp_creature_corpus_execution")
    }

    fn run_weapon_animation_phase(&mut self, kind: LegacyWeaponAnimations, _: &UnifiedCtx, _: &Runner) -> UnifiedResult<()> {
        if weapon_animation_gate(kind, &self.request)? {
            self.push(json!({"kind": "native_run_phase", "name": kind.phase().name(), "params_keys": ["mod_prefix"]}));
        }
        Ok(())
    }

    fn asset_seed(&mut self, _: &UnifiedCtx, assets: &[AssetRef], _: Option<Arc<SourceAssetInventory>>) -> UnifiedResult<AssetSeed> {
        Ok(AssetSeed { assets: assets.to_vec(), ..AssetSeed::default() })
    }

    fn fixup_products(&mut self, _: &UnifiedCtx) -> RecordAssetInputs {
        RecordAssetInputs::default()
    }

    fn harvest_terrain_products(&mut self, _: &Path, _: &Runner) -> UnifiedResult<Vec<TerrainTextureJob>> {
        self.push(json!({"kind": "call", "name": "harvest_terrain_products"}));
        Ok(Vec::new())
    }

    fn close_source_handle(&mut self, _: &UnifiedCtx) -> UnifiedResult<()> {
        self.call("_close_source_handle")
    }

    fn close_target_master_handles(&mut self, _: &UnifiedCtx) -> UnifiedResult<()> {
        self.call("_close_target_master_handles")
    }

    fn release_remap_state(&mut self) -> UnifiedResult<()> {
        self.native("release_remap_state");
        Ok(())
    }

    fn release_master_handles(&mut self) -> UnifiedResult<()> {
        self.native("release_master_handles");
        Ok(())
    }

    fn release_source_handle(&mut self) -> UnifiedResult<bool> {
        self.native("release_source_handle");
        Ok(true)
    }

    fn trim_allocator(&mut self) {
        self.push(json!({"kind": "call", "name": "trim_allocator"}));
    }

    fn emit_authoring_yaml_for_build(&mut self, _: &UnifiedCtx, _: &Runner) -> bool {
        let _ = self.call("_emit_authoring_yaml_for_build");
        false
    }

    fn drain_and_drop_rust_run(&mut self, _: &mut UnifiedCtx) {
        let _ = self.call("_drain_and_drop_rust_run");
    }

    fn patch_projected_worldspace_subrecords(&mut self, _: &UnifiedCtx, _: &Runner, _: &Path) -> UnifiedResult<()> {
        self.call("_patch_projected_worldspace_subrecords")
    }

    fn update_registry(&mut self, _: &UnifiedCtx) {
        let _ = self.call("_update_registry");
    }

    fn merge_summary(&mut self, _: &UnifiedCtx) {
        let _ = self.call("_merge_summary");
    }

    fn merge_run_result(&mut self, _: &UnifiedCtx) {
        let _ = self.call("_merge_run_result");
    }

    fn aggregate_summary(&self) -> ConversionSummary {
        ConversionSummary::default()
    }
}

fn base_options() -> PluginPortOptions {
    PluginPortOptions {
        translate_records: true,
        convert_terrain: true,
        build_esp: true,
        convert_scripts: true,
        convert_nifs: false,
        convert_textures: false,
        convert_materials: false,
        convert_havok: false,
        synthesize_drivers: false,
        convert_animations: false,
        copy_sounds: false,
        validate_output: false,
        ..PluginPortOptions::default()
    }
}

fn normalize_time(text: &str) -> String {
    let pattern = regex::Regex::new(r"\d+\.\d{3}s").unwrap();
    pattern.replace_all(text, "{T}s").into_owned()
}

fn run_case(case: Case, tweak: impl FnOnce(&mut PluginPortOptions)) -> Result<(), Vec<String>> {
    let root = tempfile::tempdir().unwrap();
    let plugin = match case.source {
        "fo76" => "SeventySix.esm",
        "skyrimse" => "Skyrim.esm",
        "fnv" => "FalloutNV.esm",
        _ => "Fallout4.esm",
    };
    let source_path = root.path().join(plugin);
    std::fs::write(&source_path, b"not a real plugin").unwrap();
    let mut options = base_options();
    tweak(&mut options);
    let mut request = PluginPortRequest::new(Game::from_str(case.source).unwrap(), Game::from_str(case.target).unwrap(), vec![source_path], root.path().join("out"));
    request.options = options;

    let log: Log = Log::default();
    let signals = TrackSignals::new();
    let observer_log = log.clone();
    signals.set_observer(move |name| observer_log.lock().unwrap().push(json!({"kind": "signal", "name": name})));
    if case.asset_failed {
        signals.asset_track_failed.store(true, Ordering::SeqCst);
    }
    let sink = RecordingSink::default();
    if case.cancelled {
        sink.cancel();
    }
    let mut driver = UnifiedDriver::new(&request, &signals);
    let land_log = log.clone();
    *signals.record_run.lock().unwrap() = std::sync::Arc::downgrade(record_run());
    driver.on_land_cache_ready = Some(Box::new(move |_, run| {
        assert_eq!(run.map(OwnedRun::id), Some(record_run().id()), "the hook receives the record run");
        land_log.lock().unwrap().push(json!({"kind": "call", "name": "land_cache_hook"}));
        true
    }));
    let mut bodies = FakeBodies {
        case: case.clone(),
        request: request.clone(),
        root: root.path().to_path_buf(),
        log: log.clone(),
    };
    let result = driver.run_record_track(&mut bodies, &sink);

    let golden_path = parity_dir().expect("MK_PARITY_DIR").join("b7/cases/record_sequence").join(format!("{}.json", case.name));
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(&golden_path).unwrap()).unwrap();

    let events = log.lock().unwrap().clone();
    let phases: Vec<Value> = events
        .iter()
        .filter(|e| e["kind"] == "phase")
        .map(|e| json!({"phase_no": e["phase_no"], "label": e["label"]}))
        .collect();
    let assets: Vec<String> = signals
        .assets_ready
        .get()
        .map(|seed| seed.assets.iter().map(|a| a.source_path.clone()).collect())
        .unwrap_or_default();
    let addon: BTreeMap<String, i64> = signals
        .fixups_done
        .get()
        .and_then(|p| p.conversion.as_ref().map(|c| c.addon_index_map.clone())).map(|m| m.iter().map(|(k, v)| (k.to_string(), *v)).collect())
        .unwrap_or_default();
    let signals_set = json!({
        "assets_ready": (signals.assets_ready.is_released()),
        "fixups_done": (signals.fixups_done.is_released()),
        "terrain_done": (signals.terrain_done.is_released()),
        "record_done": (signals.record_done.is_released()),
        "record_failed": signals.record_failed(),
        "asset_a2_done": (signals.asset_a2_done.is_released()),
    });
    let runner_logs: Vec<Value> = sink
        .events()
        .iter()
        .filter(|e| e["type"] == "log")
        .map(|e| json!([e["level"], normalize_time(e["message"].as_str().unwrap())]))
        .collect();
    let (error_type_value, error_message) = match &result {
        Ok(_) => (Value::Null, Value::Null),
        Err(err) => (json!(matches!(err, UnifiedError::Invalid(_))), json!(err.message())),
    };

    let mut problems = Vec::new();
    let mut check = |what: &str, actual: Value, expected: &Value| {
        if &actual != expected {
            problems.push(format!("{} / {what}\n  actual:   {actual}\n  expected: {expected}", case.name));
        }
    };
    check("phases", json!(phases), &golden["phases"]);
    check("events", json!(events), &golden["events"]);
    check("assets", json!(assets), &golden["assets"]);
    check("addon_index_map", json!(addon), &golden["addon_index_map"]);
    check("signals_set", signals_set, &golden["signals_set"]);
    check("runner_logs", json!(runner_logs), &golden["runner_logs"]);
    check("returned_aggregate_summary", json!(result.is_ok()), &json!(!golden["returned_aggregate_summary"].is_null()));
    check("error.message", error_message, &golden["error"].get("message").cloned().unwrap_or(Value::Null));
    let expected_value_error = golden["error"]["type"] == "ValueError";
    if !error_type_value.is_null() {
        check("error is ValueError", error_type_value, &json!(expected_value_error));
    } else {
        check("error absent", json!(true), &json!(golden["error"].is_null()));
    }
    if problems.is_empty() { Ok(()) } else { Err(problems) }
}

type Tweak = Box<dyn FnOnce(&mut PluginPortOptions)>;

fn cases() -> Vec<(Case, Tweak)> {
    let c = Case::new;
    let mut list: Vec<(Case, Tweak)> = Vec::new();
    macro_rules! add {
        ($case:expr) => {
            list.push(($case, Box::new(|_: &mut PluginPortOptions| {})))
        };
        ($case:expr, |$o:ident| $body:expr) => {
            list.push(($case, Box::new(|$o: &mut PluginPortOptions| $body)))
        };
    }
    add!(c("fo76_fo4_default"));
    add!(c("fo76_fo4_default_no_rust_run").no_run());
    add!(c("fo76_fo4_reuse_land"), |o| o.reuse_terrain_navmesh = true);
    add!(c("fo76_fo4_reuse_land_graft_esm"), |o| o.reuse_terrain_navmesh = true);
    add!(c("fo76_fo4_include_interior_carry_previs"), |o| o.carry_interior_previs = true);
    add!(c("fo76_fo4_npc_faces"), |o| o.convert_npc_faces = true);
    add!(c("fo76_fo4_synth_lod_native_run"), |o| o.synthesize_object_lod = true);
    add!(c("fo76_fo4_synth_lod_existing_output_no_build_esp"), |o| {
        o.synthesize_object_lod = true;
        o.build_esp = false;
    });
    add!(c("fo76_fo4_synth_lod_existing_output_no_rust_run").no_run(), |o| o.synthesize_object_lod = true);
    add!(c("fo76_fo4_validate_output_build_esp"), |o| o.validate_output = true);
    add!(c("fo76_fo4_validate_output_without_build_esp"), |o| {
        o.validate_output = true;
        o.build_esp = false;
    });
    add!(c("fo76_fo4_no_scripts"), |o| o.convert_scripts = false);
    add!(c("fo76_fo4_no_terrain"), |o| o.convert_terrain = false);
    add!(c("fo76_fo4_no_translate"), |o| o.translate_records = false);
    add!(c("fo76_fo4_no_translate_no_terrain_no_build"), |o| {
        o.translate_records = false;
        o.convert_terrain = false;
        o.build_esp = false;
    });
    add!(c("fo76_fo4_fail_translate_records").fail("Translate Records"));
    add!(c("fo76_fo4_fail_convert_terrain").fail("Convert Terrain"));
    add!(c("fo76_fo4_fail_collect_assets").fail("_collect_assets_native"));
    add!(c("fo76_fo4_fail_build_context").fail("_build_context"));
    add!(c("fo76_fo4_fail_build_esp").fail("Build ESP"));
    let mut failed = c("fo76_fo4_asset_track_failed_before_first_phase");
    failed.asset_failed = true;
    add!(failed);
    let mut cancelled = c("fo76_fo4_cancelled_before_start");
    cancelled.cancelled = true;
    add!(cancelled);
    add!(c("skyrimse_fo4").pair("skyrimse", "fo4"));
    add!(c("skyrimse_fo4_weapon_animations").pair("skyrimse", "fo4"), |o| {
        o.convert_nifs = true;
        o.convert_animations = true;
    });
    add!(c("fnv_fo4_legacy_phase_offset").pair("fnv", "fo4").legacy());
    add!(c("fnv_fo4_no_legacy_phase").pair("fnv", "fo4"));
    add!(c("fnv_fo4_weapon_animations_with_legacy").pair("fnv", "fo4").legacy(), |o| {
        o.convert_nifs = true;
        o.convert_animations = true;
    });
    add!(c("fo4_starfield_real_audio").pair("fo4", "starfield"));
    add!(c("fo4_starfield_no_rust_run").pair("fo4", "starfield").no_run());
    list
}

/// Goldens of the deleted `convert_btos` option. Their phase numbers include the BTO slot.
const RETIRED_CONVERT_CASES: [&str; 3] = ["fo76_fo4_btos", "fo76_fo4_btos_npc_faces", "fo76_fo4_everything"];

/// Goldens of removed partial-conversion options (exterior-only, cell bounds, Starfield BTD crop).
const RETIRED_PARTIAL_CASES: [&str; 3] = ["fo76_fo4_no_interior", "fo76_fo4_cell_bounds_rejected", "fo4_starfield_terrain_extent"];

/// Goldens of the removed `--placeholder-audio` mode (fo4:starfield audio is always built natively).
const RETIRED_AUDIO_CASES: [&str; 2] = ["fo4_starfield_placeholder_audio", "fo4_starfield_no_terrain_placeholder"];

/// Golden of the deleted exact creature profile (the creature corpus is the only creature path).
const RETIRED_PROFILE_CASES: [&str; 1] = ["fo76_fo4_mvp_exact_creature_profile"];

#[test]
fn record_sequence_goldens() {
    if parity_dir().is_none() {
        eprintln!("MK_PARITY_DIR not set; skipping record_sequence goldens");
        return;
    }
    let all = cases();
    let total = all.len();
    let mut failures = Vec::new();
    let mut passed = 0;
    for (case, tweak) in all {
        match run_case(case, tweak) {
            Ok(()) => passed += 1,
            Err(problems) => failures.extend(problems),
        }
    }
    eprintln!("record_sequence: {passed}/{total} cases equal");
    assert!(failures.is_empty(), "{passed}/{total} record_sequence cases equal; mismatches:\n{}", failures.join("\n"));
    let on_disk = std::fs::read_dir(parity_dir().unwrap().join("b7/cases/record_sequence")).unwrap().count();
    let retired = RETIRED_CONVERT_CASES.len() + RETIRED_PARTIAL_CASES.len() + RETIRED_AUDIO_CASES.len() + RETIRED_PROFILE_CASES.len();
    assert_eq!(on_disk, total + retired, "every golden case has a Rust case");
}

#[test]
fn raise_policy_follows_run_phase() {
    let spec = |label: &'static str, raise_on_error| PhaseSpec {
        phase_no: 3,
        label,
        raise_on_error,
        body: bacup_driver::unified::record::track::PhaseBody::ConvertTerrain,
    };
    let failure = || Err(UnifiedError::Phase { label: "x".into(), msg: "boom".into() });
    let mut request = PluginPortRequest::new(Game::Fo76, Game::Fo4, Vec::new(), PathBuf::new());

    assert!(apply_raise_policy(&request, &spec("Convert Terrain", true), failure()).is_err());
    assert!(apply_raise_policy(&request, &spec("Rebuild Projected NAVI", false), failure()).is_ok());
    request.options.continue_on_error = true;
    assert!(apply_raise_policy(&request, &spec("Convert Terrain", true), failure()).is_ok());
    assert!(apply_raise_policy(&request, &spec("Translate Records", true), failure()).is_err());
    let cancelled = Err(UnifiedError::Cancelled("stop".into()));
    assert!(apply_raise_policy(&request, &spec("Rebuild Projected NAVI", false), cancelled).is_err());
}

#[test]
fn gate_publish_wait_and_failure_release() {
    let gate: Arc<Gate<u32>> = Arc::new(Gate::new());
    let waiter = {
        let gate = gate.clone();
        thread::spawn(move || gate.wait().map(|v| *v))
    };
    thread::sleep(Duration::from_millis(30));
    gate.publish(5);
    gate.publish(9);
    assert_eq!(waiter.join().unwrap(), Some(5));
    assert_eq!(gate.wait().map(|v| *v), Some(5));

    let failing: Arc<Gate<u32>> = Arc::new(Gate::new());
    let waiter = {
        let gate = failing.clone();
        thread::spawn(move || gate.wait().is_none())
    };
    thread::sleep(Duration::from_millis(30));
    failing.release_failed();
    assert!(waiter.join().unwrap());
    assert!(failing.is_released());
}

#[test]
fn record_failure_releases_every_gate_record_failed_first() {
    let signals = TrackSignals::new();
    let order = Arc::new(Mutex::new(Vec::new()));
    let seen = order.clone();
    signals.set_observer(move |name| seen.lock().unwrap().push(name));
    signals.release_record_failed();
    assert_eq!(
        *order.lock().unwrap(),
        ["record_failed", "assets_ready", "fixups_done", "asset_a2_done", "terrain_done", "record_done"]
    );
    assert!(signals.assets_ready.wait().is_none());
    assert!(signals.terrain_done.wait().is_none());
    assert!(signals.record_done.wait().is_none());
}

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
