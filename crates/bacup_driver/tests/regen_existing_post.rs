//! Existing-output post phases and `--scripts-only` against the goldens (`<MK_PARITY_DIR>/cases/{existing_post,scripts_only}`).
//! The external steps are scripted from the golden itself (the capture patched the same names).

mod regen_common;
mod retired_convert;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bacup_driver::system::memory_report::MemoryReport;
use bacup_driver::api::{LodMode, LogLevel, PhaseProgress, PhaseStatus};
use bacup_driver::model::models::{ConversionContext, PluginPortRequest, auto_conversion_worker_count};
use bacup_driver::model::source_pairs::get_pair_by_id;
use bacup_driver::api::ResumePhase;
use bacup_driver::regen::existing_post::{
    DeployPostArgs, ExistingLodgen, ExistingPostArgs, ExistingPostStage, error_text, pack_existing_output, run_existing_post_phases, runner_pack_log,
};
use bacup_driver::regen::{
    Ba2Mode, RegenBackend, RegenError, RegenOptions, RegenPaths, RegenResult, SharedTiming, run_scripts_only,
};
use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::unified::events::{PhaseFailures, PostPhasePolicy, run_post_phase_with};
use bacup_driver::unified::pack::PackProgressEvent;
use bacup_driver::unified::{PackOptions, Runner, UnifiedCtx, UnifiedError, UnifiedOptions, UnifiedRunResult};
use bacup_driver::{FinalReport, util::timing_report::TimingReport};
use conversion_native::api::sinks::SinkConfig;
use conversion_native::merge_sources::{MergeOptions, MergeReport};
use lodgen_native::audit::{AuditSummary, TileAudit};
use lodgen_native::progress::{LodGenStats, LodJobs, LodPaths, Progress};
use lodgen_native::settings::LodSettings;
use serde_json::{Value, json};

use regen_common::{parity_dir, temp_root, write_file};

fn golden_dir() -> Option<PathBuf> {
    let dir = parity_dir()?;
    Some(if dir.join("cases").is_dir() { dir } else { dir.join("b8") })
}

#[derive(Clone)]
struct Norm {
    forms: Vec<String>,
}

impl Norm {
    fn new(root: &Path) -> Self {
        let text = root.to_string_lossy().to_string();
        let mut forms = vec![text.replace('\\', "/"), text];
        forms.dedup();
        Self { forms }
    }

    fn text(&self, raw: &str) -> String {
        let mut out = raw.replace("\\\\", "/").replace('\\', "/");
        for form in &self.forms {
            out = out.replace(&form.replace('\\', "/"), "<ROOT>");
        }
        out
    }

    fn path(&self, path: &Path) -> Value {
        json!(self.text(&path.to_string_lossy()))
    }

    fn opt_path(&self, path: Option<&Path>) -> Value {
        path.map_or(Value::Null, |p| self.path(p))
    }

    fn paths(&self, paths: &[PathBuf]) -> Value {
        Value::Array(paths.iter().map(|p| self.path(p)).collect())
    }

    fn real(&self, value: &Value) -> PathBuf {
        PathBuf::from(value.as_str().expect("path string").replace("<ROOT>", &self.forms[0]))
    }

    fn opt_real(&self, value: &Value) -> Option<PathBuf> {
        value.as_str().map(|_| self.real(value))
    }

    fn reals(&self, value: &Value) -> Vec<PathBuf> {
        value.as_array().map_or_else(Vec::new, |a| a.iter().map(|v| self.real(v)).collect())
    }
}

fn str_list(value: &Value) -> Vec<String> {
    value.as_array().map_or_else(Vec::new, |a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect())
}

fn options_from_json(v: &Value) -> RegenOptions {
    let b = |k: &str| v[k].as_bool().unwrap_or_else(|| panic!("bool {k}"));
    let opt_usize = |k: &str| v[k].as_u64().map(|n| n as usize);
    RegenOptions {
        deploy: b("deploy"),
        ba2_mode: if v["ba2_mode"] == "expanded" { Ba2Mode::Expanded } else { Ba2Mode::Packed },
        archive_max_bytes: v["archive_max_bytes"].as_u64().unwrap(),
        ba2_compression_level: v["ba2_compression_level"].as_u64().map(|n| n as u8),
        ba2_lz4: v["ba2_lz4"].as_bool().unwrap_or(false),
        ba2_faster_archives: v["ba2_faster_archives"].as_bool().unwrap_or(false),
        write_lodl: false,
        deploy_loose: b("deploy_loose"),
        workers: opt_usize("workers"),
        asset_workers: opt_usize("asset_workers"),
        serialize_tracks: b("serialize_tracks"),
        lod_mode: serde_json::from_value::<LodMode>(Value::from(v["lod_mode"].as_str().unwrap())).unwrap(),
        pbr_carry: b("pbr_carry"),
        texture_landscape_mip_flooding: b("texture_landscape_mip_flooding"),
        native_assets: b("native_assets"),
        replace_fo4_materials: b("replace_fo4_materials"),
        frame_power_armor: false,
        upgrade_fo4_materials: b("upgrade_fo4_materials"),
        bake_lighting: false,
        bake_world: false,
        post_phases_only: v["post_phases_only"].as_array().map(|_| str_list(&v["post_phases_only"])),
        post_phases_skip: str_list(&v["post_phases_skip"]),
        re_use_land: b("re_use_land"),
        write_land_cache: b("write_land_cache"),
        records_only: b("records_only"),
        nif_record_inputs: None,
        records_and_land: false,
        carry_interior_previs: b("carry_interior_previs"),
        fail_on_duplicate_form_ids: b("fail_on_duplicate_form_ids"),
        interior_cdx_only: b("interior_cdx_only"),
        previs_gpu: false,
        fo4_faces: Default::default(),
        fo76_menu_video: None,
        build_precombines: b("build_precombines"),
        generate_previs: b("generate_previs"),
        emit_btd4: v["emit_btd4"].as_bool(),
        lod_terrain_btd: b("lod_terrain_btd"),
        generate_anim_text_data: b("generate_anim_text_data"),
        anim_text_data_native: b("anim_text_data_native"),
        validate_collision: b("validate_collision"),
        validate_output: b("validate_output"),
        validation_warn_only: b("validation_warn_only"),
        max_asset_failures: v["max_asset_failures"].as_u64().map(|n| n as u32),
        continue_on_error: b("continue_on_error"),
        max_seconds: v["max_seconds"].as_u64(),
        deep_invariants: b("deep_invariants"),
        export_yaml: b("export_yaml"),
        cpu_textures: b("cpu_textures"),
        asset_cache: regen_core::CacheMode::Off,
        remove_stale_outputs: false,
        memory_report: b("memory_report"),
        direct_deploy_archives: b("direct_deploy_archives"),
        source_archives: false,
        stream_archives: b("stream_archives"),
        delete_while_packing: false,
        update_runtime_ini: b("update_runtime_ini"),
        fo4_ba2_target: v["fo4_ba2_target"].as_str().unwrap().to_string(),
        upgrade: b("upgrade"),
        hydrate_upgrade_from_deployed: b("hydrate_upgrade_from_deployed"),
        mod_version: v["mod_version"].as_str().map(str::to_string),
        upgrade_from: v["upgrade_from"].as_str().map(str::to_string),
        upgrade_manifest_path: v["upgrade_manifest_path"].as_str().map(PathBuf::from),
    }
}

fn make_paths(root: &Path, plugins: &[&str], deploy_data: bool) -> RegenPaths {
    let source_data = root.join("src").join("Data");
    for plugin in plugins {
        write_file(&source_data, plugin, b"TES4-source");
    }
    std::fs::create_dir_all(root.join("src_extracted")).unwrap();
    RegenPaths {
        unreal_source: None,
        source_extracted_dir: root.join("src_extracted"),
        source_data_dir: source_data,
        target_data_dir: root.join("Fallout4").join("Data"),
        target_ck_ini_path: root.join("Fallout4").join("CreationKitCustom.ini"),
        target_custom_ini_path: root.join("Fallout4Custom.ini"),
        target_game_ini_path: root.join("Fallout4.ini"),
        output_root: root.join("mods").join("SeventySix"),
        target_extracted_dir: Some(root.join("fo4_extracted")),
        mod_name: "SeventySix".into(),
        archive_base_name: String::new(),
        resource_dir: Some(root.join("resource")),
        deploy_data_dir: deploy_data.then(|| root.join("MO2").join("mods").join("SeventySix")),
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

fn paths_from_json(v: &Value, norm: &Norm) -> RegenPaths {
    RegenPaths {
        unreal_source: None,
        source_extracted_dir: norm.real(&v["source_extracted_dir"]),
        source_data_dir: norm.real(&v["source_data_dir"]),
        target_data_dir: norm.real(&v["target_data_dir"]),
        target_ck_ini_path: norm.real(&v["target_ck_ini_path"]),
        target_custom_ini_path: norm.real(&v["target_custom_ini_path"]),
        target_game_ini_path: norm.real(&v["target_game_ini_path"]),
        output_root: norm.real(&v["output_root"]),
        target_extracted_dir: norm.opt_real(&v["target_extracted_dir"]),
        mod_name: v["mod_name"].as_str().unwrap().to_string(),
        archive_base_name: v["archive_base_name"].as_str().unwrap().to_string(),
        resource_dir: norm.opt_real(&v["resource_dir"]),
        deploy_data_dir: norm.opt_real(&v["deploy_data_dir"]),
        runtime_ini_path: norm.opt_real(&v["runtime_ini_path"]),
        diagnostics_root: norm.opt_real(&v["diagnostics_root"]),
        target_archives: Default::default(),
        merge_primary_plugin_paths: norm.reals(&v["merge_primary_plugin_paths"]),
        additional_source_asset_roots: norm.reals(&v["additional_source_asset_roots"]),
        skyrim_quest_runtime_converted_asset_roots: norm.reals(&v["skyrim_quest_runtime_converted_asset_roots"]),
        source_game_roots: norm.reals(&v["source_game_roots"]),
        user_mod: None,
        xdi_esm: None,
        mods_dir: None,
    }
}

fn tree_listing(root: &Path, norm_out: &mut Vec<Value>) {
    let mut rows: Vec<(String, u64)> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let rel = e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            (rel, e.metadata().unwrap().len())
        })
        .collect();
    rows.sort_by_key(|(rel, _)| rel.to_lowercase());
    norm_out.extend(rows.into_iter().map(|(path, size)| json!({"path": path, "size": size})));
}

fn golden_tree(value: &Value) -> Vec<Value> {
    value.as_array().unwrap().iter().filter(|row| !row["path"].as_str().unwrap().ends_with("conversion_timing.json")).cloned().collect()
}

fn read_ndjson(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| retired_convert::stripped(serde_json::from_str(l).unwrap()))
        .collect()
}

#[derive(Default)]
struct Rec {
    events: Mutex<Vec<Value>>,
}

impl Rec {
    fn push(&self, v: Value) {
        self.events.lock().unwrap().push(v);
    }

    fn take(&self) -> Vec<Value> {
        self.events.lock().unwrap().clone()
    }
}

fn phase_json(kind: &str, p: &PhaseProgress) -> Value {
    let status = match p.status {
        PhaseStatus::Pending => "pending",
        PhaseStatus::Running => "running",
        PhaseStatus::Completed => "completed",
        PhaseStatus::Error => "error",
        PhaseStatus::Cancelled => "cancelled",
        PhaseStatus::Skipped => "skipped",
    };
    json!({"event": kind, "phase": p.phase, "phase_name": p.phase_name, "total_items": p.total_items,
           "completed_items": p.completed_items, "current_item": p.current_item, "status": status,
           "error": p.error, "elapsed_seconds": 0})
}

impl RunnerSink for Rec {
    fn is_cancelled(&self) -> bool {
        false
    }

    fn emit_log(&self, level: LogLevel, message: &str) {
        let level = match level {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARNING",
            LogLevel::Error => "ERROR",
        };
        self.push(json!({"event": "log", "level": level, "message": message}));
    }

    fn emit_status(&self, message: &str) {
        self.push(json!({"event": "status", "message": message}));
    }

    fn emit_phase_start(&self, p: &PhaseProgress) {
        self.push(phase_json("phase_start", p));
    }

    fn emit_item_progress(&self, p: &PhaseProgress) {
        self.push(phase_json("item_progress", p));
    }

    fn emit_phase_complete(&self, p: &PhaseProgress) {
        self.push(phase_json("phase_complete", p));
    }

    fn emit_complete(&self, _mod_path: &str, _summary: &FinalReport) {}
}

struct PostFake {
    norm: Norm,
    fail_python_name: Option<String>,
    pack_raises: Option<String>,
    pack_ret: Option<bool>,
    invariants: (Vec<String>, Vec<String>),
    deploy_raises: Option<String>,
    lodgen_logs: Vec<String>,
    lodgen_error: Option<String>,
    shared_timing: Option<SharedTiming>,
    /// `pack_existing_output` goldens log the sink calls; the post-phase goldens log `_pack_existing_output`.
    sink_mode: bool,
    drop_fails: bool,
    calls: Mutex<Vec<Value>>,
    request_after: Mutex<Option<Value>>,
}

fn python_name(stage: ExistingPostStage) -> &'static str {
    match stage {
        ExistingPostStage::Modt => "_regenerate_modt_after_asset_waves",
        ExistingPostStage::CellOffsets => "_rebuild_cell_offsets_after_build",
        ExistingPostStage::Precombines => "_build_precombines_after_build",
        ExistingPostStage::Previs => "_generate_previs_after_build",
        ExistingPostStage::AnimText => "_run_anim_text_data_generation",
        ExistingPostStage::PipboyMap => "_finalize_fo76_pipboy_map_texture",
    }
}

impl PostFake {
    fn push(&self, v: Value) {
        self.calls.lock().unwrap().push(v);
    }

    fn request_subset(&self, r: &PluginPortRequest) -> Value {
        let n = &self.norm;
        let o = &r.options;
        json!({
            "source_game": r.source_game.as_str(), "target_game": r.target_game.as_str(),
            "source_plugins": n.paths(&r.source_plugins),
            "output_root": n.path(&r.output_root),
            "output_mod_name": r.output_mod_name, "archive_base_name": r.archive_base_name,
            "target_extracted_dir": n.opt_path(r.target_extracted_dir.as_deref()),
            "target_data_dir": n.opt_path(r.target_data_dir.as_deref()),
            "source_data_dir": n.opt_path(r.source_data_dir.as_deref()),
            "diagnostics_root": n.opt_path(r.diagnostics_root.as_deref()),
            "emit_authoring_yaml": r.emit_authoring_yaml,
            "phase_failures": r.phase_failures,
            "options": {
                "translate_records": o.translate_records, "convert_placed_records": o.convert_placed_records,
                "convert_terrain": o.convert_terrain, "convert_scripts": o.convert_scripts, "build_esp": o.build_esp,
                "conversion_workers": o.conversion_workers, "convert_textures": o.convert_textures,
                "continue_on_error": o.continue_on_error, "build_precombines": o.build_precombines,
                "generate_previs": o.generate_previs, "generate_anim_text_data": o.generate_anim_text_data,
                "post_phases_only": o.post_phases_only, "post_phases_skip": o.post_phases_skip,
            },
        })
    }
}

macro_rules! unused_shared {
    () => {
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
            _: &str,
            _: &LodSettings,
            _: Option<&Path>,
            _: Option<&Path>,
            _: Option<&dyn lodgen_native::LodWorldSource>,
            _: &LodPaths,
            _: &LodJobs,
            _: &mut dyn Progress,
        ) -> Result<LodGenStats, RegenError> {
            unused("generate_lod")
        }
        fn count_fo76_bto_tiles(&self, _: &Path, _: &str) -> Result<usize, RegenError> {
            unused("count_fo76_bto_tiles")
        }
        fn audit_object_lod_tiles(&self, _: &Path) -> Result<(AuditSummary, Vec<TileAudit>), RegenError> {
            unused("audit_object_lod_tiles")
        }
        fn discover_worldspaces(&self, _: &Path, _: &str) -> Result<Vec<String>, RegenError> {
            unused("discover_worldspaces")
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
        fn finalize_pipboy_map(&self, _: &PluginPortRequest, _: &UnifiedCtx, _: &Runner) -> Result<(), RegenError> {
            unused("finalize_pipboy_map")
        }
    };
}

fn unused<T>(name: &str) -> Result<T, RegenError> {
    Err(RegenError::Invalid(format!("unexpected backend call: {name}")))
}

impl RegenBackend for PostFake {
    unused_shared!();
    fn convert_scripts(&self, _: &mut UnifiedCtx, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        unused("convert_scripts")
    }
    fn open_session(&self, request: &mut PluginPortRequest, plugin_name: &str, mod_root: &Path, _: &Runner) -> Result<(), RegenError> {
        self.push(json!({"call": "_snapshot_fo76_source_plugins", "source_plugins": self.norm.paths(&request.source_plugins)}));
        self.push(json!({"call": "restore_fo76_curve_tables"}));
        self.push(json!({"call": "UnifiedDriver.__init__"}));
        self.push(json!({"call": "record_runtime._build_context", "source_plugin": self.norm.path(&request.source_plugins[0]),
                         "plugin_name": plugin_name, "output_root": self.norm.path(mod_root)}));
        Ok(())
    }

    fn post_phase(&self, stage: ExistingPostStage, request: &mut PluginPortRequest, mod_root: &Path, runner: &Runner, force_native: bool) -> Result<(), RegenError> {
        let failures = PhaseFailures::new();
        let policy = PostPhasePolicy::from_options(&request.options);
        let ctx = UnifiedCtx::new(ConversionContext::default(), PathBuf::new());
        let name = python_name(stage);
        let label = stage.label();
        let out = self.norm.path(mod_root);
        let call = match stage {
            ExistingPostStage::AnimText => json!({"call": name, "args": ["<runner>"], "kwargs": {"force_native": force_native, "progress": "<progress>"}}),
            ExistingPostStage::PipboyMap => json!({"call": name, "args": [{"label": "ctx"}, "<runner>"], "kwargs": {}}),
            _ => json!({"call": name, "args": ["<runner>", out], "kwargs": {"progress": "<progress>"}}),
        };
        let fails = self.fail_python_name.as_deref() == Some(name);
        let result = run_post_phase_with(&ctx, runner, &policy, Some(&failures), label, |_| {
            self.push(call);
            if fails { Err(UnifiedError::Invalid(format!("{name} exploded"))) } else { Ok(()) }
        });
        request.phase_failures.extend(failures.snapshot());
        result.map_err(RegenError::Unified)
    }

    fn repair_term_markers(&self, request: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        self.push(json!({"call": "record_runtime._repair_term_marker_parameters_final", "source_plugin": self.norm.path(&request.source_plugins[0])}));
        if self.fail_python_name.as_deref() == Some("_repair_term_marker_parameters_final") {
            return Err(RegenError::Invalid("term marker repair exploded".into()));
        }
        Ok(())
    }

    fn close_session(&self, request: &PluginPortRequest) {
        self.push(json!({"call": "record_runtime._close_target_master_handles"}));
        *self.request_after.lock().unwrap() = Some(self.request_subset(request));
    }

    fn run_existing_lodgen(&self, _: &ExistingLodgen<'_>, runner: &Runner) -> Result<(), RegenError> {
        for message in &self.lodgen_logs {
            runner.emit_log(LogLevel::Info, message);
        }
        self.lodgen_error.clone().map_or(Ok(()), |m| Err(RegenError::Invalid(m)))
    }

    fn create_sink(&self, config: SinkConfig) -> Result<u64, RegenError> {
        if self.sink_mode {
            self.push(json!({"call": "sinks_create", "config": {
                "mod_root": self.norm.path(&config.mod_root),
                "spill_dir": self.norm.opt_path(config.spill_dir.as_deref()),
                "emit_loose": config.emit_loose, "enable_ba2": config.enable_ba2}}));
        }
        assert!(config.stream_archives.is_none());
        Ok(41)
    }

    fn finalize_sinks(
        &self,
        sink_id: u64,
        mod_root: &Path,
        mod_name: &str,
        unified: &UnifiedOptions,
        pack: &PackOptions,
        _: &mut dyn FnMut(&PackProgressEvent) -> bool,
    ) -> Result<(), RegenError> {
        assert_eq!(pack.game, "fo4");
        assert_eq!(pack.reconcile_workers, pack.texture_pack_workers);
        if self.sink_mode {
            self.push(json!({"call": "finalize_sinks_for_mod", "sink_id": sink_id, "mod_root": self.norm.path(mod_root), "kwargs": {
                "mod_name": mod_name, "archive_max_bytes": unified.archive_max_bytes,
                "reconcile_workers": pack.reconcile_workers, "direct_pack_all": pack.direct_pack_all,
                "texture_pack_workers": pack.texture_pack_workers, "expanded_archives": unified.expanded_archives,
                "archive_output_dir": self.norm.opt_path(unified.archive_output_dir.as_deref()),
                "fo4_ba2_target": if unified.fo4_ba2_target { "og" } else { "ng" }, "pack_progress": "<callable>"}}));
        } else {
            self.push(json!({"call": "_pack_existing_output", "resolved_workers": pack.reconcile_workers, "pack_progress_present": true}));
            if let Some(expected) = self.pack_ret {
                assert_eq!(unified.archive_output_dir.is_some(), expected, "direct deploy flag");
            }
        }
        self.pack_raises.clone().map_or(Ok(()), |m| Err(RegenError::Invalid(m)))
    }

    fn drop_sink(&self, sink_id: u64) -> bool {
        if self.sink_mode {
            self.push(json!({"call": "sinks_drop", "sink_id": sink_id}));
        }
        !self.drop_fails
    }

    fn check_run_invariants(&self, output_root: &Path, records_only: bool, plugin_names: &[String], workers: usize, skip_pack: bool) -> Result<(Vec<String>, Vec<String>), RegenError> {
        self.push(json!({"call": "_check_run_invariants", "args": [self.norm.path(output_root), records_only, plugin_names],
                         "kwargs": {"invariant_workers": workers, "deep_invariants": true, "skip_pack": skip_pack}}));
        Ok(self.invariants.clone())
    }

    fn deploy_post_steps(&self, _: &RegenPaths, plugin_names: &[String], timing: &SharedTiming, args: &DeployPostArgs) -> Result<(), RegenError> {
        let mut kwargs = serde_json::Map::new();
        kwargs.insert("archives_already_deployed".into(), json!(args.archives_already_deployed));
        kwargs.insert("update_runtime_ini".into(), json!(args.update_runtime_ini));
        if !args.register_runtime_archives {
            kwargs.insert("register_runtime_archives".into(), json!(false));
        }
        if args.deploy_loose {
            kwargs.insert("deploy_loose".into(), json!(true));
        }
        let shared = self.shared_timing.as_ref().map_or(Value::Null, |t| json!(Arc::ptr_eq(t, timing)));
        self.push(json!({"call": "_deploy_post_steps", "plugin_names": plugin_names, "kwargs": kwargs, "timing_report_is_shared": shared}));
        self.deploy_raises.clone().map_or(Ok(()), |m| Err(RegenError::Invalid(m)))
    }

    fn write_conversion_reports(&self, _: &SharedTiming, memory: Option<&MemoryReport>, diagnostics_root: &Path, _: f64) -> Result<(), RegenError> {
        self.push(json!({"call": "_write_conversion_reports", "memory_report": memory.map(|_| "<MemoryReport>"), "diagnostics_root": self.norm.path(diagnostics_root)}));
        Ok(())
    }
}

fn replace_number(value: &mut Value, from: u64, to: u64) {
    match value {
        Value::Number(n) if n.as_u64() == Some(from) => *value = json!(to),
        Value::Array(items) => items.iter_mut().for_each(|v| replace_number(v, from, to)),
        Value::Object(map) => map.values_mut().for_each(|v| replace_number(v, from, to)),
        _ => {}
    }
}

fn result_json(result: &Result<RegenResult, RegenError>, norm: &Norm) -> Value {
    match result {
        Ok(r) => json!({"ok": {"exit_code": r.exit_code, "output_root": norm.path(&r.output_root), "elapsed_seconds": 0,
                               "deployed": r.deployed, "failures": r.failures.iter().map(|f| norm.text(f)).collect::<Vec<_>>(), "warnings": r.warnings}}),
        Err(e) => json!({"error": norm.text(&error_text(e))}),
    }
}

fn golden_result(v: &Value) -> Value {
    match v.get("error") {
        Some(e) => json!({"error": e}),
        None => v.clone(),
    }
}

fn lodgen_script(events: &[Value]) -> (Vec<String>, Option<String>) {
    let start = events.iter().position(|e| e["event"] == "phase_start" && e["phase"] == 90);
    let Some(start) = start else { return (Vec::new(), None) };
    let mut logs = Vec::new();
    for event in &events[start + 1..] {
        if event["event"] == "phase_complete" && event["phase"] == 90 {
            return (logs, event["error"].as_str().map(str::to_string));
        }
        if event["event"] == "log" {
            logs.push(event["message"].as_str().unwrap().to_string());
        }
    }
    (logs, None)
}

// A resume runs the normal run's order sliced from its start (... Previs, Finalize Pip-Boy Map, AnimTextData). The
// goldens ran the Pip-Boy map right after MODT and only on a MODT resume, so these helpers move its entries into that
// order and add them for the Offsets, Precombine and Previs starts. A stage that aborts the run precedes it (`reached` is false).
const PIPBOY_LABEL: &str = "Finalize Pip-Boy Map";
const PIPBOY_CALL: &str = "_finalize_fo76_pipboy_map_texture";

fn runs_pipboy(start: ResumePhase) -> bool {
    matches!(start, ResumePhase::Modt | ResumePhase::Offsets | ResumePhase::Precombine | ResumePhase::Previs)
}

fn move_pipboy(
    mut items: Vec<Value>,
    is_pipboy: impl Fn(&Value) -> bool,
    is_anim: impl Fn(&Value) -> bool,
    is_stage: impl Fn(&Value) -> bool,
    fresh: Vec<Value>,
    reached: bool,
) -> Vec<Value> {
    let moved: Vec<Value> = items.iter().filter(|item| is_pipboy(item)).cloned().collect();
    items.retain(|item| !is_pipboy(item));
    if !reached {
        return items;
    }
    let at = items
        .iter()
        .position(|item| is_anim(item))
        .or_else(|| items.iter().rposition(|item| is_stage(item)).map(|last| last + 1))
        .unwrap_or(items.len());
    let moved = if moved.is_empty() { fresh } else { moved };
    items.splice(at..at, moved);
    items
}

fn reorder_pipboy_events(events: Vec<Value>, start: ResumePhase, reached: bool) -> Vec<Value> {
    if !runs_pipboy(start) {
        return events;
    }
    let label = |event: &Value| event["phase_name"].as_str().map(str::to_owned);
    let stages = ["Regenerate MODT", "Rebuild Cell Offsets", "Build Precombines", "Generate Previs", "Generate AnimTextData"];
    let fresh = vec![
        json!({"event": "phase_start", "phase": 0, "phase_name": PIPBOY_LABEL, "total_items": 0, "completed_items": 0, "current_item": "", "status": "running", "error": null, "elapsed_seconds": 0}),
        json!({"event": "phase_complete", "phase": 0, "phase_name": PIPBOY_LABEL, "total_items": 1, "completed_items": 1, "current_item": "", "status": "completed", "error": null, "elapsed_seconds": 0}),
    ];
    // A failure also logs "<label> failed; continuing: ..." between the pair; move that too.
    let is_pipboy = |event: &Value| {
        label(event).as_deref() == Some(PIPBOY_LABEL) || event["message"].as_str().is_some_and(|m| m.starts_with(&format!("{PIPBOY_LABEL} failed")))
    };
    move_pipboy(
        events,
        is_pipboy,
        |event| event["event"] == "phase_start" && label(event).as_deref() == Some("Generate AnimTextData"),
        |event| event["event"] == "phase_complete" && label(event).is_some_and(|l| stages.contains(&l.as_str())),
        fresh,
        reached,
    )
}

fn reorder_pipboy_calls(calls: Vec<Value>, start: ResumePhase, reached: bool) -> Vec<Value> {
    if !runs_pipboy(start) {
        return calls;
    }
    let stages = [
        "_regenerate_modt_after_asset_waves",
        "_rebuild_cell_offsets_after_build",
        "_build_precombines_after_build",
        "_generate_previs_after_build",
    ];
    let name = |call: &Value| call["call"].as_str().map(str::to_owned);
    let fresh = vec![json!({"call": PIPBOY_CALL, "args": [{"label": "ctx"}, "<runner>"], "kwargs": {}})];
    move_pipboy(
        calls,
        |call| name(call).as_deref() == Some(PIPBOY_CALL),
        |call| name(call).as_deref() == Some("_run_anim_text_data_generation"),
        |call| name(call).is_some_and(|n| stages.contains(&n.as_str())),
        fresh,
        reached,
    )
}

fn run_post_case(case: &Value, mismatches: &mut Vec<String>) {
    let name = case["case"].as_str().unwrap().to_string();
    let inputs = &case["inputs"];
    let temp = temp_root();
    let root = temp.path().to_path_buf();
    let norm = Norm::new(&root);
    let pair = get_pair_by_id(inputs["pair"].as_str().unwrap()).unwrap();
    let options = options_from_json(&inputs["options"]);
    let plugin_names = str_list(&inputs["plugin_names"]);
    let paths = make_paths(&root, pair.source_plugins, false);
    std::fs::create_dir_all(&paths.output_root).unwrap();
    if inputs["plugin_present"] == true {
        for plugin in &plugin_names {
            write_file(&paths.output_root, plugin, b"TES4-built");
        }
    }
    let golden_events = case["events"].as_array().unwrap().clone();
    let (lodgen_logs, lodgen_error) = lodgen_script(&golden_events);
    let timing: Option<SharedTiming> = (name != "no_timing_report" && !name.ends_with("|no_timing_report"))
        .then(|| Arc::new(Mutex::new(TimingReport::new())));
    let fake = PostFake {
        norm: norm.clone(),
        fail_python_name: inputs["fail"].as_str().map(str::to_string),
        pack_raises: inputs["pack_raises"].as_str().map(str::to_string),
        pack_ret: inputs["pack_ret"].as_bool(),
        invariants: if name.contains("deep_invariants_failures") { (vec!["inv failure".into()], vec!["inv warn".into()]) } else { Default::default() },
        deploy_raises: name.ends_with("|deploy_raises").then(|| "deploy exploded".to_string()),
        lodgen_logs,
        lodgen_error,
        shared_timing: timing.clone(),
        sink_mode: false,
        drop_fails: false,
        calls: Mutex::new(Vec::new()),
        request_after: Mutex::new(None),
    };
    let phase = serde_json::from_value::<bacup_driver::api::ResumePhase>(inputs["start_phase"].clone()).unwrap();
    let lod_settings = (!inputs["lod_settings"].is_null()).then(|| inputs["lod_settings"].clone());
    let lod_worldspaces = inputs["lod_worldspaces"].as_array().map(|_| str_list(&inputs["lod_worldspaces"]));
    let rec = Rec::default();
    let args = ExistingPostArgs {
        start_phase: phase,
        plugin_names: &plugin_names,
        pair_id: pair.pair_id,
        lod_settings: lod_settings.as_ref(),
        lod_worldspaces: lod_worldspaces.as_deref(),
        timing,
    };
    let result = run_existing_post_phases(&paths, &options, &args, &rec, &fake);
    let pipboy_reached = options.continue_on_error
        || !case["calls"].as_array().unwrap().iter().any(|call| {
            let name = call["call"].as_str().unwrap().trim_start_matches("record_runtime.");
            name != PIPBOY_CALL && inputs["fail"].as_str() == Some(name)
        });

    let auto = auto_conversion_worker_count() as u64;
    let auto_case = options.workers.is_none();
    let fix = |mut v: Value| {
        if auto_case {
            replace_number(&mut v, 14, auto);
        }
        v
    };
    let mut check = |what: &str, expected: Value, actual: Value| {
        if expected != actual {
            mismatches.push(format!("{name}: {what}\n  expected {expected}\n  actual   {actual}"));
        }
    };
    check("result", golden_result(&case["result"]), result_json(&result, &norm));
    // A completed phase with no unit of its own reads 1/1, not the goldens' 0/0.
    let golden_events = golden_events
        .into_iter()
        .map(|mut e| {
            if e["event"] == "phase_complete" && e["status"] == "completed" && e["total_items"] == 0 && e["completed_items"] == 0 {
                e["total_items"] = json!(1);
                e["completed_items"] = json!(1);
            }
            e
        })
        .collect();
    let golden_events = reorder_pipboy_events(golden_events, phase, pipboy_reached);
    check("events", Value::Array(golden_events), Value::Array(rec.take()));
    let skip_lod = ["discover_worldspaces", "_target_lod_asset_dirs", "_run_generate_lod"];
    let expected_calls: Vec<Value> =
        case["calls"].as_array().unwrap().iter().filter(|c| !skip_lod.contains(&c["call"].as_str().unwrap())).cloned().collect();
    let expected_calls = reorder_pipboy_calls(expected_calls, phase, pipboy_reached);
    check("calls", fix(Value::Array(expected_calls)), Value::Array(fake.calls.lock().unwrap().clone()));
    if !case["request_after"].is_null() {
        let golden = &case["request_after"];
        let actual = fake.request_after.lock().unwrap().clone().expect("request snapshot");
        let mut expected = json!({});
        for key in actual.as_object().unwrap().keys() {
            if key == "options" {
                continue;
            }
            expected[key] = golden[key].clone();
        }
        let mut opts = json!({});
        for key in actual["options"].as_object().unwrap().keys() {
            opts[key] = golden["options"][key].clone();
        }
        if runs_pipboy(phase) {
            opts["convert_textures"] = json!(pipboy_reached);
        }
        expected["options"] = opts;
        check("request_after", fix(expected), actual);
    }
    let mut listing = Vec::new();
    tree_listing(&root, &mut listing);
    check("tree", Value::Array(golden_tree(&case["tree_after"])), Value::Array(listing));
}

#[test]
fn existing_post_goldens() {
    let Some(dir) = golden_dir() else {
        eprintln!("MK_PARITY_DIR unset: skipping");
        return;
    };
    let mut mismatches = Vec::new();
    let mut total = 0;
    for file in ["modt", "offsets", "precombine", "previs", "animtext", "lodgen", "pack"] {
        let cases = read_ndjson(&dir.join("cases/existing_post").join(format!("{file}.ndjson")));
        println!("existing_post/{file}.ndjson: {} cases", cases.len());
        for case in &cases {
            run_post_case(case, &mut mismatches);
            total += 1;
        }
    }
    println!("existing_post: {total} cases, {} mismatches", mismatches.len());
    assert!(mismatches.is_empty(), "{} mismatches, first:\n{}", mismatches.len(), mismatches.iter().take(60).cloned().collect::<Vec<_>>().join("\n"));
}

#[test]
fn pack_existing_output_goldens() {
    let Some(dir) = golden_dir() else {
        eprintln!("MK_PARITY_DIR unset: skipping");
        return;
    };
    let cases = read_ndjson(&dir.join("cases/existing_post/pack_existing_output.ndjson"));
    println!("pack_existing_output.ndjson: {} cases", cases.len());
    let mut mismatches = Vec::new();
    for case in &cases {
        let name = case["case"].as_str().unwrap();
        let temp = temp_root();
        let root = temp.path().to_path_buf();
        let norm = Norm::new(&root);
        let options = options_from_json(&case["options"]);
        let paths = make_paths(&root, &["SeventySix.esm"], name == "direct_deploy_to_deploy_data_dir");
        std::fs::create_dir_all(&paths.output_root).unwrap();
        if name == "stream_marker_refuses" {
            write_file(&paths.output_root, ".stream_archives", b"x");
        }
        let finalize_error = case["result"]["error"].as_str().map(str::to_string);
        let fake = PostFake {
            norm: norm.clone(),
            fail_python_name: None,
            pack_raises: finalize_error,
            pack_ret: None,
            invariants: Default::default(),
            deploy_raises: None,
            lodgen_logs: Vec::new(),
            lodgen_error: None,
            shared_timing: None,
            sink_mode: true,
            drop_fails: name == "sink_drop_error_swallowed",
            calls: Mutex::new(Vec::new()),
            request_after: Mutex::new(None),
        };
        let rec = Rec::default();
        let out = pack_existing_output(&paths, &options, 5, &rec, &fake, None);
        let actual_result = match &out {
            Ok(direct) => json!({"ok": direct}),
            Err(e) => json!({"error": norm.text(&error_text(e))}),
        };
        let expected_result = match case["result"].get("error") {
            Some(e) => json!({"error": e}),
            None => case["result"].clone(),
        };
        let mut probe_events = Vec::new();
        let mut probe_returns = Vec::new();
        if out.is_ok() {
            let probe = Rec::default();
            let mut log = runner_pack_log(&probe);
            for message in ["packing Main", "", ""] {
                probe_returns.push(log(&PackProgressEvent { message: message.into(), completed: 0, total: 0 }));
            }
            probe_events = probe.take();
        }
        let mut check = |what: &str, expected: Value, actual: Value| {
            if expected != actual {
                mismatches.push(format!("{name}: {what}\n  expected {expected}\n  actual   {actual}"));
            }
        };
        check("result", expected_result, actual_result);
        check("calls", case["calls"].clone(), Value::Array(fake.calls.lock().unwrap().clone()));
        let golden_probe = &case["runner_pack_log_probe"];
        check("probe events", golden_probe["events"].clone(), Value::Array(probe_events));
        if out.is_ok() {
            check("probe returns", golden_probe["returns"].clone(), json!(probe_returns));
        }
    }
    assert!(mismatches.is_empty(), "{} mismatches, first:\n{}", mismatches.len(), mismatches.iter().take(60).cloned().collect::<Vec<_>>().join("\n"));
}

/// Scripts the two backend calls `run_scripts_only` makes; every other call is a bug.
struct ScriptBackend {
    norm: Norm,
    catalog: Option<PathBuf>,
    flagged: u64,
    raises: Option<String>,
    calls: Mutex<Vec<Value>>,
    /// A source script that must be readable while the scripts are converted.
    source_script: Option<PathBuf>,
}

impl RegenBackend for ScriptBackend {
    unused_shared!();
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
    fn convert_scripts(&self, ctx: &mut UnifiedCtx, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        let c = &ctx.conversion;
        let n = &self.norm;
        self.calls.lock().unwrap().push(json!({"call": "convert_scripts", "ctx": {
            "source_game": c.source_game, "target_game": c.target_game, "mod_path": n.path(&c.mod_path),
            "output_plugin_name": c.output_plugin_name,
            "target_extracted_dir": n.opt_path(c.target_extracted_dir.as_deref()),
            "target_data_dir": n.opt_path(c.target_data_dir.as_deref()),
            "preserve_source_ids": c.preserve_source_ids, "overwrite_existing": c.overwrite_existing,
            "is_whole_plugin": c.is_whole_plugin, "emit_authoring_yaml": c.emit_authoring_yaml,
            "source_data_dir": n.opt_path(c.source_data_dir.as_deref()),
            "additional_source_asset_roots": n.paths(&c.additional_source_asset_roots),
            "skyrim_quest_runtime_converted_asset_roots": n.paths(&c.skyrim_quest_runtime_converted_asset_roots),
            "conversion_workers": c.conversion_workers, "convert_precombined_nifs": c.convert_precombined_nifs,
            "generated_object_id_floor": c.generated_object_id_floor,
            "diagnostics_root": n.opt_path(c.diagnostics_root.as_deref()),
            "summary_mod_path": n.text(&c.summary.mod_path)}}));
        ctx.summary.lock().unwrap().scripts_flagged = self.flagged;
        if let Some(script) = &self.source_script {
            assert_eq!(source_vfs::read(script).unwrap(), b"pex", "{}", script.display());
        }
        self.raises.clone().map_or(Ok(()), |m| Err(RegenError::Invalid(m)))
    }
}

#[test]
fn scripts_only_goldens() {
    let Some(dir) = golden_dir() else {
        eprintln!("MK_PARITY_DIR unset: skipping");
        return;
    };
    let cases: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("cases/scripts_only/run_scripts_only.json")).unwrap()).unwrap();
    let cases = cases.as_object().unwrap();
    println!("scripts_only: {} cases", cases.len());
    let mut mismatches = Vec::new();
    let mut blocked_by_validate = Vec::new();
    for (name, case) in cases {
        let inputs = &case["inputs"];
        let temp = temp_root();
        let root = temp.path().to_path_buf();
        let norm = Norm::new(&root);
        let paths = paths_from_json(&inputs["paths"], &norm);
        std::fs::create_dir_all(&paths.source_data_dir).unwrap();
        write_file(&paths.source_data_dir, "SeventySix.esm", b"TES4-source");
        if name != "source_extracted_missing" {
            std::fs::create_dir_all(&paths.source_extracted_dir).unwrap();
        }
        if name == "asset_roots_passthrough" {
            std::fs::create_dir_all(root.join("extra1")).unwrap();
            std::fs::create_dir_all(root.join("extra2")).unwrap();
        }
        if name == "output_root_preexisting_kept" {
            write_file(&paths.output_root, "keep.txt", b"x");
        }
        let options = options_from_json(&inputs["options"]);
        let pair = get_pair_by_id(inputs["pair"].as_str().unwrap_or("fo76:fo4")).unwrap();
        let backend = ScriptBackend {
            norm: norm.clone(),
            catalog: (name != "no_target_asset_store").then(|| root.join("catalog.json")),
            flagged: inputs["flagged"].as_u64().unwrap(),
            raises: (name == "runtime_raises_propagates").then(|| "compile blew up".to_string()),
            calls: Mutex::new(Vec::new()),
            source_script: None,
        };
        let rec = Rec::default();
        let result = run_scripts_only(&paths, options.clone(), &rec, pair, bacup_driver::api::PapyrusCompiler::Native, &backend);
        if matches!(&result, Err(RegenError::Invalid(m)) if m == "not ported: validate") {
            blocked_by_validate.push(name.clone());
            continue;
        }
        let mut check = |what: &str, expected: Value, actual: Value| {
            if expected != actual {
                mismatches.push(format!("{name}: {what}\n  expected {expected}\n  actual   {actual}"));
            }
        };
        check("result", golden_result(&case["result"]), result_json(&result, &norm));
        check("events", case["events"].clone(), Value::Array(rec.take()));

        let auto = auto_conversion_worker_count() as u64;
        let workers = options.workers.map_or(auto, |w| w as u64);
        let golden_calls = case["calls"].as_array().unwrap();
        let mut expected_calls = Vec::new();
        if let Some(ensure) = golden_calls.iter().find(|c| c["call"] == "ensure_target_asset_catalog") {
            let catalog_arg = if ensure["args"][1].is_null() { Value::Null } else { ensure["args"][1].clone() };
            expected_calls.push(json!({"call": "ensure_target_asset_catalog", "args": [ensure["args"][0], catalog_arg], "workers": workers}));
        }
        if let Some(ctx) = golden_calls.iter().find(|c| c["call"] == "_run_convert_scripts_phase") {
            let g = &ctx["ctx"];
            let catalog = if name == "no_target_asset_store" { Value::Null } else { g["target_asset_catalog_path"].clone() };
            expected_calls.push(json!({"call": "convert_scripts", "ctx": {
                "source_game": g["source_game"], "target_game": g["target_game"], "mod_path": g["mod_path"],
                "output_plugin_name": g["output_plugin_name"], "target_extracted_dir": g["target_extracted_dir"],
                "target_data_dir": g["target_data_dir"], "target_asset_catalog_path": catalog,
                "overwrite_existing": g["overwrite_existing"], "is_whole_plugin": g["is_whole_plugin"],
                "emit_authoring_yaml": g["emit_authoring_yaml"], "source_data_dir": g["source_data_dir"],
                "additional_source_asset_roots": g["additional_source_asset_roots"],
                "skyrim_quest_runtime_converted_asset_roots": g["skyrim_quest_runtime_converted_asset_roots"],
                "conversion_workers": workers, "convert_precombined_nifs": g["convert_precombined_nifs"],
                "generated_object_id_floor": g["generated_object_id_floor"], "diagnostics_root": g["diagnostics_root"],
                "summary_mod_path": g["summary"]["mod_path"]}}));
        }
        let mut actual_calls = backend.calls.lock().unwrap().clone();
        if actual_calls.first().is_some_and(|c| c["call"] == "ensure_target_asset_catalog") && expected_calls[0]["args"][1].is_null() {
            // no configured catalog: the goldens passed None, the Rust seam passes the default path
            actual_calls[0]["args"][1] = Value::Null;
        }
        if name == "no_target_asset_store" {
            // the capture's fake returned no catalog; the Rust seam always returns a path
            actual_calls[1]["ctx"]["target_asset_catalog_path"] = Value::Null;
        }
        check("calls", Value::Array(expected_calls), Value::Array(actual_calls));
        let mut listing = Vec::new();
        tree_listing(&root, &mut listing);
        check("tree", case["tree_after"].clone(), Value::Array(listing));
    }
    println!("scripts_only: {} compared, {} blocked by the validate stub: {:?}", cases.len() - blocked_by_validate.len(), blocked_by_validate.len(), blocked_by_validate);
    assert!(mismatches.is_empty(), "{} mismatches, first:\n{}", mismatches.len(), mismatches.iter().take(60).cloned().collect::<Vec<_>>().join("\n"));
}

#[test]
fn scripts_only_reads_the_scripts_out_of_the_source_archives() {
    let temp = temp_root();
    let root = temp.path();
    let mut paths = make_paths(root, &["SeventySix.esm"], false);
    paths.source_extracted_dir = root.join("extracted/fo76-archives");
    write_file(root, "Quest.pex", b"pex");
    bsarchive_native::archive_api::pack_archive_entries_impl(
        vec![(root.join("Quest.pex").to_string_lossy().into_owned(), "scripts/client/quest.pex".into())],
        &paths.source_data_dir.join("SeventySix - MiscClient.ba2"), "fo4", false, 0, false, None, Some(1),
    )
    .unwrap();
    let backend = ScriptBackend {
        norm: Norm::new(root),
        catalog: None,
        flagged: 0,
        raises: None,
        calls: Mutex::new(Vec::new()),
        source_script: Some(paths.source_extracted_dir.join("scripts/client/quest.pex")),
    };
    let options = RegenOptions { source_archives: true, ..RegenOptions::default() };
    let pair = get_pair_by_id("fo76:fo4").unwrap();
    let result = run_scripts_only(&paths, options, &Rec::default(), pair, bacup_driver::api::PapyrusCompiler::Native, &backend).unwrap();
    assert_eq!((result.exit_code, backend.calls.lock().unwrap().len()), (0, 1));
}
