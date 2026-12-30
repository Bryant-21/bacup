//! `run_full_regen` against the `full/*` goldens (`<MK_PARITY_DIR>/b8/cases/full`). The capture patched the heavy
//! callees and recorded their calls; the same calls are scripted here through a recording backend and projected onto
//! the golden's names (see `golden_calls`). Cases the Rust seam cannot express are listed in `skip_reason`.

mod regen_common;
mod retired_convert;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bacup_driver::system::memory_report::MemoryReport;
use bacup_driver::api::{LodMode, LogLevel, PhaseProgress};
use bacup_driver::model::models::{ConversionContext, ConversionSummary, PhaseSelection, PluginPortRequest, RunResult};
use bacup_driver::model::source_pairs::get_pair_by_id;
use bacup_driver::regen::existing_post::{DeployPostArgs, ExistingLodgen, ExistingPostStage};
use bacup_driver::regen::user_mod::UserModPaths;
use bacup_driver::regen::{
    Ba2Mode, BuildOptionOverrides, FullRegenArgs, RegenBackend, RegenError, RegenOptions, RegenPaths, SharedTiming,
    run_full_regen,
};
use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::unified::pack::PackProgressEvent;
use bacup_driver::unified::{PackOptions, Runner, UnifiedCtx, UnifiedOptions, UnifiedRunResult};
use bacup_driver::util::timing_report::TimingReport;
use bacup_driver::FinalReport;
use conversion_native::api::sinks::SinkConfig;
use conversion_native::legacy_pack_preflight::{LegacyPackExpectedCounts, LegacyPackOriginRow};
use conversion_native::merge_sources::{LegacyPackMergeAccounting, LegacyRuntimeOriginRow, MergeOptions, MergeReport};
use lodgen_native::audit::{AuditSummary, TileAudit};
use lodgen_native::progress::{LodGenStats, LodJobs, LodPaths, Progress};
use lodgen_native::settings::LodSettings;
use serde_json::{Value, json};

use regen_common::{install_fo4_dlc, baseline_pair, parity_dir, temp_root, write_file};

fn golden_dir() -> Option<PathBuf> {
    let dir = parity_dir()?;
    Some(if dir.join("cases").is_dir() { dir } else { dir.join("b8") })
}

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

    fn value(&self, value: &Value) -> Value {
        match value {
            Value::String(s) => Value::String(self.text(s)),
            Value::Array(a) => Value::Array(a.iter().map(|v| self.value(v)).collect()),
            Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), self.value(v))).collect()),
            other => other.clone(),
        }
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

fn lod_mode_name(text: &str) -> LodMode {
    serde_json::from_value::<LodMode>(Value::from(text)).unwrap()
}

fn options_from_json(v: &Value, norm: &Norm) -> RegenOptions {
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
        lod_mode: lod_mode_name(v["lod_mode"].as_str().unwrap()),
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
        upgrade_manifest_path: norm.opt_real(&v["upgrade_manifest_path"]),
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

fn phases_from_json(v: &Value) -> PhaseSelection {
    let b = |k: &str| v[k].as_bool().unwrap_or_else(|| panic!("phase bool {k}"));
    PhaseSelection {
        translate_records: b("translate_records"),
        convert_placed_records: b("convert_placed_records"),
        convert_npc_faces: b("convert_npc_faces"),
        convert_terrain: b("convert_terrain"),
        convert_nifs: b("convert_nifs"),
        convert_lod: b("convert_lod"),
        convert_textures: b("convert_textures"),
        convert_materials: b("convert_materials"),
        convert_havok: b("convert_havok"),
        synthesize_drivers: b("synthesize_drivers"),
        convert_animations: b("convert_animations"),
        convert_scripts: b("convert_scripts"),
        copy_sounds: b("copy_sounds"),
        build_esp: b("build_esp"),
        regenerate_modt: b("regenerate_modt"),
        rebuild_cell_offsets: b("rebuild_cell_offsets"),
        generate_anim_text_data: b("generate_anim_text_data"),
        build_precombines: b("build_precombines"),
        generate_previs: b("generate_previs"),
        lod_mode: serde_json::from_value::<LodMode>(v["lod_mode"].clone()).unwrap(),
    }
}

#[derive(Default)]
struct Rec {
    events: Mutex<Vec<Value>>,
}

impl RunnerSink for Rec {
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
        self.events.lock().unwrap().push(json!({"event": "log", "level": level, "message": message}));
    }
    fn emit_status(&self, message: &str) {
        self.events.lock().unwrap().push(json!({"event": "status", "message": message}));
    }
    fn emit_phase_start(&self, _: &PhaseProgress) {}
    fn emit_item_progress(&self, _: &PhaseProgress) {}
    fn emit_phase_complete(&self, _: &PhaseProgress) {}
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

#[derive(Clone, Default)]
struct Script {
    invoke_hooks: bool,
    phase_failures: Vec<String>,
    unified_raises: Option<&'static str>,
    reports_raise: bool,
    overlay_before_hooks: bool,
    invariants: (Vec<String>, Vec<String>),
    preflight_raises: Option<&'static str>,
    deploy_raises: Option<&'static str>,
    /// The record run the land-cache hook sees: id 0 never names a live run.
    hook_without_run: bool,
    save_target_fails: bool,
    terrain_textures_built: bool,
}

struct Backend {
    root: PathBuf,
    output_root: PathBuf,
    output_plugin: String,
    script: Script,
    /// (golden-style name, detail) in call order.
    calls: Mutex<Vec<Value>>,
    request_dump: Mutex<Option<Value>>,
    options_dump: Mutex<Option<Value>>,
}

impl Backend {
    fn log(&self, name: &str, detail: Value) {
        self.calls.lock().unwrap().push(json!({"call": name, "detail": detail}));
    }
    fn unscripted<T>(&self, name: &str) -> Result<T, RegenError> {
        Err(RegenError::Invalid(format!("unscripted fake call: {name}")))
    }
}

impl RegenBackend for Backend {
    fn run_unified(&self, request: &mut PluginPortRequest, runner: &Runner, mut options: UnifiedOptions) -> Result<UnifiedRunResult, RegenError> {
        self.log("run_unified", json!({"source_archive_dirs": path_list(&request.source_archive_dirs)}));
        *self.request_dump.lock().unwrap() = Some(request_json(request));
        *self.options_dump.lock().unwrap() = Some(unified_options_json(&options));
        if let Some(message) = self.script.unified_raises {
            return Err(RegenError::Invalid(message.into()));
        }
        write_file(&self.output_root, &self.output_plugin, b"TES4-built");
        if self.script.terrain_textures_built {
            write_file(&self.output_root, "data/Textures/Terrain/a.dds", b"x");
        }
        if self.script.overlay_before_hooks {
            write_file(&self.output_root, ".modkit/object_lod_overlay.v1.json", br#"{"plugin_name": "Skyrim.esm"}"#);
        }
        let mut hook_results = Vec::new();
        if self.script.invoke_hooks {
            let ctx = ConversionContext::default();
            let land = options.land_cache_hook.take().expect("land cache hook");
            let run = (!self.script.hook_without_run).then(|| {
                let params = conversion_native::run::RunParams {
                    source: conversion_native::game::Game::Fo4,
                    target: conversion_native::game::Game::Fo4,
                    source_handle_id: 9999,
                    target_handle_id: 9998,
                    master_handle_ids: Vec::new(),
                    config: conversion_native::run::RunConfig::default(),
                };
                conversion_native::run::create_run(params).unwrap()
            });
            hook_results.push(json!({"land_cache_hook_returned": land(&ctx, run.as_ref())}));
            if let Some(lod) = options.lod_hook.take() {
                hook_results.push(json!({"lod_hook": match lod(&self.output_root, runner, None, None) {
                    Ok(()) => "ok".to_owned(),
                    Err(message) => message,
                }}));
            }
        }
        *self.options_dump.lock().unwrap().as_mut().unwrap().as_object_mut().unwrap().entry("hook_results").or_insert(Value::Null) =
            Value::Array(hook_results);
        request.phase_failures.extend(self.script.phase_failures.iter().cloned());
        let mut run_result = RunResult::default();
        run_result.translated_counts.insert("WEAP".into(), 3);
        run_result.skipped_counts.insert("QUST".into(), 1);
        Ok(UnifiedRunResult {
            summary: ConversionSummary::default(),
            run_result,
            planned_archives: Vec::new(),
        })
    }
    fn merge_sources(&self, options: &MergeOptions) -> Result<MergeReport, RegenError> {
        let norm = Norm::new(&self.root);
        self.log(
            "merge_sources",
            json!({
                "primary": options.primary_paths.iter().map(|p| norm.text(&p.to_string_lossy())).collect::<Vec<_>>(),
                "work_dir": norm.text(&options.output_path.parent().unwrap().to_string_lossy()),
                "source_strings_dir": options.source_strings_dir.as_ref().map(|p| norm.text(&p.to_string_lossy())),
                "conversion_workers": options.conversion_workers,
            }),
        );
        std::fs::write(&options.output_path, b"TES4-merged")?;
        std::fs::write(options.report_path.as_ref().unwrap(), b"{}")?;
        std::fs::write(options.output_path.with_file_name("merged_ids.next.tsv"), b"# merged ids
")?;
        let row = |signature: &str| LegacyRuntimeOriginRow {
            signature: signature.into(),
            merged_form_key: "000800:FalloutNV.esm".into(),
            source_game: "fnv".into(),
            source_plugin: "FalloutNV.esm".into(),
            source_form_key: "000800:FalloutNV.esm".into(),
            contributing_plugin: "FalloutNV.esm".into(),
            source_parent_form_key: None,
            merged_parent_form_key: None,
            child_group_type: None,
        };
        Ok(MergeReport {
            pack_origins: vec![LegacyPackOriginRow {
                merged_form_key: "000800:FalloutNV.esm".into(),
                source_game: "fnv".into(),
                source_plugin: "FalloutNV.esm".into(),
                source_form_key: "000800:FalloutNV.esm".into(),
            }],
            runtime_origins: vec![row("PACK")],
            pack_accounting: LegacyPackMergeAccounting {
                raw_source: LegacyPackExpectedCounts { fnv: 3, fo3: 2 },
                final_survivors: LegacyPackExpectedCounts { fnv: 2, fo3: 1 },
                ..LegacyPackMergeAccounting::default()
            },
            ..MergeReport::default()
        })
    }
    fn preflight_legacy_packs(&self, request: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        self.log("preflight_legacy_packs", Value::Null);
        *self.request_dump.lock().unwrap() = Some(request_json(request));
        match self.script.preflight_raises {
            Some(message) => Err(RegenError::Invalid(message.into())),
            None => Ok(()),
        }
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
        self.log("generate_lod", Value::Null);
        Ok(LodGenStats { btr: 1, lod_written: true, ..LodGenStats::default() })
    }
    fn count_fo76_bto_tiles(&self, _: &Path, _: &str) -> Result<usize, RegenError> {
        Ok(1)
    }
    fn audit_object_lod_tiles(&self, _: &Path) -> Result<(AuditSummary, Vec<TileAudit>), RegenError> {
        self.unscripted("audit_object_lod_tiles")
    }
    fn discover_worldspaces(&self, plugin: &Path, game: &str) -> Result<Vec<String>, RegenError> {
        self.log(
            "discover_worldspaces",
            json!({"plugin": Norm::new(&self.root).text(&plugin.to_string_lossy()), "game": game}),
        );
        Ok(vec!["APPALACHIA".into()])
    }
    fn extract_archive(&self, _: &Path, _: &Path, _: usize) -> Result<usize, RegenError> {
        self.unscripted("extract_archive")
    }
    fn list_archive(&self, _: &Path) -> Result<Vec<String>, RegenError> {
        Ok(Vec::new())
    }
    fn extract_one(&self, _: &Path, _: &str, _: &Path) -> Result<PathBuf, RegenError> {
        self.unscripted("extract_one")
    }
    fn save_target(&self, run: &conversion_native::run::OwnedRun, tmp: &Path) -> Result<(), RegenError> {
        if self.script.save_target_fails {
            return Err(RegenError::Invalid(format!("save_target failed for run {}", run.id())));
        }
        std::fs::write(tmp, b"TES4-land-cache")?;
        Ok(())
    }
    fn write_always_loose(&self, _: &Path) -> Result<usize, RegenError> {
        self.unscripted("write_always_loose")
    }
    fn open_session(&self, _: &mut PluginPortRequest, _: &str, _: &Path, _: &Runner) -> Result<(), RegenError> {
        self.unscripted("open_session")
    }
    fn post_phase(&self, _: ExistingPostStage, _: &mut PluginPortRequest, _: &Path, _: &Runner, _: bool) -> Result<(), RegenError> {
        self.unscripted("post_phase")
    }
    fn repair_term_markers(&self, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        self.unscripted("repair_term_markers")
    }
    fn close_session(&self, _: &PluginPortRequest) {}
    fn run_existing_lodgen(&self, _: &ExistingLodgen<'_>, _: &Runner) -> Result<(), RegenError> {
        self.unscripted("run_existing_lodgen")
    }
    fn create_sink(&self, _: SinkConfig) -> Result<u64, RegenError> {
        self.unscripted("create_sink")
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
        self.unscripted("finalize_sinks")
    }
    fn drop_sink(&self, _: u64) -> bool {
        true
    }
    fn check_run_invariants(&self, _: &Path, _: bool, plugin_names: &[String], workers: usize, skip_pack: bool) -> Result<(Vec<String>, Vec<String>), RegenError> {
        self.log("check_run_invariants", json!({"plugins": plugin_names, "workers": workers, "skip_pack": skip_pack}));
        Ok(self.script.invariants.clone())
    }
    fn deploy_post_steps(&self, _: &RegenPaths, plugin_names: &[String], timing: &SharedTiming, args: &DeployPostArgs) -> Result<(), RegenError> {
        let _ = timing;
        let mut kwargs = serde_json::Map::new();
        kwargs.insert("archives_already_deployed".into(), json!(args.archives_already_deployed));
        kwargs.insert("update_runtime_ini".into(), json!(args.update_runtime_ini));
        if !args.register_runtime_archives {
            kwargs.insert("register_runtime_archives".into(), json!(false));
        }
        if args.deploy_loose {
            kwargs.insert("deploy_loose".into(), json!(true));
        }
        if let Some(labels) = &args.swap_labels {
            kwargs.insert("swap_labels".into(), json!(labels));
        }
        self.log("deploy_post_steps", json!({"plugin_names": plugin_names, "kwargs": kwargs}));
        match self.script.deploy_raises {
            Some(message) => Err(RegenError::Invalid(message.into())),
            None => Ok(()),
        }
    }
    fn write_conversion_reports(&self, timing: &SharedTiming, memory: Option<&MemoryReport>, diagnostics_root: &Path, elapsed: f64) -> Result<(), RegenError> {
        self.log("write_conversion_reports", Value::Null);
        if self.script.reports_raise {
            return Err(RegenError::Invalid("reports disk full".into()));
        }
        bacup_driver::regen::reports::write_conversion_reports(&timing.lock().unwrap(), memory, diagnostics_root, elapsed)?;
        Ok(())
    }
    fn convert_scripts(&self, _: &mut UnifiedCtx, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        self.unscripted("convert_scripts")
    }
    fn finalize_pipboy_map(&self, _: &PluginPortRequest, _: &UnifiedCtx, _: &Runner) -> Result<(), RegenError> {
        self.unscripted("finalize_pipboy_map")
    }
}

fn path_list(paths: &[PathBuf]) -> Value {
    json!(paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>())
}

fn opt_path(path: &Option<PathBuf>) -> Value {
    path.as_ref().map_or(Value::Null, |p| json!(p.to_string_lossy()))
}

fn request_json(request: &PluginPortRequest) -> Value {
    let mut options = serde_json::to_value(&request.options).unwrap();
    // The goldens store empty strings where Rust keeps the same; exclude_signatures is a sorted list in both.
    if let Some(list) = options.get_mut("exclude_signatures").and_then(Value::as_array_mut) {
        list.sort_by_key(|v| v.as_str().unwrap_or_default().to_owned());
    }
    json!({
        "source_game": request.source_game.as_str(),
        "target_game": request.target_game.as_str(),
        "source_plugins": path_list(&request.source_plugins),
        "output_root": request.output_root.to_string_lossy(),
        "output_mod_name": request.output_mod_name,
        "archive_base_name": request.archive_base_name,
        "target_extracted_dir": opt_path(&request.target_extracted_dir),
        "target_data_dir": opt_path(&request.target_data_dir),
        "source_data_dir": opt_path(&request.source_data_dir),
        "additional_source_asset_roots": path_list(&request.additional_source_asset_roots),
        "skyrim_quest_runtime_converted_asset_roots": path_list(&request.skyrim_quest_runtime_converted_asset_roots),
        "legacy_music_tracks": request.legacy_music_tracks,
        "target_master_paths": path_list(&request.target_master_paths),
        "options": options,
        "emit_authoring_yaml": request.emit_authoring_yaml,
        "diagnostics_root": opt_path(&request.diagnostics_root),
        "legacy_pack_origins": request.legacy_pack_origins.iter().map(|r| serde_json::to_value(r).unwrap()).collect::<Vec<_>>(),
        "legacy_pack_raw_source_counts": request.legacy_pack_raw_source_counts.map(|c| json!({"fnv": c.fnv, "fo3": c.fo3})),
        "legacy_pack_expected_counts": request.legacy_pack_expected_counts.map(|c| json!({"fnv": c.fnv, "fo3": c.fo3})),
        "legacy_pack_provenance_required": request.legacy_pack_provenance_required,
        "extra_mod_version": request.mod_version.clone().map_or_else(|| json!("<unset>"), Value::from),
    })
}

fn unified_options_json(options: &UnifiedOptions) -> Value {
    json!({
        "enable_ba2": options.enable_ba2,
        "stream_archives": options.stream_archives,
        "archive_max_bytes": options.archive_max_bytes,
        "ba2_compression_level": options.ba2_compression_level,
        "expanded_archives": options.expanded_archives,
        "archive_output_dir": opt_path(&options.archive_output_dir),
        "fo4_ba2_target": if options.fo4_ba2_target { "og" } else { "nextgen" },
        "archive_labels": json!(options.archive_labels),
        "max_asset_failures": options.max_asset_failures,
        "serialize_tracks": options.serialize_tracks,
        "asset_conversion_workers": options.asset_conversion_workers,
        "record_preflight_complete": options.record_preflight_complete,
        "hooks_present": {"lod_hook": options.lod_hook.is_some(), "land_cache_hook": options.land_cache_hook.is_some()},
    })
}

fn skip_reason(name: &str) -> Option<&'static str> {
    match name {
        "music_tracks_discovered" => Some("legacy music discovery is not behind the backend; the temp tree has no tracks"),
        "workers_auto" | "slow_drive_warnings" | "slow_drive_warnings_patched" => {
            Some("machine-dependent worker count / drive kind (capture patched them)")
        }
        "fnv_merge_report_missing_runtime_origins" | "fnv_merge_report_bad_pack_accounting" | "fnv_merge_report_no_pack_accounting" => {
            Some("typed MergeReport cannot be malformed")
        }
        "upgrade_from_read_from_deployed_snam" => Some("capture patched read_plugin_snam; needs a real TES4 SNAM fixture"),
        "upgrade_hydrate_from_deployed" | "upgrade_hydrate_with_loose_workspace_scripts" => {
            Some("capture patched the hydration; the Rust call runs for real and needs deployed BA2s (regen_hydrate covers it)")
        }
        "upgrade_selective_nifs_preserves_anim_text_data" => {
            Some("capture patched the AnimTextData preserve; the Rust call reads the fixture BA2s for real (regen_hydrate covers it)")
        }
        name if name.starts_with("bto_failure_") => Some("lod_mode=convert and its BTO failure gate were deleted"),
        _ => None,
    }
}

fn script_for(name: &str) -> Script {
    let mut script = Script {
        hook_without_run: name == "land_cache_hook_without_run_falls_back_in_lod_hook",
        save_target_fails: name == "land_cache_hook_from_run_failure_returns_false",
        terrain_textures_built: name == "lod_hook_restores_terrain_assets_when_terrain_off",
        ..Script::default()
    };
    match name {
        "gui_g1_effective" | "regen_py_defaults_hooks_run" | "land_cache_hook_without_run_falls_back_in_lod_hook"
        | "land_cache_disabled_hook_false" | "land_cache_hook_from_run_failure_returns_false" | "lod_hook_discovers_worldspaces" | "lod_hook_restores_terrain_assets_when_terrain_off" => {
            script.invoke_hooks = true;
        }
        "lod_hook_object_overlay_bound" => {
            script.invoke_hooks = true;
            script.overlay_before_hooks = true;
        }
        "phase_failures_continue_on" | "phase_failures_continue_off_are_warnings" => {
            script.phase_failures = vec!["Convert Scripts: x".into()];
        }
        "max_seconds_with_failure_stays_exit2" => script.phase_failures = vec!["f".into()],
        "unified_failure_writes_reports_and_raises" => script.unified_raises = Some("measured unified failure"),
        "deep_invariants_failures_continue" | "deep_invariants_failures_stop" => {
            script.invariants = (vec!["inv failure".into()], vec!["inv warning".into()]);
        }
        "fnv_preflight_failure_cleans_workspace" => script.preflight_raises = Some("PACK provenance mismatch"),
        "deploy_raises" => script.deploy_raises = Some("deploy exploded"),
        _ if name.starts_with("upgrade_") => script.invoke_hooks = true,
        _ => {}
    }
    script
}

const UPGRADE_BODY_HEAD: &str = "current: alpha2\nversions:\n  - id: alpha1\n    families_by_conversion:\n      'fo76:fo4': [ALL]\n      'fnv:fo4': [NONE]\n      'skyrimse:fo4': [NONE]\n  - id: alpha2\n    families_by_conversion:\n";

/// `(families, deployed archives, fnv families, extra manifest text)` of an upgrade case.
fn upgrade_case(name: &str) -> Option<(&'static str, &'static [&'static str], &'static str, &'static str)> {
    const FORCE: &str = "    force_regen_by_conversion:\n      'fo76:fo4': true\n";
    Some(match name {
        "upgrade_noop_already_current" | "upgrade_noop_no_changes" => ("[NONE]", &[], "[NONE]", ""),
        "upgrade_full_build_is_error" => ("[ALL]", &[], "[NONE]", ""),
        "upgrade_selective_materials" => ("[Materials]", &["SeventySix - Materials.ba2", "SeventySix - Main.ba2"], "[NONE]", ""),
        "upgrade_selective_nifs_preserves_anim_text_data" => {
            ("[NIFs]", &["SeventySix - Meshes.ba2", "SeventySix - MeshesExtra.ba2", "SeventySix - Textures.ba2"], "[NONE]", "")
        }
        "upgrade_selective_havok_regenerates_anim_text_data_no_preserve" => ("[Havok]", &[], "[NONE]", ""),
        "upgrade_scripts_cleans_script_output" | "upgrade_hydrate_with_loose_workspace_scripts" => ("[Scripts]", &[], "[NONE]", ""),
        "upgrade_terrain_family_recomputes_terrain" => ("[Terrain]", &[], "[NONE]", ""),
        "upgrade_lod_family_keeps_lod_mode" => ("[LOD]", &[], "[NONE]", ""),
        "upgrade_hydrate_from_deployed" => ("[Materials]", &["SeventySix - Materials.ba2"], "[NONE]", ""),
        "upgrade_force_regen_is_full_build_error_clean_unreachable" => ("[Materials]", &[], "[NONE]", FORCE),
        "upgrade_fnv_plan_phases_reach_preflight" => ("[ALL]", &[], "[Materials]", ""),
        n if n.starts_with("upgrade_") => ("[Materials]", &[], "[NONE]", ""),
        _ => return None,
    })
}

fn setup_case(name: &str, root: &Path, paths: &RegenPaths, options: &RegenOptions, pair_plugins: &[&str]) {
    for plugin in pair_plugins {
        write_file(&paths.source_data_dir, plugin, b"TES4-source");
    }
    std::fs::create_dir_all(&paths.source_extracted_dir).unwrap();
    match name {
        "source_plugin_missing" => {
            for plugin in pair_plugins {
                std::fs::remove_file(paths.source_data_dir.join(plugin)).unwrap();
            }
        }
        "re_use_land_cache_present_with_assets" => {
            write_file(&paths.output_root, ".regen_land_cache.esm", b"TES4-cache");
            write_file(&paths.output_root, ".regen_land_cache_assets/data/Textures/Terrain/a.dds", b"x");
            write_file(&paths.output_root, ".regen_land_cache_assets/Terrain/APPALACHIA.btd4", b"x");
            write_file(
                &paths.output_root,
                ".regen_land_cache.json",
                json!({"version": 1, "source": {"SeventySix.esm": {"size": 1, "mtime": 1}}}).to_string().as_bytes(),
            );
        }
        "re_use_land_cache_present_no_assets_snapshot" => {
            write_file(&paths.output_root, ".regen_land_cache.esm", b"TES4-cache");
        }
        "terrain_graft_param_readable_non_upgrade" => {
            write_file(root, "graft/SeventySix.esm", b"TES4-graft");
        }
        "terrain_graft_param_empty_file_unreadable" => {
            write_file(root, "graft/empty.esm", b"");
        }
        "fnv_merge_preflight_system_temp_workspace" => {}
        n if n.starts_with("fnv_")
            || n.starts_with("upgrade_fnv")
            || n.starts_with("skyrim_merge")
            || n.starts_with("fo4_starfield")
            || n.starts_with("starfield_fo4") =>
        {
            std::fs::create_dir_all(paths.output_root.parent().unwrap()).unwrap();
        }
        _ => {}
    }
    if let Some((families, archives, fnv_families, extra)) = upgrade_case(name) {
        if options.upgrade_manifest_path.as_deref().is_some_and(|p| p.file_name().is_some_and(|n| n == "upgrade_manifest.yaml")) {
            let body = format!(
                "{UPGRADE_BODY_HEAD}      'fo76:fo4': {families}\n      'fnv:fo4': {fnv_families}\n      'skyrimse:fo4': [NONE]\n{extra}"
            );
            write_file(root, "upgrade_manifest.yaml", body.as_bytes());
        }
        std::fs::create_dir_all(&paths.target_data_dir).unwrap();
        let deploy = paths.deploy_data_dir.clone().unwrap_or_else(|| paths.target_data_dir.clone());
        let deployed_name = if name == "upgrade_fnv_plan_phases_reach_preflight" { "FNV.esm" } else { "SeventySix.esm" };
        let deployed = !matches!(
            name,
            "upgrade_without_deployed_esm_unreadable_graft" | "upgrade_deployed_esm_in_workspace_only" | "upgrade_from_missing_snam_is_full_build"
        );
        if deployed {
            write_file(&deploy, deployed_name, b"TES4-deployed");
        }
        for archive in archives {
            write_file(&deploy, archive, b"BA2");
        }
        if matches!(name, "upgrade_scripts_cleans_script_output" | "upgrade_hydrate_with_loose_workspace_scripts") {
            write_file(&paths.output_root, "data/Scripts/old.pex", b"x");
            write_file(&paths.output_root, "Scripts/Source/User/old.psc", b"x");
            write_file(&paths.output_root, "data/Keep/kept.txt", b"x");
        }
        if name == "upgrade_deployed_esm_in_workspace_only" {
            write_file(&paths.output_root, "SeventySix.esm", b"TES4-workspace");
        }
        if name == "upgrade_force_regen_is_full_build_error_clean_unreachable" {
            write_file(&paths.output_root, "stale.txt", b"x");
            write_file(&paths.output_root, "data/Meshes/old.nif", b"x");
        }
        if name == "upgrade_refuses_partial_loose_tree_for_swap" {
            write_file(&paths.output_root, ".stream_archives", b"x");
        }
    }
}

fn golden_calls(golden: &Value) -> Vec<String> {
    golden["calls"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| match c["call"].as_str().unwrap() {
            "_run_merge_stage" => Some("merge_sources"),
            "_preflight_legacy_packs" => Some("preflight_legacy_packs"),
            "ensure_target_asset_catalog" => Some("ensure_target_asset_catalog"),
            "run_unified" => Some("run_unified"),
            "discover_worldspaces" => Some("discover_worldspaces"),
            "_run_generate_lod" => Some("generate_lod"),
            "_deploy_post_steps" => Some("deploy_post_steps"),
            "_write_conversion_reports" => Some("write_conversion_reports"),
            "_check_run_invariants" => Some("check_run_invariants"),
            _ => None,
        })
        .map(str::to_owned)
        .collect()
}

fn is_lodgen_noise(message: &str) -> bool {
    // The capture patched `_run_generate_lod`; everything it logged itself is absent from the golden.
    message.starts_with("lodgen: generating LOD for ") || {
        message.strip_prefix("lodgen ").is_some_and(|rest| rest.split_once(": ").is_some_and(|(world, _)| !world.contains(' ')))
    }
}

fn comparable_events(events: &[Value], from_rust: bool) -> Vec<Value> {
    events
        .iter()
        .filter(|e| !(e["event"] == "log" && e["message"].as_str().unwrap().starts_with("System: ")))
        .filter(|e| !(from_rust && e["event"] == "log" && is_lodgen_noise(e["message"].as_str().unwrap())))
        .map(|e| {
            let mut e = e.clone();
            if let Some(message) = e["message"].as_str().filter(|m| m.starts_with("upgrade: preserved ")) {
                // The capture's patched preserve returned 7; the fake archive list is empty.
                let rest = message.trim_start_matches("upgrade: preserved ").split_once(' ').unwrap().1.to_owned();
                e["message"] = json!(format!("upgrade: preserved N {rest}"));
            }
            e
        })
        .collect()
}

fn error_text(error: &RegenError) -> String {
    let text = match error {
        RegenError::Invalid(m) | RegenError::NotFound(m) | RegenError::Native(m) => m.clone(),
        other => other.to_string(),
    };
    ["invalid: ", "not found: ", "native: "].iter().find_map(|prefix| text.strip_prefix(prefix)).unwrap_or(&text).to_owned()
}

fn diff(label: &str, expected: &Value, actual: &Value, problems: &mut Vec<String>) {
    if expected != actual {
        problems.push(format!("{label}\n  expected: {}\n  actual:   {}", serde_json::to_string(expected).unwrap(), serde_json::to_string(actual).unwrap()));
    }
}

fn tree_rows(root: &Path, golden_paths: &[String]) -> Vec<Value> {
    let mut rows: Vec<(String, u64)> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| (e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), e.metadata().unwrap().len()))
        .filter(|(rel, _)| {
            golden_paths.contains(rel) || !(rel.ends_with("conversion_report.md") || rel.contains(".regen_land_cache"))
        })
        // `<mod>/.regen/` holds the run's receipts (internal run state, not output); the goldens never wrote it.
        .filter(|(rel, _)| !rel.contains("/.regen/"))
        .collect();
    rows.sort_by_key(|(rel, _)| rel.to_lowercase());
    rows.into_iter().map(|(path, size)| json!({"path": path, "size": size})).collect()
}

fn run_case(name: &str, golden: &Value) -> Vec<String> {
    run_case_with(name, golden, |_| {})
}

fn run_case_with(name: &str, golden: &Value, tweak: impl FnOnce(&mut Script)) -> Vec<String> {
    let temp = temp_root();
    let root = temp.path().canonicalize().unwrap();
    let root = PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\"));
    let norm = Norm::new(&root);
    let inputs = &golden["inputs"];
    let pair = get_pair_by_id(baseline_pair(inputs["pair"].as_str().unwrap())).unwrap();
    let paths = paths_from_json(&inputs["paths"], &norm);
    let options = options_from_json(&inputs["options"], &norm);
    let phases = phases_from_json(&inputs["phases"]);
    let plugins: Vec<&str> = pair.source_plugins.to_vec();
    setup_case(name, &root, &paths, &options, &plugins);
    if pair.target_game == "fo4" {
        install_fo4_dlc(&paths.target_data_dir);
    }
    // `_target_lod_asset_dirs` was patched in the capture; an existing extracted dir short-circuits the store open.
    std::fs::create_dir_all(paths.target_extracted_dir.as_ref().unwrap()).unwrap();

    let overrides = match inputs["overrides"].as_object() {
        Some(map) => serde_json::from_value(Value::Object(map.clone())).unwrap(),
        None => BuildOptionOverrides::default(),
    };
    let graft = match inputs["terrain_graft_esm"].as_str().unwrap() {
        "none" => None,
        "readable" => Some(root.join("graft/SeventySix.esm")),
        "unreadable" => Some(root.join("graft/missing.esm")),
        "empty" => Some(root.join("graft/empty.esm")),
        other => panic!("graft {other}"),
    };
    let timing: Option<SharedTiming> =
        (golden["timing_events"].is_array() && name != "timing_report_default_created").then(|| Arc::new(Mutex::new(TimingReport::new())));
    let args = FullRegenArgs {
        pair: Some(pair),
        phases,
        lod_settings: (!inputs["lod_settings"].is_null()).then(|| inputs["lod_settings"].clone()),
        lod_worldspaces: inputs["lod_worldspaces"].as_array().map(|_| str_list(&inputs["lod_worldspaces"])),
        timing: timing.clone(),
        build_option_overrides: overrides,
        terrain_graft_esm: graft,
    };
    let backend = Backend {
        root: root.clone(),
        output_root: paths.output_root.clone(),
        output_plugin: pair.output_plugin_name().to_owned(),
        script: {
            let mut script = script_for(name);
            tweak(&mut script);
            script
        },
        calls: Mutex::default(),
        request_dump: Mutex::default(),
        options_dump: Mutex::default(),
    };
    let rec = Rec::default();
    let outcome = run_full_regen(&paths, options, args, &rec, &backend);

    let mut problems = Vec::new();
    match (&golden["result"]["ok"], &outcome) {
        (Value::Null, Err(error)) => {
            let expected = golden["result"]["error"].as_str().unwrap();
            let actual = norm.text(&error_text(error));
            if actual != expected {
                problems.push(format!("error\n  expected: {expected}\n  actual:   {actual}"));
            }
        }
        (Value::Null, Ok(_)) => problems.push(format!("expected error {}, got Ok", golden["result"]["error"])),
        (ok, Ok(result)) => {
            let actual = json!({
                "exit_code": result.exit_code,
                "deployed": result.deployed,
                "failures": result.failures,
                "warnings": result.warnings,
            });
            let expected = json!({
                "exit_code": ok["exit_code"], "deployed": ok["deployed"], "failures": ok["failures"], "warnings": ok["warnings"],
            });
            diff("result", &expected, &actual, &mut problems);
        }
        (_, Err(error)) => problems.push(format!("expected Ok, got error: {error}")),
    }

    let events: Vec<Value> = rec.events.lock().unwrap().iter().map(|e| norm.value(e)).collect();
    diff(
        "events",
        &Value::Array(comparable_events(golden["events"].as_array().unwrap(), false)),
        &Value::Array(comparable_events(&events, true)),
        &mut problems,
    );

    let calls = backend.calls.lock().unwrap();
    let actual_calls: Vec<String> = calls.iter().map(|c| c["call"].as_str().unwrap().to_owned()).collect();
    diff("calls", &json!(golden_calls(golden)), &json!(actual_calls), &mut problems);

    if let Some(entry) = golden["calls"].as_array().unwrap().iter().find(|c| c["call"] == "run_unified") {
        let mut expected_request = entry["request"].clone();
        for key in ["phase_failures", "source_archive_dirs", "source_worldspace_authoring_dir", "extra_timing_report_is_shared", "extra_timing_report_present", "extra_legacy_runtime_origins"] {
            expected_request.as_object_mut().unwrap().remove(key);
        }
        if let Some(actual) = backend.request_dump.lock().unwrap().clone() {
            diff_request(&expected_request, &norm.value(&actual), &mut problems);
        }
        let kwargs = &entry["kwargs"];
        let mut expected_kwargs = json!({});
        for key in [
            "enable_ba2", "stream_archives", "archive_max_bytes", "ba2_compression_level", "expanded_archives", "archive_output_dir",
            "fo4_ba2_target", "archive_labels", "max_asset_failures", "serialize_tracks", "asset_conversion_workers", "record_preflight_complete",
        ] {
            expected_kwargs[key] = kwargs[key].clone();
        }
        expected_kwargs["hooks_present"] = entry["hooks_present"].clone();
        // The unified call only distinguishes "og" from next-gen.
        if expected_kwargs["fo4_ba2_target"] != "og" {
            expected_kwargs["fo4_ba2_target"] = json!("nextgen");
        }
        if let Some(mut actual) = backend.options_dump.lock().unwrap().clone() {
            let hook_results = actual.as_object_mut().unwrap().remove("hook_results").unwrap_or(Value::Null);
            diff("run_unified kwargs", &expected_kwargs, &norm.value(&actual), &mut problems);
            let expected_hooks = entry.get("hook_results").cloned().unwrap_or(json!([]));
            let actual_hooks = normalize_hooks(&hook_results, &norm);
            if expected_hooks.as_array().map_or(0, Vec::len) != actual_hooks.as_array().map_or(0, Vec::len) {
                problems.push(format!("hook_results\n  expected: {expected_hooks}\n  actual:   {actual_hooks}"));
            } else {
                for (e, a) in expected_hooks.as_array().into_iter().flatten().zip(actual_hooks.as_array().into_iter().flatten()) {
                    if let Some(message) = e["lod_hook"].as_str().filter(|m| *m != "ok") {
                        let inner = message.split_once(": ").map_or(message, |(_, rest)| rest);
                        if !a["lod_hook"].as_str().is_some_and(|actual| actual.contains(inner)) {
                            problems.push(format!("lod_hook result\n  expected: {message}\n  actual:   {}", a["lod_hook"]));
                        }
                    } else {
                        diff("hook result", e, a, &mut problems);
                    }
                }
            }
        }
    }
    if let Some(entry) = golden["calls"].as_array().unwrap().iter().find(|c| c["call"] == "_deploy_post_steps") {
        let actual = calls.iter().find(|c| c["call"] == "deploy_post_steps").map(|c| c["detail"].clone());
        let expected = json!({"plugin_names": entry["plugin_names"], "kwargs": entry["kwargs"]});
        diff("deploy_post_steps", &expected, &actual.unwrap_or(Value::Null), &mut problems);
    }
    if let Some(entry) = golden["calls"].as_array().unwrap().iter().find(|c| c["call"] == "_run_merge_stage") {
        let actual = calls.iter().find(|c| c["call"] == "merge_sources").map(|c| c["detail"].clone()).unwrap_or(Value::Null);
        let mut actual = actual;
        let expected = json!({
            "primary": entry["primary_paths"], "work_dir": entry["work_dir"],
            // The goldens' fake got the path whether or not it existed; the real stage drops a missing dir.
            "source_strings_dir": Value::Null, "conversion_workers": entry["conversion_workers"],
        });
        if let Some(dir) = actual["work_dir"].as_str().map(str::to_owned) {
            actual["work_dir"] = json!(rand_dir(&dir));
        }
        let mut expected = expected;
        if let Some(dir) = expected["work_dir"].as_str().map(str::to_owned) {
            expected["work_dir"] = json!(rand_dir(&dir));
        }
        diff("merge_sources", &expected, &actual, &mut problems);
    }
    if let (Some(timing), Some(expected)) = (&timing, golden["timing_events"].as_array()) {
        let actual: Vec<Value> = timing
            .lock()
            .unwrap()
            .events
            .iter()
            .map(|e| json!({"name": e["name"], "parent": e["parent"], "status": e.get("status").cloned().unwrap_or(Value::Null)}))
            .collect();
        let expected: Vec<Value> = expected
            .iter()
            .map(|e| json!({"name": e["name"], "parent": e["parent"], "status": e.get("status").cloned().unwrap_or(Value::Null)}))
            .collect();
        diff("timing events", &json!(expected), &json!(actual), &mut problems);
    }
    let golden_tree: Vec<Value> = golden["tree_after"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| {
            let p = r["path"].as_str().unwrap();
            // The capture patched the land-cache snapshot, so its fixture kept a mesh the real snapshot never copies.
            !(p.ends_with("conversion_timing.json") || p.ends_with("upgrade_manifest.yaml") || p.ends_with("merge_report.json") || p.ends_with("skip.bto"))
        })
        .cloned()
        .collect();
    let golden_paths: Vec<String> = golden_tree.iter().map(|r| r["path"].as_str().unwrap().to_owned()).collect();
    let actual_tree: Vec<Value> = tree_rows(&root, &golden_paths)
        .into_iter()
        .filter(|r| {
            let p = r["path"].as_str().unwrap();
            // The goldens never include the merged-ids file.
            !(p.ends_with("conversion_timing.json") || p.ends_with("upgrade_manifest.yaml") || p.ends_with("merge_report.json") || p.ends_with("merged_ids.next.tsv"))
        })
        .collect();
    diff("tree", &Value::Array(strip_sizes(&golden_tree)), &Value::Array(strip_sizes(&actual_tree)), &mut problems);
    problems
}

fn strip_sizes(rows: &[Value]) -> Vec<Value> {
    rows.iter().map(|r| r["path"].clone()).collect()
}

fn rand_dir(dir: &str) -> String {
    // `<ROOT>/mods/bacup-pack-preflight-<RAND>/merge`: the random suffix differs per run.
    let temp = std::env::temp_dir().to_string_lossy().replace('\\', "/");
    let dir = &dir.replace(temp.trim_end_matches('/'), "<SYSTEM_TEMP>");
    match dir.find("bacup-pack-preflight-") {
        Some(at) => format!("{}bacup-pack-preflight-<RAND>{}", &dir[..at], dir[at..].find('/').map_or("", |slash| &dir[at + slash..])),
        None => dir.to_owned(),
    }
}

fn normalize_hooks(hooks: &Value, norm: &Norm) -> Value {
    norm.value(hooks)
}

fn diff_request(expected: &Value, actual: &Value, problems: &mut Vec<String>) {
    let mut expected = expected.clone();
    let mut actual = actual.clone();
    for value in [&mut expected, &mut actual] {
        if let Some(plugins) = value["source_plugins"].as_array_mut() {
            for plugin in plugins {
                if let Some(text) = plugin.as_str().map(rand_dir) {
                    *plugin = json!(text);
                }
            }
        }
    }
    let (Some(e), Some(a)) = (expected.as_object(), actual.as_object()) else { return };
    for (key, expected_value) in e {
        if key == "options" {
            let (Some(eo), Some(ao)) = (expected_value.as_object(), a["options"].as_object()) else { continue };
            for (okey, ov) in eo {
                if ao.get(okey) != Some(ov) {
                    problems.push(format!("request.options.{okey}\n  expected: {ov}\n  actual:   {}", ao.get(okey).unwrap_or(&Value::Null)));
                }
            }
            for okey in ao.keys().filter(|k| !eo.contains_key(*k)) {
                problems.push(format!("request.options.{okey}: not in the golden"));
            }
        } else if a.get(key) != Some(expected_value) {
            problems.push(format!("request.{key}\n  expected: {expected_value}\n  actual:   {}", a.get(key).unwrap_or(&Value::Null)));
        }
    }
}

#[test]
fn full_goldens() {
    let Some(dir) = golden_dir() else {
        eprintln!("MK_PARITY_DIR unset: skipping full goldens");
        return;
    };
    let cases_dir = dir.join("cases/full");
    let mut names: Vec<String> = std::fs::read_dir(&cases_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().trim_end_matches(".json").to_owned())
        .collect();
    names.sort();
    assert_eq!(names.len(), 88, "expected the 88 full cases");

    let (mut matched, mut skipped, mut failed) = (0, Vec::new(), Vec::new());
    for name in &names {
        let golden = retired_convert::stripped(serde_json::from_slice(&std::fs::read(cases_dir.join(format!("{name}.json"))).unwrap()).unwrap());
        if let Some(reason) = skip_reason(name) {
            skipped.push(format!("{name}: {reason}"));
            continue;
        }
        let problems = run_case(name, &golden);
        if problems.is_empty() {
            matched += 1;
        } else {
            failed.push(format!("== {name}\n{}", problems.join("\n")));
        }
    }
    eprintln!("full cases: {matched} match, {} skipped, {} differ", skipped.len(), failed.len());
    for line in &skipped {
        eprintln!("skipped {line}");
    }
    assert!(failed.is_empty(), "{} full case(s) differ:\n{}", failed.len(), failed.join("\n"));
}

/// Captures `log` records (target, message) per thread.
struct ThreadLog;

thread_local! {
    static LOG_LINES: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl log::Log for ThreadLog {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        LOG_LINES.with(|lines| lines.borrow_mut().push((record.target().to_owned(), record.args().to_string())));
    }
    fn flush(&self) {}
}

// A failed unified run still writes the reports. A report-write failure must not replace the run error;
// it is logged on the `regen` logger.
#[test]
fn records_and_land_runs_terrain_without_asset_phases_and_drops_stale_previs_files() {
    let temp = temp_root();
    let root = temp.path().to_path_buf();
    let pair = get_pair_by_id("fo76:fo4").unwrap();
    let paths = RegenPaths::new(
        root.join("extracted"),
        root.join("src/Data"),
        root.join("fo4/Data"),
        root.join("fo4/ck.ini"),
        root.join("fo4/custom.ini"),
        root.join("fo4/game.ini"),
        root.join("mods/SeventySix"),
    );
    write_file(&paths.source_data_dir, "SeventySix.esm", b"TES4-source");
    std::fs::create_dir_all(&paths.source_extracted_dir).unwrap();
    install_fo4_dlc(&paths.target_data_dir);
    let out = &paths.output_root;
    let stale = [
        write_file(out, "SeventySix - Geometry.csg", b"csg"),
        write_file(out, "SeventySix.cdx", b"cdx"),
        write_file(out, "data/SeventySix - Exterior.cdx", b"cdx"),
    ];
    let kept = write_file(out, "data/Vis/SeventySix.esm/0000.uvd", b"uvd");

    let backend = Backend {
        root: root.clone(),
        output_root: out.clone(),
        output_plugin: pair.output_plugin_name().to_owned(),
        script: Script::default(),
        calls: Mutex::default(),
        request_dump: Mutex::default(),
        options_dump: Mutex::default(),
    };
    let options = RegenOptions { records_and_land: true, workers: Some(1), ..RegenOptions::default() };
    let args = FullRegenArgs {
        pair: Some(pair),
        phases: PhaseSelection::default(),
        lod_settings: None,
        lod_worldspaces: None,
        timing: None,
        build_option_overrides: BuildOptionOverrides::default(),
        terrain_graft_esm: None,
    };
    let rec = Rec::default();
    let result = run_full_regen(&paths, options, args, &rec, &backend).unwrap();
    assert_eq!(result.exit_code, 0, "{:?}", result.failures);

    let request = backend.request_dump.lock().unwrap().clone().unwrap();
    let opts = &request["options"];
    assert_eq!(opts["convert_terrain"], true);
    assert_eq!(opts["reuse_terrain_navmesh"], false);
    for off in [
        "convert_nifs", "convert_textures", "convert_materials", "convert_havok", "synthesize_drivers", "convert_animations",
        "copy_sounds", "convert_npc_faces", "generate_anim_text_data", "synthesize_object_lod", "build_precombines",
        "generate_previs", "carry_interior_previs",
    ] {
        assert_eq!(opts[off], false, "{off}");
    }
    let unified = backend.options_dump.lock().unwrap().clone().unwrap();
    assert_eq!(unified["enable_ba2"], false);
    assert_eq!(unified["hooks_present"]["lod_hook"], false);

    for path in &stale {
        assert!(!path.exists(), "{} kept", path.display());
    }
    assert!(kept.is_file() && out.join("SeventySix.esm").is_file());
    assert!(!out.join(".regen_land_cache.esm").exists(), "no land cache from a run without terrain assets");
    let notices = rec
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e["level"] == "WARN" && e["message"].as_str().is_some_and(|m| m.contains("previous full run")))
        .count();
    assert_eq!(notices, 2, "the notice is logged at start and end");
}

fn records_only_run(pair_id: &str, previous: bool) -> (Value, Vec<Value>) {
    let temp = temp_root();
    let root = temp.path().to_path_buf();
    let pair = get_pair_by_id(pair_id).unwrap();
    let paths = RegenPaths::new(
        root.join("extracted"),
        root.join("src/Data"),
        root.join("fo4/Data"),
        root.join("fo4/ck.ini"),
        root.join("fo4/custom.ini"),
        root.join("fo4/game.ini"),
        root.join("mods/Output"),
    );
    for plugin in pair.source_plugins {
        write_file(&paths.source_data_dir, plugin, b"TES4-source");
    }
    std::fs::create_dir_all(&paths.source_extracted_dir).unwrap();
    install_fo4_dlc(&paths.target_data_dir);
    if previous {
        write_file(&paths.output_root, pair.output_plugin_name(), b"TES4-previous");
    }
    let backend = Backend {
        root: root.clone(),
        output_root: paths.output_root.clone(),
        output_plugin: pair.output_plugin_name().to_owned(),
        script: Script::default(),
        calls: Mutex::default(),
        request_dump: Mutex::default(),
        options_dump: Mutex::default(),
    };
    let options = RegenOptions { records_only: true, workers: Some(1), ..RegenOptions::default() };
    let args = FullRegenArgs {
        pair: Some(pair),
        phases: PhaseSelection::default(),
        lod_settings: None,
        lod_worldspaces: None,
        timing: None,
        build_option_overrides: BuildOptionOverrides::default(),
        terrain_graft_esm: None,
    };
    let rec = Rec::default();
    let result = run_full_regen(&paths, options, args, &rec, &backend).unwrap();
    assert_eq!(result.exit_code, 0, "{:?}", result.failures);
    let request = backend.request_dump.lock().unwrap().clone().unwrap();
    assert_eq!(backend.options_dump.lock().unwrap().clone().unwrap()["hooks_present"]["lod_hook"], false);
    let events = rec.events.lock().unwrap().clone();
    (request, events)
}

#[test]
fn a_missing_official_dlc_refuses_the_run_before_any_work() {
    let temp = temp_root();
    let root = temp.path().to_path_buf();
    let pair = get_pair_by_id("fnv:fo4").unwrap();
    let paths = RegenPaths::new(
        root.join("extracted"),
        root.join("src/Data"),
        root.join("fo4/Data"),
        root.join("fo4/ck.ini"),
        root.join("fo4/custom.ini"),
        root.join("fo4/game.ini"),
        root.join("mods/Output"),
    );
    install_fo4_dlc(&paths.target_data_dir);
    std::fs::remove_file(paths.target_data_dir.join("DLCCoast - Main.ba2")).unwrap();
    let backend = Backend {
        root: root.clone(),
        output_root: paths.output_root.clone(),
        output_plugin: pair.output_plugin_name().to_owned(),
        script: Script::default(),
        calls: Mutex::default(),
        request_dump: Mutex::default(),
        options_dump: Mutex::default(),
    };
    let args = FullRegenArgs {
        pair: Some(pair),
        phases: PhaseSelection::default(),
        lod_settings: None,
        lod_worldspaces: None,
        timing: None,
        build_option_overrides: BuildOptionOverrides::default(),
        terrain_graft_esm: None,
    };
    let error = run_full_regen(&paths, RegenOptions::default(), args, &Rec::default(), &backend).unwrap_err().to_string();
    assert!(error.contains("DLCCoast - Main.ba2"), "{error}");
    assert!(backend.calls.lock().unwrap().is_empty(), "no backend work before the DLC check");
    assert!(!paths.output_root.exists(), "nothing written");
}

/// The game's exe beside its Data folder decodes a Starfield mod's sounds and voices.
#[test]
fn a_starfield_mod_run_reads_the_games_data_folder() {
    let temp = temp_root();
    let root = temp.path().to_path_buf();
    let own = root.join("Own Mod");
    write_file(&own, "textures/a.dds", b"dds");
    let mut paths = RegenPaths::new(
        root.join("extracted"),
        root.join("src/Data"),
        root.join("fo4/Data"),
        root.join("fo4/ck.ini"),
        root.join("fo4/custom.ini"),
        root.join("fo4/game.ini"),
        root.join("mods/Own_Mod_FO4"),
    );
    std::fs::create_dir_all(&paths.source_extracted_dir).unwrap();
    install_fo4_dlc(&paths.target_data_dir);
    let user_mod = UserModPaths { plugin: own, base_plugin: None, base_masters: Vec::new(), assets_only: true, regen_master_lod: false, maps_dir: None };
    let backend = Backend {
        root: root.clone(),
        output_root: paths.output_root.clone(),
        output_plugin: user_mod.plugin_name(),
        script: Script::default(),
        calls: Mutex::default(),
        request_dump: Mutex::default(),
        options_dump: Mutex::default(),
    };
    paths.user_mod = Some(user_mod);
    let args = FullRegenArgs {
        pair: Some(get_pair_by_id("starfield:fo4").unwrap()),
        phases: PhaseSelection::default(),
        lod_settings: None,
        lod_worldspaces: None,
        timing: None,
        build_option_overrides: BuildOptionOverrides::default(),
        terrain_graft_esm: None,
    };
    run_full_regen(&paths, RegenOptions { records_only: true, workers: Some(1), ..RegenOptions::default() }, args, &Rec::default(), &backend).unwrap();
    let calls = backend.calls.lock().unwrap();
    let request = &calls.iter().find(|call| call["call"] == "run_unified").unwrap()["detail"];
    assert_eq!(request["source_archive_dirs"], json!(path_list(&[paths.source_data_dir.clone()])));
}

fn warned(events: &[Value], text: &str) -> bool {
    events.iter().any(|e| e["level"] == "WARN" && e["message"].as_str().is_some_and(|m| m.contains(text)))
}

#[test]
fn records_only_picks_the_terrain_source_per_pair_and_reuses_stamps_from_the_workspace_plugin() {
    let (request, _) = records_only_run("fo76:fo4", true);
    let opts = &request["options"];
    assert_eq!(opts["convert_terrain"], true);
    assert_eq!(opts["reuse_terrain_navmesh"], true);
    assert_eq!(opts["precombine_reuse_only"], true);
    assert!(opts["reuse_precombines_from"].as_str().unwrap().ends_with(".upgrade_previous.esm"));
    assert_eq!(opts["terrain_graft_esm"], opts["reuse_precombines_from"]);

    // fnv:fo4 and fo3:fo4 take this branch too (see records_only_terrain's test); they need a scripted merge.
    let (request, _) = records_only_run("skyrimse:fo4", true);
    let opts = &request["options"];
    assert_eq!(opts["convert_terrain"], true);
    assert_eq!(opts["reuse_terrain_navmesh"], false, "the native graft is FO76-only");
    assert!(opts["terrain_graft_esm"].is_null());
    assert_eq!(opts["precombine_reuse_only"], true);
    assert!(opts["reuse_precombines_from"].as_str().unwrap().ends_with(".upgrade_previous.esm"));

    let (request, events) = records_only_run("skyrimse:fo4", false);
    let opts = &request["options"];
    assert_eq!(opts["precombine_reuse_only"], true);
    assert!(opts["reuse_precombines_from"].is_null());
    assert!(warned(&events, "nothing to reuse"), "{events:?}");
}

#[test]
fn unified_failure_logs_report_write_error_and_keeps_run_error() {
    let Some(dir) = golden_dir() else {
        eprintln!("MK_PARITY_DIR unset: skipping");
        return;
    };
    static LOGGER: ThreadLog = ThreadLog;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    let name = "unified_failure_writes_reports_and_raises";
    let golden =
        retired_convert::stripped(serde_json::from_slice(&std::fs::read(dir.join(format!("cases/full/{name}.json"))).unwrap()).unwrap());
    let problems = run_case_with(name, &golden, |script| script.reports_raise = true);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    let lines = LOG_LINES.with(|lines| lines.borrow().clone());
    assert!(
        lines.contains(&("regen".to_owned(), "Failed to write conversion reports: reports disk full".to_owned())),
        "{lines:?}"
    );
}
