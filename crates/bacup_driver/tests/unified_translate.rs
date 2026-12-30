mod unified_common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use unified_common::{RecordingSink, parity_dir};
use bacup_driver::model::models::{
    ConversionDecision, ConversionDecisionKind, ConversionSummary, ConvertedPluginRegistry, FnvTranslationGap,
    FnvGapKind, RunResult,
};
use bacup_driver::unified::error::{UnifiedError, UnifiedResult};
use bacup_driver::unified::record::summary::{
    RunResultInputs, count_v2_skips, failed_material_paths, failed_paths, merge_run_result, merge_summary,
    translated_counts,
};
use bacup_driver::unified::record::translate::{
    TranslateHooks, TranslateInput, TranslateRun, apply_registry_mappings, emit_equipment_condition_catalog,
    translate_records, update_registry,
};
use bacup_driver::unified::record::validate::{
    ValidationTarget, check_output_runtime_hazards_with, report_validation, validation_issue_text,
};
use conversion_native::phase::{PhaseId, PhaseReport};
use esp_authoring_core::editor::hazards::{FO4_TARGET_SHAPE_PROFILE, RuntimeHazard, RuntimeHazardReport};
use esp_authoring_core::editor::validate::{Issue, IssueCategory, Severity};
use serde_json::{Value, json};

fn lines(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn golden(relative: &str) -> Option<Value> {
    let path = parity_dir()?.join("b7").join(relative);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    Some(serde_json::from_str(&text).unwrap())
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
}

#[test]
fn failed_paths_collects_warn_and_legacy_error_not_found_lines() {
    let log = lines(&[
        "[WARN] NIF not found: Meshes/a.nif: source path did not resolve",
        "[ERROR] NIF failed: Meshes/b.nif -> boom",
        "[INFO] NIF: unrelated",
    ]);
    let result = failed_paths(&log, "NIF");
    assert!(result.contains(&"Meshes/a.nif".to_owned()));
    assert!(result.iter().any(|item| item.starts_with("Meshes/b.nif")));

    let legacy = lines(&["[ERROR] Texture not found: Textures/x.dds: missing"]);
    assert_eq!(failed_paths(&legacy, "Texture"), vec!["Textures/x.dds"]);

    let material = lines(&["[WARN] Material not found: Materials/x.bgsm: missing"]);
    assert!(failed_material_paths(&material).contains(&"Materials/x.bgsm: missing".to_owned()));
}

#[test]
fn failure_log_parsers_match_golden() {
    let Some(case) = golden("cases/summary_merge/failure_log_parsers.json") else { return };
    let log = strings(&case["lines_in"]);
    assert_eq!(failed_paths(&log, "NIF"), strings(&case["failed_nifs"]));
    assert_eq!(failed_paths(&log, "Texture"), strings(&case["failed_textures"]));
    assert_eq!(failed_material_paths(&log), strings(&case["failed_materials"]));
}

#[test]
fn translated_counts_match_golden() {
    let stats = json!({"by_signature": {
        "WEAP": {"translated": 3}, "ARMO": {"translated": 0}, "NPC_": {"translated": 2}, "BAD": 5}});
    let out = translated_counts(&stats);
    assert!(translated_counts(&json!({})).is_empty());
    let Some(case) = golden("cases/summary_merge/translated_counts.json") else { return };
    assert_eq!(serde_json::to_value(&out).unwrap(), case["out"]);
    assert_eq!(case["empty"], json!({}));
}

fn decision(kind: ConversionDecisionKind, reason: &str, record_type: &str) -> ConversionDecision {
    ConversionDecision {
        kind,
        record_type: record_type.into(),
        field: String::new(),
        reason: reason.into(),
        source_value: Value::Null,
        target_value: Value::Null,
    }
}

#[test]
fn count_v2_skips_match_golden() {
    use ConversionDecisionKind::{ExplicitDrop, UnmappedDrop};
    let decisions = [
        decision(ExplicitDrop, "v2_deferred", "WEAP"),
        decision(ExplicitDrop, "fnv_legacy_scripting_deferred", "NPC_"),
        decision(ExplicitDrop, "other", "ARMO"),
        decision(ExplicitDrop, "v2_deferred", "WEAP"),
        decision(ExplicitDrop, "v2_deferred", "LVLI"),
        decision(UnmappedDrop, "v2_deferred", "KYWD"),
        decision(ExplicitDrop, "v2_deferred", ""),
    ];
    let out = serde_json::to_value(count_v2_skips(&decisions)).unwrap();
    let Some(case) = golden("cases/summary_merge/count_v2_skips.json") else { return };
    assert_eq!(out, case["out"]);
}

#[test]
fn record_summary_merge_matches_golden() {
    let mut aggregate = ConversionSummary { nifs_failed: 1, esp_built: false, ..ConversionSummary::default() };
    let gap = FnvTranslationGap {
        function_or_av: "gap1".into(),
        kind: FnvGapKind::Function,
        affected_records: vec![],
        sample_record_eid: String::new(),
    };
    let first = ConversionSummary {
        nifs_failed: 2,
        esp_built: true,
        fnv_translation_gaps: vec![gap],
        ..ConversionSummary::default()
    };
    merge_summary(&mut aggregate, &first);
    merge_summary(&mut aggregate, &ConversionSummary { nifs_failed: 3, ..ConversionSummary::default() });
    assert_eq!(aggregate.nifs_failed, 6);
    assert!(aggregate.esp_built);
    assert_eq!(aggregate.fnv_translation_gaps.len(), 1);
    let Some(case) = golden("cases/summary_merge/record_summary_merge.json") else { return };
    let delta = &case["aggregate_delta"];
    assert_eq!(delta["nifs_failed"], json!(aggregate.nifs_failed));
    assert_eq!(delta["esp_built"], json!(aggregate.esp_built));
    assert_eq!(delta["fnv_translation_gaps"], json!(["gap1"]));
}

#[test]
fn merge_run_result_accumulates_and_dedupes() {
    let mut run_result = RunResult::default();
    let log = lines(&[
        "[WARN] NIF not found: Meshes/a.nif",
        "[ERROR] Texture failed: Textures/t.dds: bad",
        "[ERROR] Material failed: Materials/m.bgsm: nope",
    ]);
    let native = json!({"by_signature": {"WEAP": {"translated": 2}}});
    let decisions = [decision(ConversionDecisionKind::ExplicitDrop, "v2_deferred", "WEAP")];
    let inputs = RunResultInputs {
        decisions: &decisions,
        native_translate_stats: &native,
        log_lines: &log,
        face_failed_form_keys: &lines(&["000001:A.esm"]),
        face_degraded_form_keys: &[],
        summary: None,
    };
    merge_run_result(&mut run_result, &inputs);
    merge_run_result(&mut run_result, &inputs);
    assert_eq!(run_result.decisions.len(), 2);
    assert_eq!(run_result.translated_counts["WEAP"], 4);
    assert_eq!(run_result.skipped_counts["WEAP"], 2);
    assert_eq!(run_result.failed_nifs, vec!["Meshes/a.nif"]);
    assert_eq!(run_result.failed_textures, vec!["Textures/t.dds: bad"]);
    assert_eq!(run_result.failed_bgsms, vec!["Materials/m.bgsm: nope"]);
    assert_eq!(run_result.failed_faces, vec!["000001:A.esm"]);
}

struct FakeRun {
    calls: Mutex<Vec<String>>,
    reports: HashMap<&'static str, PhaseReport>,
    catalog: Option<(PathBuf, Value)>,
    registry_calls: Mutex<Vec<HashMap<String, String>>>,
}

impl FakeRun {
    fn new() -> Self {
        Self { calls: Mutex::default(), reports: HashMap::new(), catalog: None, registry_calls: Mutex::default() }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl TranslateRun for FakeRun {
    fn run_phase(&self, phase: PhaseId, _: &Path, _: Option<&Path>, _: Value) -> UnifiedResult<PhaseReport> {
        let phase = phase.name();
        self.calls.lock().unwrap().push(phase.to_owned());
        if phase == "emit_equipment_condition" {
            if let Some((path, body)) = &self.catalog {
                std::fs::create_dir_all(path.parent().unwrap())?;
                std::fs::write(path, body.to_string())?;
            }
            return Ok(PhaseReport { assets_written: 1, ..PhaseReport::default() });
        }
        Ok(self.reports.get(phase).cloned().unwrap_or_default())
    }

    fn apply_registry_mappings(&self, mappings: &HashMap<String, String>) -> UnifiedResult<usize> {
        self.registry_calls.lock().unwrap().push(mappings.clone());
        Ok(mappings.len())
    }

    fn id(&self) -> u64 {
        1
    }
}

#[test]
fn registry_update_requires_built_plugin_and_apply_skips_empty() {
    let mut registry = ConvertedPluginRegistry::default();
    let mappings = HashMap::from([("A:s.esm".to_owned(), Some("B:t.esm".to_owned())), ("C:s.esm".to_owned(), None)]);
    update_registry(&mut registry, false, true, &mappings);
    update_registry(&mut registry, true, false, &mappings);
    assert!(registry.resolutions.is_empty());
    update_registry(&mut registry, true, true, &mappings);
    assert_eq!(registry.resolutions.len(), 2);

    let run = FakeRun::new();
    apply_registry_mappings(Some(&run), &registry).unwrap();
    assert_eq!(run.registry_calls.lock().unwrap().as_slice(), &[HashMap::from([("A:s.esm".into(), "B:t.esm".into())])]);
    apply_registry_mappings(Some(&run), &ConvertedPluginRegistry::default()).unwrap();
    apply_registry_mappings(None, &registry).unwrap();
    assert_eq!(run.registry_calls.lock().unwrap().len(), 1);
}

fn catalog_path(root: &Path) -> PathBuf {
    root.join("F4SE/Plugins/B21_CND/Condition/SeventySix.esm.json")
}

#[test]
fn production_condition_catalog_rejects_source_only_diagnostic() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = FakeRun::new();
    run.catalog = Some((catalog_path(dir.path()), json!({"version": 1, "settings": {"mapping_available": false}})));
    let sink = RecordingSink::default();
    let err = emit_equipment_condition_catalog(&run, dir.path(), "SeventySix.esm", &sink).unwrap_err();
    assert!(err.to_string().contains("no live source-to-target mappings"), "{err}");
}

#[test]
fn condition_catalog_accepts_live_mappings_and_logs() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = FakeRun::new();
    run.catalog = Some((catalog_path(dir.path()), json!({"version": 1, "settings": {"mapping_available": true}})));
    let sink = RecordingSink::default();
    emit_equipment_condition_catalog(&run, dir.path(), "SeventySix.esm", &sink).unwrap();
    let events = sink.events();
    assert_eq!(events[0]["message"], "Equipment condition catalog: 1 file(s), 0 missing curve(s)");
}

fn hazard(message: &str) -> RuntimeHazard {
    RuntimeHazard {
        rule_id: "r".into(),
        message: message.into(),
        plugin_name: "FalloutNV.esm".into(),
        form_id: None,
        record_sig: None,
        subrecord_sig: None,
        path: None,
        severity: "error".into(),
        category: "c".into(),
    }
}

fn target<'a>(dir: &'a Path, masters: &'a [PathBuf]) -> ValidationTarget<'a> {
    ValidationTarget {
        mod_path: dir,
        output_plugin_name: "FalloutNV.esm",
        source_game: "fnv",
        target_game: "fo4",
        target_master_paths: masters,
        target_data_dir: None,
    }
}

#[test]
fn output_runtime_hazard_gate_fails_on_fo4_target_shape() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("FalloutNV.esm");
    std::fs::write(&output, b"plugin").unwrap();
    let sink = RecordingSink::default();
    let seen: Mutex<Vec<(PathBuf, String, String)>> = Mutex::default();
    let err = check_output_runtime_hazards_with(&target(dir.path(), &[]), &sink, |path, game, profile| {
        seen.lock().unwrap().push((path.to_path_buf(), game.into(), profile.into()));
        let mut report = RuntimeHazardReport::new("FalloutNV.esm", game, profile);
        report.hazards.push(hazard("IMAD TNAM is empty"));
        Ok(report)
    })
    .unwrap_err();
    assert!(err.to_string().contains("1 runtime hazard"), "{err}");
    assert_eq!(seen.lock().unwrap().as_slice(), &[(output, "fo4".to_owned(), FO4_TARGET_SHAPE_PROFILE.to_owned())]);
    let messages: Vec<String> =
        sink.events().iter().map(|e| e["message"].as_str().unwrap_or_default().to_owned()).collect();
    assert!(messages.contains(&"runtime hazard: IMAD TNAM is empty".to_owned()));
}

#[test]
fn hazard_gate_passes_clean_report_and_caps_listing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("FalloutNV.esm"), b"plugin").unwrap();
    let sink = RecordingSink::default();
    check_output_runtime_hazards_with(&target(dir.path(), &[]), &sink, |_, game, profile| {
        Ok(RuntimeHazardReport::new("FalloutNV.esm", game, profile))
    })
    .unwrap();

    let sink = RecordingSink::default();
    let err = check_output_runtime_hazards_with(&target(dir.path(), &[]), &sink, |_, game, profile| {
        let mut report = RuntimeHazardReport::new("FalloutNV.esm", game, profile);
        report.hazards = (0..30).map(|i| hazard(&format!("h{i}"))).collect();
        Ok(report)
    })
    .unwrap_err();
    assert!(err.to_string().contains("30 runtime hazard"));
    let events = sink.events();
    let listed = events.iter().filter(|e| e["message"].as_str().is_some_and(|m| m.starts_with("runtime hazard: h"))).count();
    assert_eq!(listed, 25);
    assert!(events.iter().any(|e| e["message"] == "runtime hazard: additional hazards omitted: 5"));
}

#[test]
fn combat_only_package_rule_fails_converted_packages_but_not_fo76_copies() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("FalloutNV.esm"), b"plugin").unwrap();
    let scan = |_: &Path, game: &str, profile: &str| {
        let mut report = RuntimeHazardReport::new("FalloutNV.esm", game, profile);
        report.hazards.push(RuntimeHazard { rule_id: "fo4-combat-only-package-in-npc-pkid".into(), ..hazard("hold") });
        Ok(report)
    };
    let fnv = check_output_runtime_hazards_with(&target(dir.path(), &[]), &RecordingSink::default(), scan);
    assert!(fnv.unwrap_err().to_string().contains("1 runtime hazard"));
    let fo76 = ValidationTarget { source_game: "fo76", ..target(dir.path(), &[]) };
    check_output_runtime_hazards_with(&fo76, &RecordingSink::default(), scan).unwrap();
}

#[test]
fn hazard_gate_requires_output_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let err = check_output_runtime_hazards_with(&target(dir.path(), &[]), &sink, |_, _, _| unreachable!()).unwrap_err();
    assert!(matches!(err, UnifiedError::Io(_)));
    assert!(err.to_string().contains("missing output plugin for runtime-hazard scan"));
}

fn issue(severity: Severity, message: &str, form_id: Option<u32>) -> Issue {
    Issue {
        severity,
        category: IssueCategory::FieldError,
        plugin_handle: 1,
        plugin_name: "FalloutNV.esm".into(),
        message: message.into(),
        form_id,
        path: None,
        signature: None,
    }
}

#[test]
fn validation_report_counts_caps_and_fails_on_error() {
    let dir = tempfile::tempdir().unwrap();
    let summary = Mutex::new(ConversionSummary::default());
    let sink = RecordingSink::default();
    let mut issues: Vec<Issue> = (0..27).map(|i| issue(Severity::Error, &format!("e{i}"), Some(0xABC))).collect();
    issues.push(issue(Severity::Warning, "w", None));
    issues.push(issue(Severity::Info, "i", None));
    let t = target(dir.path(), &[]);

    report_validation(&t, false, &summary, &sink, Instant::now(), issues.clone()).unwrap();
    let counts = {
        let guard = summary.lock().unwrap();
        (guard.validation_errors, guard.validation_warnings)
    };
    assert_eq!(counts, (27, 1));

    let err = report_validation(&t, true, &summary, &sink, Instant::now(), issues).unwrap_err();
    assert!(err.to_string().contains("output validation failed for FalloutNV.esm: 27 error(s), 1 warning(s)"));
    let events = sink.events();
    assert!(events.iter().any(|e| e["message"] == "validation: 00000ABC: e0"));
    assert!(events.iter().any(|e| e["message"] == "validation: additional errors omitted: 2"));
    assert_eq!(validation_issue_text(&issue(Severity::Error, "plain", None)), "plain");
}

#[derive(Default)]
struct FakeHooks {
    calls: Mutex<Vec<&'static str>>,
}

impl FakeHooks {
    fn note(&self, name: &'static str) -> UnifiedResult<()> {
        self.calls.lock().unwrap().push(name);
        Ok(())
    }
}

impl TranslateHooks for FakeHooks {
    fn prepare_skyrim_minimal_quest_actions(&self) -> UnifiedResult<()> {
        self.note("prepare_skyrim")
    }
    fn run_creature_dependency_plan(&self) -> UnifiedResult<()> {
        self.note("creature_plan")
    }
    fn compile_and_attach_skyrim_minimal_quests(&self) -> UnifiedResult<()> {
        self.note("compile_skyrim")
    }
    fn copy_skyrim_quest_runtime_assets(&self) -> UnifiedResult<()> {
        self.note("copy_skyrim")
    }
    fn run_fnv_legacy_phase(&self) -> UnifiedResult<()> {
        self.note("fnv_legacy")
    }
    fn plan_weapon_assets(&self) -> UnifiedResult<()> {
        self.note("weapon_assets")
    }
    fn run_creature_corpus_discovery(&self) -> UnifiedResult<()> {
        self.note("corpus")
    }
    fn apply_placed_record_position_offset(&self) -> UnifiedResult<()> {
        self.note("placed_offset")
    }
    fn emit_run_warnings_inline(&self) {
        let _ = self.note("warnings");
    }
}

fn input<'a>(source: &'a str, target: &'a str, dir: &'a Path) -> TranslateInput<'a> {
    TranslateInput {
        source_game: source,
        target_game: target,
        mod_path: dir,
        source_extracted_dir: Some(dir),
        terrain_graft_source: None,
        source_archive_dirs: &[],
        user_mod: false,
    }
}

fn run_with_reports() -> FakeRun {
    let mut run = FakeRun::new();
    run.reports.insert(
        "translate_v2",
        PhaseReport { records_changed: 10, records_dropped: 2, records_deferred: 1, warnings: 3, ..PhaseReport::default() },
    );
    run.reports.insert("emit_story_manager_subset", PhaseReport { records_added: 4, ..PhaseReport::default() });
    run
}

#[test]
fn fo76_translate_flow_orders_phases_and_folds_summary() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_with_reports();
    let hooks = FakeHooks::default();
    let sink = RecordingSink::default();
    let summary = Mutex::new(ConversionSummary::default());
    let outcome = translate_records(&input("fo76", "fo4", dir.path()), &run, &hooks, &sink, &summary).unwrap();

    assert_eq!(
        run.calls(),
        [
            "record_translation_maps",
            "translate_v2",
            "emit_story_manager_subset",
            "fixups_v2",
            "emit_objective_areas",
            "emit_fishing_catalog",
            "emit_gold_bullion",
            "emit_imagespace_data",
            "emit_reflection_volume_data",
            "emit_perk_cards",
            "emit_weapon_model_swaps",
            "emit_npc_stats_catalog",
            "emit_loading_screens_catalog",
            "rewrite_mswp_material_paths",
        ]
    );
    assert_eq!(
        hooks.calls.lock().unwrap().as_slice(),
        [
            "prepare_skyrim", "creature_plan", "compile_skyrim", "copy_skyrim", "warnings", "weapon_assets", "corpus",
            "warnings", "placed_offset"
        ]
    );
    assert_eq!(outcome.stats.records_translated, 10 + 4);
    assert_eq!(outcome.stats.records_dropped, 2);
    assert_eq!(summary.lock().unwrap().records_translated, 14);
    assert_eq!(summary.lock().unwrap().records_warnings, 3);
    let names: Vec<&str> = outcome.timings.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "record_translation_maps", "plan_creature_dependencies", "translate_all", "emit_story_manager_subset",
            "apply_fixups", "plan_weapon_assets", "emit_fishing_catalog", "discover_creature_corpus",
            "rewrite_mswp_material_paths", "translate_tail"
        ]
    );
    let messages: Vec<String> = sink.events().iter().map(|e| e["message"].as_str().unwrap().to_owned()).collect();
    assert!(messages.contains(&"Native backend: translate_all done; translated=10, dropped=2, deferred=1, warnings=3".to_owned()));
    assert!(messages.contains(&"Native backend: translated=14, dropped=2, deferred=1, warnings=3".to_owned()));
}

#[test]
fn a_user_mod_skips_the_catalogs_of_the_whole_game() {
    let dir = tempfile::tempdir().unwrap();
    let catalogs = |source: &str, user_mod: bool| {
        let run = run_with_reports();
        let input = TranslateInput { user_mod, ..input(source, "fo4", dir.path()) };
        translate_records(&input, &run, &FakeHooks::default(), &RecordingSink::default(), &Mutex::default()).unwrap();
        run.calls().iter().filter(|call| call.ends_with("_catalog") || matches!(call.as_str(), "emit_perk_cards" | "emit_starfield_runtime_data")).count()
    };
    assert!(catalogs("fo76", false) > 0 && catalogs("starfield", false) > 0);
    assert_eq!((catalogs("fo76", true), catalogs("starfield", true)), (0, 0));
}

#[test]
fn oblivion_scripts_run_before_creature_discovery() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_with_reports();
    let hooks = FakeHooks::default();
    let outcome = translate_records(&input("oblivion", "fo4", dir.path()), &run, &hooks,
        &RecordingSink::default(), &Mutex::new(ConversionSummary::default())).unwrap();
    assert!(outcome.fnv_legacy_completed);
    let calls = hooks.calls.lock().unwrap();
    assert!(calls.iter().position(|call| *call == "fnv_legacy").unwrap() < calls.iter().position(|call| *call == "corpus").unwrap());
}

#[test]
fn starfield_translate_requires_extracted_dir_and_gates_worldspace() {
    let dir = tempfile::tempdir().unwrap();
    let hooks = FakeHooks::default();
    let sink = RecordingSink::default();
    let summary = Mutex::new(ConversionSummary::default());
    let mut missing = input("starfield", "fo4", dir.path());
    missing.source_extracted_dir = None;
    let err = translate_records(&missing, &FakeRun::new(), &hooks, &sink, &summary).unwrap_err();
    assert!(err.to_string().contains("requires a resolved source_extracted_dir"));

    let run = run_with_reports();
    translate_records(&input("starfield", "fo4", dir.path()), &run, &hooks, &sink, &summary).unwrap();
    assert_eq!(run.calls()[..2], ["record_translation_maps", "starfield_worldspace_gate"]);
    let calls = run.calls();
    let at = |name: &str| calls.iter().position(|call| *call == name).unwrap_or_else(|| panic!("{name} not called"));
    assert!(at("translate_v2") < at("starfield_sounds"), "sounds wire the translated records");
    assert!(at("translate_v2") < at("starfield_voice"), "voice files are named by the output INFO and VTYP");
    assert!(at("translate_v2") < at("starfield_decals"), "the materials go on the translated texture sets");
    assert!(at("fixups_v2") < at("emit_starfield_runtime_data"), "the sidecars key by the final mappings");
}

#[test]
fn graft_terrain_reserves_formids_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = run_with_reports();
    run.reports.insert("prepare_graft_terrain", PhaseReport { records_deferred: 7, ..PhaseReport::default() });
    let mut graft = input("fo76", "fo4", dir.path());
    graft.terrain_graft_source = Some(Path::new("prior.esm"));
    let sink = RecordingSink::default();
    translate_records(&graft, &run, &FakeHooks::default(), &sink, &Mutex::new(ConversionSummary::default())).unwrap();
    assert_eq!(run.calls()[0], "prepare_graft_terrain");
    assert_eq!(
        sink.events()[0]["message"],
        "Reserved 7 reused terrain/navmesh FormIDs from generated allocation"
    );
}

const EXCLUDED_SCRIPTS: [(&str, &str); 2] = [
    ("Economy/ScorchbeastRecipesScript.psc", "Economy:ScorchbeastRecipesScript"),
    ("Economy/UnlockTaxidermyRecipesScript.psc", "Economy:UnlockTaxidermyRecipesScript"),
];
const CONTRACT: &str = "contracts/unsupported-fo76-recipe-learning.md";

fn driver_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut chars) = (false, text.chars().peekable());
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            (true, '"') => quoted = false,
            (false, '"') => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut field)),
            (false, '\n') | (false, '\r') => {
                if c == '\n' || chars.peek() != Some(&'\n') {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
            }
            _ => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[test]
fn recipe_learning_scripts_are_explicitly_unsupported_and_unpatched() {
    let status_path = driver_root().join("../../bacup/docs/stub_restoration/status.csv");
    let rows = parse_csv(&std::fs::read_to_string(status_path).unwrap());
    let header = &rows[0];
    let col = |name: &str| header.iter().position(|h| h == name).unwrap_or_else(|| panic!("column {name}"));
    let (path_col, state_col, evidence_col) = (col("relative_path"), col("terminal_state"), col("evidence"));
    let patches = driver_root().join("resources/script_patches");

    for (path, script_name) in EXCLUDED_SCRIPTS {
        let row = rows.iter().find(|r| r[path_col] == path).unwrap_or_else(|| panic!("status row {path}"));
        assert_eq!(row[state_col], "unsupported-online");
        assert_eq!(row[evidence_col], CONTRACT);
        let patch = conversion_native::script_patches::patch_source(patches.to_str().unwrap(), script_name).unwrap();
        assert!(patch.is_none(), "{script_name} must stay unpatched");
    }
}
