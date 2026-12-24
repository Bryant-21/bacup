//! `resume/*` goldens. `run_resume_from_phase` callees are recorded through `ResumeStep`.
#![recursion_limit = "256"]

mod regen_common;
mod retired_convert;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bacup_driver::LodMode;
use bacup_driver::api::ResumePhase;
use bacup_driver::model::models::PhaseSelection;
use bacup_driver::model::source_pairs::get_pair_by_id;
use bacup_driver::regen::existing_post::post_slice;
use bacup_driver::regen::resume::{
    ResumeArgs, ResumeStep, existing_plugin_paths, require_existing_plugins, resume_phase_selection,
    run_resume_from_phase, run_resume_with,
};
use bacup_driver::regen::{RegenError, RegenOptions, RegenPaths, RegenResult, SharedTiming};
use bacup_driver::util::timing_report::TimingReport;
use serde_json::{Value, json};

use regen_common::{FakeRegenBackend, RecordingSink, parity_dir, temp_root, write_file};

fn resume_dir() -> Option<PathBuf> {
    let parity = parity_dir()?;
    let b8 = if parity.join("b8").is_dir() { parity.join("b8") } else { parity };
    Some(b8.join("cases/resume"))
}

fn read_json(name: &str) -> Option<Value> {
    let path = resume_dir()?.join(name);
    Some(retired_convert::stripped(serde_json::from_str(&std::fs::read_to_string(path).expect("read golden")).expect("parse golden")))
}

fn error_json(error: &RegenError) -> Value {
    let (kind, text) = match error {
        RegenError::Invalid(text) => ("ValueError", text.clone()),
        RegenError::NotFound(text) => ("FileNotFoundError", text.clone()),
        other => panic!("unexpected error kind: {other}"),
    };
    json!({"error_type": kind, "error": text})
}

fn parse_phase(text: &str) -> Option<ResumePhase> {
    serde_json::from_value(Value::String(text.into())).ok()
}

fn outcome<T: serde::Serialize>(result: Result<T, RegenError>) -> Value {
    match result {
        Ok(value) => json!({"ok": value}),
        Err(error) => error_json(&error),
    }
}

fn unrooted(value: Value, root: &Path) -> Value {
    match value {
        Value::String(text) => {
            let root_text = root.to_string_lossy().replace('\\', "/");
            Value::String(text.replace('\\', "/").replace(&root_text, "<ROOT>"))
        }
        Value::Array(items) => Value::Array(items.into_iter().map(|item| unrooted(item, root)).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(key, item)| (key, unrooted(item, root))).collect()),
        other => other,
    }
}

fn paths_for(root: &Path) -> RegenPaths {
    let source_data = root.join("src").join("Data");
    std::fs::create_dir_all(&source_data).unwrap();
    std::fs::create_dir_all(root.join("src_extracted")).unwrap();
    let mut paths = RegenPaths::new(
        root.join("src_extracted"),
        source_data,
        root.join("Fallout4").join("Data"),
        root.join("Fallout4").join("CreationKitCustom.ini"),
        root.join("Fallout4Custom.ini"),
        root.join("Fallout4.ini"),
        root.join("mods").join("SeventySix"),
    );
    paths.target_extracted_dir = Some(root.join("fo4_extracted"));
    paths.resource_dir = Some(root.join("resource"));
    paths
}

#[test]
fn phase_selection_matches_golden() {
    let Some(golden) = read_json("phase_selection.json") else { return };
    let custom = PhaseSelection {
        lod_mode: LodMode::HybridAtlas,
        build_precombines: false,
        generate_previs: true,
        ..PhaseSelection::default()
    };
    let mut checked = 0;
    for (key, expected) in golden.as_object().unwrap() {
        let Some((phase, variant)) = key.split_once('|') else { continue };
        let input = if variant == "custom" { custom.clone() } else { PhaseSelection::default() };
        let before = input.clone();
        assert_eq!(outcome(resume_phase_selection(parse_phase(phase).unwrap(), &input)), *expected, "{key}");
        assert_eq!(input, before, "{key}: input mutated");
        checked += 1;
    }
    assert_eq!(checked, 33);
}

#[test]
fn existing_plugin_checks_match_golden() {
    let Some(golden) = read_json("existing_plugins.json") else { return };
    let root = temp_root();
    let paths = paths_for(root.path());
    write_file(&paths.output_root, "SeventySix.esm", b"TES4");
    let names = |list: &[&str]| list.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
    let rooted = |value: Value| unrooted(value, root.path());

    let stripped = existing_plugin_paths(&paths, &names(&["SeventySix.esm", "sub/dir/Other.esm"]));
    assert_eq!(rooted(json!(stripped)), golden["existing_plugin_paths_strips_dirs"]);
    let cases = [
        ("require_ok", names(&["SeventySix.esm"]), ResumePhase::Nifs),
        ("require_missing_label", names(&["SeventySix.esm", "Nope.esm"]), ResumePhase::Nifs),
        ("require_missing_two", names(&["A.esm", "B.esm"]), ResumePhase::Lodgen),
        // An unknown phase never reaches this check, so `require_missing_unknown_phase_key` has no Rust case.
    ];
    for (key, plugins, phase) in cases {
        let actual = outcome(require_existing_plugins(&paths, &plugins, phase).map(|()| Value::Null));
        assert_eq!(rooted(actual), golden[key], "{key}");
    }
}

#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<Value>>,
    asset: Option<RegenResult>,
    post: Option<RegenResult>,
}

fn clone_result(result: &Option<RegenResult>) -> RegenResult {
    result.clone().expect("scripted result")
}

fn summary(result: &RegenResult) -> Value {
    json!({"exit_code": result.exit_code, "deployed": result.deployed, "failures": result.failures, "warnings": result.warnings})
}

impl Recorder {
    fn run(&self, step: ResumeStep<'_>) -> Result<RegenResult, RegenError> {
        match step {
            ResumeStep::Full(options, args) => {
                self.calls.lock().unwrap().push(json!({
                    "call": "run_full_regen",
                    "options": serde_json::to_value(&options).unwrap(),
                    "phases": serde_json::to_value(&args.phases).unwrap(),
                    "pair_id": args.pair.map(|pair| pair.pair_id.as_str()),
                    "lod_settings": args.lod_settings,
                    "lod_worldspaces": args.lod_worldspaces,
                    "timing_given": args.timing.is_some(),
                }));
                Ok(clone_result(&self.asset))
            }
            ResumeStep::Post(options, args) => {
                self.calls.lock().unwrap().push(json!({
                    "call": "_run_existing_post_phases",
                    "options": serde_json::to_value(options).unwrap(),
                    "start_phase": args.start_phase.as_str(),
                    "stages": post_slice(args.start_phase).iter().map(|stage| stage.label()).collect::<Vec<_>>(),
                    "plugin_names": args.plugin_names,
                    "pair_id": args.pair_id.as_str(),
                    "lod_settings": args.lod_settings,
                    "lod_worldspaces": args.lod_worldspaces,
                    "timing_given": args.timing.is_some(),
                }));
                Ok(clone_result(&self.post))
            }
            ResumeStep::Deploy(plugin_names, options, timing) => {
                self.calls.lock().unwrap().push(json!({
                    "call": "deploy_existing",
                    "options": serde_json::to_value(options).unwrap(),
                    "plugin_names": plugin_names,
                    "timing_given": timing.is_some(),
                }));
                Ok(RegenResult { deployed: true, ..clone_result(&self.post) })
            }
        }
    }
}

fn result_from(root: &Path, v: &Value) -> RegenResult {
    let texts = |key: &str| v[key].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_owned()).collect();
    RegenResult {
        exit_code: v["exit_code"].as_i64().unwrap() as i32,
        output_root: root.join("mods").join("SeventySix"),
        elapsed_seconds: 0.0,
        deployed: v["deployed"].as_bool().unwrap(),
        failures: texts("failures"),
        warnings: texts("warnings"),
    }
}

fn options_from(v: &Value) -> RegenOptions {
    RegenOptions {
        workers: v["workers"].as_u64().map(|n| n as usize),
        continue_on_error: v["continue_on_error"].as_bool().unwrap(),
        deploy: v["deploy"].as_bool().unwrap(),
        lod_mode: serde_json::from_value::<LodMode>(Value::from(v["lod_mode"].as_str().unwrap())).unwrap(),
        ..RegenOptions::default()
    }
}

/// The normal run's order (finalize: MODT, TERM, cell offsets; then the post table), sliced
/// from the start stage. The captured goldens predate this field, so the order is pinned here.
fn expected_stages(start: &str) -> Value {
    const ORDER: [&str; 6] = [
        "Regenerate MODT",
        "Rebuild Cell Offsets",
        "Build Precombines",
        "Generate Previs",
        "Finalize Pip-Boy Map",
        "Generate AnimTextData",
    ];
    let first = match start {
        "modt" => 0,
        "offsets" => 1,
        "precombine" => 2,
        "previs" => 3,
        "animtext" => 5,
        _ => return json!([]),
    };
    json!(ORDER[first..])
}

/// The golden's call record, reduced to the fields `Recorder` captures.
fn expected_call(call: &Value, root: &Path) -> Value {
    let kwargs = &call["kwargs"];
    let timing_given = !kwargs["timing_report"].is_null();
    let reduce = |fields: &[(&str, Value)]| {
        let mut out = serde_json::Map::new();
        out.insert("call".into(), call["call"].clone());
        out.insert("timing_given".into(), json!(timing_given));
        for (key, value) in fields {
            out.insert((*key).into(), value.clone());
        }
        Value::Object(out)
    };
    let _ = root;
    match call["call"].as_str().unwrap() {
        "run_full_regen" => reduce(&[
            ("options", call["args"][1].clone()),
            ("phases", kwargs["phases"].clone()),
            ("pair_id", kwargs["pair"]["pair_id"].clone()),
            ("lod_settings", kwargs["lod_settings"].clone()),
            ("lod_worldspaces", kwargs["lod_worldspaces"].clone()),
        ]),
        "_run_existing_post_phases" => reduce(&[
            ("options", call["args"][1].clone()),
            ("start_phase", kwargs["start_phase"].clone()),
            ("stages", expected_stages(kwargs["start_phase"].as_str().unwrap())),
            ("plugin_names", kwargs["plugin_names"].clone()),
            ("pair_id", kwargs["pair_id"].clone()),
            ("lod_settings", kwargs["lod_settings"].clone()),
            ("lod_worldspaces", kwargs["lod_worldspaces"].clone()),
        ]),
        "deploy_existing" => reduce(&[("options", kwargs["options"].clone()), ("plugin_names", kwargs["plugin_names"].clone())]),
        other => panic!("unknown call {other}"),
    }
}

#[test]
fn dispatch_cases_match_golden() {
    let Some(golden) = read_json("dispatch.json") else { return };
    let lod_settings = json!({"global": {"worldspaces": ["APPALACHIA"]}});
    let (mut checked, mut skipped) = (0, 0);
    for (name, case) in golden.as_object().unwrap() {
        let inputs = &case["inputs"];
        let root = temp_root();
        let paths = paths_for(root.path());
        std::fs::create_dir_all(&paths.output_root).unwrap();
        let plugin_names: Option<Vec<String>> = inputs["plugin_names"]
            .as_array()
            .map(|list| list.iter().map(|n| n.as_str().unwrap().to_owned()).collect());
        if inputs["plugin_present"].as_bool().unwrap() {
            for plugin in plugin_names.clone().unwrap_or_else(|| vec!["SeventySix.esm".into()]) {
                write_file(&paths.output_root, &plugin, b"TES4");
            }
        }
        let recorder = Recorder {
            asset: Some(result_from(root.path(), &inputs["asset_result"])),
            post: Some(result_from(root.path(), &inputs["post_result"])),
            ..Recorder::default()
        };
        let sink = RecordingSink::default();
        let with_lod = name.starts_with("lod_settings_pass_through");
        let timing: Option<SharedTiming> = (name != "no_timing_report").then(|| Arc::new(Mutex::new(TimingReport::new())));
        // Phases are typed at the edge, so alias spellings and unknown names are rejected.
        let Some(start_phase) = parse_phase(inputs["start_phase"].as_str().unwrap()) else {
            skipped += 1;
            continue;
        };
        let start_phase: Result<ResumePhase, RegenError> = Ok(start_phase);
        let args = |start_phase| ResumeArgs {
            pair: inputs["pair"].as_str().map(|id| get_pair_by_id(id).unwrap()),
            start_phase,
            phases: PhaseSelection::default(),
            lod_settings: with_lod.then(|| lod_settings.clone()),
            lod_worldspaces: with_lod.then(|| vec!["APPALACHIA".to_owned()]),
            timing,
            plugin_names,
        };
        let result = start_phase.and_then(|phase| run_resume_with(&paths, options_from(&inputs["options"]), args(phase), &sink, &|step| recorder.run(step)));

        let actual = match result {
            Ok(result) => json!({"ok": summary(&result)}),
            Err(error) => error_json(&error),
        };
        let expected = match case["result"].get("ok") {
            Some(ok) => json!({"ok": {
                "exit_code": ok["exit_code"], "deployed": ok["deployed"], "failures": ok["failures"], "warnings": ok["warnings"]}}),
            None => case["result"].clone(),
        };
        let (actual, expected) = (unrooted(actual, root.path()), unrooted(expected, root.path()));
        assert_eq!(actual, expected, "{name}: result");

        let expected_calls: Vec<Value> = case["calls"].as_array().unwrap().iter().map(|c| expected_call(c, root.path())).collect();
        assert_eq!(*recorder.calls.lock().unwrap(), expected_calls, "{name}: calls");

        let messages: Vec<Value> = sink.events().iter().map(|event| event["message"].clone()).collect();
        let expected_messages: Vec<Value> = case["events"].as_array().unwrap().iter().map(|e| e["message"].clone()).collect();
        assert_eq!(messages, expected_messages, "{name}: log events");
        checked += 1;
    }
    assert_eq!((checked, skipped), (44, 3));
}

#[test]
fn real_dispatch_refuses_missing_plugin_before_any_backend_call() {
    let root = temp_root();
    let paths = paths_for(root.path());
    let backend = FakeRegenBackend::default();
    let sink = RecordingSink::default();
    let args = ResumeArgs {
        pair: None,
        start_phase: ResumePhase::Pack,
        phases: PhaseSelection::default(),
        lod_settings: None,
        lod_worldspaces: None,
        timing: None,
        plugin_names: None,
    };
    let error = run_resume_from_phase(&paths, RegenOptions::default(), args, &sink, &backend).unwrap_err();
    assert!(matches!(&error, RegenError::NotFound(text) if text.starts_with("Resume from Pack BA2 requires")), "{error}");
    assert!(backend.calls().is_empty());
}

#[test]
fn post_slice_follows_the_normal_run_order() {
    for (phase, name) in [
        (ResumePhase::Modt, "modt"),
        (ResumePhase::Offsets, "offsets"),
        (ResumePhase::Precombine, "precombine"),
        (ResumePhase::Previs, "previs"),
        (ResumePhase::Animtext, "animtext"),
        (ResumePhase::Lodgen, "lodgen"),
        (ResumePhase::Pack, "pack"),
    ] {
        let labels: Vec<Value> = post_slice(phase).iter().map(|stage| json!(stage.label())).collect();
        assert_eq!(Value::Array(labels), expected_stages(name), "{name}");
    }
}
