mod unified_common;
mod retired_convert;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bacup_driver::model::models::{ConversionSummary, RunResult};
use bacup_driver::unified::waves::drainer::{DrainEvent, EventSource, MultiRunDrainer};
use bacup_driver::unified::waves::mirror::RunStateMirror;
use bacup_driver::unified::waves::summary::{
    merge_asset_failure_logs, merge_asset_planning_summary, merge_wave_report_into_summary,
};
use bacup_driver::util::timing_report::TimingReport;
use unified_common::{RecordingSink, parity_dir};
use serde_json::{Value, json};

fn golden(relative: &str) -> Option<Value> {
    let path = parity_dir()?.join("b7").join(relative);
    Some(serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap())
}

/// Sink events back into the goldens' `runner_calls_out` rows.
fn runner_calls(events: Vec<Value>) -> Vec<Value> {
    events
        .into_iter()
        .map(|ev| {
            let kind = ev["type"].as_str().unwrap();
            if kind == "log" {
                return json!({"call": "emit_log", "level": ev["level"], "message": ev["message"]});
            }
            let mut row = ev["data"].as_object().unwrap().clone();
            // phase_total postdates the golden capture (run-wide phase x/N).
            row.remove("phase_total");
            row.insert("call".into(), json!(format!("emit_{kind}")));
            let mut ordered = serde_json::Map::new();
            ordered.insert("call".into(), row.remove("call").unwrap());
            ordered.extend(row);
            Value::Object(ordered)
        })
        .collect()
}

/// `ConversionSummary` has no Serialize: read its u64 counters back from the pretty Debug text.
fn nonzero_counters(summary: &ConversionSummary) -> Value {
    let mut out = serde_json::Map::new();
    for line in format!("{summary:#?}").lines() {
        let Some((name, value)) = line.strip_prefix("    ").and_then(|l| l.strip_suffix(',')).and_then(|l| l.split_once(": "))
        else {
            continue;
        };
        if let Ok(n @ 1..) = value.parse::<u64>() {
            out.insert(name.to_string(), json!(n));
        }
    }
    Value::Object(out)
}

fn timing_rows(timing: &Mutex<TimingReport>) -> Value {
    let mut rows = timing.lock().unwrap().events.clone();
    for row in &mut rows {
        row.as_object_mut().unwrap().remove("elapsed_seconds");
    }
    Value::Array(rows)
}

struct NoEvents;
impl EventSource for NoEvents {
    fn drain(&self, _: u64, _: usize) -> Result<Vec<DrainEvent>, String> {
        Ok(Vec::new())
    }
}

struct BudgetRow(Mutex<Vec<conversion_native::phase::TimingRow>>);
impl EventSource for BudgetRow {
    fn drain(&self, _: u64, _: usize) -> Result<Vec<DrainEvent>, String> {
        Ok(Vec::new())
    }

    fn drain_timings(&self, _: u64) -> Vec<conversion_native::phase::TimingRow> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

#[test]
fn drainer_records_the_runs_timing_rows_once() {
    let sink = RecordingSink::default();
    let timing = Arc::new(Mutex::new(TimingReport::new()));
    let row = conversion_native::phase::TimingRow {
        name: "convert_gamebryo_nifs:budget".into(),
        elapsed_seconds: 1.5,
        fields: vec![("admissions".into(), json!(3)), ("largest_reservations_bytes".into(), json!([300, 200]))],
    };
    let source = BudgetRow(Mutex::new(vec![row]));
    let drainer = MultiRunDrainer::with_source(vec![7], &sink, 4.0, Some(timing.clone()), Box::new(source));
    drainer.drain_once(false);
    drainer.drain_once(false);
    let events = timing.lock().unwrap().events.clone();
    assert_eq!(
        events,
        [json!({"name": "convert_gamebryo_nifs:budget", "elapsed_seconds": 1.5, "admissions": 3, "largest_reservations_bytes": [300, 200]})]
    );
}

#[test]
fn drainer_event_cases() {
    let Some(root) = parity_dir() else { return };
    let dir = root.join("b7/cases/drainer");
    let mut checked = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let expected: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Some(events_in) = expected.get("events_in") else { continue };
        let sink = RecordingSink::default();
        let timing = Arc::new(Mutex::new(TimingReport::new()));
        let drainer = MultiRunDrainer::with_source(vec![1], &sink, 4.0, Some(timing.clone()), Box::new(NoEvents));
        for ev in events_in.as_array().unwrap() {
            if let Some(ev) = DrainEvent::from_value(ev) {
                drainer.dispatch(&ev);
            }
        }
        if let Some(report) = expected.get("pipeline_report_in").filter(|r| !r.is_null()) {
            drainer.reconcile_pipeline_report_value(report);
        }
        let state = drainer.state_snapshot();
        let describe = drainer.describe_active();
        let completed: Vec<Value> = drainer.drain_completed().into_iter().map(|(p, r)| json!([p, r])).collect();
        let actual = json!({
            "name": expected["name"],
            "events_in": events_in,
            "pipeline_report_in": expected["pipeline_report_in"],
            "runner_calls_out": runner_calls(sink.events()),
            "dispatch_errors": [],
            "timing_rows": timing_rows(&timing),
            "state": state,
            "describe_active": describe,
            "drain_completed_after": completed,
            "failure_logs_drained": drainer.drain_failure_logs(),
        });
        assert_eq!(actual, expected, "{}", path.display());
        checked += 1;
    }
    assert!(checked >= 8, "only {checked} drainer cases found");
}

#[test]
fn begin_wave_resets_reporting() {
    let Some(expected) = golden("cases/drainer/begin_wave_resets_reporting.json") else { return };
    let sink = RecordingSink::default();
    let drainer = MultiRunDrainer::with_source(vec![], &sink, 4.0, None, Box::new(NoEvents));
    let completed = |n: u32| DrainEvent::Completed { phase: "a".into(), report: json!({"assets_written": n}) };
    let take = |d: &MultiRunDrainer| -> Value { d.drain_completed().into_iter().map(|(p, r)| json!([p, r])).collect() };
    drainer.dispatch(&completed(1));
    let first = take(&drainer);
    drainer.dispatch(&completed(2));
    let second = take(&drainer);
    drainer.begin_wave(["a"]);
    drainer.dispatch(&completed(3));
    let third = take(&drainer);
    let actual = json!({"name": "begin_wave_resets_reporting", "steps": [
        ["after_first_complete", first],
        ["second_complete_same_wave_suppressed", second],
        ["after_begin_wave", third],
    ]});
    assert_eq!(actual, expected);
}

struct Queued {
    queues: Mutex<Vec<(u64, Vec<DrainEvent>)>>,
    calls: Mutex<Vec<(u64, usize)>>,
}

impl EventSource for Queued {
    fn drain(&self, run_id: u64, max: usize) -> Result<Vec<DrainEvent>, String> {
        self.calls.lock().unwrap().push((run_id, max));
        let mut queues = self.queues.lock().unwrap();
        let queue = &mut queues.iter_mut().find(|(id, _)| *id == run_id).unwrap().1;
        let take = max.min(queue.len());
        Ok(queue.drain(..take).collect())
    }
}

fn drain_once_case(exhaust: bool) {
    let name = format!("drain_once_exhaust_{exhaust}");
    let Some(expected) = golden(&format!("cases/drainer/{name}.json")) else { return };
    let events = (0..300).map(|i| DrainEvent::Log { level: "INFO".into(), message: format!("m{i}") }).collect();
    let source = Arc::new(Queued { queues: Mutex::new(vec![(1, events), (2, vec![])]), calls: Mutex::default() });
    struct Shared(Arc<Queued>);
    impl EventSource for Shared {
        fn drain(&self, run_id: u64, max: usize) -> Result<Vec<DrainEvent>, String> {
            self.0.drain(run_id, max)
        }
    }
    let sink = RecordingSink::default();
    let drainer = MultiRunDrainer::with_source(vec![1, 2], &sink, 4.0, None, Box::new(Shared(source.clone())));
    drainer.drain_once(exhaust);
    let logs: Vec<Value> = sink.events().iter().map(|e| e["message"].clone()).collect();
    let calls: Vec<Value> = source.calls.lock().unwrap().iter().map(|(r, n)| json!([r, n])).collect();
    let actual = json!({
        "name": name,
        "native_calls": calls,
        "log_messages_forwarded": logs.len(),
        "first": logs.first(),
        "last": logs.last(),
    });
    assert_eq!(actual, expected);
}

#[test]
fn drain_once_batches() {
    drain_once_case(false);
    drain_once_case(true);
}

#[test]
fn run_loop_stops_and_drains() {
    let sink = RecordingSink::default();
    let events = vec![DrainEvent::Log { level: "INFO".into(), message: "late".into() }];
    let source = Queued { queues: Mutex::new(vec![(1, events)]), calls: Mutex::default() };
    let drainer = MultiRunDrainer::with_source(vec![1], &sink, 1000.0, None, Box::new(source));
    std::thread::scope(|s| {
        s.spawn(|| drainer.run_loop());
        std::thread::sleep(Duration::from_millis(30));
        drainer.stop();
    });
    assert_eq!(sink.events().len(), 1);
}

#[test]
fn run_state_file() {
    let Some(expected) = golden("cases/drainer/run_state.json") else { return };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run_state.json");
    let sink = RecordingSink::default();
    let drainer = MultiRunDrainer::with_source(vec![], &sink, 4.0, None, Box::new(NoEvents));

    let idle = RunStateMirror::new(&path, || None, Duration::from_secs(30));
    idle.write_now();
    let idle_state: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(idle_state["stage"], expected["idle_no_drainer_no_label"]["stage"]);
    assert_eq!(idle_state["counters"], expected["idle_no_drainer_no_label"]["counters"]);
    assert_eq!(idle_state["status"], "running");

    let mirror = RunStateMirror::new(&path, || Some("Convert Terrain".into()), Duration::from_secs(30));
    mirror.set_drainer(drainer.shared_state());
    for stage in ["convert_nifs_v2", "convert_btos_v2"] {
        drainer.dispatch(&DrainEvent::StageStarted { stage: stage.into() });
    }
    drainer.dispatch(&DrainEvent::Progress { phase: "convert_nifs_v2".into(), current: 3, total: 9, item: "a".into() });
    mirror.start();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\n \"status\""), "indent=1 expected: {text}");
    let state: Value = serde_json::from_str(&text).unwrap();
    let mut keys: Vec<&String> = state.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(json!(keys), expected["keys"]);
    let want = &expected["with_active_stages"];
    assert_eq!(state["status"], want["status"]);
    assert_eq!(state["stage"], want["stage"]);
    assert_eq!(state["counters"], want["counters"]);
    assert!(state["rss_bytes"].is_u64());
    for key in ["started_at", "updated_at"] {
        let stamp = state[key].as_str().unwrap();
        assert!(stamp.ends_with("+00:00") && stamp.len() == "2026-01-01T00:00:00.000+00:00".len(), "{stamp}");
    }

    mirror.finish("done");
    let done: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(done["status"], expected["after_finish_done"]["status"]);
    assert_eq!(done["stage"], expected["after_finish_done"]["stage"]);
}

#[test]
fn run_state_counters_add_up_repeated_stage_passes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run_state.json");
    let sink = RecordingSink::default();
    let drainer = MultiRunDrainer::with_source(vec![], &sink, 4.0, None, Box::new(NoEvents));
    let mirror = RunStateMirror::new(&path, || None, Duration::from_secs(30));
    mirror.set_drainer(drainer.shared_state());
    let nifs = || "convert_nifs_v2".to_string();
    let pass = |done: u64| {
        drainer.begin_wave(["convert_nifs_v2"]);
        drainer.dispatch(&DrainEvent::StageStarted { stage: nifs() });
        drainer.dispatch(&DrainEvent::Progress { phase: nifs(), current: done / 2, total: done, item: String::new() });
        drainer.dispatch(&DrainEvent::StageCompleted { stage: nifs(), items_done: done, items_failed: 0, elapsed_ms: None });
    };
    pass(70);
    pass(5);
    mirror.write_now();
    let state: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(state["counters"]["convert_nifs_v2"], 75);
}

#[test]
fn wave_report_goldens() {
    let Some(root) = parity_dir() else { return };
    let mut checked = 0;
    for entry in std::fs::read_dir(root.join("b7/cases/summary_merge")).unwrap() {
        let path = entry.unwrap().path();
        let case: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let (Some(phase), Some(report)) = (case.get("phase"), case.get("report_in")) else { continue };
        // copy_textures has no stage in the current asset path.
        if phase == retired_convert::RETIRED_STAGE || phase == "copy_textures" {
            continue;
        }
        let mut summary = ConversionSummary::default();
        merge_wave_report_into_summary(&mut summary, phase.as_str().unwrap(), report);
        assert_eq!(nonzero_counters(&summary), case["summary_delta"], "{}", path.display());
        checked += 1;
    }
    assert_eq!(checked, 17, "wave_report case count (19 less the retired convert_btos_v2 and copy_textures cases)");
}

#[test]
fn the_textures_run_gets_the_mods_folders_and_the_games_plugins() {
    use std::path::PathBuf;
    use bacup_driver::unified::signals::AssetSeed;
    use bacup_driver::unified::waves::runs::{AssetRuns, WaveRunNeeds};
    use bacup_driver::unified::waves::track::asset_runs_params;

    let (roots, masters) = (vec![PathBuf::from("mod")], vec![PathBuf::from("Starfield.esm")]);
    let mut seed = AssetSeed { user_mod: true, user_mod_asset_roots: roots.clone(), user_mod_base_masters: masters.clone(), ..AssetSeed::default() };
    seed.conversion.source_game = "starfield".into();
    seed.conversion.target_game = "fo4".into();
    seed.conversion.output_plugin_name = "Out.esp".into();
    let needs = WaveRunNeeds { textures_or_materials: true, nifs: true, ..Default::default() };
    let runs = AssetRuns::create(&asset_runs_params(&seed, Some(1)).unwrap(), needs, None).unwrap();
    let run = runs.textures.as_ref().unwrap().owned().run.lock().unwrap();
    assert_eq!((&run.config.user_mod_asset_roots, &run.config.user_mod_base_masters), (&roots, &masters));
    let nifs = runs.nifs.as_ref().unwrap().owned().run.lock().unwrap();
    assert_eq!(nifs.config.user_mod_asset_roots, roots, "the model step copies the mod's own .ssf files");
}

#[test]
fn asset_runs_create_cancel_drop() {
    use bacup_driver::unified::waves::runs::{AssetRuns, AssetRunsParams, WaveRunNeeds};
    use conversion_native::game::Game;

    let dir = tempfile::tempdir().unwrap();
    let params = AssetRunsParams {
        source: Game::Fo76,
        target: Game::Fo4,
        output_plugin_name: "Out.esm".into(),
        is_whole_plugin: true,
        user_mod: false,
        conversion_workers: Some(1),
        native_assets: false,
        replace_fo4_materials: false,
        base_asset_namespace: String::new(),
        base_asset_relocation_mesh_roots: vec![],
        target_data_dir: None,
        target_extracted_dir: None,
        additional_source_asset_roots: vec![],
        converted_master_archives: vec![],
        user_mod_asset_roots: vec![],
        user_mod_base_masters: vec![],
        source_data_dir: None,
        relocation_from_record_run: false,
        relocation_source_plugin: None,
        mod_path: Some(dir.path().to_path_buf()),
    };
    let needs = WaveRunNeeds { havok_or_drivers: true, sounds: true, ..Default::default() };
    let attached = Mutex::new(Vec::new());
    let attach = |run: &conversion_native::run::OwnedRun| {
        attached.lock().unwrap().push(run.id());
        Ok(())
    };
    let mut runs = AssetRuns::create(&params, needs, Some(&attach)).unwrap();
    let ids = runs.run_ids();
    assert_eq!(ids.len(), 2);
    assert!(runs.textures.is_none() && runs.nifs.is_none());
    assert!(attached.lock().unwrap().is_empty(), "havok inventory only when havok proper is needed");
    let handles = runs.event_handles();
    runs.cancel_all();
    runs.drop_all();
    assert!(runs.run_ids().is_empty());
    assert!(handles.iter().all(|(_, run)| run.upgrade().is_none()), "dropped runs are gone");
}

#[test]
fn planning_summary_fold() {
    let Some(case) = golden("cases/summary_merge/asset_planning_fields_fold.json") else { return };
    let mut planning = ConversionSummary::default();
    let mut aggregate = ConversionSummary { nifs_failed: 7, textures_total: 2, ..Default::default() };
    let fields = case["planning_in"].as_object().unwrap();
    macro_rules! set {
        ($($name:ident),*) => { $( planning.$name = fields[stringify!($name)].as_u64().unwrap(); )* };
    }
    set!(
        nifs_total, nifs_base_game_skipped, nifs_failed,
        textures_total, textures_base_game_skipped, textures_failed, materials_total,
        materials_base_game_skipped, materials_failed, havok_total, havok_base_game_skipped, havok_failed,
        animations_total, animations_base_game_skipped, animations_failed, audio_total,
        audio_base_game_skipped, audio_failed
    );
    merge_asset_planning_summary(&mut aggregate, &planning);
    assert_eq!(nonzero_counters(&aggregate), retired_convert::stripped(case["aggregate_delta"].clone()));
}

/// A native-like source whose bounded event channel dropped everything past what it delivered.
struct LossyChannel {
    failure_logs: Mutex<Vec<String>>,
}

impl EventSource for LossyChannel {
    fn drain(&self, _: u64, _: usize) -> Result<Vec<DrainEvent>, String> {
        Ok(Vec::new())
    }
    fn lossless_failure_logs(&self) -> bool {
        true
    }
    fn drain_failure_logs(&self, _: u64) -> Vec<String> {
        std::mem::take(&mut self.failure_logs.lock().unwrap())
    }
}

#[test]
fn failure_burst_beyond_the_event_queue_reaches_the_summary() {
    let lines: Vec<String> = (0..3000).map(|i| format!("[WARN] NIF not found: meshes/x{i}.nif")).collect();
    let sink = RecordingSink::default();
    let source = LossyChannel { failure_logs: Mutex::new(lines) };
    let drainer = MultiRunDrainer::with_source(vec![1], &sink, 4.0, None, Box::new(source));
    // The one WARN the channel did deliver is logged but not counted a second time.
    drainer.dispatch(&DrainEvent::Log { level: "WARN".into(), message: "NIF not found: meshes/x0.nif".into() });
    drainer.drain_once(false);
    let failure_lines = drainer.drain_failure_logs();
    assert_eq!(failure_lines.len(), 3000);
    let mut result = RunResult::default();
    merge_asset_failure_logs(&mut result, &failure_lines);
    assert_eq!(result.failed_nifs.len(), 3000);
    assert_eq!(result.failed_nifs[2999], "meshes/x2999.nif");
}

#[test]
fn failure_log_merge() {
    let Some(case) = golden("cases/summary_merge/asset_failure_logs_merge_unique.json") else { return };
    let lines: Vec<String> = serde_json::from_value(case["lines_in"].clone()).unwrap();
    let preexisting = serde_json::from_value(case["preexisting_failed_nifs"].clone()).unwrap();
    let mut result = RunResult { failed_nifs: preexisting, ..Default::default() };
    merge_asset_failure_logs(&mut result, &lines);
    assert_eq!(json!(result.failed_nifs), case["failed_nifs"]);
    assert_eq!(json!(result.failed_textures), case["failed_textures"]);
    assert_eq!(json!(result.failed_bgsms), case["failed_bgsms"]);
}
