//! The inventory logic lives in `conversion::quest_runtime_inventory` and compilation in [`ScriptCompiler`].

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use conversion_native::api::run as native_run;
use conversion_native::fnv_legacy_scripting::FnvLegacyScriptingResult;
use conversion_native::fnv_legacy_scripting::psc_emission::GeneratedPscClass;
use conversion_native::fnv_legacy_scripting::vmad::CompiledScriptEvidence;
use conversion_native::quest_runtime_inventory::QuestRuntimeInventoryOptions;
use conversion_native::phase::LogLevel as ConversionLogLevel;
use conversion_native::script_conversion::{ExeCompile, Resolution, compile_exe_batch, relative_path};
use conversion_native::script_patches;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::api::{LogLevel, PapyrusCompiler};
use crate::assets::py_repr;
use crate::model::models::PluginPortRequest;
use crate::unified::context::UnifiedCtx;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::record::legacy::python_json_dumps_indent2;
use crate::unified::record::script_compile::ScriptCompiler;
use crate::unified::run_handle::RecordRun;
use crate::unified::timing::record_timing;

const PAPYRUS_CLASS_NAME_MAX_LENGTH: usize = 38;
const INVENTORY_PARENT: &str = "Inventory Quest Runtime Routes";

fn invalid(message: impl Into<String>) -> UnifiedError {
    UnifiedError::Invalid(message.into())
}

/// Windows path text with backslashes, as reports and messages show it.
fn py_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) { text.replace('/', "\\") } else { text.into_owned() }
}

/// Writes `\n` as `\r\n` on Windows.
fn write_text(path: &Path, text: &str) -> std::io::Result<()> {
    if cfg!(windows) { fs::write(path, text.replace('\n', "\r\n")) } else { fs::write(path, text) }
}

/// Canonical when the path exists, absolute otherwise.
fn resolve(path: &Path) -> PathBuf {
    let absolute = fs::canonicalize(path).unwrap_or_else(|_| std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()));
    let text = absolute.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => absolute,
    }
}

fn folded(path: &Path) -> String {
    resolve(path).to_string_lossy().to_lowercase()
}

fn dedupe_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    paths.into_iter().filter(|p| seen.insert(p.to_string_lossy().replace('\\', "/").to_lowercase())).collect()
}
pub fn source_script_roots(source_data_dir: Option<&Path>, additional_source_asset_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for root in source_data_dir.into_iter().chain(additional_source_asset_roots.iter().map(PathBuf::as_path)) {
        roots.push(root.join("scripts").join("client"));
        roots.push(root.join("Scripts").join("Client"));
        roots.push(root.join("Scripts"));
        roots.push(root.join("Data").join("Scripts"));
    }
    dedupe_paths(roots)
}
pub fn target_script_roots(target_data_dir: Option<&Path>, target_extracted_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = target_data_dir {
        roots.push(dir.join("Scripts"));
    }
    if let Some(dir) = target_extracted_dir {
        roots.push(dir.join("Scripts"));
        roots.push(dir.join("scripts"));
    }
    dedupe_paths(roots)
}

/// The addition script names in key order; a repeated key keeps its first position.
fn addition_script_names(resources_root: &Path, source_game: &str, target_game: &str) -> Vec<String> {
    let root = resources_root.join("script_additions");
    let mut by_key: IndexMap<String, String> = IndexMap::new();
    for (key, name, _path) in script_patches::addition_sources(&root.to_string_lossy(), source_game, target_game) {
        by_key.insert(key, name);
    }
    by_key.into_values().collect()
}

fn detail_timing(ctx: &UnifiedCtx, name: &str, started: Instant, extra: &[(&str, Value)]) {
    let mut fields: Vec<(&str, Value)> = vec![("scope", json!("detail")), ("parent", json!(INVENTORY_PARENT))];
    fields.extend(extra.iter().cloned());
    record_timing(ctx, name, started.elapsed().as_secs_f64(), &fields);
}

/// Never fails the run: a warning is logged when the inventory cannot complete. `resources_root` is the driver
/// `resources` directory (script patches/additions, support manifest).
pub fn run_quest_runtime_inventory_phase(
    ctx: &UnifiedCtx,
    request: &PluginPortRequest,
    runner: &Runner,
    run: Option<&RecordRun>,
    resources_root: &Path,
) {
    let Some(run) = run else {
        runner.emit_log(LogLevel::Warn, "[Quest Runtime] no target plugin handle; inventory skipped");
        return;
    };

    let input_started = Instant::now();
    let source_roots = source_script_roots(request.source_data_dir.as_deref(), &request.additional_source_asset_roots);
    let mut target_roots = target_script_roots(request.target_data_dir.as_deref(), request.target_extracted_dir.as_deref());
    if request.options.convert_scripts {
        target_roots.insert(0, ctx.mod_path.join("data").join("Scripts"));
        target_roots = dedupe_paths(target_roots);
    } else {
        runner.emit_log(
            LogLevel::Warn,
            "[Quest Runtime] script conversion is disabled; persistent mod-output PEX files are not current-run producer evidence",
        );
    }

    let diagnostics_root = ctx
        .conversion
        .diagnostics_root
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| ctx.mod_path.join("diagnostics"));
    if let Err(err) = fs::create_dir_all(&diagnostics_root) {
        runner.emit_log(LogLevel::Warn, &format!("[Quest Runtime] native inventory could not complete: {err}"));
        return;
    }
    let report_path = diagnostics_root.join("quest_runtime_inventory.json");
    let additions = addition_script_names(resources_root, request.source_game.as_str(), request.target_game.as_str());
    detail_timing(
        ctx,
        "quest_runtime_inventory_input_preparation",
        input_started,
        &[
            ("source_roots", json!(source_roots.len())),
            ("target_roots", json!(target_roots.len())),
            ("additions", json!(additions.len())),
        ],
    );

    let options = QuestRuntimeInventoryOptions {
        source_pex_roots: source_roots,
        target_pex_roots: target_roots,
        patch_source_root: resources_root.join("script_patches"),
        addition_scripts: additions,
        unsupported_manifest: resources_root.join("conversion").join("fo76_fo4_quest_runtime_support.yaml"),
        script_conversion_enabled: request.options.convert_scripts,
    };
    let mut stage = "quest_runtime_inventory_native";
    let mut stage_started = Instant::now();
    let outcome: Result<_, String> = (|| {
        let report = native_run::quest_runtime_inventory(run.owned(), &options).map_err(|e| e.to_string())?;
        detail_timing(ctx, stage, stage_started, &[("status", json!("ok"))]);
        stage = "quest_runtime_inventory_report_write";
        stage_started = Instant::now();
        let report_json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        write_text(&report_path, &format!("{}\n", report_json.trim_end())).map_err(|e| e.to_string())?;
        detail_timing(ctx, stage, stage_started, &[("status", json!("ok")), ("bytes", json!(report_json.len()))]);
        Ok(report)
    })();
    let report = match outcome {
        Ok(report) => report,
        Err(err) => {
            detail_timing(ctx, stage, stage_started, &[("status", json!("failed")), ("error_type", json!("RuntimeError"))]);
            runner.emit_log(LogLevel::Warn, &format!("[Quest Runtime] native inventory could not complete: {err}"));
            return;
        }
    };

    if let Some(error) = &report.inventory_error {
        runner.emit_log(
            LogLevel::Warn,
            &format!("[Quest Runtime] inventory could not complete; report written before continuing: {error}"),
        );
        return;
    }
    let summary_started = Instant::now();
    let summary = &report.summary;
    runner.emit_log(
        if report.coverage_complete { LogLevel::Info } else { LogLevel::Warn },
        &format!(
            "[Quest Runtime] native={} adapted={} unsupported={} unclassified={}; strict enforcement is disabled",
            summary.native, summary.adapted, summary.explicitly_unsupported, summary.unclassified
        ),
    );
    detail_timing(ctx, "quest_runtime_inventory_summary", summary_started, &[("coverage_complete", json!(report.coverage_complete))]);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PscManifestEntry {
    pub class_name: String,
    /// Posix-style path relative to `Scripts/Source/User` (or to the mod root when it starts with `Scripts`).
    pub relative_source_path: String,
    pub kind: String,
    pub required: bool,
    /// The full manifest row when the producer carries more fields than the four above (reported verbatim).
    pub raw: Option<Value>,
}

impl PscManifestEntry {
    fn to_json(&self) -> Value {
        self.raw.clone().unwrap_or_else(|| json!({
            "class_name": self.class_name,
            "relative_source_path": self.relative_source_path,
            "kind": self.kind,
            "required": self.required,
        }))
    }
}

fn class_name_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap())
}

fn script_name_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?im)^\s*ScriptName\s+([A-Za-z_][A-Za-z0-9_]*)\b").unwrap())
}

/// Validates names and relative paths, rejects case-insensitive duplicates.
pub fn generated_psc_manifest(classes: &[GeneratedPscClass]) -> UnifiedResult<Vec<PscManifestEntry>> {
    let mut manifest = Vec::new();
    let mut seen = BTreeSet::new();
    for entry in classes {
        let normalized = entry.class_name.trim();
        let normalized = normalized.strip_suffix(".psc").unwrap_or(normalized);
        if !class_name_pattern().is_match(normalized) {
            return Err(invalid(format!("invalid generated PSC class name: {}", py_repr(&entry.class_name))));
        }
        let unified = entry.relative_source_path.replace('\\', "/");
        let absolute = unified.starts_with('/') || unified.as_bytes().get(1) == Some(&b':');
        let parts: Vec<&str> = unified.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        let is_psc = parts.last().is_some_and(|name| {
            name.rfind('.').is_some_and(|i| i > 0 && i + 1 < name.len() && name[i..].eq_ignore_ascii_case(".psc"))
        });
        if absolute || !is_psc || parts.contains(&"..") {
            return Err(invalid(format!(
                "invalid generated PSC relative source path: {}",
                py_repr(&entry.relative_source_path)
            )));
        }
        if !seen.insert(normalized.to_lowercase()) {
            return Err(invalid(format!("duplicate generated PSC class name: {}", py_repr(&entry.class_name))));
        }
        manifest.push(PscManifestEntry {
            class_name: normalized.to_owned(),
            relative_source_path: parts.join("/"),
            kind: entry.kind.clone(),
            required: entry.required,
            raw: None,
        });
    }
    Ok(manifest)
}

/// Class name -> message. Later findings overwrite earlier ones.
pub fn generated_psc_validation_errors(
    manifest: &[PscManifestEntry],
    psc_paths: &HashMap<String, PathBuf>,
    current_run_root: Option<&Path>,
) -> IndexMap<String, String> {
    let mut errors: IndexMap<String, String> = IndexMap::new();
    let mut classes_by_key: HashMap<String, String> = HashMap::new();
    let mut stems_by_key: HashMap<String, String> = HashMap::new();
    let mut paths_by_key: HashMap<String, String> = HashMap::new();
    // One canonicalize per source (a file open on Windows): 13-16k generated scripts per FNV/FO3 run.
    let resolved_root = current_run_root.map(resolve);

    for entry in manifest {
        let class_name = entry.class_name.as_str();
        match classes_by_key.get(&class_name.to_lowercase()) {
            Some(previous) => {
                let message = format!("case-insensitive duplicate generated PSC class name: {previous}, {class_name}");
                errors.insert(previous.clone(), message.clone());
                errors.insert(class_name.to_owned(), message);
            }
            None => {
                classes_by_key.insert(class_name.to_lowercase(), class_name.to_owned());
            }
        }
        if class_name.chars().count() > PAPYRUS_CLASS_NAME_MAX_LENGTH {
            errors.insert(
                class_name.to_owned(),
                format!("Papyrus class name exceeds {PAPYRUS_CLASS_NAME_MAX_LENGTH} characters: {class_name}"),
            );
        }

        let Some(psc_path) = psc_paths.get(class_name) else {
            errors.insert(class_name.to_owned(), "missing generated PSC source path".to_owned());
            continue;
        };
        let resolved = resolve(psc_path);
        let path_key = resolved.to_string_lossy().to_lowercase();
        match paths_by_key.get(&path_key) {
            Some(previous) => {
                let message = format!("case-insensitive duplicate generated PSC source path: {}", py_path(psc_path));
                errors.insert(previous.clone(), message.clone());
                errors.insert(class_name.to_owned(), message);
            }
            None => {
                paths_by_key.insert(path_key, class_name.to_owned());
            }
        }
        if let Some(root) = &resolved_root
            && !resolved.starts_with(root)
        {
            errors.insert(class_name.to_owned(), format!("generated PSC source is outside current run: {}", py_path(psc_path)));
            continue;
        }
        let stem = psc_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        match stems_by_key.get(&stem.to_lowercase()) {
            Some(previous) => {
                let previous_stem = psc_paths
                    .get(previous)
                    .and_then(|p| p.file_stem())
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let message = format!("case-insensitive duplicate generated PSC filename stem: {previous_stem}, {stem}");
                errors.insert(previous.clone(), message.clone());
                errors.insert(class_name.to_owned(), message);
            }
            None => {
                stems_by_key.insert(stem.to_lowercase(), class_name.to_owned());
            }
        }
        if stem.chars().count() > PAPYRUS_CLASS_NAME_MAX_LENGTH {
            errors.insert(
                class_name.to_owned(),
                format!("Papyrus PSC filename stem exceeds {PAPYRUS_CLASS_NAME_MAX_LENGTH} characters: {stem}"),
            );
        }
        if !source_vfs::is_file(&psc_path) {
            errors.insert(class_name.to_owned(), format!("missing current-run source {}", py_path(psc_path)));
            continue;
        }
        let source = match source_vfs::read(psc_path) {
            Ok(bytes) => {
                let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
                String::from_utf8_lossy(bytes).into_owned()
            }
            Err(err) => {
                errors.insert(class_name.to_owned(), format!("could not read current-run source {}: {err}", py_path(psc_path)));
                continue;
            }
        };
        match script_name_pattern().captures(&source) {
            None => {
                errors.insert(
                    class_name.to_owned(),
                    format!("current-run source has no ScriptName declaration: {}", py_path(psc_path)),
                );
            }
            Some(found) if &found[1] != class_name => {
                errors.insert(
                    class_name.to_owned(),
                    format!(
                        "ScriptName {} does not match manifest class_name {}",
                        py_repr(&found[1]),
                        py_repr(class_name)
                    ),
                );
            }
            Some(_) => {}
        }
    }
    errors
}

pub struct PscManifestSpec<'a> {
    pub workflow_label: &'a str,
    pub report_filename: &'a str,
    pub report_source: &'a str,
    pub strict: bool,
    pub failure_subject: &'a str,
    pub exact_runtime_tree: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PscCompileInputs<'a> {
    pub mod_path: &'a Path,
    pub diagnostics_root: Option<&'a Path>,
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub target_data_dir: Option<&'a Path>,
    pub convert_scripts: bool,
    pub selector: PapyrusCompiler,
    pub conversion_workers: usize,
}

fn resolution(name: &str, status: &str, pex_path: Option<PathBuf>, message: impl Into<String>) -> Resolution {
    Resolution { script_name: name.to_owned(), status: status.to_owned(), pex_path, message: message.into() }
}

fn files_with_extension(root: &Path, extension: &str) -> BTreeSet<String> {
    if !source_vfs::is_dir(&root) {
        return BTreeSet::new();
    }
    WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case(extension)))
        .map(|e| folded(e.path()))
        .collect()
}

fn first_ten(items: impl IntoIterator<Item = String>) -> String {
    items.into_iter().take(10).collect::<Vec<_>>().join(", ")
}

fn fail_strict(runner: &Runner, strict: bool, message: String) -> UnifiedResult<()> {
    runner.emit_log(if strict { LogLevel::Error } else { LogLevel::Warn }, &message);
    if strict { Err(invalid(message)) } else { Ok(()) }
}

/// Also writes the JSON report; returns the evidence the native VMAD reconcile consumes.
pub fn compile_generated_psc_manifest(
    compiler: &ScriptCompiler<'_>,
    inputs: &PscCompileInputs<'_>,
    runner: &Runner,
    manifest: &[PscManifestEntry],
    psc_files_written: usize,
    spec: &PscManifestSpec<'_>,
) -> UnifiedResult<Vec<CompiledScriptEvidence>> {
    let label = spec.workflow_label;
    let mod_path = inputs.mod_path;
    let report_root = inputs
        .diagnostics_root
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| mod_path.to_path_buf(), Path::to_path_buf);
    crate::util::named_fs::create_dir_all(&report_root)?;
    let report_path = report_root.join(spec.report_filename);
    let psc_root = mod_path.join("Scripts").join("Source").join("User");
    let mut resolutions: IndexMap<String, Resolution> = IndexMap::new();
    let entries_by_class: IndexMap<&str, &PscManifestEntry> = manifest.iter().map(|e| (e.class_name.as_str(), e)).collect();

    if psc_files_written != 0 && manifest.is_empty() {
        fail_strict(runner, spec.strict, format!("{label} wrote PSC files without a current-run generated_psc_classes manifest"))?;
    }
    if psc_files_written != manifest.len() {
        fail_strict(
            runner,
            spec.strict,
            format!(
                "{label} PSC manifest count does not match files written: manifest={} written={psc_files_written}",
                manifest.len()
            ),
        )?;
    }

    let psc_paths: HashMap<String, PathBuf> = entries_by_class
        .iter()
        .map(|(class_name, entry)| {
            let mut parts = entry.relative_source_path.split('/');
            let first = parts.next().unwrap_or_default();
            let mut path = if first.eq_ignore_ascii_case("scripts") { mod_path.to_path_buf() } else { psc_root.clone() };
            path.push(first);
            path.extend(parts);
            (class_name.to_string(), path)
        })
        .collect();
    let validation_errors = generated_psc_validation_errors(manifest, &psc_paths, Some(mod_path));
    for (class_name, message) in &validation_errors {
        resolutions.insert(class_name.clone(), resolution(class_name, "compile_failed", None, message.clone()));
    }
    if spec.strict && !validation_errors.is_empty() {
        let mut sorted: Vec<_> = validation_errors.iter().collect();
        sorted.sort();
        let details = sorted.iter().map(|(c, m)| format!("{c}: {m}")).collect::<Vec<_>>().join("; ");
        runner.emit_log(LogLevel::Error, &format!("[{label} Scripts] invalid PSC manifest: {details}"));
        return Err(invalid(format!("invalid required {} PSC manifest: {details}", spec.failure_subject)));
    }

    let output_root = mod_path.join("data").join("Scripts");
    let expected_pex = || -> BTreeSet<String> {
        entries_by_class.keys().map(|name| folded(&output_root.join(relative_path(name, "pex")))).collect()
    };
    if spec.exact_runtime_tree {
        let expected_psc: BTreeSet<String> = psc_paths.values().map(|p| folded(p)).collect();
        let unexpected_psc: Vec<String> = files_with_extension(&psc_root, "psc").difference(&expected_psc).cloned().collect();
        if !unexpected_psc.is_empty() {
            return Err(invalid(format!(
                "{} has stale PSC outside the current-run manifest: {}",
                spec.failure_subject,
                first_ten(unexpected_psc)
            )));
        }
        let unexpected_pex: Vec<String> = files_with_extension(&output_root, "pex").difference(&expected_pex()).cloned().collect();
        if !unexpected_pex.is_empty() {
            return Err(invalid(format!(
                "{} has stale PEX outside the exact runtime inventory: {}",
                spec.failure_subject,
                first_ten(unexpected_pex)
            )));
        }
        for class_name in entries_by_class.keys() {
            let stale = output_root.join(relative_path(class_name, "pex"));
            if source_vfs::is_file(&stale) {
                fs::remove_file(&stale)
                    .map_err(|e| invalid(format!("could not remove stale current-run PEX {}: {e}", py_path(&stale))))?;
            }
        }
    }

    let compilable: Vec<String> =
        entries_by_class.keys().filter(|name| !resolutions.contains_key(**name)).map(|n| n.to_string()).collect();
    if !compilable.is_empty() && !inputs.convert_scripts {
        for class_name in &compilable {
            resolutions.insert(class_name.clone(), resolution(class_name, "compile_disabled", None, "convert_scripts is disabled"));
        }
    } else if !compilable.is_empty() {
        let compiled = if inputs.selector == PapyrusCompiler::ExeBatch {
            compile_manifest_batch(&compilable, &psc_paths, inputs, compiler, runner)?
        } else {
            compiler.compile_decompiled_scripts(&compilable, inputs.conversion_workers.max(1), Some(&psc_paths))?
        };
        for (class_name, found) in compiled {
            resolutions.insert(class_name, found);
        }
    }
    for class_name in entries_by_class.keys() {
        if !resolutions.contains_key(*class_name) {
            resolutions.insert(
                class_name.to_string(),
                resolution(class_name, "compile_failed", None, "compiler returned no current-run result"),
            );
        }
    }

    if spec.exact_runtime_tree {
        let output_root = resolve(&output_root);
        for (class_name, found) in resolutions.iter_mut() {
            let expected = output_root.join(relative_path(class_name, "pex"));
            if found.status != "compiled" {
                continue;
            }
            let fresh = found.pex_path.as_deref().is_some_and(|p| resolve(p) == expected)
                && fs::metadata(&expected).is_ok_and(|m| m.is_file() && m.len() > 0);
            if !fresh {
                *found = resolution(class_name, "compile_failed", None, "compiler returned no fresh exact-manifest PEX");
            }
        }
        let unexpected: Vec<String> = files_with_extension(&output_root, "pex").difference(&expected_pex()).cloned().collect();
        if !unexpected.is_empty() {
            return Err(invalid(format!("{} compiler produced unexpected PEX output: {}", spec.failure_subject, first_ten(unexpected))));
        }
    }

    let mut report_rows: Vec<(&String, &Resolution)> = resolutions.iter().collect();
    report_rows.sort_by_key(|(name, _)| name.to_lowercase());
    let payload = json!({
        "source": spec.report_source,
        "psc_root": py_path(&psc_root),
        "strict_quest_slice": spec.strict,
        "psc_files_written": psc_files_written,
        "generated_psc_classes": manifest.iter().map(PscManifestEntry::to_json).collect::<Vec<_>>(),
        "results": report_rows.iter().map(|(class_name, found)| {
            let entry = entries_by_class[class_name.as_str()];
            json!({
                "class_name": class_name,
                "relative_source_path": entry.relative_source_path,
                "kind": entry.kind,
                "required": entry.required,
                "status": found.status,
                "pex_path": found.pex_path.as_deref().map(py_path),
                "message": found.message,
            })
        }).collect::<Vec<_>>(),
    });
    write_text(&report_path, &format!("{}\n", python_json_dumps_indent2(&payload)))?;

    let failed: Vec<&Resolution> = resolutions.values().filter(|r| r.status != "compiled").collect();
    runner.emit_log(
        if failed.is_empty() { LogLevel::Info } else { LogLevel::Warn },
        &format!(
            "[{label} Scripts] current-run PSC manifest: classes={} compiled={} failed={} report={}",
            manifest.len(),
            resolutions.len() - failed.len(),
            failed.len(),
            py_path(&report_path)
        ),
    );
    let required_failures: Vec<&&Resolution> = failed.iter().filter(|r| entries_by_class[r.script_name.as_str()].required).collect();
    if spec.strict && !required_failures.is_empty() {
        let details =
            required_failures.iter().take(10).map(|r| format!("{}: {}", r.script_name, r.status)).collect::<Vec<_>>().join("; ");
        return Err(invalid(format!("required {} PSC compilation failed: {details}", spec.failure_subject)));
    }

    let mod_root = resolve(mod_path);
    Ok(entries_by_class
        .keys()
        .map(|class_name| {
            let found = &resolutions[*class_name];
            let relative_pex_path = found
                .pex_path
                .as_deref()
                .and_then(|p| resolve(p).strip_prefix(&mod_root).ok().map(|r| r.to_string_lossy().replace('\\', "/")))
                .unwrap_or_else(|| format!("Scripts/{class_name}.pex"));
            CompiledScriptEvidence {
                class_name: class_name.to_string(),
                relative_pex_path,
                compiled_success: found.status == "compiled",
            }
        })
        .collect())
}

/// The body of the `CompileGeneratedPsc` closure handed to `apply_fnv_legacy_result`.
pub fn compile_fnv_generated_psc_manifest(
    compiler: &ScriptCompiler<'_>,
    ctx: &UnifiedCtx,
    request: &PluginPortRequest,
    runner: &Runner,
    result: &FnvLegacyScriptingResult,
) -> UnifiedResult<Vec<CompiledScriptEvidence>> {
    let manifest = generated_psc_manifest(&result.generated_psc_classes)?;
    // B21_ConversionCreature natives ship with B21_LegendsOfTheWasteland, so its type headers are imports.
    let inputs = PscCompileInputs {
        mod_path: &ctx.mod_path,
        diagnostics_root: ctx.conversion.diagnostics_root.as_deref(),
        source_game: request.source_game.as_str(),
        target_game: request.target_game.as_str(),
        target_data_dir: request.target_data_dir.as_deref(),
        convert_scripts: request.options.convert_scripts,
        selector: request.options.papyrus_compiler,
        conversion_workers: request.options.conversion_workers.unwrap_or(1),
    };
    compile_generated_psc_manifest(
        compiler,
        &inputs,
        runner,
        &manifest,
        result.psc_files_written as usize,
        &PscManifestSpec {
            workflow_label: "FNV",
            report_filename: "fnv_script_compile_manifest.json",
            report_source: "fnv_legacy_scripting",
            strict: false,
            failure_subject: "FNV",
            exact_runtime_tree: false,
        },
    )
}

/// The manifest sources are staged into an isolated `fnv-psc-manifest-*` input root under the mod, so `-all` compiles
/// only the manifest scripts and no stray PEX reaches the output tree. The shared batch driver takes its source and
/// output roots from `mod_path`, so the staging dir stands in for the mod.
fn compile_manifest_batch(
    names: &[String],
    psc_paths: &HashMap<String, PathBuf>,
    inputs: &PscCompileInputs<'_>,
    compiler: &ScriptCompiler<'_>,
    runner: &Runner,
) -> UnifiedResult<Vec<(String, Resolution)>> {
    let mod_path = inputs.mod_path;
    let output_root = mod_path.join("data").join("Scripts");
    crate::util::named_fs::create_dir_all(&output_root)?;
    let all = |status: &str, message: String| -> Vec<(String, Resolution)> {
        names.iter().map(|n| (n.clone(), resolution(n, status, None, message.clone()))).collect()
    };
    if inputs.target_data_dir.is_none() {
        return Ok(all("compiler_unavailable", "target data dir not configured".into()));
    }
    let staging = tempfile::Builder::new().prefix("fnv-psc-manifest-").tempdir_in(mod_path)?;
    let staged_source = staging.path().join("Scripts").join("Source").join("User");
    for name in names {
        let staged = (|| -> std::io::Result<()> {
            let source = psc_paths.get(name).filter(|p| source_vfs::is_file(&p)).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, format!("missing current-run source for {name}"))
            })?;
            let target = staged_source.join(relative_path(name, "psc"));
            crate::util::named_fs::create_dir_all(target.parent().unwrap_or(&staged_source))?;
            source_vfs::copy(source, target).map(drop)
        })();
        if let Err(e) = staged {
            return Ok(all("compile_failed", e.to_string()));
        }
    }
    let mut stale_failures: HashMap<String, String> = HashMap::new();
    for name in names {
        let stale = output_root.join(relative_path(name, "pex"));
        if source_vfs::is_file(&stale)
            && let Err(e) = fs::remove_file(&stale)
        {
            stale_failures.insert(name.clone(), format!("could not remove stale output {}: {e}", py_path(&stale)));
        }
    }
    let mut roots = vec![mod_path.join("Scripts").join("Source").join("User")];
    roots.extend(compiler.companion_type_headers()?);
    let cancel = AtomicBool::new(false);
    let log = |level: ConversionLogLevel, message: String| {
        let level = match level {
            ConversionLogLevel::Warn => LogLevel::Warn,
            ConversionLogLevel::Error => LogLevel::Error,
            ConversionLogLevel::Debug => LogLevel::Debug,
            _ => LogLevel::Info,
        };
        runner.emit_log(level, &message);
    };
    runner.emit_log(LogLevel::Info, &format!("[Scripts] batch-compiling {} script(s) in one process", names.len()));
    let results = compile_exe_batch(
        &ExeCompile {
            mod_path: staging.path(),
            target_data_dir: inputs.target_data_dir,
            target_game: inputs.target_game,
            extra_import_roots: &roots,
            cancel: &cancel,
            log: &log,
        },
        names,
    );
    let mut out = Vec::with_capacity(names.len());
    for (name, mut found) in names.iter().cloned().zip(results) {
        if let Some(message) = stale_failures.get(&name) {
            found = resolution(&name, "compile_failed", None, message.clone());
        } else if let Some(staged_pex) = found.pex_path.take() {
            let target = output_root.join(relative_path(&name, "pex"));
            let copied = target
                .parent()
                .map_or(Ok(()), fs::create_dir_all)
                .and_then(|()| source_vfs::copy(&staged_pex, &target).map(drop));
            match copied {
                Ok(()) => found.pex_path = Some(target),
                Err(e) => found = resolution(&name, "compile_failed", None, e.to_string()),
            }
        }
        out.push((name, found));
    }
    Ok(out)
}
