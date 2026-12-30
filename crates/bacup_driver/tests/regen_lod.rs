//! `lod/*` and `overlay/*` goldens. lodgen is a scripted backend: nothing here generates LOD from game data.
//!
//! Billboards: only the WARN path is binding. The two warn scenarios are compared with the goldens' reason text
//! swapped for Rust's and the renderer call and its progress line removed. The three without a golden only check
//! that the run carries on.

mod regen_common;
mod retired_convert;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use bacup_driver::system::memory_report::MemoryReport;
use bacup_driver::model::models::PluginPortRequest;
use bacup_driver::regen::lod::*;
use bacup_driver::api::LodMode;
use bacup_driver::regen::types::Ba2Mode;
use bacup_driver::regen::existing_post::{DeployPostArgs, ExistingLodgen, ExistingPostStage};
use bacup_driver::regen::{RegenBackend, RegenError, RegenOptions, RegenPaths, SharedTiming};
use bacup_driver::unified::pack::PackProgressEvent;
use conversion_native::api::sinks::SinkConfig;
use conversion_native::merge_sources::{MergeOptions, MergeReport};
use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::unified::{PackOptions, Runner, UnifiedCtx, UnifiedOptions, UnifiedRunResult};
use bacup_driver::{FinalReport, LogLevel, PhaseProgress};
use lodgen_native::audit::{AuditSummary, TileAudit};
use lodgen_native::progress::{LodGenStats, LodJobs, LodPaths, Progress};
use lodgen_native::settings::LodSettings;
use serde_json::{Value, json};

fn golden_dir() -> Option<PathBuf> {
    let parity = regen_common::parity_dir()?;
    Some(if parity.join("b8").is_dir() { parity.join("b8") } else { parity })
}

fn read_json(path: &Path) -> Value {
    retired_convert::stripped(serde_json::from_str(&std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap())
}

fn norm(text: &str, root: &Path) -> String {
    let root = root.to_string_lossy().replace('\\', "/");
    text.replace('\\', "/").replace(&root, "<ROOT>")
}

fn norm_value(value: &mut Value, root: &Path) {
    match value {
        Value::String(s) => *s = norm(s, root),
        Value::Array(items) => items.iter_mut().for_each(|v| norm_value(v, root)),
        Value::Object(map) => map.values_mut().for_each(|v| norm_value(v, root)),
        _ => {}
    }
}

fn value_of<T: serde::Serialize>(value: &T) -> Value {
    serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
}

fn options(mode: LodMode, native_assets: bool, lod_terrain_btd: bool) -> RegenOptions {
    RegenOptions {
        deploy: true,
        ba2_mode: Ba2Mode::Packed,
        archive_max_bytes: 0,
        ba2_compression_level: None,
        ba2_lz4: false,
        ba2_faster_archives: false,
        write_lodl: false,
        deploy_loose: false,
        workers: None,
        asset_workers: None,
        serialize_tracks: false,
        lod_mode: mode,
        pbr_carry: false,
        texture_landscape_mip_flooding: false,
        native_assets,
        replace_fo4_materials: false,
        frame_power_armor: false,
        upgrade_fo4_materials: false,
        bake_lighting: false,
        bake_world: false,
        post_phases_only: None,
        post_phases_skip: Vec::new(),
        re_use_land: false,
        write_land_cache: false,
        records_only: false,
        nif_record_inputs: None,
        records_and_land: false,
        carry_interior_previs: false,
        fail_on_duplicate_form_ids: false,
        interior_cdx_only: false,
        previs_gpu: false,
        fo4_faces: Default::default(),
        fo76_menu_video: None,
        build_precombines: false,
        generate_previs: false,
        emit_btd4: None,
        lod_terrain_btd,
        generate_anim_text_data: false,
        anim_text_data_native: false,
        validate_collision: false,
        validate_output: false,
        validation_warn_only: false,
        max_asset_failures: None,
        continue_on_error: false,
        max_seconds: None,
        deep_invariants: false,
        export_yaml: false,
        cpu_textures: false,
        asset_cache: regen_core::CacheMode::Off,
        remove_stale_outputs: false,
        memory_report: false,
        direct_deploy_archives: false,
        stream_archives: false,
        delete_while_packing: false,
        source_archives: false,
        update_runtime_ini: false,
        fo4_ba2_target: "og".into(),
        upgrade: false,
        hydrate_upgrade_from_deployed: false,
        mod_version: None,
        upgrade_from: None,
        upgrade_manifest_path: None,
    }
}

fn mode_of(name: &str) -> LodMode {
    serde_json::from_value::<LodMode>(Value::from(name)).unwrap()
}

fn paths_under(root: &Path) -> RegenPaths {
    RegenPaths {
        unreal_source: None,
        source_extracted_dir: root.join("src_extracted"),
        source_data_dir: root.join("src/Data"),
        target_data_dir: root.join("Fallout4/Data"),
        target_ck_ini_path: root.join("Fallout4/CreationKitCustom.ini"),
        target_custom_ini_path: root.join("Fallout4Custom.ini"),
        target_game_ini_path: root.join("Fallout4.ini"),
        output_root: root.join("mods/SeventySix"),
        target_extracted_dir: Some(root.join("fo4_extracted")),
        mod_name: "SeventySix".into(),
        archive_base_name: String::new(),
        resource_dir: None,
        deploy_data_dir: None,
        runtime_ini_path: None,
        diagnostics_root: None,
        target_archives: Default::default(),
        merge_primary_plugin_paths: Vec::new(),
        additional_source_asset_roots: Vec::new(),
        skyrim_quest_runtime_converted_asset_roots: Vec::new(),
        source_game_roots: Vec::new(),
        user_mod: None,
        xdi_esm: None,
        mods_dir: None,
    }
}

#[derive(Default)]
struct LogSink(Mutex<Vec<(String, String)>>);

impl LogSink {
    fn events(&self, root: &Path) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(level, message)| json!({"event": "log", "level": level, "message": norm(message, root)}))
            .collect()
    }
}

impl RunnerSink for LogSink {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn emit_log(&self, level: LogLevel, message: &str) {
        let level = match level {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
        };
        self.0.lock().unwrap().push((level.to_owned(), message.to_owned()));
    }
    fn emit_status(&self, _: &str) {}
    fn emit_phase_start(&self, _: &PhaseProgress) {}
    fn emit_item_progress(&self, _: &PhaseProgress) {}
    fn emit_phase_complete(&self, _: &PhaseProgress) {}
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

type GenerateFn = Box<dyn Fn(&str, &Path) -> LodGenStats + Send + Sync>;

struct ScriptBackend {
    root: PathBuf,
    calls: Mutex<Vec<Value>>,
    discovered: Vec<String>,
    bto_count: usize,
    audit: AuditSummary,
    generate: GenerateFn,
}

impl ScriptBackend {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            calls: Mutex::default(),
            discovered: Vec::new(),
            bto_count: 5,
            audit: AuditSummary::default(),
            generate: Box::new(|_, _| default_stats()),
        }
    }

    fn push(&self, call: Value) {
        self.calls.lock().unwrap().push(call);
    }

    fn n(&self, path: &Path) -> String {
        norm(&path.to_string_lossy(), &self.root)
    }
}

fn default_stats() -> LodGenStats {
    LodGenStats { btr: 2, bto: 3, btt: 0, dds: 4, lod_written: true, warnings: Vec::new() }
}

fn unused<T>(name: &str) -> Result<T, RegenError> {
    Err(RegenError::Invalid(format!("unused backend call: {name}")))
}

impl RegenBackend for ScriptBackend {
    fn run_unified(&self, _: &mut PluginPortRequest, _: &Runner, _: UnifiedOptions) -> Result<UnifiedRunResult, RegenError> {
        unused("run_unified")
    }
    fn merge_sources(&self, _: &MergeOptions) -> Result<MergeReport, RegenError> {
        unused("merge_sources")
    }
    fn preflight_legacy_packs(&self, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        unused("preflight_legacy_packs")
    }
    fn generate_lod(
        &self,
        world_id: &str,
        settings: &LodSettings,
        working_esm: Option<&Path>,
        object_lod_overlay: Option<&Path>,
        _held: Option<&dyn lodgen_native::LodWorldSource>,
        paths: &LodPaths,
        _jobs: &LodJobs,
        progress: &mut dyn Progress,
    ) -> Result<LodGenStats, RegenError> {
        let mut typed = value_of(settings);
        norm_value(&mut typed, &self.root);
        self.push(json!({
            "call": "generate_lod",
            "world": world_id,
            "settings": typed,
            "data_dirs": paths.data_dirs.iter().map(|d| self.n(d)).collect::<Vec<_>>(),
            "output_dir": self.n(&paths.output_dir),
            "plugin_path": working_esm.map(|p| self.n(p)),
            "source_data_dir": paths.source_data_dir.as_deref().map(|p| self.n(p)),
            "object_lod_overlay": object_lod_overlay.map(|p| self.n(p)),
        }));
        progress.report("terrain", 0.5);
        Ok((self.generate)(world_id, &paths.output_dir))
    }
    fn count_fo76_bto_tiles(&self, source_root: &Path, world_editor_id: &str) -> Result<usize, RegenError> {
        self.push(json!({"call": "count_fo76_bto_tiles", "source_data_dir": self.n(source_root), "world": world_editor_id}));
        Ok(self.bto_count)
    }
    fn audit_object_lod_tiles(&self, dir: &Path) -> Result<(AuditSummary, Vec<TileAudit>), RegenError> {
        self.push(json!({"call": "audit_object_lod_tiles", "objects_dir": self.n(dir)}));
        Ok((self.audit.clone(), Vec::new()))
    }
    fn discover_worldspaces(&self, plugin_path: &Path, game: &str) -> Result<Vec<String>, RegenError> {
        self.push(json!({"call": "discover_worldspaces", "args": [plugin_path.to_string_lossy()], "kwargs": {"game": game}}));
        Ok(self.discovered.clone())
    }
    fn extract_archive(&self, _: &Path, _: &Path, _: usize) -> Result<usize, RegenError> {
        unused("extract_archive")
    }
    fn list_archive(&self, _: &Path) -> Result<Vec<String>, RegenError> {
        unused("list_archive")
    }
    fn extract_one(&self, _: &Path, _: &str, _: &Path) -> Result<PathBuf, RegenError> {
        unused("extract_one")
    }
    fn save_target(&self, _: &conversion_native::run::OwnedRun, _: &Path) -> Result<(), RegenError> {
        unused("save_target")
    }
    fn write_always_loose(&self, _: &Path) -> Result<usize, RegenError> {
        unused("write_always_loose")
    }
    fn open_session(&self, _: &mut PluginPortRequest, _: &str, _: &Path, _: &Runner) -> Result<(), RegenError> {
        unused("open_session")
    }
    fn post_phase(&self, _: ExistingPostStage, _: &mut PluginPortRequest, _: &Path, _: &Runner, _: bool) -> Result<(), RegenError> {
        unused("post_phase")
    }
    fn repair_term_markers(&self, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        unused("repair_term_markers")
    }
    fn close_session(&self, _: &PluginPortRequest) {}
    fn run_existing_lodgen(&self, _: &ExistingLodgen<'_>, _: &Runner) -> Result<(), RegenError> {
        unused("run_existing_lodgen")
    }
    fn create_sink(&self, _: SinkConfig) -> Result<u64, RegenError> {
        unused("create_sink")
    }
    fn finalize_sinks(
        &self,
        _: u64,
        _: &Path,
        _: &str,
        _: &UnifiedOptions,
        _: &PackOptions,
        _: &mut dyn FnMut(&PackProgressEvent) -> bool,
    ) -> Result<(), RegenError> {
        unused("finalize_sinks")
    }
    fn drop_sink(&self, _: u64) -> bool {
        true
    }
    fn check_run_invariants(&self, _: &Path, _: bool, _: &[String], _: usize, _: bool) -> Result<(Vec<String>, Vec<String>), RegenError> {
        unused("check_run_invariants")
    }
    fn deploy_post_steps(&self, _: &RegenPaths, _: &[String], _: &SharedTiming, _: &DeployPostArgs) -> Result<(), RegenError> {
        unused("deploy_post_steps")
    }
    fn write_conversion_reports(&self, _: &SharedTiming, _: Option<&MemoryReport>, _: &Path, _: f64) -> Result<(), RegenError> {
        unused("write_conversion_reports")
    }
    fn convert_scripts(&self, _: &mut UnifiedCtx, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        unused("convert_scripts")
    }
    fn finalize_pipboy_map(&self, _: &PluginPortRequest, _: &UnifiedCtx, _: &Runner) -> Result<(), RegenError> {
        unused("finalize_pipboy_map")
    }
}

fn result_json(result: Result<(), RegenError>, root: &Path) -> Value {
    match result {
        Ok(()) => json!({"ok": null}),
        Err(RegenError::Native(message)) => json!({"error_type": "RuntimeError", "error": norm(&message, root)}),
        Err(RegenError::NotFound(message)) => json!({"error_type": "FileNotFoundError", "error": norm(&message, root)}),
        Err(other) => panic!("unexpected error kind: {other}"),
    }
}

fn profile_settings(pair_tag: &str) -> Value {
    json!({
        "_pair_id": pair_tag,
        "global": {
            "worldspaces": ["APPALACHIA", "Savage_Divide"],
            "stride": 8,
            "southwest_cell": [-64, -64],
            "bounds": [-64, -64, 63, 63],
            "generate_trees": true,
            "workers": 3,
        },
        "terrain": {"source": "land"},
        "objects": {"source": "records", "fo76_bto_atlas_pages": false, "fo76_bto_atlas_from_lod": 6},
        "trees": {"trees_3d": true},
    })
}

fn prepared_json(result: Result<Option<PreparedLod>, RegenError>) -> Value {
    match result {
        Ok(None) => json!({"ok": null}),
        Ok(Some(p)) => json!({"ok": [p.worldspaces, p.settings, p.uses_fo76_bto, p.discover_worldspaces]}),
        Err(RegenError::Native(message)) => json!({"error_type": "RuntimeError", "error": message}),
        Err(other) => panic!("unexpected error kind: {other}"),
    }
}

#[test]
fn lod_prepare_matrix() {
    let Some(dir) = golden_dir() else { return };
    let golden = read_json(&dir.join("cases/lod/prepare_matrix.json"));
    let mut count = 0;
    for (key, expected) in golden.as_object().unwrap() {
        let parts: Vec<&str> = key.split('|').collect();
        let (pair, mode, ws_case) = (parts[0], parts[1], parts[4]);
        if mode == "convert" {
            continue;
        }
        let native = parts[2] == "native=True";
        let btd = parts[3] == "btd=True";
        let (settings_pair, lod_ws): (&str, Option<Vec<String>>) = match ws_case {
            "profile_worldspaces" => (pair, None),
            "profile_other_pair" => ("other:pair", None),
            "explicit_worldspaces" => (pair, Some(vec!["APPALACHIA".into(), "Commonwealth".into()])),
            "explicit_empty" => (pair, Some(Vec::new())),
            other => panic!("{other}"),
        };
        let settings = profile_settings(settings_pair);
        let before = settings.clone();
        let actual = prepared_json(prepare_lod_generation_settings(
            &options(mode_of(mode), native, btd),
            Some(&settings),
            lod_ws.as_deref(),
            6,
            pair,
        ));
        assert_eq!(settings, before, "{key}: input mutated");
        assert_eq!(expected["input_mutated"], json!(false));
        let mut want = expected.clone();
        want.as_object_mut().unwrap().remove("input_mutated");
        assert_eq!(want, actual, "{key}");
        count += 1;
    }
    assert_eq!(count, 400, "480 golden rows less the 80 retired lod_mode=convert rows");
    eprintln!("lod prepare_matrix rows passed: {count}");
}

#[test]
fn lod_prepare_edge_cases() {
    let Some(dir) = golden_dir() else { return };
    let golden = read_json(&dir.join("cases/lod/prepare_edge_cases.json"));
    let atlas = options(LodMode::HybridAtlas, false, false);
    let prep = |o: &RegenOptions, s: Option<Value>, ws: Option<&[String]>, workers, pair| {
        prepared_json(prepare_lod_generation_settings(o, s.as_ref(), ws, workers, pair))
    };
    let w = vec!["W".to_owned()];
    let cases = [
        ("no_settings_raises", prep(&atlas, None, None, 4, "fo76:fo4")),
        ("empty_settings_raises", prep(&atlas, Some(json!({})), None, 4, "fo76:fo4")),
        (
            "no_pair_id_in_settings_discovers",
            prep(&atlas, Some(json!({"global": {"worldspaces": ["X"]}})), None, 4, "fo76:fo4"),
        ),
        ("settings_without_global", prep(&atlas, Some(json!({"objects": {}})), Some(&w), 4, "fo76:fo4")),
        (
            "convert_mode_returns_none",
            prep(&options(LodMode::None, false, false), Some(json!({"global": {}})), Some(&w), 4, "fo76:fo4"),
        ),
        (
            "default_pair_arg",
            prep(&atlas, Some(json!({"_pair_id": "fo76:fo4", "global": {"worldspaces": ["W"]}})), None, 4, DEFAULT_PAIR_ID),
        ),
        (
            "non_fo76_overrides_bto_keys",
            prep(
                &atlas,
                Some(json!({"_pair_id": "skyrimse:fo4", "global": {"worldspaces": ["Tamriel"]}, "objects": {"fo76_bto_atlas_pages": false, "custom": 1}})),
                None,
                2,
                "skyrimse:fo4",
            ),
        ),
    ];
    for (name, actual) in cases {
        assert_eq!(golden[name], actual, "{name}");
    }

    let mut empty_settings = json!({});
    let mut empty_objects = serde_json::Map::new();
    apply_hybrid_atlas_defaults(&mut empty_settings, &mut empty_objects);
    assert_eq!(golden["helpers"]["apply_hybrid_atlas_defaults_empty"], json!({"settings": empty_settings, "objects": empty_objects}));
    let mut preset_settings = json!({"global": {"generate_trees": true}, "trees": {"trees_3d": true}});
    let mut preset_objects = json!({"fo76_bto_atlas_pages": false, "fo76_bto_tree_billboard_from_lod": 2}).as_object().unwrap().clone();
    apply_hybrid_atlas_defaults(&mut preset_settings, &mut preset_objects);
    assert_eq!(golden["helpers"]["apply_hybrid_atlas_defaults_preset"], json!({"settings": preset_settings, "objects": preset_objects}));

    assert_eq!(golden["creation_lib_fo4_default_settings"], value_of(&LodSettings::fo4_default()));
}

#[test]
fn lod_resolve_worldspaces() {
    let Some(dir) = golden_dir() else { return };
    let golden = read_json(&dir.join("cases/lod/resolve_worldspaces.json"));
    let strings = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let scenarios: [(&str, Vec<String>, bool, Vec<String>); 5] = [
        ("selected_dedup_trim_casefold", strings(&["Appalachia", " appalachia ", "", "Commonwealth", "COMMONWEALTH"]), false, vec![]),
        ("discovered", strings(&["ignored"]), true, strings(&["APPALACHIA", "Fake", "fake", " "])),
        ("selected_empty_raises", vec![], false, vec![]),
        ("selected_blank_only_raises", strings(&["", "  "]), false, vec![]),
        ("discovered_none_raises", strings(&["W"]), true, vec![]),
    ];
    for (name, configured, discover, found) in scenarios {
        let root = Path::new("<ROOT>");
        let mut backend = ScriptBackend::new(root);
        backend.discovered = found;
        let sink = LogSink::default();
        let result = resolve_lod_worldspaces(&configured, discover, &[], Path::new("<out>/SeventySix.esm"), None, &sink, &backend);
        let result_json = match result {
            Ok(list) => json!({"ok": list}),
            Err(RegenError::Native(m)) => json!({"error_type": "RuntimeError", "error": m}),
            Err(other) => panic!("{other}"),
        };
        let actual = json!({"result": result_json, "calls": *backend.calls.lock().unwrap(), "events": sink.events(root)});
        assert_eq!(golden[name], actual, "{name}");
    }
}

#[test]
fn starfield_profile_list_keeps_only_its_worlds_among_those_the_plugin_has() {
    let prepare = |pair: &str, worlds: &[&str]| {
        let settings = json!({"_pair_id": pair, "global": {"worldspaces": worlds}});
        prepare_lod_generation_settings(&options(LodMode::Generate, false, false), Some(&settings), None, 6, pair).unwrap().unwrap()
    };
    let starfield = prepare("starfield:fo4", &["NewAtlantis", "akilacity", "notinplugin"]);
    assert!(starfield.discover_worldspaces && starfield.worldspaces.is_empty());
    let root = Path::new("<ROOT>");
    let resolve = |found: &[&str]| {
        let mut backend = ScriptBackend::new(root);
        backend.discovered = found.iter().map(|world| (*world).to_owned()).collect();
        let sink = LogSink::default();
        let worlds =
            resolve_lod_worldspaces(&starfield.worldspaces, true, &starfield.only_worldspaces, Path::new("<out>/Starfield.esm"), None, &sink, &backend);
        (worlds.unwrap(), sink.events(root))
    };
    let (worlds, events) = resolve(&["dr001world", "newatlantis", "AkilaCity", "oezw009world"]);
    assert_eq!(worlds, ["newatlantis", "AkilaCity"], "the plugin's spelling and order; a listed world it lacks is not an error");
    assert!(events.iter().any(|event| event["message"].as_str().unwrap().contains("2 worldspace(s) outside")), "{events:?}");
    assert_eq!(resolve(&["modworld"]).0, ["modworld"], "a plugin with none of the listed worlds keeps its own");
    // Skyrim's profile names only Tamriel, and Skyrim still gets every world the plugin has.
    assert!(prepare("skyrimse:fo4", &["Tamriel"]).only_worldspaces.is_empty());
}

fn touch(path: &Path, size: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "x".repeat(size)).unwrap();
}

fn tiles_generate() -> GenerateFn {
    Box::new(|world, out| {
        for i in 0..2 {
            touch(&out.join(format!("Meshes/Terrain/{world}/Objects/{world}.4.{i}.0.bto")), 1);
        }
        default_stats()
    })
}

fn audit_of(name: &str) -> AuditSummary {
    let ok = AuditSummary { tiles: 4, instance_pairs: 7, instances: 90, ..Default::default() };
    match name {
        "instanced_audit_pass" | "instanced_via_instance_records_flag" => ok,
        "instanced_zero_pairs_raises_with_rejects" => AuditSummary { tiles: 2, ..Default::default() },
        "instanced_zero_pairs_no_report" => AuditSummary { tiles: 2, ..Default::default() },
        "instanced_problems_and_conflicts_raise" => AuditSummary {
            tiles: 4,
            instance_pairs: 3,
            instances: 10,
            with_instance_problems: 2,
            instance_problem_samples: vec!["tile 1 bad".into(), "tile 2 bad".into()],
            instance_object_conflicts: vec![101, 102],
            ..Default::default()
        },
        "instanced_conflicts_over_20_truncated" => {
            AuditSummary { instance_pairs: 3, instance_object_conflicts: (0..25).collect(), ..Default::default() }
        }
        _ => AuditSummary::default(),
    }
}

fn generate_of(name: &str) -> GenerateFn {
    match name {
        "warnings_are_logged" => Box::new(|_, _| LodGenStats { warnings: vec!["shape skipped".into(), "texture missing".into()], ..default_stats() }),
        "no_btr_raises" | "no_btr_ok_when_terrain_off" => Box::new(|_, _| LodGenStats { btr: 0, ..default_stats() }),
        "lod_not_written_raises" | "lod_not_written_ok_when_disabled" => Box::new(|_, _| LodGenStats { lod_written: false, ..default_stats() }),
        "atlas_intermediates_removed" => Box::new(|world, out| {
            let base = out.join(format!("Textures/Terrain/{world}/Objects"));
            for rel in [format!("{world}.Objects.txt"), format!("{world}.Objects.meta.json"), format!("{world}.InstanceArray.txt"), "keep.dds".into(), "Sub/nested.txt".into()] {
                touch(&base.join(rel), 1);
            }
            default_stats()
        }),
        "instanced_audit_pass"
        | "instanced_via_instance_records_flag"
        | "instanced_zero_pairs_raises_with_rejects"
        | "instanced_zero_pairs_no_report"
        | "instanced_problems_and_conflicts_raise"
        | "instanced_conflicts_over_20_truncated" => tiles_generate(),
        _ => Box::new(|_, _| default_stats()),
    }
}

const REJECT_REPORT: &str = r#"{"tiles": [{"instance_rejects": {"too_few": 2, "mixed": 1}}, {"instance_rejects": {"too_few": 3}}, {}]}"#;

fn build_from_tree(root: &Path, tree: &Value) {
    for entry in tree.as_array().unwrap() {
        let rel = entry["path"].as_str().unwrap();
        let size = entry["size"].as_u64().unwrap() as usize;
        let path = root.join(rel);
        if rel.ends_with(".objects.report.json") {
            assert_eq!(REJECT_REPORT.len(), size);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, REJECT_REPORT).unwrap();
        } else if rel.ends_with(".esm") {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "TES4").unwrap();
        } else {
            touch(&path, size);
        }
    }
}

fn tree_of(root: &Path) -> Value {
    let mut rows: Vec<(String, u64)> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| (e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), e.metadata().unwrap().len()))
        .collect();
    rows.sort_by_key(|(path, _)| path.to_lowercase());
    Value::Array(rows.into_iter().map(|(path, size)| json!({"path": path, "size": size})).collect())
}

#[test]
fn lod_run_generate_lod() {
    let Some(dir) = golden_dir() else { return };
    let golden = read_json(&dir.join("cases/lod/run_generate_lod.json"));
    let billboard_warn = ["billboard_render_error_warns", "billboard_species_runtime_error_warns"];
    let baseline_only = ["billboard_other_runtime_error_raises", "billboard_success_baseline_only", "billboard_manifest_none_silent"];
    let (mut compared, mut loose) = (0, 0);
    for (name, case) in golden.as_object().unwrap() {
        let tmp = regen_common::temp_root();
        let root = tmp.path().join("r");
        std::fs::create_dir_all(&root).unwrap();
        let inputs = &case["inputs"];
        build_from_tree(&root, &case["tree_before"]);
        let with_source = inputs["with_source_data_dir"].as_bool().unwrap();
        if with_source {
            std::fs::create_dir_all(root.join("src_extracted")).unwrap();
        }
        assert_eq!(tree_of(&root), case["tree_before"], "{name}: fixture");

        let mod_root = root.join("mods/SeventySix");
        let working = mod_root.join("data/SeventySix.esm");
        let asset_dirs: Vec<PathBuf> = if name == "output_archives_and_asset_dirs_order" {
            vec![root.join("fo4_extracted"), root.join("fo4_extra")]
        } else {
            Vec::new()
        };
        let source = root.join("src_extracted");
        let fo76_data = root.join("fo76/Data");
        let overlay = mod_root.join(".modkit/object_lod_overlay.v1.json");
        let worlds: Vec<String> = inputs["worlds"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_owned()).collect();

        let mut backend = ScriptBackend::new(&root);
        backend.bto_count = match name.as_str() {
            "fo76_bto_with_tiles" => 12,
            "fo76_bto_zero_tiles_falls_back_to_records" => 0,
            "fo76_bto_no_source_data_dir_counts_zero" => 9,
            _ => 5,
        };
        backend.audit = audit_of(name);
        backend.generate = generate_of(name);
        let sink = LogSink::default();
        let result = run_generate_lod(
            &GenerateLodArgs {
                mod_root: &mod_root,
                worldspaces: &worlds,
                working_esm: &working,
                asset_dirs: &asset_dirs,
                settings: &inputs["settings"],
                source_data_dir: with_source.then_some(source.as_path()),
                fo76_profile: inputs["fo76_profile"].as_bool().unwrap(),
                object_lod_overlay: inputs["overlay"].as_bool().unwrap().then_some(overlay.as_path()),
                fo76_data_dir: inputs["fo76_data_dir"].as_bool().unwrap().then_some(fo76_data.as_path()),
                jobs: &LodJobs::local(&mod_root.join("data")),
                held: None,
            },
            &sink,
            &backend,
        );
        let actual_result = result_json(result, &root);
        let events = sink.events(&root);
        let warned = events.iter().any(|e| e["message"].as_str().is_some_and(|m| m.ends_with("billboard manifest not generated: renderer not available")));

        if baseline_only.contains(&name.as_str()) {
            assert_eq!(actual_result, json!({"ok": null}), "{name}");
            assert!(warned, "{name}: billboard warn");
            loose += 1;
            continue;
        }

        let mut want_events = case["events"].as_array().unwrap().clone();
        let mut want_calls = case["calls"].as_array().unwrap().clone();
        if billboard_warn.contains(&name.as_str()) {
            want_calls.retain(|c| c["call"] != "generate_fo76_bto_tree_billboards");
            want_events.retain(|e| !e["message"].as_str().unwrap().contains("billboard species"));
            for event in &mut want_events {
                let message = event["message"].as_str().unwrap();
                if let Some(at) = message.find("billboard manifest not generated: ") {
                    event["message"] = json!(format!("{}billboard manifest not generated: renderer not available", &message[..at]));
                }
            }
        }
        // The scripted generate_lod receives lodgen's typed settings; expected goes through the same type.
        for call in &mut want_calls {
            if call["call"] == "generate_lod" {
                let typed = lod_settings_from_value(&call["settings"]).unwrap();
                call["settings"] = value_of(&typed);
                norm_value(&mut call["settings"], Path::new("<none>"));
            }
        }
        assert_eq!(Value::Array(want_calls), Value::Array(backend.calls.lock().unwrap().clone()), "{name}: calls");
        assert_eq!(Value::Array(want_events), Value::Array(events), "{name}: events");
        assert_eq!(case["result"], actual_result, "{name}: result");
        assert_eq!(case["tree_after"], tree_of(&root), "{name}: tree");
        compared += 1;
    }
    assert_eq!((compared, loose), (32, 3));
    eprintln!("lod run_generate_lod scenarios passed: {compared} golden + {loose} without a golden");
}

#[test]
fn lod_helpers() {
    let Some(dir) = golden_dir() else { return };
    let golden = read_json(&dir.join("cases/lod/helpers.json"));
    let tmp = regen_common::temp_root();
    let root = tmp.path().join("r");
    let mod_root = root.join("mods/SeventySix");
    let n = |p: &Path| norm(&p.to_string_lossy(), &root);
    let n_opt = |p: Option<PathBuf>| p.map_or(Value::Null, |p| json!(n(&p)));

    touch(&mod_root.join("Terrain/APPALACHIA.BTD4"), 1);
    touch(&mod_root.join("Terrain/Other.btd4"), 1);
    assert_eq!(
        json!({
            "match_casefold": n_opt(world_btd4_sidecar(&mod_root, "appalachia")),
            "no_match": n_opt(world_btd4_sidecar(&mod_root, "Commonwealth")),
            "no_terrain_dir": n_opt(world_btd4_sidecar(&root.join("empty"), "x")),
        }),
        golden["world_btd4_sidecar"]
    );

    for rel in ["data/B - Main.ba2", "data/a - Textures.BA2", "data/notes.txt", "Top.ba2", "z.ba2/inner.ba2"] {
        touch(&mod_root.join(rel), 1);
    }
    let archives: Vec<String> = output_lod_archives(&mod_root).iter().map(|p| n(p)).collect();
    assert_eq!(json!(archives), golden["output_lod_archives"]);
    assert_eq!(json!(output_lod_archives(&root.join("nothing"))), golden["output_lod_archives_missing_dirs"]);

    let report = r#"{"tiles": [{"instance_rejects": {"b": 2}}, {"instance_rejects": {"a": 1, "b": 5}}]}"#;
    let data = mod_root.join("data");
    std::fs::create_dir_all(data.join("LODGen")).unwrap();
    std::fs::write(data.join("LODGen/W.objects.report.json"), report).unwrap();
    std::fs::write(data.join("LODGen/Bad.objects.report.json"), "{not json").unwrap();
    assert_eq!(
        json!({
            "sorted_sums": instance_reject_totals(&data, "W"),
            "missing_report": instance_reject_totals(&data, "Nope"),
            "bad_json": instance_reject_totals(&data, "Bad"),
        }),
        golden["instance_reject_totals"]
    );

    let paths = paths_under(&root);
    let calls = Mutex::new(Vec::new());
    let archive_list = vec![root.join("Fallout4/Data/Fallout4 - Meshes.ba2"), root.join("Fallout4/Data/Fallout4 - Textures1.ba2")];
    let opener = |archives: Option<Vec<PathBuf>>| {
        let calls = &calls;
        move |data_dir: &Path| {
            calls.lock().unwrap().push(json!({
                "call": "build_target_asset_store",
                "args": [],
                "kwargs": {"target_data_dir": data_dir.to_string_lossy(), "overlay_dir": null},
            }));
            Ok(archives.clone())
        }
    };
    let none_store = target_lod_asset_dirs_with(&paths, &opener(None)).unwrap();
    let with_store = target_lod_asset_dirs_with(&paths, &opener(Some(archive_list))).unwrap();
    std::fs::create_dir_all(paths.target_extracted_dir.as_ref().unwrap().join("meshes")).unwrap();
    let wins = target_lod_asset_dirs_with(&paths, &opener(None)).unwrap();
    let strings = |v: &[PathBuf]| v.iter().map(|p| n(p)).collect::<Vec<_>>();
    let recorded: Vec<Value> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| {
            let mut c = c.clone();
            c["kwargs"]["target_data_dir"] = json!(norm(c["kwargs"]["target_data_dir"].as_str().unwrap(), &root));
            c
        })
        .collect();
    assert_eq!(
        json!({
            "extracted_missing_store_none": strings(&none_store),
            "extracted_missing_store_archives": strings(&with_store),
            "extracted_dir_wins": strings(&wins),
            "build_target_asset_store_calls": recorded,
        }),
        golden["target_lod_asset_dirs"]
    );
}

fn copy_fixture(src: &Path, dst: &Path) {
    for entry in walkdir::WalkDir::new(src).min_depth(1) {
        let entry = entry.unwrap();
        let target = dst.join(entry.path().strip_prefix(src).unwrap());
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target).unwrap();
        } else {
            mk_build::fsutil::copy2_fast(entry.path(), &target).unwrap();
        }
    }
}

fn dirs_of(root: &Path) -> Vec<String> {
    let mut dirs: Vec<String> = walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_dir())
        .map(|e| e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    dirs.sort();
    dirs
}

/// The message is compared only for `RuntimeError`: the others carry OS wording (`JSONDecodeError` text,
/// `[Errno 2]`, `[WinError 2]`).
fn overlay_error(err: &RegenError, root: &Path) -> Value {
    let (kind, message) = match err {
        RegenError::Native(m) => ("RuntimeError", norm(m, root)),
        RegenError::Invalid(m) if m.starts_with("JSONDecodeError") => ("JSONDecodeError", String::new()),
        RegenError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => ("FileNotFoundError", String::new()),
        other => panic!("unexpected {other}"),
    };
    json!({"type": kind, "message": message})
}

fn expected_overlay_call(call: &Value) -> Value {
    let mut call = call.clone();
    if let Some(error) = call.get_mut("error")
        && error["type"] != "RuntimeError"
        && error["type"] != "KeyError"
    {
        error["message"] = json!("");
    }
    call
}

fn bind_call(label: &str, overlay: &Path, plugin: &Path, root: &Path) -> Value {
    match bind_object_lod_overlay_to_plugin(overlay, plugin) {
        Ok(()) => json!({"label": label, "returned": null}),
        Err(err) => json!({"label": label, "error": overlay_error(&err, root)}),
    }
}

#[test]
fn overlay_goldens() {
    let Some(dir) = golden_dir() else { return };
    let mut names: Vec<String> =
        std::fs::read_dir(dir.join("cases/overlay")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    for name in &names {
        let case_dir = dir.join("cases/overlay").join(name);
        let tmp = regen_common::temp_root();
        let root = tmp.path().join("r");
        std::fs::create_dir_all(&root).unwrap();
        copy_fixture(&dir.join("fixture/tg2/overlay").join(name), &root);
        let out = root.join("project/mods/SeventySix");
        let overlay = out.join(".modkit/object_lod_overlay.v1.json");
        let plugin = out.join("SeventySix.esm");
        let case_meta = read_json(&case_dir.join("case.json"));

        let calls: Vec<Value> = match name.as_str() {
            "bind_ok" => {
                let mtime = case_meta["plugin_mtime_ns"].as_u64().unwrap();
                let file = std::fs::OpenOptions::new().write(true).open(&plugin).unwrap();
                file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_nanos(mtime)).unwrap();
                drop(file);
                vec![bind_call("_bind_object_lod_overlay_to_plugin", &overlay, &plugin, &root)]
            }
            "bind_name_mismatch" => vec![bind_call("_bind_object_lod_overlay_to_plugin", &overlay, &plugin, &root)],
            "bind_name_not_a_string" => ["object_lod_overlay.v1.json", "null.json", "num.json"]
                .iter()
                .map(|n| bind_call(n, &out.join(".modkit").join(n), &plugin, &root))
                .collect(),
            "bind_invalid_json_and_missing_files" => vec![
                bind_call("invalid_json", &out.join(".modkit/bad.json"), &plugin, &root),
                bind_call("missing_overlay", &out.join(".modkit/none.json"), &plugin, &root),
                bind_call("missing_plugin", &out.join(".modkit/gone.json"), &out.join("Gone.esm"), &root),
            ],
            "remove_and_scope" => {
                let nested = out.join(".modkit/b/object_lod_overlay.v1.json");
                remove_object_lod_overlay(&out.join(".modkit/never.json")).unwrap();
                let mut calls = vec![json!({"label": "remove[absent]", "returned": null})];
                let scope = ObjectLodOverlayScope::new(&overlay).unwrap();
                let existed = overlay.exists();
                std::fs::write(&overlay, "{}").unwrap();
                std::fs::write(out.join(".modkit/object_lod_overlay.v1.json.tmp"), "t").unwrap();
                drop(scope);
                calls.push(json!({"label": "scope[ok]", "returned": {
                    "existed_inside_at_entry": existed,
                    "exists_after": overlay.exists(),
                    "tmp_after": out.join(".modkit/object_lod_overlay.v1.json.tmp").exists(),
                }}));
                let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _scope = ObjectLodOverlayScope::new(&nested).unwrap();
                    std::fs::write(&nested, "{}").unwrap();
                    panic!("boom");
                }));
                assert!(unwound.is_err());
                calls.push(json!({"label": "scope[raises]", "error": {"type": "KeyError", "message": "'boom'"}}));
                remove_object_lod_overlay(&nested).unwrap();
                calls.push(json!({"label": "remove[present]", "returned": null}));
                calls
            }
            "should_register_runtime_archives" => {
                let mut calls = Vec::new();
                for (mode, label) in [(Ba2Mode::Packed, "packed"), (Ba2Mode::Expanded, "expanded")] {
                    for loose in [false, true] {
                        let mut o = options(LodMode::None, false, false);
                        o.ba2_mode = mode;
                        o.deploy_loose = loose;
                        let py_bool = if loose { "True" } else { "False" };
                        calls.push(json!({"label": format!("ba2_mode={label},deploy_loose={py_bool}"), "returned": should_register_runtime_archives(&o)}));
                    }
                }
                calls
            }
            other => panic!("unknown overlay case {other}"),
        };

        let expected = read_json(&case_dir.join("result.json"));
        let want: Vec<Value> = expected["calls"].as_array().unwrap().iter().map(expected_overlay_call).collect();
        // "scope[raises]" is synthesised above; only the file effects are binding for it.
        assert_eq!(Value::Array(want), Value::Array(calls), "{name}: calls");
        let want_tsv = std::fs::read_to_string(case_dir.join("after.tsv")).unwrap();
        assert_eq!(want_tsv.trim_end(), regen_common::tree_tsv(&root), "{name}: tree");
        let want_dirs = std::fs::read_to_string(case_dir.join("after_dirs.txt")).unwrap();
        assert_eq!(want_dirs.lines().map(str::to_owned).collect::<Vec<_>>(), dirs_of(&root), "{name}: dirs");
    }
    assert_eq!(names.len(), 6);
    eprintln!("overlay cases passed: {}", names.len());
}

use bacup_driver::regen::NativeRegenBackend;

struct NoProgress;

impl Progress for NoProgress {
    fn report(&mut self, _: &str, _: f32) {}
}

fn minimal_esm() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../conversion/src/test_fixtures/fo4_minimal_weap.esm")
}

#[test]
fn native_backend_generate_lod_reaches_lodgen() {
    let root = tempfile::tempdir().unwrap();
    let paths = LodPaths { data_dirs: Vec::new(), output_dir: root.path().join("out"), source_data_dir: None };
    let overlay = root.path().join("overlay.json");
    let error = NativeRegenBackend::default()
        .generate_lod("Appalachia", &LodSettings::fo4_default(), None, Some(&overlay), None, &paths, &LodJobs::local(&paths.output_dir), &mut NoProgress)
        .unwrap_err();
    assert!(error.to_string().contains("object LOD overlay requires an explicit working_esm"), "{error}");
    // A plugin without the worldspace is the goldens' hard error, not a silent skip.
    let missing = NativeRegenBackend::default()
        .generate_lod("Appalachia", &LodSettings::fo4_default(), Some(&minimal_esm()), None, None, &paths, &LodJobs::local(&paths.output_dir), &mut NoProgress);
    assert!(matches!(missing, Err(RegenError::Native(_))), "{missing:?}");
}

#[test]
fn native_backend_counts_source_bto_tiles() {
    let root = tempfile::tempdir().unwrap();
    let objects = root.path().join("meshes/terrain/appalachia/objects");
    std::fs::create_dir_all(&objects).unwrap();
    for name in ["Appalachia.4.0.0.bto", "Appalachia.8.-8.0.BTO", "Other.4.0.0.bto", "Appalachia.4.0.bto", "Appalachia.4.4.0.nif"] {
        std::fs::write(objects.join(name), b"x").unwrap();
    }
    let backend = NativeRegenBackend::default();
    assert_eq!(backend.count_fo76_bto_tiles(root.path(), "Appalachia").unwrap(), 2);
    assert_eq!(backend.count_fo76_bto_tiles(&root.path().join("missing"), "Appalachia").unwrap(), 0);
}

#[test]
fn native_backend_run_existing_lodgen_runs_the_regen_body() {
    let root = tempfile::tempdir().unwrap();
    let paths = paths_under(root.path());
    let plugin_names = vec!["SeventySix.esm".to_owned()];
    let sink = LogSink::default();
    let mut args = ExistingLodgen {
        paths: &paths,
        options: &options(LodMode::None, false, false),
        plugin_names: &plugin_names,
        lod_settings: None,
        lod_worldspaces: None,
        resolved_workers: 1,
        pair_id: bacup_driver::api::PairId::Fo76Fo4,
    };
    let error = NativeRegenBackend::default().run_existing_lodgen(&args, &sink).unwrap_err();
    assert_eq!(
        error.to_string(),
        "native: Resume from LODGen requires lod_mode generate/hybrid/hybrid-atlas/hybrid-instanced, got 'none'"
    );
    let generate = options(LodMode::Generate, false, false);
    args.options = &generate;
    let settings = serde_json::to_value(LodSettings::fo4_default()).unwrap();
    args.lod_settings = Some(&settings);
    let error = NativeRegenBackend::default().run_existing_lodgen(&args, &sink).unwrap_err();
    assert!(error.to_string().contains("LOD generation requires the built plugin before lodgen"), "{error}");
}

#[test]
fn world_share_is_monotone_across_restarting_passes() {
    let mut share = WorldShare::default();
    let fracs = [0.0, 0.5, 1.0, 0.0, 0.6, 0.88, 0.0, 1.0];
    let shares: Vec<f64> = fracs.iter().map(|f| share.advance(*f)).collect();
    assert!(shares.windows(2).all(|w| w[0] <= w[1]), "{shares:?}");
    assert_eq!(shares[2], 0.5, "the first pass owns half the world");
    assert!(shares[7] < 1.0, "the last unit is credited when lodgen returns");
}

#[derive(Default)]
struct ItemSink(Mutex<Vec<PhaseProgress>>);

impl RunnerSink for ItemSink {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn emit_log(&self, _: LogLevel, _: &str) {}
    fn emit_status(&self, _: &str) {}
    fn emit_phase_start(&self, _: &PhaseProgress) {}
    fn emit_item_progress(&self, progress: &PhaseProgress) {
        self.0.lock().unwrap().push(progress.clone());
    }
    fn emit_phase_complete(&self, _: &PhaseProgress) {}
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

#[test]
fn run_generate_lod_reports_item_progress_per_worldspace() {
    let tmp = regen_common::temp_root();
    let mod_root = tmp.path().join("mod");
    std::fs::create_dir_all(&mod_root).unwrap();
    let worlds = vec!["One".to_owned(), "Two".to_owned()];
    let working = mod_root.join("data/SeventySix.esm");
    let backend = ScriptBackend::new(tmp.path());
    let sink = ItemSink::default();
    run_generate_lod(
        &GenerateLodArgs {
            mod_root: &mod_root,
            worldspaces: &worlds,
            working_esm: &working,
            asset_dirs: &[],
            settings: &json!({}),
            source_data_dir: None,
            fo76_profile: false,
            object_lod_overlay: None,
            fo76_data_dir: None,
            jobs: &LodJobs::local(&mod_root.join("data")),
            held: None,
        },
        &sink,
        &backend,
    )
    .unwrap();
    let items = sink.0.lock().unwrap();
    assert!(items.iter().all(|p| p.phase_name == "Generate LOD" && p.total_items == 200), "{items:?}");
    let done: Vec<u64> = items.iter().map(|p| p.completed_items).collect();
    assert!(done.windows(2).all(|w| w[0] <= w[1]), "{done:?}");
    assert_eq!((done[0], *done.last().unwrap()), (0, 100 + 100));
    assert!(items.iter().any(|p| p.current_item.starts_with("Two: terrain")), "{items:?}");
    assert!(done.contains(&100), "world one finishes before world two starts: {done:?}");
}

/// LOD files reach the run's archive as they are written, so the pack step does not read them back.
#[test]
fn lod_stage_files_go_to_the_runs_archive() {
    use conversion_native::api::sinks::{create_sink, drop_sink, sink_spill_archive, sink_stale_files};
    use regen_core::{DataPath, JobKey, JobKind, JobRef};

    let tmp = tempfile::tempdir().unwrap();
    let mod_root = tmp.path();
    let esm = mod_root.join("W.esm");
    std::fs::write(&esm, b"plugin").unwrap();
    let relative = "Meshes/Terrain/W/W.4.0.0.btr";
    let tile = mod_root.join("data").join(relative);
    std::fs::create_dir_all(tile.parent().unwrap()).unwrap();
    std::fs::write(&tile, b"tile").unwrap();
    let sink = create_sink(SinkConfig {
        mod_root: mod_root.to_path_buf(),
        emit_loose: true,
        enable_ba2: true,
        spill_dir: Some(mod_root.join("_sink_spills")),
        stream_archives: None,
        lz4_frames: false,
        asset_cache: regen_core::CacheMode::Off,
    })
    .unwrap();
    let jobs = lod_stage_jobs(mod_root, &lodgen_native::BuiltPlugin { esm: &esm, overlay: None, master_dirs: &[] }, None, sink_spill_archive(sink).unwrap());
    let by = JobRef { kind: JobKind::Stage, key: JobKey::new(JobKind::Stage, b"lod", &[]) };
    jobs.sink.adopt(&DataPath::new(relative).unwrap(), by).unwrap();
    let stale = sink_stale_files(sink, &[(tile.to_string_lossy().into_owned(), relative.to_owned())], None).unwrap();
    drop_sink(sink).unwrap();
    assert!(stale.is_empty(), "the pack step would read the tile back: {stale:?}");
}
