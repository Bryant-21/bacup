//! Seeded tests assert determinism and distribution, not Python's numbers.

use std::collections::{HashMap, VecDeque};

use app_catalog_editor::simulate::roll::{self, Host, Random, Roller};
use app_catalog_editor::simulate::{Finding, Hooks, Situation, preview_list, sample};
use serde_json::{Value, json};

const VECTORS: &str = include_str!("data/roll_vectors.json");

struct Scripted {
    integers: VecDeque<i64>,
    units: VecDeque<f64>,
    integer_calls: usize,
    unit_calls: usize,
}

impl Random for Scripted {
    fn integer(&mut self, minimum: i64, maximum_exclusive: i64) -> i64 {
        self.integer_calls += 1;
        let value = self.integers.pop_front().expect("scripted integer");
        assert!(minimum <= value && value < maximum_exclusive);
        value
    }

    fn unit(&mut self) -> f64 {
        self.unit_calls += 1;
        self.units.pop_front().expect("scripted unit")
    }
}

struct FakeHost<'a>(&'a Value);

impl Host for FakeHost<'_> {
    fn has_subject(&self) -> bool {
        self.0["subject"].as_bool().unwrap()
    }

    fn passes(&self, conditions: &[Value]) -> bool {
        conditions.iter().all(|c| c["function"] != 999)
    }

    fn global_value(&self, key: &str) -> Option<f64> {
        self.0["globals"].get(key).and_then(Value::as_f64)
    }

    fn list_passed(&self, level: i64) -> i64 {
        self.0.get("level_after_pass").and_then(Value::as_i64).filter(|l| *l != 0).unwrap_or(level)
    }
}

#[test]
fn shared_vectors() {
    let cases = serde_json::from_str::<Value>(VECTORS).unwrap()["cases"].as_array().unwrap().clone();
    assert!(!cases.is_empty());
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        let curves: HashMap<String, Vec<[f64; 2]>> = case["curves"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, row)| {
                let points = row["points"].as_array().unwrap();
                (key.clone(), points.iter().map(|p| [p[0].as_f64().unwrap(), p[1].as_f64().unwrap()]).collect())
            })
            .collect();
        let delegates: HashMap<String, String> = case["delegates"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
            .collect();
        let random = Scripted {
            integers: case["integers"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect(),
            units: case["units"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect(),
            integer_calls: 0,
            unit_calls: 0,
        };
        let host = FakeHost(case);
        let mut roller = Roller::new(&curves, &delegates, &host, random);
        let force = roll::force_of(case["force"].as_str().unwrap()).unwrap();
        let result = roller.roll(&case["list"], case["level"].as_i64().unwrap(), case["count"].as_i64().unwrap(), force);
        let expect = &case["expect"];
        let forms: Vec<&str> = result.picks.iter().map(|p| p.form.as_str()).collect();
        let want: Vec<&str> = expect["forms"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(forms, want, "{name}: forms");
        assert_eq!(roller.random.integer_calls as i64, expect["integer_calls"].as_i64().unwrap(), "{name}");
        assert_eq!(roller.random.unit_calls as i64, expect["unit_calls"].as_i64().unwrap(), "{name}");
        assert_eq!(result.max_count, expect["max_count"].as_i64().unwrap(), "{name}: max_count");
        if let Some(quantities) = expect.get("quantities") {
            let got: Vec<i64> = result.picks.iter().map(|p| p.quantity).collect();
            let want: Vec<i64> = quantities.as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
            assert_eq!(got, want, "{name}: quantities");
        }
        if let Some(multiplier) = expect.get("multiplier") {
            assert_eq!(result.multiplier, multiplier.as_i64().unwrap(), "{name}: multiplier");
        }
    }
}

fn row(entries: &[Value], flags: i64, extra: Value) -> Value {
    let mut row = json!({"target": "T.esp:000800", "flags": flags, "entries": entries});
    row.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    row
}

fn item(form: &str, level: i64, chance: i64, conditions: Vec<Value>) -> Value {
    let mut out = json!({"form": form, "level": {"value": level}, "chance_none": {"value": chance}});
    if !conditions.is_empty() {
        out["conditions"] = conditions.into();
    }
    out
}

fn condition(function: i64, value: f64, op: &str, params: Value) -> Value {
    json!({"function": function, "op": op, "value": value, "run_on": "subject", "params": params})
}

fn keyword(function: i64, key: &str) -> Value {
    condition(function, 1.0, "==", json!([{"source": key, "form": key}, null]))
}

fn simple(entries: &[Value]) -> Value {
    row(entries, 0, json!({}))
}

fn preview(row: &Value, situation: &Situation) -> app_catalog_editor::simulate::ListPreview {
    preview_list(row, situation, &Hooks::default())
}

fn near(left: Option<f64>, right: f64, tolerance: f64) {
    let left = left.expect("odds");
    assert!((left - right).abs() <= tolerance, "{left} vs {right}");
}

#[test]
fn single_pick_odds_are_exact() {
    let list = simple(&[item("A.esp:1", 1, 0, vec![]), item("A.esp:2", 1, 50, vec![]), item("A.esp:3", 30, 0, vec![])]);
    let result = preview(&list, &Situation::default());
    near(result.entries[0].odds, 0.5, 1e-12);
    near(result.entries[1].odds, 0.5 * 0.49, 1e-12);
    assert_eq!(result.entries[2].odds, None);
    assert_eq!(result.entries[2].reasons, ["\u{2717} roll level 25 < 30"]);
    assert!(!result.falls_back && result.chance_none == 0.0);
}

#[test]
fn list_chance_none_weights_and_use_all_odds() {
    let weighted = row(
        &[item("A.esp:1", 1, 1, vec![]), item("A.esp:2", 1, 3, vec![])],
        0x200,
        json!({"chance_none": {"value": 20}}),
    );
    let result = preview(&weighted, &Situation::default());
    near(result.entries[0].odds, 0.8 * 2.0 / 4.0, 1e-12);
    near(result.entries[1].odds, 0.8 * 2.0 / 4.0, 1e-12);
    assert!((result.chance_none - 0.2).abs() < 1e-12);

    let list = row(&[item("A.esp:1", 1, 0, vec![]), item("A.esp:2", 1, 50, vec![])], 0x04, json!({}));
    let result = preview(&list, &Situation::default());
    near(result.entries[0].odds, 1.0, 1e-12);
    near(result.entries[1].odds, 0.49, 1e-12);
}

#[test]
fn exact_odds_match_the_monte_carlo() {
    let list = simple(&[item("A.esp:1", 1, 0, vec![]), item("A.esp:2", 1, 25, vec![]), item("A.esp:3", 5, 0, vec![])]);
    let situation = Situation { level: 10, ..Situation::default() };
    let result = preview(&list, &situation);
    let counts = sample(&list, &situation, 20000, 3, &Hooks::default());
    for (outcome, form) in result.entries.iter().zip(["A.esp:1", "A.esp:2", "A.esp:3"]) {
        let seen = *counts.get(form).unwrap_or(&0) as f64 / 20000.0;
        assert!((seen - outcome.odds.unwrap_or(0.0)).abs() <= 0.02, "{form}: {seen} vs {:?}", outcome.odds);
    }
}

#[test]
fn sample_is_seeded_and_counts_nothing_as_empty_key() {
    let list = simple(&[item("A.esp:1", 1, 50, vec![])]);
    let first = sample(&list, &Situation::default(), 500, 7, &Hooks::default());
    assert_eq!(first, sample(&list, &Situation::default(), 500, 7, &Hooks::default()));
    assert_eq!(first[""] + first["A.esp:1"], 500);
    assert!(first[""] > 150);
    assert_ne!(first, sample(&list, &Situation::default(), 500, 8, &Hooks::default()));
}

#[test]
fn child_lists_expand_in_sampling() {
    let child = simple(&[item("A.esp:10", 1, 0, vec![]), item("A.esp:11", 1, 0, vec![])]);
    let parent = simple(&[item("A.esp:2", 1, 0, vec![])]);
    let resolve = |key: &str| (key == "A.esp:2").then(|| child.clone());
    let hooks = Hooks { resolve_list: Some(&resolve), ..Hooks::default() };
    let counts = sample(&parent, &Situation::default(), 400, 0, &hooks);
    assert_eq!(counts.keys().map(String::as_str).collect::<Vec<_>>(), ["A.esp:10", "A.esp:11"]);
    near(preview_list(&parent, &Situation::default(), &hooks).entries[0].odds, 1.0, 0.01);
}

#[test]
fn recursion_stops_at_the_depth_cap() {
    let looping = simple(&[item("A.esp:2", 1, 0, vec![])]);
    let resolve = |_: &str| Some(looping.clone());
    let hooks = Hooks { resolve_list: Some(&resolve), ..Hooks::default() };
    let counts = sample(&looping, &Situation::default(), 3, 0, &hooks);
    assert_eq!(counts["A.esp:2"], 3);
}

#[test]
fn out_of_scope_list_is_left_to_fallout_4() {
    let list = simple(&[item("A.esp:1", 1, 0, vec![])]);
    let outside = Situation { in_seventysix: false, ..Situation::default() };
    let result = preview(&list, &outside);
    assert!(!result.used_by_tales && result.entries[0].odds.is_none());
    let mut always = list.clone();
    always["scope"] = json!("always");
    assert!(preview(&always, &outside).used_by_tales);
    assert!(sample(&list, &outside, 10, 0, &Hooks::default()).is_empty());
}

#[test]
fn level_and_location_keyword_checks_are_evaluated() {
    let low = item("A.esp:1", 1, 0, vec![condition(80, 20.0, ">=", json!([null, null]))]);
    let camp = item("A.esp:2", 1, 0, vec![keyword(562, "A.esp:900")]);
    let list = simple(&[low, camp]);
    let situation = Situation {
        level: 15,
        location_keywords: vec!["A.esp:0900".into()],
        names: HashMap::from([("A.esp:900".to_string(), "LocTypeRaiderCamp".to_string())]),
        ..Situation::default()
    };
    let result = preview(&list, &situation);
    assert_eq!(result.entries.iter().map(|o| o.eligible).collect::<Vec<_>>(), [false, true]);
    assert!(result.entries[0].reasons[0].starts_with("\u{2717} level \u{2265} 20"));
    assert!(result.entries[1].reasons.contains(&"\u{2713} location has LocTypeRaiderCamp".to_string()));
    let other = preview(&list, &Situation::default());
    assert!(other.entries[0].eligible && !other.entries[1].eligible);
    assert_eq!(other.entries[1].reasons, ["\u{2717} location lacks A.esp:900"]);
}

#[test]
fn night_and_region_use_the_situation() {
    let night = item("A.esp:1", 1, 0, vec![condition(765, 1.0, "==", json!([null, null]))]);
    let inside = item("A.esp:2", 1, 0, vec![condition(849, 1.0, "==", json!([{"source": "A.esp:700", "form": "A.esp:700"}, null]))]);
    let list = simple(&[night, inside]);
    let document = json!({"regions": {"A.esp:700": {"world": "W", "polygons": [[[0, 0]]]}}});
    let both = |hour, region: Option<&str>| {
        let situation =
            Situation { document: document.clone(), hour: Some(hour), region: region.map(Into::into), ..Situation::default() };
        preview(&list, &situation)
    };
    let eligible = |p: &app_catalog_editor::simulate::ListPreview| p.entries.iter().map(|o| o.eligible).collect::<Vec<_>>();
    assert_eq!(eligible(&both(23, Some("A.esp:700"))), [true, true]);
    let day = both(12, None);
    assert_eq!(eligible(&day), [false, false]);
    assert!(day.unknowns.is_empty());
}

#[test]
fn unknown_checks_count_as_passing_until_assumed() {
    let quest = condition(543, 1.0, "==", json!([{"source": "A.esp:500", "form": "A.esp:500"}, null]));
    let list = simple(&[item("A.esp:1", 1, 0, vec![quest]), item("A.esp:2", 1, 0, vec![])]);
    let result = preview(&list, &Situation::default());
    assert_eq!(result.unknowns.len(), 1);
    let unknown = &result.unknowns[0];
    assert_eq!(unknown.entry_index, Some(0));
    assert_eq!(result.entries[0].unknowns, std::slice::from_ref(&unknown.key));
    assert!(result.entries[0].eligible && result.entries[0].reasons[0].contains("counted as passing"));
    let situation = Situation { assume: HashMap::from([(unknown.key.clone(), false)]), ..Situation::default() };
    let assumed = preview(&list, &situation);
    assert!(!assumed.entries[0].eligible);
    near(assumed.entries[1].odds, 1.0, 1e-12);
    assert!(assumed.entries[0].reasons[0].starts_with('\u{2717}'));
    assert_eq!(assumed.unknowns[0].key, unknown.key);
}

#[test]
fn one_unanswerable_check_sends_the_whole_list_to_fallout_4() {
    let mut rifle = item("A.esp:6", 1, 0, vec![condition(118, 18.0, ">=", json!([null, null]))]);
    rifle["name"] = json!("Ultracite Laser Rifle");
    let list = simple(&[item("A.esp:1", 1, 0, vec![]), rifle]);
    // Stub for leveled_lists::fallback_findings.
    let findings = |_: &Value, _: &Value, _: &dyn Fn(&str) -> String| {
        vec![Finding {
            item: Some(1),
            check: Some(0),
            reason: "Tales doesn't answer this function".into(),
            where_: String::new(),
        }]
    };
    let hooks = Hooks { fallback_findings: Some(&findings), ..Hooks::default() };
    let result = preview_list(&list, &Situation::default(), &hooks);
    assert!(result.falls_back);
    assert_eq!(
        result.fallback_reasons,
        ["Item 2 (Ultracite Laser Rifle): hour of day (GetCurrentTime, 18) can't be answered by Tales"]
    );
    assert!(result.entries[0].odds.is_some());
}

#[test]
fn list_checks_failing_empties_every_entry() {
    let list = row(&[item("A.esp:1", 1, 0, vec![])], 0, json!({"conditions": [condition(80, 99.0, ">=", json!([null, null]))]}));
    assert!(preview(&list, &Situation { level: 5, ..Situation::default() }).entries[0].odds.is_none());
    let nobody = Situation { level: 5, has_subject: false, ..Situation::default() };
    near(preview(&list, &nobody).entries[0].odds, 1.0, 1e-12);
}

#[test]
fn conditions_compared_against_a_global_use_its_value() {
    let mut gated = condition(80, 0.0, ">=", json!([null, null]));
    gated["global"] = json!("A.esp:700");
    let list = simple(&[item("A.esp:1", 1, 0, vec![gated]), item("A.esp:2", 1, 0, vec![])]);
    let unknown = preview(&list, &Situation { level: 15, ..Situation::default() });
    assert!(unknown.entries[0].eligible && !unknown.entries[0].unknowns.is_empty());
    let situation = Situation { level: 15, globals: HashMap::from([("A.esp:700".to_string(), 20.0)]), ..Situation::default() };
    let known = preview(&list, &situation);
    assert!(!known.entries[0].eligible && known.unknowns.is_empty());
    assert!(known.entries[0].reasons[0].contains("= 20"));
}

#[test]
fn random_percent_against_a_global_rolls_its_value() {
    let mut chance = condition(77, 0.0, "<=", json!([null, null]));
    chance["global"] = json!("A.esp:701");
    let list = simple(&[item("A.esp:1", 1, 0, vec![chance])]);
    let situation = Situation { globals: HashMap::from([("A.esp:701".to_string(), 25.0)]), ..Situation::default() };
    let counts = sample(&list, &situation, 4000, 1, &Hooks::default());
    assert!((counts["A.esp:1"] as f64 / 4000.0 - 0.25).abs() <= 0.03);
}

#[test]
fn curve_and_byte_helpers() {
    let points = [[0.0, 0.0], [10.0, 100.0]];
    assert_eq!(roll::curve_at(&points, 5.0), 50.0);
    assert_eq!(roll::curve_at(&points, -1.0), 0.0);
    assert_eq!(roll::curve_at(&points, 11.0), 100.0);
    assert_eq!(roll::curve_at(&[], 3.0), 0.0);
    assert_eq!((roll::byte(300.0), roll::chance(300.0), roll::quantity(0.5)), (44, 44, 1));
    assert_eq!(roll::byte(f64::NAN), 0);
}
