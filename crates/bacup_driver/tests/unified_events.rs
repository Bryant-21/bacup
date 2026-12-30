mod unified_common;

use std::path::Path;
use std::sync::Arc;

use bacup_driver::system::memory_report::MemoryReport;
use bacup_driver::unified::context::UnifiedCtx;
use bacup_driver::unified::events::{
    PhaseFailures, PostPhasePolicy, RecordPhase, emit_grouped_warnings, run_post_phase, run_post_phase_with,
};
use bacup_driver::unified::run_handle::{RecordRun, dispatch_event};
use bacup_driver::unified::{Runner, UnifiedError};
use unified_common::{RecordingSink, parity_dir};
use conversion_native::api::run::{self as native_run, CreateRunParams, RunTarget};
use conversion_native::phase::{DispatchParams, PhaseEvent};
use conversion_native::game::Game;
use serde_json::{Value, json};

fn ctx() -> UnifiedCtx {
    let mut ctx = UnifiedCtx::new(
        bacup_driver::model::models::ConversionContext { mod_path: "mod".into(), ..Default::default() },
        Default::default(),
    );
    ctx.memory = Some(MemoryReport::with(60.0, None, Arc::new(|| 0.0)));
    ctx
}

fn event_names(ctx: &UnifiedCtx) -> Vec<String> {
    ctx.timing.lock().unwrap().events.iter().map(|e| e["name"].as_str().unwrap().to_string()).collect()
}

fn logs(sink: &RecordingSink) -> Vec<(String, String)> {
    sink.events()
        .iter()
        .filter(|e| e["type"] == "log")
        .map(|e| (e["level"].as_str().unwrap().to_string(), e["message"].as_str().unwrap().to_string()))
        .collect()
}

fn new_run(mod_path: &Path) -> RecordRun {
    let config = json!({"output_plugin_name": "EventsTest.esp", "mod_path": mod_path.to_string_lossy()});
    let config = conversion_native::json_inputs::config_from_json(&config.to_string()).unwrap();
    RecordRun::create(CreateRunParams {
        source: Game::Fo76,
        target: Game::Fo4,
        source_plugin_path: None,
        target_plugin: RunTarget::New { plugin_name: "EventsTest.esp".into() },
        master_plugin_paths: Vec::new(),
        source_strings_dir: None,
        config,
    })
    .unwrap()
}

fn dispatch(mod_path: &Path) -> DispatchParams {
    DispatchParams {
        mod_path: mod_path.to_path_buf(),
        source_extracted_dir: Default::default(),
        target_extracted_dir: None,
        target_data_dir: None,
        params: Value::Null,
    }
}

#[test]
fn inline_warning_batches_group_duplicates() {
    let sink = RecordingSink::default();
    let first = ["unsupported_target_record:ABCD", "unique warning", "unsupported_target_record:ABCD", "unsupported_target_record:EFGH", "unsupported_target_record:ABCD"]
        .map(String::from);
    let second = ["unique warning", "later warning", "unique warning"].map(String::from);
    emit_grouped_warnings(&sink, &first);
    emit_grouped_warnings(&sink, &second);
    let expected = [
        "unsupported_target_record:ABCD (3 occurrences)",
        "unique warning",
        "unsupported_target_record:EFGH",
        "unique warning (2 occurrences)",
        "later warning",
    ];
    let got = logs(&sink);
    assert_eq!(got.iter().map(|(l, m)| (l.as_str(), m.as_str())).collect::<Vec<_>>(), expected.map(|m| ("WARN", m)));
}

#[test]
fn native_progress_also_drives_the_running_ui_phase() {
    let sink = RecordingSink::default();
    let active = bacup_driver::PhaseProgress { phase_name: "Convert NPC Faces".into(), ..Default::default() };
    let progress = PhaseEvent::Progress { phase: "convert_face", current: 3, total: 9, item: Some("Boone".into()) };
    dispatch_event(&sink, &progress, Some(&active));
    let items: Vec<Value> = sink.events().into_iter().filter(|e| e["type"] == "item_progress").collect();
    assert_eq!(items.len(), 1);
    let data = &items[0]["data"];
    assert_eq!((data["phase_name"].as_str(), data["completed_items"].as_u64(), data["total_items"].as_u64()), (Some("Convert NPC Faces"), Some(3), Some(9)));
    assert_eq!(data["current_item"], "Boone");
    assert_eq!(logs(&sink).len(), 1, "the log line is kept");
}

fn run_post(ctx: &UnifiedCtx, sink: &RecordingSink, policy: &PostPhasePolicy, failures: &PhaseFailures, labels: &[String], fail: &[(String, String)]) -> Result<(), UnifiedError> {
    for label in labels {
        let msg = fail.iter().find(|(l, _)| l == label).map(|(_, m)| m.clone());
        run_post_phase_with(ctx, sink, policy, Some(failures), label, |_| match msg {
            Some(m) => Err(UnifiedError::Invalid(m)),
            None => Ok(()),
        })?;
    }
    Ok(())
}

fn golden(relative: &str) -> Option<Value> {
    let root = parity_dir()?;
    Some(serde_json::from_str(&std::fs::read_to_string(root.join("b7").join(relative)).unwrap()).unwrap())
}

fn phase_events(sink: &RecordingSink) -> Vec<Value> {
    sink.events()
        .iter()
        .filter(|e| e["type"] == "phase_start" || e["type"] == "phase_complete")
        .map(|e| {
            let d = &e["data"];
            json!({"ev": e["type"], "phase": d["phase"], "phase_name": d["phase_name"], "status": d["status"], "error": d["error"]})
        })
        .collect()
}

#[test]
fn post_phase_cases_match_golden() {
    let Some(default) = golden("cases/post_sequence/fo76_fo4_default.json") else { return };
    let labels: Vec<String> = default["post_phase_labels"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect();
    let names = [
        "assets_only_post_phases_only_empty",
        "assets_only_post_phases_only_listed",
        "continue_on_error_animtext_fails",
        "continue_on_error_emotes_fail",
        "continue_on_error_finalize_fails",
        "continue_on_error_two_fail",
        "no_continue_emotes_fail",
        "no_continue_finalize_fails",
        "tales_features_only_ui_subset",
        "tales_features_skip_item_icons",
        "tales_features_skip_many",
    ];
    for name in names {
        let case = golden(&format!("cases/post_sequence/{name}.json")).unwrap();
        let over = &case["request_option_overrides"];
        let strings = |key: &str| -> Option<Vec<String>> {
            over.get(key).map(|v| v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect())
        };
        let policy = PostPhasePolicy {
            only: strings("post_phases_only"),
            skip: strings("post_phases_skip").unwrap_or_default(),
            continue_on_error: over.get("continue_on_error").and_then(Value::as_bool).unwrap_or(false),
        };
        let fail: Vec<(String, String)> = case["phase_events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["status"] == "error")
            .map(|e| (e["phase_name"].as_str().unwrap().to_string(), e["error"].as_str().unwrap().to_string()))
            .collect();
        let filtered = policy.only.is_some() || !policy.skip.is_empty();
        let case_labels: Vec<String> =
            case["post_phase_labels"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect();
        let candidates = if filtered { &labels } else { &case_labels };
        let (ctx, sink, failures) = (ctx(), RecordingSink::default(), PhaseFailures::new());
        let result = run_post(&ctx, &sink, &policy, &failures, candidates, &fail);
        assert_eq!(Value::Array(phase_events(&sink)), case["phase_events"], "{name}: phase events");
        let expected_failures: Vec<String> = case["phase_failures"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        assert_eq!(failures.snapshot(), expected_failures, "{name}: phase_failures");
        let error_logs: Vec<Value> = logs(&sink).into_iter().map(|(l, m)| json!([l, m])).collect();
        let expected_logs: Vec<&Value> = case["logs"].as_array().unwrap().iter().filter(|l| l[0] == "ERROR").collect();
        assert_eq!(error_logs.iter().collect::<Vec<_>>(), expected_logs, "{name}: error logs");
        match (&case["error"], result) {
            (Value::Null, r) => assert!(r.is_ok(), "{name}"),
            (e, Err(err)) => assert_eq!(err.message(), e["message"].as_str().unwrap(), "{name}"),
            (_, Ok(())) => panic!("{name}: expected error"),
        }
    }
}

#[test]
fn cancelled_post_phase_raises_without_events() {
    let (ctx, sink) = (ctx(), RecordingSink::default());
    sink.cancel();
    let err = run_post_phase(&ctx, &sink, "Alpha", |_| panic!("body must not run")).unwrap_err();
    assert!(matches!(err, UnifiedError::Cancelled(ref m) if m == "conversion cancelled before Alpha"));
    assert!(sink.events().is_empty());
    assert!(event_names(&ctx).is_empty());
}

#[test]
fn run_handle_releases_run_on_drop() {
    let tmp = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let run = new_run(tmp.path());
    let released = run.downgrade();
    run.drain_events(&sink).unwrap();
    assert_eq!(run.emit_warnings_inline(&sink).unwrap(), 0);
    run.cancel().unwrap();
    assert!(native_run::cancel_run(run.owned()).is_ok());
    drop(run);
    assert!(released.upgrade().is_none(), "run must be dropped");
}

#[test]
fn record_phase_failure_emits_events_records_failure_and_timing() {
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sink, failures) = (ctx(), RecordingSink::default(), PhaseFailures::new());
    // The run has no source plugin, so a source-reading phase fails.
    let run = new_run(tmp.path());
    let phase = RecordPhase { run: &run, runner: &sink as &Runner, failures: &failures };
    let err = phase.run_phase_with_ctx(&ctx, 2, "no_such_phase", conversion_native::phase::PhaseId::TranslateV2, dispatch(tmp.path())).unwrap_err();
    let UnifiedError::Phase { label, msg } = err else { panic!("expected Phase error") };
    assert_eq!(label, "no_such_phase");
    assert_eq!(failures.snapshot(), [format!("no_such_phase: {msg}")]);

    let events = phase_events(&sink);
    assert_eq!(events.len(), 2);
    assert_eq!((events[0]["ev"].as_str(), events[0]["phase"].as_i64(), events[0]["status"].as_str()), (Some("phase_start"), Some(2), Some("running")));
    assert_eq!((events[1]["ev"].as_str(), events[1]["status"].as_str(), events[1]["error"].as_str()), (Some("phase_complete"), Some("error"), Some(msg.as_str())));
    assert!(logs(&sink).contains(&("ERROR".to_string(), format!("no_such_phase failed: {msg}"))));

    let timing = ctx.timing.lock().unwrap().events.clone();
    assert_eq!(timing.len(), 1);
    assert_eq!((timing[0]["name"].as_str(), timing[0]["phase"].as_i64(), timing[0]["status"].as_str()), (Some("no_such_phase"), Some(2), Some("error")));
    assert_eq!(timing[0]["phase_name"], json!("no_such_phase"));
    assert!(ctx.memory.as_ref().unwrap().samples().iter().any(|s| s["event"] == "stage_start"));
}

#[test]
fn record_phase_records_the_runs_measured_rows_then_its_named_row() {
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sink, failures) = (ctx(), RecordingSink::default(), PhaseFailures::new());
    let run = new_run(tmp.path());
    let phase = RecordPhase { run: &run, runner: &sink as &Runner, failures: &failures };
    ctx.timing.lock().unwrap().set_memory_sink(ctx.memory.as_ref().unwrap().timing_sink());
    let samples_before = ctx.memory.as_ref().unwrap().samples().len();
    phase
        .run_body_with_ctx(&ctx, 3, "Translate Records", |_| {
            run.owned().event_tx.timing("fixup:demo", 0.25, vec![("parent".into(), json!("apply_fixups"))]);
            Ok(())
        })
        .unwrap();
    let timing = ctx.timing.lock().unwrap().events.clone();
    let names: Vec<&str> = timing.iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["fixup:demo", "Translate Records"]);
    assert_eq!((timing[0]["parent"].as_str(), timing[0]["elapsed_seconds"].as_f64()), (Some("apply_fixups"), Some(0.25)));
    assert_eq!((timing[1]["phase"].as_i64(), timing[1]["phase_name"].as_str()), (Some(3), Some("Translate Records")));
    let mirrored: Vec<Value> = ctx.memory.as_ref().unwrap().samples()[samples_before..]
        .iter()
        .filter_map(|s| s.get("timing_name").cloned())
        .collect();
    assert_eq!(mirrored, [json!("Translate Records")], "sub-step rows skip the memory mirror");
    assert!(native_run::drain_timings(run.owned()).is_empty());
}

#[test]
fn a_panicking_phase_body_ends_the_phase() {
    let tmp = tempfile::tempdir().unwrap();
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (sink, failures, run) = (RecordingSink::default(), PhaseFailures::new(), new_run(tmp.path()));
        let phase = RecordPhase { run: &run, runner: &sink as &Runner, failures: &failures };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            phase.run_body_with_ctx(&ctx(), 2, "Translate Records", |_| -> Result<(), UnifiedError> { panic!("bad record") })
        }));
        sent.send(outcome.is_err()).unwrap();
    });
    assert_eq!(received.recv_timeout(std::time::Duration::from_secs(30)), Ok(true));
}

#[test]
fn a_failed_record_phase_tells_its_error_in_the_log_the_row_and_the_result() {
    let tmp = tempfile::tempdir().unwrap();
    let (sink, failures, run) = (RecordingSink::default(), PhaseFailures::new(), new_run(tmp.path()));
    let phase = RecordPhase { run: &run, runner: &sink as &Runner, failures: &failures };
    let error = phase
        .run_body_with_ctx(&ctx(), 2, "Translate Records", |_| Err::<(), _>(UnifiedError::Native("master Extra.esm is missing".into())))
        .unwrap_err();
    assert_eq!(error.to_string(), "phase Translate Records failed: master Extra.esm is missing");
    let events = sink.events();
    let complete = events.iter().find(|e| e["type"] == "phase_complete").unwrap();
    assert_eq!(complete["data"]["error"], json!("master Extra.esm is missing"));
    assert!(events.iter().any(|e| e["type"] == "log" && e.to_string().contains("Translate Records failed: master Extra.esm is missing")), "{events:?}");
}

#[test]
fn cancel_mid_phase_reaches_the_native_run() {
    use std::sync::atomic::Ordering;
    let tmp = tempfile::tempdir().unwrap();
    let (sink, failures) = (RecordingSink::default(), PhaseFailures::new());
    let run = new_run(tmp.path());
    let phase = RecordPhase { run: &run, runner: &sink as &Runner, failures: &failures };
    let err = phase
        .run_body_with_ctx(&ctx(), 2, "Translate", |_| {
            sink.cancel();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !run.owned().cancel.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err::<(), _>(UnifiedError::Native("cancelled".into()))
        })
        .unwrap_err();
    assert!(run.owned().cancel.load(Ordering::Relaxed));
    assert!(matches!(err, UnifiedError::Cancelled(_)));
    assert!(failures.snapshot().is_empty());
    let complete = sink.events().into_iter().find(|e| e["type"] == "phase_complete").unwrap();
    assert_eq!(complete["data"]["status"], json!("cancelled"));
}

// Recorded log: `phase_name='Generate Previs', total_items=1, completed_items=1, current_item='Stamping previs cells'`.
#[test]
fn post_phase_completion_carries_its_last_item_progress() {
    use bacup_driver::api::{PhaseProgress, PhaseStatus};
    let (ctx, sink) = (ctx(), RecordingSink::default());
    let item = |name: &str, done, total, current: &str| PhaseProgress {
        phase_name: name.into(),
        completed_items: done,
        total_items: total,
        current_item: current.into(),
        status: PhaseStatus::Running,
        ..Default::default()
    };
    run_post_phase(&ctx, &sink, "Generate Previs", |runner| {
        runner.emit_item_progress(&item("Generate Previs", 0, 1, "Solving"));
        runner.emit_item_progress(&item("Generate Previs", 1, 1, "Stamping previs cells"));
        runner.emit_item_progress(&item("Other", 9, 9, "not this phase"));
        Ok(())
    })
    .unwrap();
    run_post_phase(&ctx, &sink, "Generate LOD", |_| Ok(())).unwrap();
    let completes: Vec<Value> =
        sink.events().into_iter().filter(|e| e["type"] == "phase_complete").map(|e| e["data"].clone()).collect();
    let counts = |d: &Value| (d["total_items"].clone(), d["completed_items"].clone(), d["current_item"].clone());
    assert_eq!(counts(&completes[0]), (json!(1), json!(1), json!("Stamping previs cells")));
    // The goldens' LOD body ignored its progress and logged 0/0; a phase with no unit of its own reads 1/1.
    assert_eq!(counts(&completes[1]), (json!(1), json!(1), json!("")));
}

// Phase numbers run across the whole run; the goldens numbered each track separately.

mod numbering {
    use std::sync::Mutex;

    use bacup_driver::api::{FinalReport, LogLevel, PhaseProgress, PhaseStatus};
    use bacup_driver::system::phase_numbering::PhaseNumbering;
    use bacup_driver::system::run_diagnostics::{DropTraceConfig, LoggedRunner, RunnerSink, full_logging_scope};
    use bacup_driver::unified::events::{PostPhasePolicy, run_post_phase_with};

    #[derive(Default)]
    struct NumberingSink {
        numbering: PhaseNumbering,
        events: Mutex<Vec<(&'static str, PhaseProgress)>>,
    }

    impl RunnerSink for NumberingSink {
        fn is_cancelled(&self) -> bool {
            false
        }
        fn emit_log(&self, _: LogLevel, _: &str) {}
        fn emit_status(&self, _: &str) {}
        fn emit_phase_start(&self, p: &PhaseProgress) {
            self.events.lock().unwrap().push(("start", p.clone()));
        }
        fn emit_item_progress(&self, p: &PhaseProgress) {
            self.events.lock().unwrap().push(("item", p.clone()));
        }
        fn emit_phase_complete(&self, p: &PhaseProgress) {
            self.events.lock().unwrap().push(("complete", p.clone()));
        }
        fn emit_complete(&self, _: &str, _: &FinalReport) {}
        fn numbering(&self) -> Option<&PhaseNumbering> {
            Some(&self.numbering)
        }
    }

    struct NoTrace;
    impl DropTraceConfig for NoTrace {
        fn configure(&self, _: Option<&str>, _: Option<&str>) {}
    }

    /// `LoggedRunner` has the sink methods but not the trait (as in the job driver).
    struct Logged<'a, 'b>(&'a LoggedRunner<'b, NumberingSink>);

    impl RunnerSink for Logged<'_, '_> {
        fn is_cancelled(&self) -> bool {
            self.0.is_cancelled()
        }
        fn emit_log(&self, level: LogLevel, message: &str) {
            self.0.emit_log(level, message);
        }
        fn emit_status(&self, message: &str) {
            self.0.emit_status(message);
        }
        fn emit_phase_start(&self, p: &PhaseProgress) {
            self.0.emit_phase_start(p);
        }
        fn emit_item_progress(&self, p: &PhaseProgress) {
            self.0.emit_item_progress(p);
        }
        fn emit_phase_complete(&self, p: &PhaseProgress) {
            self.0.emit_phase_complete(p);
        }
        fn emit_complete(&self, mod_path: &str, summary: &FinalReport) {
            self.0.emit_complete(mod_path, summary);
        }
        fn numbering(&self) -> Option<&PhaseNumbering> {
            self.0.numbering()
        }
    }

    #[test]
    fn phase_indices_are_unique_and_increasing_over_a_planned_run() {
        let tmp = tempfile::tempdir().unwrap();
        let sink = NumberingSink::default();
        let names = ["Translate Records", "convert_nifs_v2", "Finalize Plugin Records", "Generate LOD"];
        full_logging_scope(tmp.path(), &sink, &NoTrace, |logged| {
            let runner = Logged(logged);
            runner.plan_phases("record", 1);
            runner.plan_phases("assets", 1);
            runner.plan_phases("post", 2);
            let ctx = super::ctx();
            for name in names {
                run_post_phase_with(&ctx, &runner, &PostPhasePolicy::default(), None, name, |_| Ok(())).unwrap();
            }
        })
        .unwrap();

        let events = sink.events.lock().unwrap();
        let starts: Vec<&PhaseProgress> = events.iter().filter(|(k, _)| *k == "start").map(|(_, p)| p).collect();
        assert_eq!(starts.iter().map(|p| p.phase).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert!(events.iter().all(|(_, p)| p.phase_total == 4 && p.phase >= 1), "{events:?}");
        for (_, p) in events.iter().filter(|(k, _)| *k == "complete") {
            assert_eq!(starts.iter().find(|s| s.phase_name == p.phase_name).unwrap().phase, p.phase);
            assert_eq!((p.status, p.total_items, p.completed_items), (PhaseStatus::Completed, 1, 1));
        }
        let log = std::fs::read_to_string(tmp.path().join("regen.log")).unwrap();
        assert!(log.contains("[phase_start] PhaseProgress(phase=1, phase_total=4, phase_name='Translate Records'"), "{log}");
        assert!(log.contains("[phase_complete] PhaseProgress(phase=4, phase_total=4, phase_name='Generate LOD'"), "{log}");
    }
}
