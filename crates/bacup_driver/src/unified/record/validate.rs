use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use esp_authoring_core::error::EspResult;
use esp_authoring_core::editor::hazards::{
    FO4_TARGET_SHAPE_PROFILE, RuntimeHazardReport, scan_runtime_hazards_handle, scan_runtime_hazards_path,
};

use esp_authoring_core::editor::session::{EditorSession, SessionOptions};
use esp_authoring_core::editor::validate::{Issue, Severity, validate};

use crate::LogLevel;
use crate::model::models::ConversionSummary;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;

const LISTED_LIMIT: usize = 25;
/// FO76 picks these templates itself and runs the same combat-only procedure, so a faithful copy is no defect.
const CONVERTER_AUTHORED_ONLY_RULES: [&str; 1] = ["fo4-combat-only-package-in-npc-pkid"];

pub struct ValidationTarget<'a> {
    pub mod_path: &'a Path,
    pub output_plugin_name: &'a str,
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub target_master_paths: &'a [PathBuf],
    pub target_data_dir: Option<&'a Path>,
}

impl ValidationTarget<'_> {
    fn output_path(&self) -> PathBuf {
        self.mod_path.join(self.output_plugin_name)
    }
}

fn missing_output(purpose: &str, path: &Path) -> UnifiedError {
    UnifiedError::Io(io::Error::new(
        io::ErrorKind::NotFound,
        format!("missing output plugin for {purpose}: {}", path.display()),
    ))
}

fn esp_error(error: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(error.to_string())
}

fn seconds(started_at: Instant) -> String {
    format!("{:.3}s", started_at.elapsed().as_secs_f64())
}

pub fn validation_issue_text(issue: &Issue) -> String {
    match issue.form_id {
        Some(form_id) => format!("{form_id:08X}: {}", issue.message),
        None => issue.message.clone(),
    }
}

/// Directories the editor session searches for masters: the output folder, each target master's folder, then the
/// game data dir, first occurrence wins (case-insensitive).
pub fn validation_master_search_paths(
    output_path: &Path,
    target_master_paths: &[PathBuf],
    target_data_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |path: &Path| {
        let is_plugin_ext = path
            .extension()
            .map(|e| matches!(e.to_string_lossy().to_lowercase().as_str(), "esm" | "esp" | "esl"))
            .unwrap_or(false);
        let candidate = if source_vfs::is_file(&path) || is_plugin_ext {
            path.parent().map(Path::to_path_buf).unwrap_or_default()
        } else {
            path.to_path_buf()
        };
        let key = candidate.canonicalize().unwrap_or_else(|_| candidate.clone()).to_string_lossy().to_lowercase();
        if seen.insert(key) {
            paths.push(candidate);
        }
    };
    if let Some(parent) = output_path.parent() {
        add(parent);
    }
    for path in target_master_paths {
        add(path);
    }
    if let Some(dir) = target_data_dir {
        add(dir);
    }
    paths
}

/// Runs the editor validator over the output plugin and folds the counts into `summary`; with `fail_on_error` any
/// error issue aborts the phase.
pub fn validate_output_plugin(
    target: &ValidationTarget<'_>,
    fail_on_error: bool,
    summary: &Mutex<ConversionSummary>,
    runner: &Runner,
) -> UnifiedResult<()> {
    let output_path = target.output_path();
    if !source_vfs::is_file(&output_path) {
        return Err(missing_output("validation", &output_path));
    }
    let started_at = Instant::now();
    runner.emit_log(LogLevel::Info, &format!("Validating output plugin {}", target.output_plugin_name));
    let mut session = EditorSession::new(SessionOptions {
        default_game: target.target_game.to_owned(),
        auto_scan_conflicts: false,
        master_search_paths: validation_master_search_paths(
            &output_path,
            target.target_master_paths,
            target.target_data_dir,
        ),
        ..SessionOptions::default()
    });
    let issues = (|| -> EspResult<Vec<Issue>> {
        let handle = session.load(&output_path, Some(target.target_game), None)?.handle;
        Ok(validate(&session, Some(handle))?.issues)
    })();
    session.close_all();
    report_validation(target, fail_on_error, summary, runner, started_at, issues.map_err(esp_error)?)
}

pub fn report_validation(
    target: &ValidationTarget<'_>,
    fail_on_error: bool,
    summary: &Mutex<ConversionSummary>,
    runner: &Runner,
    started_at: Instant,
    issues: Vec<Issue>,
) -> UnifiedResult<()> {
    let errors: Vec<&Issue> = issues.iter().filter(|i| i.severity == Severity::Error).collect();
    let warnings = issues.iter().filter(|i| i.severity == Severity::Warning).count();
    {
        let mut summary = summary.lock().unwrap();
        summary.validation_errors += errors.len() as u64;
        summary.validation_warnings += warnings as u64;
    }
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "Validation finished for {}: errors={} warnings={} elapsed={}",
            target.output_plugin_name,
            errors.len(),
            warnings,
            seconds(started_at)
        ),
    );
    for issue in errors.iter().take(LISTED_LIMIT) {
        runner.emit_log(LogLevel::Error, &format!("validation: {}", validation_issue_text(issue)));
    }
    if errors.len() > LISTED_LIMIT {
        runner.emit_log(
            LogLevel::Error,
            &format!("validation: additional errors omitted: {}", errors.len() - LISTED_LIMIT),
        );
    }
    if !errors.is_empty() && fail_on_error {
        return Err(UnifiedError::Invalid(format!(
            "output validation failed for {}: {} error(s), {} warning(s)",
            target.output_plugin_name,
            errors.len(),
            warnings
        )));
    }
    Ok(())
}

/// FO4 target-shape runtime-hazard gate over the output plugin; any hazard fails the phase.
pub fn check_output_runtime_hazards(target: &ValidationTarget<'_>, runner: &Runner) -> UnifiedResult<()> {
    check_output_runtime_hazards_with(target, runner, scan_runtime_hazards_path)
}

/// Same gate with the scanner injected: it receives `(plugin path, game, profile)`.
pub fn check_output_runtime_hazards_with(
    target: &ValidationTarget<'_>,
    runner: &Runner,
    scan: impl FnOnce(&Path, &str, &str) -> EspResult<RuntimeHazardReport>,
) -> UnifiedResult<()> {
    let output_path = target.output_path();
    if !source_vfs::is_file(&output_path) {
        return Err(missing_output("runtime-hazard scan", &output_path));
    }
    report_runtime_hazards(target, runner, || scan(&output_path, target.target_game, FO4_TARGET_SHAPE_PROFILE))
}

/// The same gate on the final plugin Build ESP holds in memory (no file exists yet).
pub fn check_held_runtime_hazards(handle: u64, target: &ValidationTarget<'_>, runner: &Runner) -> UnifiedResult<()> {
    report_runtime_hazards(target, runner, || {
        scan_runtime_hazards_handle(handle, target.output_plugin_name, target.target_game, FO4_TARGET_SHAPE_PROFILE)
    })
}

fn report_runtime_hazards(
    target: &ValidationTarget<'_>,
    runner: &Runner,
    scan: impl FnOnce() -> EspResult<RuntimeHazardReport>,
) -> UnifiedResult<()> {
    let started_at = Instant::now();
    runner.emit_log(LogLevel::Info, &format!("Checking FO4 target shapes in {}", target.output_plugin_name));
    let mut report = scan().map_err(esp_error)?;
    if target.source_game == "fo76" {
        report.hazards.retain(|hazard| !CONVERTER_AUTHORED_ONLY_RULES.contains(&hazard.rule_id.as_str()));
    }
    let count = report.hazards.len();
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "FO4 target-shape check finished for {}: hazards={count} elapsed={}",
            target.output_plugin_name,
            seconds(started_at)
        ),
    );
    for hazard in report.hazards.iter().take(LISTED_LIMIT) {
        runner.emit_log(LogLevel::Error, &format!("runtime hazard: {}", hazard.message));
    }
    if count > LISTED_LIMIT {
        runner.emit_log(
            LogLevel::Error,
            &format!("runtime hazard: additional hazards omitted: {}", count - LISTED_LIMIT),
        );
    }
    if count > 0 {
        return Err(UnifiedError::Invalid(format!(
            "FO4 target-shape check failed for {}: {count} runtime hazard(s)",
            target.output_plugin_name
        )));
    }
    Ok(())
}
