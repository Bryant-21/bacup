//! `workbench.json` from the recorded capture. Skips unless `MK_PARITY_DIR` points at the parity tree.

use std::collections::HashSet;
use std::path::PathBuf;

use app_catalog_editor::model::{Row, Status};
use app_catalog_editor::workbench_logic::*;
use serde_json::{Value, json};

fn missing() -> Value {
    json!({"__missing__": true})
}

fn line_json(l: &DiffLine) -> Value {
    json!({
        "field": l.field,
        "before": l.before.clone().unwrap_or_else(missing),
        "after": l.after.clone().unwrap_or_else(missing),
        "kind": l.kind.as_str(),
        "master_index": l.master_index,
        "mine_index": l.mine_index,
    })
}

fn lines_json(lines: &[DiffLine]) -> Value {
    Value::Array(lines.iter().map(line_json).collect())
}

fn counts_json(lines: &[DiffLine]) -> Value {
    let (a, r, c) = diff_counts(lines);
    json!([a, r, c])
}

fn revert_chain(master: &Value, mine: &Value, lines: &[DiffLine]) -> Vec<(DiffLine, Value)> {
    let mut undone = mine.clone();
    let mut steps = Vec::new();
    for l in lines.iter().rev().filter(|l| l.kind != DiffKind::Same) {
        undone = revert_line(&undone, master, l);
        steps.push((l.clone(), undone.clone()));
    }
    steps
}

fn status_of(name: &str) -> Status {
    match name {
        "inherited" => Status::Inherited,
        "added" => Status::Added,
        "overridden" => Status::Overridden,
        "removed" => Status::Removed,
        other => panic!("status {other}"),
    }
}

fn row(key: &str, entry: &Value, status: &str, inherited: Option<Value>) -> Row {
    Row { key: key.into(), entry: entry.clone(), source: String::new(), status: status_of(status), inherited, origin: String::new() }
}

#[test]
fn workbench_logic_matches_the_baseline() {
    let Ok(dir) = std::env::var("MK_PARITY_DIR") else { return };
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(PathBuf::from(dir).join("u5/catalog/workbench.json")).unwrap()).unwrap();
    let identity = |k: &str| k.to_owned();

    for case in golden["match_items"].as_array().unwrap() {
        let pairs = match_items(case["master"].as_array().unwrap(), case["mine"].as_array().unwrap());
        let got: Vec<Value> = pairs.iter().map(|(i, j)| json!([i, j])).collect();
        assert_eq!(Value::Array(got), case["pairs"]);
    }

    for case in golden["diff_cases"].as_array().unwrap() {
        let name = &case["name"];
        let lines = diff_entry(&case["master"], &case["mine"]);
        assert_eq!(lines_json(&lines), case["lines"], "{name} lines");
        assert_eq!(counts_json(&lines), case["counts"], "{name} counts");
        let steps: Vec<Value> = revert_chain(&case["master"], &case["mine"], &lines)
            .into_iter()
            .map(|(l, result)| json!({"line": line_json(&l), "result": result}))
            .collect();
        assert_eq!(Value::Array(steps), case["reverts"], "{name} reverts");
    }

    for case in golden["layer_strip"].as_array().unwrap() {
        let r = row("k", &case["entry"], case["status"].as_str().unwrap(), Some(case["inherited"].clone()).filter(|v| !v.is_null()));
        let main = case["main"].as_array().map(|m| (m[0].as_str().unwrap(), m[1].as_str().unwrap()));
        let text = layer_strip(&r, case["plugin"].as_str().unwrap(), case["master"].as_str().unwrap(), main, case["removed_note"].as_str().unwrap());
        assert_eq!(text, case["text"].as_str().unwrap(), "layer_strip {}", case["name"]);
    }

    let names: Value = golden["value_text_names"].clone();
    let value_names = |k: &str| names[k].as_str().map_or_else(|| k.to_owned(), str::to_owned);
    for case in golden["value_text"].as_array().unwrap() {
        assert_eq!(value_text(Some(&case["value"]), &value_names, 90), case["text"].as_str().unwrap(), "{}", case["value"]);
    }

    let row_names = golden["row_names"].clone();
    let rows = [
        row("A.esm:000001", &json!({}), "inherited", None),
        row("A.esm:000002", &json!({}), "overridden", None),
        row("Mod.esp:000003", &json!({}), "added", None),
        row("A.esm:000004", &json!({}), "removed", None),
    ];
    for case in golden["filter_rows"].as_array().unwrap() {
        let problems: HashSet<String> = case["problem_keys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().to_owned()).collect();
        let mode = Filter::from_label(case["mode"].as_str().unwrap()).unwrap();
        let found = filter_rows(&rows, mode, case["needle"].as_str().unwrap(), &|r| row_names[&r.key].as_str().unwrap().to_owned(), &problems);
        let keys: Vec<&str> = found.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(json!(keys), case["keys"], "filter {} {:?}", case["mode"], case["needle"]);
    }

    let describe_map = golden["default_entry_name_describe"].clone();
    let describe = |k: &str| describe_map[k].as_str().map(str::to_owned);
    for case in golden["default_entry_name"].as_array().unwrap() {
        let r = row(case["key"].as_str().unwrap(), &case["entry"], "added", None);
        assert_eq!(default_entry_name(&r, Some(&describe)), case["name"].as_str().unwrap(), "{}", case["key"]);
    }

    for case in golden["copy_notice_text"].as_array().unwrap() {
        let args: Vec<&str> = case["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
        let text = copy_notice_text(args[0], args.get(1).copied().unwrap_or("entry"), args.get(2).copied().unwrap_or(""));
        assert_eq!(text, case["text"].as_str().unwrap());
    }

    let mut compared = 0;
    for (feature, sections) in golden["per_feature"].as_object().unwrap() {
        for (section, case) in sections.as_object().unwrap() {
            let at = format!("{feature}:{section}");
            let (master, mine) = (&case["master"], &case["mine"]);
            let lines = diff_entry(master, mine);
            assert_eq!(lines_json(&lines), case["lines"], "{at} lines");
            assert_eq!(counts_json(&lines), case["counts"], "{at} counts");
            let reverted = revert_chain(master, mine, &lines).pop().map_or_else(|| mine.clone(), |(_, v)| v);
            assert_eq!(reverted, case["reverted"], "{at} reverted");
            assert_eq!(value_text(Some(master), &identity, 90), case["value_text_master"].as_str().unwrap(), "{at} master text");
            assert_eq!(value_text(Some(mine), &identity, 90), case["value_text_mine"].as_str().unwrap(), "{at} mine text");
            assert_eq!(json!(form_keys_in(master, 0)), case["form_keys"], "{at} form keys");
            let main = main_list_of(master, None).map(|(f, n)| json!([f, n])).unwrap_or(Value::Null);
            assert_eq!(main, case["main_list"], "{at} main list");
            compared += 1;
        }
    }
    assert!(compared > 50, "only {compared} per-feature cases");
}
