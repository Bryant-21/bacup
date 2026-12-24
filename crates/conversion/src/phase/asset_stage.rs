//! One asset stage: a registered phase against its own run, on a pool of the run's worker count,
//! inside an `asset:<phase>` tap. The driver's asset track calls it once per planned stage.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::phase::{PhaseCtx, PhaseError, PhaseEvent, PhaseId, PhaseReport};
use crate::run::OwnedRun;

/// The phase contract of one asset stage; `params` is the phase's JSON params. Its serde shape is
/// the `plan_stage` of an asset tap's `inputs.json`, which `regen-ab ab-assets` reads back.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanStage {
    pub phase: String,
    pub run_id: u64,
    pub mod_path: String,
    pub source_extracted_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_extracted_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_data_dir: Option<String>,
    #[serde(default)]
    pub params: serde_json::Value,
    #[serde(default)]
    pub after: Vec<String>,
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<unknown payload>".to_string()
    }
}

/// Runs `stage` with `cancel` as the phase's cancel token. A panic is an `Internal` error. The
/// phase's `Completed` event goes to its run's event queue, as `run_phase` sends it.
pub fn run_asset_stage(stage: &PlanStage, owned: &OwnedRun, cancel: &AtomicBool) -> Result<PhaseReport, PhaseError> {
    catch_unwind(AssertUnwindSafe(|| run(stage, owned, cancel)))
        .unwrap_or_else(|payload| Err(PhaseError::Internal(format!("stage panicked: {}", panic_message(&*payload)))))
}

fn run(ps: &PlanStage, owned: &OwnedRun, cancel: &AtomicBool) -> Result<PhaseReport, PhaseError> {
    let phase = PhaseId::from_name(&ps.phase)
        .ok_or_else(|| PhaseError::Internal(format!("unknown phase: {}", ps.phase)))?
        .phase();
    let (workers, jobs) = {
        let run = owned.run.lock().map_err(|_| PhaseError::Internal("run lock poisoned".into()))?;
        (run.config.conversion_workers, run.asset_jobs.clone())
    };
    if let Some(jobs) = &jobs {
        jobs.budget.take_window();
        jobs.sink.take_io();
    }
    let dispatch = || -> Result<PhaseReport, PhaseError> {
        let mut conversion = owned.run.lock().map_err(|_| PhaseError::Internal("run lock poisoned".into()))?;
        let mut pctx = PhaseCtx {
            run: &mut conversion,
            mod_path: Path::new(&ps.mod_path),
            source_extracted_dir: Path::new(&ps.source_extracted_dir),
            target_extracted_dir: ps.target_extracted_dir.as_deref().map(Path::new),
            target_data_dir: ps.target_data_dir.as_deref().map(Path::new),
            params: &ps.params,
            cancel,
        };
        phase.run(&mut pctx)
    };
    let tap = regen_taps::assets::stage("asset", &ps.phase, Path::new(&ps.mod_path), || {
        let run = owned.run.lock().map(|run| asset_tap_run_inputs(&run)).unwrap_or_default();
        serde_json::json!({"plan_stage": ps, "run": run})
    });
    let started = Instant::now();
    let result = crate::worker_pool::install(workers, dispatch).map_err(|e| PhaseError::Internal(format!("rayon pool: {e}")))?;
    tap.finish(result.is_ok());
    if let Some(jobs) = &jobs {
        record_budget_window(owned, &ps.phase, &jobs.budget);
        record_sink_io(owned, &ps.phase, &jobs.sink);
    }
    let mut report = result?;
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    let _ = owned.event_tx.try_send(PhaseEvent::Completed { phase: phase.name(), report: report.clone() });
    Ok(report)
}

/// The stage's memory-budget admissions as a `<phase>:budget` timing row; none when no job queued.
fn record_budget_window(owned: &OwnedRun, phase: &str, budget: &regen_core::MemoryBudget) {
    let window = budget.take_window();
    if window.admissions == 0 {
        return;
    }
    let histogram: serde_json::Map<String, serde_json::Value> = regen_core::budget::JOB_SECONDS_BUCKETS
        .iter()
        .map(|limit| format!("lt_{limit}s"))
        .chain(std::iter::once("rest".to_string()))
        .zip(window.job_seconds.iter().map(|count| serde_json::json!(count)))
        .collect();
    owned.event_tx.timing(
        format!("{phase}:budget"),
        window.waited.as_secs_f64(),
        vec![
            ("parent".into(), serde_json::json!(phase)),
            ("budget_total_bytes".into(), serde_json::json!(budget.total())),
            ("admissions".into(), serde_json::json!(window.admissions)),
            ("waits".into(), serde_json::json!(window.waits)),
            ("waited_seconds".into(), serde_json::json!(window.waited.as_secs_f64())),
            ("peak_in_flight_bytes".into(), serde_json::json!(window.peak_in_flight)),
            ("largest_reservations_bytes".into(), serde_json::json!(window.largest.iter().filter(|b| **b > 0).collect::<Vec<_>>())),
            ("job_seconds_histogram".into(), serde_json::Value::Object(histogram)),
            ("slowest_job_seconds".into(), serde_json::json!(window.slowest_job.as_secs_f64())),
        ],
    );
}

/// The stage's loose-file writes as a `<phase>:sink` timing row, in worker time like `:budget`; none when it wrote none.
fn record_sink_io(owned: &OwnedRun, phase: &str, sink: &regen_core::Sink) {
    let io = sink.take_io();
    if io.files == 0 {
        return;
    }
    owned.event_tx.timing(
        format!("{phase}:sink"),
        (io.open + io.write + io.close).as_secs_f64(),
        vec![
            ("parent".into(), serde_json::json!(phase)),
            ("files".into(), serde_json::json!(io.files)),
            ("bytes".into(), serde_json::json!(io.bytes)),
            ("open_seconds".into(), serde_json::json!(io.open.as_secs_f64())),
            ("write_seconds".into(), serde_json::json!(io.write.as_secs_f64())),
            ("close_seconds".into(), serde_json::json!(io.close.as_secs_f64())),
        ],
    );
}

/// The run settings an asset stage reads, so `regen-ab ab-assets` can rebuild the run (asset taps only).
fn asset_tap_run_inputs(run: &crate::run::ConversionRun) -> serde_json::Value {
    let c = &run.config;
    let path = |p: &Option<PathBuf>| p.as_ref().map(|p| p.to_string_lossy().into_owned());
    serde_json::json!({
        "source": run.source.as_str(),
        "target": run.target.as_str(),
        "output_plugin_name": c.output_plugin_name,
        "is_whole_plugin": c.is_whole_plugin,
        "conversion_workers": c.conversion_workers,
        "native_assets": c.native_assets,
        "replace_fo4_materials": c.replace_fo4_materials,
        "base_asset_namespace": c.base_asset_namespace,
        "base_asset_relocation_mesh_roots": c.base_asset_relocation_mesh_roots,
        "target_data_dir": path(&c.target_data_dir),
        "target_extracted_dir": path(&c.target_extracted_dir),
        "source_extracted_dir": path(&c.source_extracted_dir),
        "source_plugin_path": path(&run.relocation_source_plugin),
        "mod_path": path(&c.mod_path),
        "skip_record_signatures": c.skip_record_signatures,
        "source_asset_inventory": run.source_asset_inventory.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phase::dispatcher_tests::test_run;

    fn stage(phase: &str, run_id: u64) -> PlanStage {
        serde_json::from_value(serde_json::json!({"phase": phase, "run_id": run_id, "mod_path": "", "source_extracted_dir": ""}))
            .unwrap()
    }

    #[test]
    fn a_stage_returns_its_report_and_queues_the_completed_event() {
        let owned = test_run();
        let report = run_asset_stage(&stage("test_noop", owned.id()), &owned, &AtomicBool::new(false)).unwrap();
        assert_eq!(report.items_failed, 0);
        assert!(owned.events.try_iter().any(|e| matches!(e, PhaseEvent::Completed { phase: "test_noop", .. })));
        drop(owned);
    }

    #[test]
    fn a_panic_or_an_unknown_phase_is_an_error() {
        let owned = test_run();
        let err = run_asset_stage(&stage("test_panic", owned.id()), &owned, &AtomicBool::new(false)).unwrap_err().to_string();
        assert!(err.contains("intentional test panic"), "got: {err}");
        let err = run_asset_stage(&stage("no_such_phase", owned.id()), &owned, &AtomicBool::new(false)).unwrap_err().to_string();
        assert!(err.contains("unknown phase"), "got: {err}");
        drop(owned);
    }
}
