//! The conversion itself is `conversion_native::script_conversion`; this module only prepares its inputs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use conversion_native::api::run::{self as native_run, CreateRunParams, RunTarget};
use conversion_native::phase::DispatchParams;
use conversion_native::game::Game;
use conversion_native::{script_conversion, script_headers, script_patches};
use serde_json::{Value, json};

use crate::api::LogLevel;
use crate::catalogs::companions::{companion_mod, companion_pex_root};
use crate::model::models::PluginPortRequest;
use crate::unified::context::UnifiedCtx;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::record::setup::native_run_config;
use crate::unified::run_handle::RecordRun;
use crate::unified::timing::record_timing;

const DRAIN_PERIOD: Duration = Duration::from_millis(16);

pub fn resources_root() -> PathBuf {
    crate::regen::RegenResources::active().expect("bacup_driver resources are installed").bacup_resources.clone()
}

pub fn script_key(script_name: &str) -> String {
    script_patches::key(script_name)
}

pub fn script_relative_path(script_name: &str, suffix: &str) -> PathBuf {
    script_conversion::relative_path(script_name, suffix)
}

pub fn script_patch_source(patch_dir: &Path, script_name: &str) -> UnifiedResult<Option<String>> {
    script_patches::patch_source(&patch_dir.to_string_lossy(), script_name).map_err(|error| UnifiedError::Native(error.to_string()))
}

/// Pair-scoped addition sources as `(key, (script name, source path))`, in the order the conversion lists them.
pub fn script_addition_sources(
    addition_dir: &Path,
    source_game: &str,
    target_game: &str,
) -> Vec<(String, (String, PathBuf))> {
    script_patches::addition_sources(&addition_dir.to_string_lossy(), source_game, target_game)
        .into_iter()
        .map(|(key, name, path)| (key, (name, PathBuf::from(path))))
        .collect()
}

pub fn requires_script_addition(script_name: &str, source_game: &str, target_game: &str) -> bool {
    script_patches::requires_addition(script_name, source_game, target_game)
}

pub fn install_script_addition(mod_path: &Path, script_name: &str, source_path: &Path) -> UnifiedResult<PathBuf> {
    script_patches::install_addition_source(
        &mod_path.to_string_lossy(),
        script_name,
        &source_path.to_string_lossy(),
    )
    .map(PathBuf::from)
    .map_err(|error| UnifiedError::Invalid(error.to_string()))
}

pub fn augment_fo76_to_fo4_script_skeleton(script_name: &str, skeleton: &str) -> UnifiedResult<String> {
    script_patches::augment(script_name, skeleton).map_err(|error| UnifiedError::Invalid(error.to_string()))
}

pub fn merge_script_method_patches(skeleton: &str, patch: &str) -> UnifiedResult<String> {
    script_patches::merge(skeleton, patch).map_err(|error| UnifiedError::Invalid(error.to_string()))
}

/// `(kind, name)` of each top-level (default state) member of a patch, in source order.
pub fn iter_top_level_papyrus_members(patch: &str) -> UnifiedResult<Vec<(String, String)>> {
    let parsed = script_patches::Patch::parse(patch).map_err(|error| UnifiedError::Invalid(error.to_string()))?;
    Ok(parsed
        .members
        .into_iter()
        .filter(|(state, ..)| state.is_empty())
        .map(|(_, kind, name, _)| (kind, name))
        .collect())
}

pub fn state_rename_directives(patch: &str) -> UnifiedResult<Vec<(String, String)>> {
    script_patches::Patch::parse(patch)
        .map(|parsed| parsed.renames)
        .map_err(|error| UnifiedError::Invalid(error.to_string()))
}

pub fn native_papyrus_diagnostics_message(diagnostics: &[Value]) -> String {
    let messages: Vec<String> = diagnostics
        .iter()
        .map(|diagnostic| match diagnostic {
            Value::Object(map) => {
                let message = map.get("message").map_or_else(|| diagnostic.to_string(), value_text);
                match (map.get("line").filter(|v| !v.is_null()), map.get("col").filter(|v| !v.is_null())) {
                    (Some(line), Some(col)) => format!("{}:{}: {message}", value_text(line), value_text(col)),
                    _ => message,
                }
            }
            other => value_text(other),
        })
        .collect();
    if messages.is_empty() {
        "native compiler returned no output".into()
    } else {
        messages.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
    }
}

fn value_text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

/// Removes a script's generated `.psc` and `.pex`; returns one `path: error` row per failed removal.
pub fn remove_generated_script_outputs(mod_path: &Path, script_name: &str) -> Vec<String> {
    [
        (mod_path.join("Scripts").join("Source").join("User"), "psc"),
        (mod_path.join("data").join("Scripts"), "pex"),
    ]
    .into_iter()
    .filter_map(|(root, suffix)| {
        let path = root.join(script_relative_path(script_name, suffix));
        if !source_vfs::is_file(&path) {
            return None;
        }
        std::fs::remove_file(&path).err().map(|err| format!("{}: {err}", path.display()))
    })
    .collect()
}

fn log_level(level: &str) -> LogLevel {
    match level {
        "WARN" | "WARNING" => LogLevel::Warn,
        "ERROR" => LogLevel::Error,
        "DEBUG" => LogLevel::Debug,
        _ => LogLevel::Info,
    }
}

/// Converted scripts are typed against the pair's companion mod; the player may not have it installed yet.
fn companion_type_headers(request: &PluginPortRequest, runner: &Runner) -> Vec<PathBuf> {
    let Some(companion) = companion_mod(request.source_game.as_str(), request.target_game.as_str()) else {
        return Vec::new();
    };
    let start = std::env::current_exe().unwrap_or_default();
    let Some(pex_root) = companion_pex_root(&start, companion) else {
        runner.emit_log(
            LogLevel::Warn,
            &format!(
                "[Scripts] {companion} scripts are missing from this BACUP build; \
                 scripts typed against its classes will not compile"
            ),
        );
        return Vec::new();
    };
    let out_root = request.output_root.join("Scripts").join("CompanionHeaders").join(companion);
    match script_headers::ensure_headers(&pex_root, &out_root) {
        Ok(logs) => logs.iter().for_each(|(level, message)| runner.emit_log(log_level(level), message)),
        Err(err) => runner.emit_log(LogLevel::Warn, &format!("[Scripts] could not build companion headers: {err}")),
    }
    vec![out_root]
}

/// Converted FO76 and Starfield scripts call Fusion:FO76 / Fusion:Starfield (FusionPapyrus); its source is a compile import root.
fn fusion_fo76_import_root(ctx: &UnifiedCtx, runner: &Runner) -> Vec<PathBuf> {
    let root = script_conversion::fusion_papyrus_import_root(&std::env::current_exe().unwrap_or_default())
        .or_else(|| script_conversion::fusion_papyrus_import_root(&ctx.mod_path));
    if root.is_none() {
        runner.emit_log(
            LogLevel::Warn,
            "[Scripts] FusionPapyrus scripts are missing from this BACUP build; scripts calling Fusion:FO76 or Fusion:Starfield will not compile",
        );
    }
    root.into_iter().collect()
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn paths_text(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|path| path_text(path)).collect()
}

/// The `convert_scripts` phase body on an existing run. The caller owns phase events and event draining.
pub fn run_convert_scripts_phase_on(
    ctx: &UnifiedCtx,
    runner: &Runner,
    request: &PluginPortRequest,
    run: &RecordRun,
) -> UnifiedResult<()> {
    if !script_conversion::converts_scripts(request.source_game, request.target_game) {
        return Err(UnifiedError::Invalid(script_conversion::SCRIPT_PAIRS.into()));
    }
    let diagnostics = request.diagnostics_root.clone().unwrap_or_else(|| ctx.mod_path.clone());
    let source_dir = request.source_data_dir.clone().unwrap_or_default();
    let bundled = papyrus_core::corpus::bundled_corpus_root(request.target_game.as_str()).ok().flatten();
    let fo4_library_roots = match request.target_game {
        Game::Fo4 => [companion_type_headers(request, runner), fusion_fo76_import_root(ctx, runner)].concat(),
        _ => Vec::new(),
    };
    let compiler = serde_json::to_value(request.options.papyrus_compiler).unwrap_or_else(|_| json!("native"));
    let params = json!({
        "resources_root": path_text(&resources_root()),
        "source_data_dir": path_text(&source_dir),
        "additional_source_asset_roots": paths_text(&request.additional_source_asset_roots),
        "diagnostics_root": path_text(&diagnostics),
        "output_root": path_text(&request.output_root),
        "bundled_corpus_root": bundled.as_deref().map(path_text),
        "extra_import_roots": paths_text(&fo4_library_roots),
        "workers": request.options.conversion_workers,
        "compiler": compiler,
    });
    let dispatch = DispatchParams {
        mod_path: ctx.mod_path.clone(),
        source_extracted_dir: source_dir,
        target_extracted_dir: request.target_extracted_dir.clone(),
        target_data_dir: request.target_data_dir.clone(),
        params,
    };

    let started = Instant::now();
    let done = AtomicBool::new(false);
    let outcome = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Acquire) {
                let _ = run.drain_events(runner);
                std::thread::sleep(DRAIN_PERIOD);
            }
        });
        let outcome = native_run::run_phase(run.owned(), conversion_native::phase::PhaseId::ConvertScripts, dispatch);
        done.store(true, Ordering::Release);
        outcome
    });
    let _ = run.drain_events(runner);
    let report = outcome.map_err(|err| UnifiedError::Native(err.to_string()))?;
    ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).scripts_flagged += u64::from(report.warnings);

    let timing_path = diagnostics.join("script_port_timing.json");
    let timing: Value = serde_json::from_str(&source_vfs::read_to_string(&timing_path)?)
        .map_err(|err| UnifiedError::Invalid(format!("{}: {err}", timing_path.display())))?;
    let phase_offset = started
        .saturating_duration_since(ctx.timing.lock().unwrap_or_else(|e| e.into_inner()).started_at)
        .as_secs_f64();
    for event in timing["events"].as_array().into_iter().flatten() {
        let Some(fields) = event.as_object() else { continue };
        let name = fields.get("name").and_then(Value::as_str).unwrap_or_default();
        let elapsed = fields.get("elapsed_seconds").and_then(Value::as_f64).unwrap_or(0.0);
        let rest: Vec<(&str, Value)> = fields
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "name" | "elapsed_seconds"))
            .map(|(key, value)| {
                let value = if key == "offset_seconds" {
                    json!(value.as_f64().unwrap_or(0.0) + phase_offset)
                } else {
                    value.clone()
                };
                (key.as_str(), value)
            })
            .collect();
        record_timing(ctx, name, elapsed, &rest);
    }
    Ok(())
}

/// Scripts-only entry: owns a fresh run (when `ctx` carries none) and drains its events.
pub fn run_convert_scripts_phase(
    ctx: &UnifiedCtx,
    runner: &Runner,
    request: &PluginPortRequest,
) -> UnifiedResult<()> {
    // native_run_config also records the active policies on its ctx; this scratch copy keeps the caller's ctx untouched.
    let mut scratch = UnifiedCtx::new(ctx.conversion.clone(), ctx.source_plugin_path.clone());
    let config = native_run_config(request, &mut scratch)?;
    let plugin_name = if ctx.conversion.output_plugin_name.is_empty() {
        "Output.esm".to_string()
    } else {
        ctx.conversion.output_plugin_name.clone()
    };
    let run = RecordRun::create(CreateRunParams {
        source: request.source_game,
        target: request.target_game,
        source_plugin_path: None,
        target_plugin: RunTarget::New { plugin_name },
        master_plugin_paths: Vec::new(),
        source_strings_dir: None,
        config,
    })?;
    run_convert_scripts_phase_on(ctx, runner, request, &run)
}
