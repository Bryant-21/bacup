//! Skyrim minimal quests and quest-runtime voice assets: record-track steps for `skyrimse:fo4`, called by the
//! `TranslateHooks` impl. [`prepare_skyrim_minimal_quest_actions`] runs after `record_translation_maps`, the other two
//! after `translate_v2`. Each returns `Ok(0)` for any other pair. The native run is reached through
//! [`SkyrimQuestNative`] so tests can fake it.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use conversion_native::api::run as native_run;
use conversion_native::script_conversion::{self, relative_path};
use conversion_native::skyrimse_fo4_runtime::papyrus::SkyrimPscCompilerEvidence;
use conversion_native::skyrimse_fo4_runtime::planner::SkyrimMinimalQuestActionRequest;
use papyrus_core::headers::FLAGS_FILE_NAME;
use serde_json::{Value, json};

use crate::LogLevel;
use crate::api::PapyrusCompiler;
use crate::assets::skyrim_papyrus::{
    DiscoverOptions, SkyrimScriptIntent, discover_skyrim_psc_artifacts, extract_minimal_quest_fragment_actions,
};
use crate::assets::skyrim_runtime_assets::copy_skyrim_quest_runtime_assets as copy_runtime_assets;
use crate::model::models::ConversionContext;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::record::quest_runtime::{
    PscCompileInputs, PscManifestEntry, PscManifestSpec, compile_generated_psc_manifest as compile_generated_psc_manifest_shared,
};
use crate::unified::record::script_compile::ScriptCompiler;
use crate::unified::record::translate::NativeRun;

const WORKFLOW_LABEL: &str = "Skyrim Quest Runtime";
const FAILURE_SUBJECT: &str = "Skyrim minimal quest";
const REPORT_FILENAME: &str = "skyrim_quest_script_compile_manifest.json";

/// The `conversion::api::run::skyrim_*` calls on the record track's native run.
pub trait SkyrimQuestNative {
    fn candidates_json(&self) -> UnifiedResult<String>;
    fn install_actions(&self, class_prefix: &str, requests: Vec<SkyrimMinimalQuestActionRequest>) -> UnifiedResult<()>;
    fn emit_psc_manifest_json(&self, mod_path: &Path) -> UnifiedResult<String>;
    fn reconcile_compiler_evidence(&self, evidence: Vec<SkyrimPscCompilerEvidence>) -> UnifiedResult<u32>;
    fn asset_requirements_json(&self) -> UnifiedResult<String>;
    fn install_asset_manifest_json(&self, manifest_json: &str) -> UnifiedResult<String>;
    fn reconcile_copy_receipt_json(&self, receipt_json: &str) -> UnifiedResult<u32>;
}

fn native<T>(result: Result<T, impl std::fmt::Display>) -> UnifiedResult<T> {
    result.map_err(|e| UnifiedError::Native(e.to_string()))
}

impl SkyrimQuestNative for NativeRun<'_> {
    fn candidates_json(&self) -> UnifiedResult<String> {
        native(native_run::skyrim_minimal_quest_candidates_json(self.owned))
    }

    fn install_actions(&self, class_prefix: &str, requests: Vec<SkyrimMinimalQuestActionRequest>) -> UnifiedResult<()> {
        native(native_run::install_skyrim_minimal_quest_actions(self.owned, class_prefix, requests))
    }

    fn emit_psc_manifest_json(&self, mod_path: &Path) -> UnifiedResult<String> {
        native(native_run::emit_skyrim_minimal_quest_psc_manifest_json(self.owned, mod_path))
    }

    fn reconcile_compiler_evidence(&self, evidence: Vec<SkyrimPscCompilerEvidence>) -> UnifiedResult<u32> {
        native(native_run::reconcile_skyrim_minimal_quest_compiler_evidence(self.owned, evidence))
    }

    fn asset_requirements_json(&self) -> UnifiedResult<String> {
        native(native_run::skyrim_quest_runtime_asset_requirements_json(self.owned))
    }

    fn install_asset_manifest_json(&self, manifest_json: &str) -> UnifiedResult<String> {
        native(native_run::install_skyrim_quest_runtime_asset_manifest_json(self.owned, manifest_json))
    }

    fn reconcile_copy_receipt_json(&self, receipt_json: &str) -> UnifiedResult<u32> {
        native(native_run::reconcile_skyrim_quest_runtime_asset_copy_receipt_json(self.owned, receipt_json))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct QuestCompileOptions<'a> {
    pub convert_scripts: bool,
    pub conversion_workers: usize,
    pub selector: PapyrusCompiler,
    pub target_data_dir: Option<&'a Path>,
}

fn is_skyrim_to_fo4(ctx: &ConversionContext) -> bool {
    ctx.source_game.eq_ignore_ascii_case("skyrimse") && ctx.target_game.eq_ignore_ascii_case("fo4")
}

fn invalid(message: impl Into<String>) -> UnifiedError {
    UnifiedError::Invalid(message.into())
}

fn json_error(what: &str, error: impl std::fmt::Display) -> UnifiedError {
    invalid(format!("{what}: {error}"))
}

fn str_field<'a>(row: &'a Value, key: &str) -> UnifiedResult<&'a str> {
    row.get(key).and_then(Value::as_str).ok_or_else(|| invalid(format!("Skyrim quest row is missing `{key}`")))
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

fn resolve(path: &Path) -> PathBuf {
    fs::canonicalize(path).map(strip_verbatim).unwrap_or_else(|_| path.to_path_buf())
}

fn dedupe(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths.into_iter().filter(|p| seen.insert(p.clone())).collect()
}

pub fn prepare_skyrim_minimal_quest_actions(
    native: &dyn SkyrimQuestNative,
    ctx: &ConversionContext,
    compiler: &ScriptCompiler<'_>,
    runner: &Runner,
) -> UnifiedResult<usize> {
    if !is_skyrim_to_fo4(ctx) {
        return Ok(0);
    }
    let candidates: Vec<Value> = serde_json::from_str(&native.candidates_json()?)
        .map_err(|e| json_error("Skyrim minimal quest candidates", e))?;
    if candidates.is_empty() {
        return Ok(0);
    }
    let import_roots = compiler.papyrus_import_roots()?;
    let Some(universe) = import_roots.first() else {
        return Err(invalid("Skyrim minimal quest conversion requires the Fallout 4 Papyrus type universe"));
    };
    let flags = Some(universe.join(FLAGS_FILE_NAME)).filter(|p| source_vfs::is_file(&p));
    let flags = flags.as_ref().map(|p| p.to_string_lossy().into_owned());
    let intents = candidates
        .iter()
        .map(|row| {
            Ok(SkyrimScriptIntent {
                class_name: str_field(row, "source_script_class")?.to_owned(),
                kind: "quest-fragment".to_owned(),
                required: true,
            })
        })
        .collect::<UnifiedResult<Vec<_>>>()?;
    let production = discover_skyrim_psc_artifacts(
        &intents,
        &DiscoverOptions {
            source_data_dir: ctx.source_data_dir.as_deref(),
            additional_source_asset_roots: &ctx.additional_source_asset_roots,
            source_archives: &[],
            fo4_import_dirs: &import_roots,
            fo4_flags: flags.as_deref(),
            temp_root: None,
        },
    );
    if !production.supported {
        return Err(invalid(format!(
            "Skyrim minimal quest source recovery failed: {}",
            production.unsupported_reason.as_deref().unwrap_or("unsupported source")
        )));
    }
    let sources: HashMap<String, &str> =
        production.artifacts.iter().map(|a| (a.class_name.to_lowercase(), a.source.as_str())).collect();
    let mut requests = Vec::with_capacity(candidates.len());
    for row in &candidates {
        let class = str_field(row, "source_script_class")?;
        let Some(source) = sources.get(&class.to_lowercase()) else {
            return Err(invalid(format!("Skyrim minimal quest source recovery omitted required class {class}")));
        };
        let actions = extract_minimal_quest_fragment_actions(source, str_field(row, "source_fragment_function")?)
            .map_err(invalid)?;
        let actions =
            serde_json::from_value(Value::Array(actions)).map_err(|e| json_error("Skyrim quest actions", e))?;
        requests.push(SkyrimMinimalQuestActionRequest {
            component_id: str_field(row, "component_id")?.to_owned(),
            actions,
        });
    }
    let count = requests.len();
    native.install_actions(&class_prefix(&ctx.mod_path), requests)?;
    runner.emit_log(
        LogLevel::Info,
        &format!("[Skyrim Quest Runtime] admitted action lowering for {count} minimal quest(s)"),
    );
    Ok(count)
}

/// Papyrus class prefix for the generated quest scripts: the mod folder name, sanitised, at most 24 chars.
pub fn class_prefix(mod_path: &Path) -> String {
    let name = mod_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let raw: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    let prefix: String = if raw.is_empty() { "Skyrim".into() } else { raw.chars().take(24).collect() };
    if prefix.starts_with(|c: char| c.is_ascii_digit()) {
        format!("S_{prefix}").chars().take(24).collect()
    } else {
        prefix
    }
}

/// Strict compile of the generated PSCs, then attaches the compiler evidence to the quest VMAD payloads.
pub fn compile_and_attach_skyrim_minimal_quests(
    native: &dyn SkyrimQuestNative,
    ctx: &ConversionContext,
    compiler: &ScriptCompiler<'_>,
    options: QuestCompileOptions<'_>,
    runner: &Runner,
) -> UnifiedResult<usize> {
    if !is_skyrim_to_fo4(ctx) {
        return Ok(0);
    }
    let manifest: Vec<Value> = serde_json::from_str(&native.emit_psc_manifest_json(&ctx.mod_path)?)
        .map_err(|e| json_error("Skyrim PSC manifest", e))?;
    if manifest.is_empty() {
        return Ok(0);
    }
    let output_root = resolve(&ctx.mod_path.join("data").join("Scripts"));
    let mut pex_paths = Vec::with_capacity(manifest.len());
    for row in &manifest {
        let pex = output_root.join(relative_path(str_field(row, "class_name")?, "pex"));
        if pex.components().any(|c| c == Component::ParentDir) || !pex.starts_with(&output_root) {
            return Err(invalid("Skyrim quest PEX path escaped the output root"));
        }
        if source_vfs::is_file(&pex) {
            crate::util::named_fs::remove_file(&pex)?;
        }
        pex_paths.push(pex);
    }

    let compiled = compile_generated_psc_manifest(&manifest, ctx, compiler, options, runner)?;
    let hashes = native_run::hash_files_blake3(
        &pex_paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        None,
    )
    .map_err(|e| UnifiedError::Native(e.to_string()))?;
    if hashes.len() != manifest.len() {
        return Err(UnifiedError::Native("native BLAKE3 returned a different number of PEX digests".into()));
    }
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let compile_run_id = format!("skyrim-quest-{nanos}");
    let mut evidence = Vec::with_capacity(manifest.len());
    for ((row, pex_path), pex_hash) in manifest.iter().zip(pex_paths).zip(hashes) {
        let class_name = str_field(row, "class_name")?;
        if !compiled.get(&class_name.to_lowercase()).copied().unwrap_or(false) {
            return Err(invalid(format!("required Skyrim minimal quest PSC {class_name} was not compiled")));
        }
        evidence.push(SkyrimPscCompilerEvidence {
            manifest_id: str_field(row, "manifest_id")?.to_owned(),
            class_name: class_name.to_owned(),
            relative_source_path: str_field(row, "relative_source_path")?.to_owned(),
            source_blake3: str_field(row, "source_blake3")?.to_owned(),
            relative_pex_path: format!("data/Scripts/{class_name}.pex"),
            pex_artifact_path: pex_path,
            pex_blake3: pex_hash,
            target_game: "fo4".to_owned(),
            compile_run_id: compile_run_id.clone(),
            compiled_success: true,
        });
    }
    let attached = native.reconcile_compiler_evidence(evidence)? as usize;
    if attached != manifest.len() {
        return Err(invalid("Skyrim minimal quest VMAD attachment count does not match the compile manifest"));
    }
    runner.emit_log(
        LogLevel::Info,
        &format!("[Skyrim Quest Runtime] compiled and attached {attached} evidence-gated quest VMAD payload(s)"),
    );
    Ok(attached)
}

/// Ports every Skyrim script (quest, alias, fragment, dialogue, scene and package scripts included) to FO4 Papyrus and
/// compiles it into `data/Scripts`. A script that does not compile is reported, its records keep the binding (FO4 logs
/// the missing script).
pub fn port_skyrim_scripts(
    ctx: &ConversionContext,
    compiler: &ScriptCompiler<'_>,
    options: QuestCompileOptions<'_>,
    run: &NativeRun<'_>,
    runner: &Runner,
) -> UnifiedResult<usize> {
    if !is_skyrim_to_fo4(ctx) || !options.convert_scripts {
        return Ok(0);
    }
    let race_markers = native(native_run::skyrim_race_markers(run.owned))?;
    let roots = dedupe(ctx.source_data_dir.iter().cloned().chain(ctx.additional_source_asset_roots.iter().cloned()));
    let psc_root = ctx.mod_path.join("Scripts").join("Source").join("User");
    let report = crate::assets::skyrim_script_port::write_ported_sources(&roots, &psc_root, &ctx.output_plugin_name, &race_markers)?;
    let results = compiler.compile_decompiled_scripts(&report.ported, options.conversion_workers.max(1), None)?;
    let failed: Vec<_> = results.iter().filter(|(_, r)| r.status != "compiled").collect();
    let compiled = results.len() - failed.len();
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "[{WORKFLOW_LABEL}] ported {} Skyrim script(s): {compiled} compiled, {} failed, {} engine script(s) left to FO4, {} unparsed",
            report.ported.len(),
            failed.len(),
            report.engine,
            report.unparsed.len()
        ),
    );
    for (name, resolution) in failed.iter().take(50) {
        runner.emit_log(LogLevel::Warn, &format!("[{WORKFLOW_LABEL}] {name}: {} {}", resolution.status, resolution.message));
    }
    for (name, reason) in report.unparsed.iter().take(20) {
        runner.emit_log(LogLevel::Warn, &format!("[{WORKFLOW_LABEL}] {name}: {reason}"));
    }
    // Remaining gaps: lost scripts, and calls to Fusion:Skyrim functions that are stubs or shortcuts.
    let library = script_conversion::fusion_papyrus_import_root(&std::env::current_exe().unwrap_or_default())
        .or_else(|| script_conversion::fusion_papyrus_import_root(&ctx.mod_path))
        .and_then(|root| source_vfs::read_to_string(root.join("Fusion/Skyrim.psc")).ok());
    let gaps = library.as_deref().map(crate::assets::skyrim_script_port::fusion_gaps).unwrap_or_default();
    let gap_functions: Vec<(&String, &str, usize, usize)> =
        report.fusion_calls.iter().filter_map(|(function, &(calls, scripts))| Some((function, *gaps.get(function)?, calls, scripts))).collect();
    let calls_to = |kind: &str| gap_functions.iter().filter(|g| g.1 == kind).map(|g| g.2).sum::<usize>();
    let (stub_calls, shortcut_calls) = (calls_to("stub"), calls_to("shortcut"));
    let total = report.unparsed.len() + failed.len() + stub_calls + shortcut_calls;
    let named: Vec<String> = gap_functions.iter().map(|(function, _, calls, scripts)| format!("{function} {calls}/{scripts}")).collect();
    runner.emit_log(
        if total == 0 { LogLevel::Info } else { LogLevel::Warn },
        &format!(
            "[{WORKFLOW_LABEL}] Skyrim script gaps: {total} ({} unparsed, {} not compiled, {stub_calls} call(s) to Fusion:Skyrim stubs, {shortcut_calls} to shortcuts) {}",
            report.unparsed.len(),
            failed.len(),
            named.join(", ")
        ),
    );
    let fusion_gaps: Vec<Value> =
        gap_functions.iter().map(|(function, kind, calls, scripts)| json!({"function": function, "kind": kind, "calls": calls, "scripts": scripts})).collect();
    let diagnostics = ctx.diagnostics_root.clone().unwrap_or_else(|| ctx.mod_path.clone());
    crate::util::named_fs::create_dir_all(&diagnostics)?;
    let rows: Vec<Value> = results.iter().map(|(name, r)| json!({"script": name, "status": r.status, "message": r.message})).collect();
    let unparsed: Vec<Value> = report.unparsed.iter().map(|(name, reason)| json!({"script": name, "reason": reason})).collect();
    crate::util::named_fs::write(
        diagnostics.join("skyrim_script_port.json"),
        serde_json::to_string_pretty(&json!({"compiled": compiled, "engine": report.engine, "results": rows, "unparsed": unparsed, "fusion_gaps": fusion_gaps}))
            .map_err(|e| json_error("Skyrim script port report", e))?,
    )?;
    Ok(compiled)
}

/// Every voice line of the source plugin as an FO4 FUZ under `data/Sound/Voice/<output plugin>`.
pub fn port_skyrim_voices(ctx: &ConversionContext, source_plugin: &Path, runner: &Runner) -> UnifiedResult<usize> {
    if !is_skyrim_to_fo4(ctx) {
        return Ok(0);
    }
    let roots = dedupe(ctx.source_data_dir.iter().cloned().chain(ctx.additional_source_asset_roots.iter().cloned()));
    let source_name = source_plugin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let workers = ctx.conversion_workers.unwrap_or(1);
    let output_data = ctx.mod_path.join("data");
    let report = crate::assets::skyrim_voice::port_voices(&roots, &source_name, &output_data, &ctx.output_plugin_name, workers);
    runner.emit_log(
        LogLevel::Info,
        &format!("[{WORKFLOW_LABEL}] Skyrim voice: {} line(s) with FO4 LIPs, {} copied unchanged, {} failed", report.remapped, report.copied, report.failed.len()),
    );
    for (source, reason) in report.failed.iter().take(20) {
        runner.emit_log(LogLevel::Warn, &format!("[{WORKFLOW_LABEL}] voice {source}: {reason}"));
    }
    Ok(report.remapped + report.copied)
}

/// Strict manifest compile: lowercased class name -> compiled, or an error for any invalid or failed required class.
fn compile_generated_psc_manifest(
    manifest: &[Value],
    ctx: &ConversionContext,
    compiler: &ScriptCompiler<'_>,
    options: QuestCompileOptions<'_>,
    runner: &Runner,
) -> UnifiedResult<HashMap<String, bool>> {
    let entries = manifest
        .iter()
        .map(|row| {
            Ok(PscManifestEntry {
                class_name: str_field(row, "class_name")?.to_owned(),
                relative_source_path: str_field(row, "relative_source_path")?.to_owned(),
                kind: row["kind"].as_str().unwrap_or("unknown").to_owned(),
                required: row["required"].as_bool().unwrap_or(true),
                raw: Some(row.clone()),
            })
        })
        .collect::<UnifiedResult<Vec<_>>>()?;
    let inputs = PscCompileInputs {
        mod_path: &ctx.mod_path,
        diagnostics_root: ctx.diagnostics_root.as_deref(),
        source_game: &ctx.source_game,
        target_game: &ctx.target_game,
        target_data_dir: options.target_data_dir,
        convert_scripts: options.convert_scripts,
        selector: options.selector,
        conversion_workers: options.conversion_workers,
    };
    let spec = PscManifestSpec {
        workflow_label: WORKFLOW_LABEL,
        report_filename: REPORT_FILENAME,
        report_source: "skyrim_minimal_quest_runtime",
        strict: true,
        failure_subject: FAILURE_SUBJECT,
        exact_runtime_tree: false,
    };
    let evidence = compile_generated_psc_manifest_shared(compiler, &inputs, runner, &entries, entries.len(), &spec)?;
    Ok(evidence.into_iter().map(|e| (e.class_name.to_lowercase(), e.compiled_success)).collect())
}

/// First candidate found under any root, case-insensitively.
pub fn find_skyrim_quest_runtime_asset(
    roots: &[PathBuf],
    relative_candidates: &[String],
    label: &str,
) -> UnifiedResult<(PathBuf, String)> {
    for candidate in relative_candidates {
        let parts: Vec<&str> = candidate.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect();
        let relative = parts.join("/");
        for root in roots {
            let path = parts.iter().fold(root.clone(), |acc, part| acc.join(part));
            if source_vfs::is_file(&path) {
                return Ok((path, relative));
            }
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { continue };
            let Ok(entries) = source_vfs::read_dir(parent) else { continue };
            let wanted = name.to_string_lossy().to_lowercase();
            let found = entries
                .into_iter()
                .find(|p| source_vfs::is_file(p) && p.file_name().unwrap_or_default().to_string_lossy().to_lowercase() == wanted);
            if let Some(found) = found {
                return Ok((found, relative));
            }
        }
    }
    Err(invalid(format!("{label} is missing from declared roots: {}", relative_candidates.join(", "))))
}

pub fn skyrim_quest_runtime_evidence(path: &Path, relative_path: &str, provenance: Value) -> UnifiedResult<Value> {
    let resolved = resolve(path);
    let digests = native_run::hash_files_blake3(&[resolved.to_string_lossy().into_owned()], None)
        .map_err(|e| UnifiedError::Native(e.to_string()))?;
    let [digest] = digests.as_slice() else {
        return Err(UnifiedError::Native("native BLAKE3 returned an invalid Skyrim quest asset digest".into()));
    };
    Ok(json!({
        "relative_path": relative_path,
        "exists": true,
        "byte_len": source_vfs::len(path)?,
        "blake3": digest,
        "provenance": provenance,
    }))
}

/// Declared converted roots that exist and do not overlap the output `data` tree (a prior regeneration's staging
/// must never feed itself).
pub fn skyrim_quest_runtime_converted_roots(ctx: &ConversionContext) -> Vec<PathBuf> {
    let output_data = resolve(&ctx.mod_path.join("data"));
    dedupe(
        ctx.skyrim_quest_runtime_converted_asset_roots
            .iter()
            .filter(|root| source_vfs::is_dir(&root))
            .map(|root| resolve(root))
            .filter(|root| !root.starts_with(&output_data) && !output_data.starts_with(root)),
    )
}

/// Evidence-gated copy of voice/LIP/SEQ artifacts into the output `data` tree.
pub fn copy_skyrim_quest_runtime_assets(
    native: &dyn SkyrimQuestNative,
    ctx: &ConversionContext,
    runner: &Runner,
) -> UnifiedResult<usize> {
    if !is_skyrim_to_fo4(ctx) {
        return Ok(0);
    }
    let requirements_manifest: Value = serde_json::from_str(&native.asset_requirements_json()?)
        .map_err(|e| json_error("Skyrim quest runtime asset requirements", e))?;
    let requirements = requirements_manifest["requirements"].as_array().cloned().unwrap_or_default();
    if requirements.is_empty() {
        return Ok(0);
    }

    let source_roots = dedupe(
        ctx.source_data_dir
            .iter()
            .chain(&ctx.additional_source_asset_roots)
            .filter(|root| source_vfs::is_dir(&root))
            .map(|root| resolve(root)),
    );
    let output_data = resolve(&ctx.mod_path.join("data"));
    crate::util::named_fs::create_dir_all(&output_data)?;
    let converted_roots = skyrim_quest_runtime_converted_roots(ctx);
    if source_roots.is_empty() {
        return Err(invalid("Skyrim quest runtime voice assets require declared source asset roots"));
    }
    if converted_roots.is_empty() {
        return Err(invalid("Skyrim quest runtime voice assets require declared converted asset roots"));
    }

    let mut intents = Vec::with_capacity(requirements.len());
    for requirement in &requirements {
        let source_directory = str_field(requirement, "source_voice_directory")?;
        let stems: Vec<&str> = requirement["source_stems"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let candidates = |extension: &str| -> Vec<String> {
            stems.iter().map(|stem| format!("{source_directory}/{stem}.{extension}")).collect()
        };
        let (fuz_path, fuz_relative) =
            find_skyrim_quest_runtime_asset(&source_roots, &candidates("fuz"), "Skyrim quest source FUZ")?;
        let (lip_path, lip_relative) =
            find_skyrim_quest_runtime_asset(&source_roots, &candidates("lip"), "Skyrim quest source LIP")?;
        let source_fuz = skyrim_quest_runtime_evidence(&fuz_path, &fuz_relative, json!({"kind": "loose_file"}))?;
        let source_lip = skyrim_quest_runtime_evidence(&lip_path, &lip_relative, json!({"kind": "loose_file"}))?;

        let target_info = str_field(requirement, "target_info")?;
        let local = target_info.split('@').next().unwrap_or_default();
        let target_local = u64::from_str_radix(local.trim_start_matches("0x").trim_start_matches("0X"), 16)
            .map_err(|e| json_error("Skyrim quest target_info", e))?;
        let response_number = requirement["response_number"]
            .as_i64()
            .ok_or_else(|| invalid("Skyrim quest row is missing `response_number`"))?;
        let target_stem = format!("{target_local:06x}_{response_number:02}");
        let target_directory = str_field(requirement, "target_voice_path")?;
        let (audio_path, audio_relative) = find_skyrim_quest_runtime_asset(
            &converted_roots,
            &[format!("{target_directory}/{target_stem}.xwm"), format!("{target_directory}/{target_stem}.wav")],
            "converted Skyrim quest XWM/WAV",
        )?;
        let (target_lip_path, target_lip_relative) = find_skyrim_quest_runtime_asset(
            &converted_roots,
            &[format!("{target_directory}/{target_stem}.lip")],
            "converted Skyrim quest LIP",
        )?;
        let converted = |source: &Value| {
            json!({"kind": "converted", "source_blake3": source["blake3"], "converter": "declared-converted-artifact-root"})
        };
        let audio = skyrim_quest_runtime_evidence(&audio_path, &audio_relative, converted(&source_fuz))?;
        let target_lip =
            skyrim_quest_runtime_evidence(&target_lip_path, &target_lip_relative, converted(&source_lip))?;
        let format = audio_path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        intents.push(json!({
            "source_info": requirement["source_info"],
            "target_info": requirement["target_info"],
            "source_speaker": requirement["source_speaker"],
            "target_speaker": requirement["target_speaker"],
            "response_number": response_number,
            "transcript": requirement["transcript"],
            "voice_type": requirement["voice_type"],
            "source_fuz": source_fuz,
            "source_lip": source_lip,
            "target_audio": {"format": format, "evidence": audio},
            "target_lip": target_lip,
            "sequence": null,
        }));
    }
    let manifest = json!({"output_plugin": requirements_manifest["output_plugin"], "intents": intents});
    let canonical: Value = serde_json::from_str(&native.install_asset_manifest_json(&manifest.to_string())?)
        .map_err(|e| json_error("Skyrim quest runtime asset manifest", e))?;

    let receipt = copy_runtime_assets(&canonical, &source_roots, &converted_roots, &output_data)
        .map_err(|e| invalid(e.to_string()))?;
    let receipt_json = json!({
        "rows": receipt.rows.iter().map(|row| json!({
            "semantic_role": row.semantic_role,
            "source_path": row.source_path,
            "target_path": row.target_path,
            "source_root": row.source_root,
            "size": row.size,
            "blake3": row.blake3,
            "source_blake3": row.source_blake3,
        })).collect::<Vec<_>>(),
    });
    let reconciled = native.reconcile_copy_receipt_json(&receipt_json.to_string())? as usize;
    if reconciled != receipt.files_copied() {
        return Err(invalid("Skyrim quest runtime asset receipt count changed during native reconciliation"));
    }
    runner.emit_log(
        LogLevel::Info,
        &format!("[Skyrim Quest Runtime] copied and reconciled {reconciled} voice/LIP/SEQ artifact(s)"),
    );
    Ok(reconciled)
}
