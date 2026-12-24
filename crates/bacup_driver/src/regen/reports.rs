use std::io;
use std::path::Path;
use std::time::Instant;

use serde_json::{Value, json};

use crate::regen::types::RegenPaths;
use crate::system::memory_report::MemoryReport;
use crate::system::system_info::system_summary;
use crate::unified::Runner;
use crate::util::drive_kind::{drive_kind, slow_drive_warnings};
use crate::util::timing_report::TimingReport;
use crate::LogLevel;

const TIMING_JSON: &str = "conversion_timing.json";
const MEMORY_JSON: &str = "conversion_memory.json";
const MEMORY_MARKDOWN: &str = "conversion_memory.md";

pub fn write_conversion_reports(
    timing: &TimingReport,
    memory: Option<&MemoryReport>,
    diagnostics_root: &Path,
    elapsed: f64,
) -> io::Result<()> {
    std::fs::create_dir_all(diagnostics_root)?;
    write_timing_json(timing, &diagnostics_root.join(TIMING_JSON), Some(elapsed))?;
    let untimed: Vec<String> = timing
        .untimed(30.0)
        .iter()
        .map(|(name, seconds, covered)| format!("{name} {seconds:.0}s ({:.0}% in sub-rows)", 100.0 * covered / seconds))
        .collect();
    if !untimed.is_empty() {
        log::info!(target: "regen", "timing rows over 30s without a sub-step breakdown: {}", untimed.join(", "));
    }
    let Some(memory) = memory else {
        for stale in [MEMORY_JSON, MEMORY_MARKDOWN] {
            remove_if_present(&diagnostics_root.join(stale))?;
        }
        log::info!(target: "regen", "memory report disabled");
        return Ok(());
    };

    memory.stop();
    let json_path = diagnostics_root.join(MEMORY_JSON);
    let markdown_path = diagnostics_root.join(MEMORY_MARKDOWN);
    memory.write_json(&json_path, Some(elapsed))?;
    memory.write_markdown(&markdown_path, Some(elapsed))?;

    let summary = memory.summary(Some(elapsed));
    match summary.get("peak").and_then(Value::as_object) {
        Some(peak) => log::info!(
            target: "regen",
            "memory report written: {} peak_total_rss={:.3}GB stage={}",
            markdown_path.display(),
            peak.get("total_rss_gb").and_then(Value::as_f64).unwrap_or(0.0),
            peak.get("stage").and_then(Value::as_str).unwrap_or("")
        ),
        None => log::info!(target: "regen", "memory report written: {}", markdown_path.display()),
    }
    Ok(())
}

pub fn write_timing_json(timing: &TimingReport, path: &Path, total_elapsed_seconds: Option<f64>) -> io::Result<()> {
    timing.write_json(path, total_elapsed_seconds)
}

pub fn record_pipeline_span(
    timing: &mut TimingReport,
    name: &str,
    started: Instant,
    parent: &str,
    fields: &[(&str, Value)],
) {
    let mut all = vec![
        ("scope", json!("detail")),
        ("parent", json!(parent)),
        ("offset_seconds", json!(round6(signed_seconds_since(started, timing.started_at)))),
    ];
    all.extend(fields.iter().cloned());
    timing.record(name, started.elapsed().as_secs_f64(), &all);
}

/// What else loads the machine at the start of a run, so runs can be compared (`machine_load` row).
pub fn record_machine_load(timing: &mut TimingReport) {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let own = std::process::id();
    let count = |needle: &str| {
        system
            .processes()
            .iter()
            .filter(|(pid, process)| pid.as_u32() != own && process.name().to_string_lossy().to_ascii_lowercase().contains(needle))
            .count()
    };
    timing.record_quiet(
        "machine_load",
        0.0,
        &[
            ("total_memory_bytes", json!(system.total_memory())),
            ("available_memory_bytes", json!(system.available_memory())),
            ("logical_cpus", json!(std::thread::available_parallelism().map_or(0, |n| n.get()))),
            ("other_bacup_regen", json!(count("bacup-regen"))),
            ("other_bacup_app", json!(count("bacup"))),
            ("cargo", json!(count("cargo"))),
            ("rustc", json!(count("rustc"))),
            ("fallout4", json!(count("fallout4"))),
        ],
    );
}

pub fn log_system_and_drives(paths: &RegenPaths, runner: &Runner, workers: u32) {
    let output_kind = drive_kind(&paths.output_root);
    runner.emit_log(LogLevel::Info, &system_summary(Some(workers), Some(output_kind.as_str())));
    let warnings = slow_drive_warnings(&[
        ("The mod output folder", Some(paths.output_root.as_path())),
        ("The extracted source folder", Some(paths.source_extracted_dir.as_path())),
        ("The extracted Fallout 4 folder", paths.target_extracted_dir.as_deref()),
    ]);
    for warning in warnings {
        runner.emit_log(LogLevel::Warn, &warning);
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

fn signed_seconds_since(later: Instant, earlier: Instant) -> f64 {
    if later >= earlier {
        later.duration_since(earlier).as_secs_f64()
    } else {
        -earlier.duration_since(later).as_secs_f64()
    }
}

/// Python `round(x, 6)`: through the exact decimal value, as in `util::timing_report`.
fn round6(value: f64) -> f64 {
    format!("{value:.6}").parse().unwrap_or(value)
}
