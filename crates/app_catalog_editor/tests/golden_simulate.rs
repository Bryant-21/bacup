//! `preview.json` from the recorded capture. Skips unless `MK_PARITY_DIR` points at the parity tree.

use std::collections::HashMap;
use std::path::PathBuf;

use app_catalog_editor::features::leveled_lists::fallback_hook;
use app_catalog_editor::simulate::{Hooks, ListPreview, Situation, preview_list, sample};
use serde_json::Value;

fn situation_of(spec: &Value) -> Situation {
    let mut situation = Situation::default();
    let spec = spec.as_object().unwrap();
    if let Some(v) = spec.get("level") {
        situation.level = v.as_i64().unwrap();
    }
    if let Some(v) = spec.get("in_seventysix") {
        situation.in_seventysix = v.as_bool().unwrap();
    }
    if let Some(v) = spec.get("has_subject") {
        situation.has_subject = v.as_bool().unwrap();
    }
    situation.hour = spec.get("hour").and_then(Value::as_i64);
    situation.region = spec.get("region").and_then(Value::as_str).map(str::to_string);
    situation.location_keywords = strings(spec.get("location_keywords"));
    situation.document = spec.get("document").cloned().unwrap_or(Value::Null);
    situation.names = map(spec.get("names"), |v| v.as_str().unwrap().to_string());
    situation.globals = map(spec.get("globals"), |v| v.as_f64().unwrap());
    situation.assume = map(spec.get("assume"), |v| v.as_bool().unwrap());
    situation
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().map(|v| v.as_str().unwrap().to_string()).collect()
}

fn map<T>(value: Option<&Value>, convert: impl Fn(&Value) -> T) -> HashMap<String, T> {
    value.and_then(Value::as_object).into_iter().flatten().map(|(k, v)| (k.clone(), convert(v))).collect()
}

fn compare(name: &str, got: &ListPreview, want: &Value, tolerance: f64) {
    assert_eq!(got.used_by_tales, want["used_by_tales"], "{name}");
    assert_eq!(got.falls_back, want["falls_back"], "{name}");
    assert_eq!(serde_json::to_value(&got.fallback_reasons).unwrap(), want["fallback_reasons"], "{name}");
    assert!((got.chance_none - want["chance_none"].as_f64().unwrap()).abs() < 1e-12, "{name}: chance_none");
    let notes = serde_json::to_value(&got.notes).unwrap();
    assert_eq!(notes, want["notes"], "{name}: notes");
    let unknowns: Vec<Value> = got
        .unknowns
        .iter()
        .map(|u| serde_json::json!({"key": u.key, "label": u.label, "entry_index": u.entry_index}))
        .collect();
    assert_eq!(Value::Array(unknowns), want["unknowns"], "{name}: unknowns");
    let wanted = want["entries"].as_array().unwrap();
    assert_eq!(got.entries.len(), wanted.len(), "{name}");
    for (outcome, want) in got.entries.iter().zip(wanted) {
        let at = format!("{name}[{}]", outcome.index);
        assert_eq!(outcome.eligible, want["eligible"], "{at}");
        assert_eq!(serde_json::to_value(&outcome.reasons).unwrap(), want["reasons"], "{at}: reasons");
        assert_eq!(serde_json::to_value(&outcome.unknowns).unwrap(), want["unknowns"], "{at}: unknowns");
        match (outcome.odds, want["odds"].as_f64()) {
            (None, None) => {}
            (Some(got), Some(want)) => assert!((got - want).abs() <= tolerance, "{at}: odds {got} vs {want}"),
            (got, want) => panic!("{at}: odds {got:?} vs {want:?}"),
        }
    }
}

#[test]
fn preview_matches_the_baseline_capture() {
    let Some(dir) = std::env::var_os("MK_PARITY_DIR") else {
        eprintln!("MK_PARITY_DIR not set; skipping preview.json parity");
        return;
    };
    let path = PathBuf::from(dir).join("u5/catalog/preview.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("{} missing; skipping preview.json parity", path.display());
        return;
    };
    let cases: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(!cases.is_empty());
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        let situation = situation_of(&case["situation"]);
        let children = case["children"].as_object().unwrap().clone();
        let resolve = |key: &str| children.get(key).cloned();
        let hooks = Hooks {
            resolve_list: (!children.is_empty()).then_some(&resolve as _),
            fallback_findings: Some(&fallback_hook),
            ..Hooks::default()
        };
        let got = preview_list(&case["row"], &situation, &hooks);
        // Monte Carlo odds come from a different generator than Python's, so they only agree statistically.
        let monte_carlo = got.notes.iter().any(|n| n.starts_with("Odds come from"));
        compare(name, &got, &case["preview"], if monte_carlo { 0.05 } else { 1e-9 });

        let want = &case["sample"];
        let (rolls, seed) = (want["rolls"].as_i64().unwrap(), want["seed"].as_u64().unwrap());
        let counts = sample(&case["row"], &situation, rolls, seed, &hooks);
        let expected = want["counts"].as_object().unwrap();
        for form in counts.keys() {
            assert!(expected.contains_key(form), "{name}: unexpected form {form:?}");
        }
        for (form, count) in expected {
            let seen = *counts.get(form).unwrap_or(&0) as f64 / rolls as f64;
            let wanted = count.as_f64().unwrap() / rolls as f64;
            assert!((seen - wanted).abs() <= 0.1, "{name}: {form:?} {seen} vs {wanted}");
        }
    }
}
