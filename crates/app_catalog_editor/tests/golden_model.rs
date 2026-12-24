//! Replays the recorded `ops/` per feature and compares saved bytes, rows and problems. Skips unless `MK_PARITY_DIR` is set.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use app_catalog_editor::forms::FormSource;
use app_catalog_editor::model::{CatalogSaveError, CatalogSession, FeatureDocument, Problem, Schemas};
use app_catalog_editor::catalog_io::parse_form_key;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Resolves a FormKey iff its object id is even (the recorded capture's rule).
struct EvenForms;

impl FormSource for EvenForms {
    fn search(&self, _: &str, _: &[&str], _: usize) -> Vec<(String, String)> {
        Vec::new()
    }

    fn describe(&self, key: &str) -> Option<String> {
        self.resolves(key).then(|| key.to_owned())
    }

    fn resolves(&self, key: &str) -> bool {
        parse_form_key(key).is_some_and(|(_, id)| id % 2 == 0)
    }
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap()
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn snapshot(document: &FeatureDocument) -> Value {
    let mut sections = serde_json::Map::new();
    for section in document.sections() {
        let rows: Vec<Value> = document
            .rows(section)
            .unwrap()
            .into_iter()
            .map(|r| json!([r.key, r.source, r.status.as_str(), r.origin, r.entry, r.inherited]))
            .collect();
        sections.insert(
            section.to_owned(),
            json!({"kind": document.section_kind(section).unwrap().as_str(), "section_keys": document.section_keys(section).unwrap(), "rows": rows}),
        );
    }
    json!({
        "sections": sections,
        "settings": document.settings().into_iter().map(|s| json!([s.name, s.value, s.source, s.yours])).collect::<Vec<_>>(),
        "edit_count": document.edit_count(),
        "dirty": document.dirty(),
        "author_document": document.author_document(),
    })
}

/// `[feature, section, key, blocking, instance_path]`; the path is the message prefix for schema problems only.
fn problem_row(problem: &Problem) -> Value {
    let message = &problem.message;
    let schema_problem = !(message == "entry has no key"
        || message == "duplicate key"
        || message.starts_with("FormKey ")
        || message.contains("layer skipped")
        || message.contains("cannot read")
        || message.contains("not a JSON object"));
    let path = schema_problem.then(|| message.split(": ").next().unwrap_or_default().to_owned());
    json!([problem.feature, problem.section, problem.key, problem.blocking, path])
}

fn problem_rows(problems: &[Problem]) -> Value {
    Value::Array(problems.iter().map(problem_row).collect())
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn mismatch(label: &str, ours: &Value, theirs: &Value, failures: &mut Vec<String>) {
    if ours != theirs {
        failures.push(format!("{label}: differs\n  ours:   {}\n  golden: {}", short(ours), short(theirs)));
    }
}

fn short(value: &Value) -> String {
    value.to_string().chars().take(1500).collect()
}

fn replay(feature: &str, parity: &Path, schemas: &Rc<Schemas>, failures: &mut Vec<String>) {
    let catalog = parity.join("u5/catalog");
    let work = tempfile::tempdir().unwrap();
    copy_tree(&catalog.join("world"), work.path());
    let (data, plugin) = (work.path().join("data"), work.path().join("mod/My.esp"));
    let open = || CatalogSession::open(&plugin, Some(&data), None, &[], Some(Box::new(EvenForms)), Rc::clone(schemas)).unwrap();
    let mut session = open();
    session.feature(feature).unwrap();

    let rows = read(&catalog.join(format!("rows/{feature}.json")));
    let problems = read(&catalog.join(format!("problems/{feature}.json")));
    let expected = std::fs::read(catalog.join(format!("expected/{feature}.json"))).unwrap();
    let mut saved_path = None;

    for op in read(&catalog.join(format!("ops/{feature}.json"))).as_array().unwrap() {
        let text = |field: &str| op[field].as_str().unwrap();
        let document = session.feature(feature).unwrap();
        match text("op") {
            "set_entry" => {
                document.set_entry(text("section"), op["value"].clone(), op["map_key"].as_str()).unwrap();
            }
            "remove" => document.remove(text("section"), text("key")).unwrap(),
            "revert" => document.revert(text("section"), text("key")).unwrap(),
            "set_setting" => document.set_setting(text("name"), op["value"].clone()),
            "revert_setting" => document.revert_setting(text("name")),
            "save" => {
                mismatch("before_save snapshot", &snapshot(document), &rows["before_save"], failures);
                mismatch("before_save problems", &problem_rows(&document.validate(Some(&EvenForms))), &problems["before_save"], failures);
                match session.save(feature) {
                    Ok(path) => saved_path = Some(path),
                    Err(error) => failures.push(format!("save refused: {error}")),
                }
            }
            other => panic!("unknown op {other}"),
        }
    }
    let Some(saved_path) = saved_path else {
        failures.push("ops had no save".into());
        return;
    };
    let saved = std::fs::read(&saved_path).unwrap();
    if saved != expected {
        failures.push(format!("saved bytes differ ({} vs {} bytes)", saved.len(), expected.len()));
    }
    if sha256(&saved) != rows["saved_sha256"] {
        failures.push("saved sha256 differs from rows.saved_sha256".into());
    }
    mismatch("after_save snapshot", &snapshot(session.loaded(feature).unwrap()), &rows["after_save"], failures);

    let mut reopened_session = open();
    let reopened = reopened_session.feature(feature).unwrap();
    mismatch("reopened snapshot", &snapshot(reopened), &rows["reopened"], failures);
    mismatch("reopened problems", &problem_rows(&reopened.validate(Some(&EvenForms))), &problems["reopened"], failures);

    let invalid = &problems["invalid_entry"];
    if invalid.is_null() {
        return;
    }
    let (section, value) = (invalid["edit"]["section"].as_str().unwrap(), invalid["edit"]["value"].clone());
    reopened_session.feature(feature).unwrap().set_entry(section, value, None).unwrap();
    let ours = reopened_session.validate(feature).unwrap();
    mismatch("invalid_entry problems", &problem_rows(&ours), &invalid["problems"], failures);
    let outcome: Result<PathBuf, CatalogSaveError> = reopened_session.save(feature);
    let baseline = &rows["invalid_entry_save"];
    let refused = baseline["refused"].as_bool().unwrap();
    if outcome.is_err() != refused {
        failures.push(format!("invalid entry: refused={} but golden refused={refused}", outcome.is_err()));
    }
    if let Err(error) = &outcome {
        let prefix = error.message.split(", first:").next().unwrap_or_default();
        if Some(prefix) != invalid["save_error"]["message_prefix"].as_str() {
            failures.push(format!("invalid entry: message prefix {prefix:?}"));
        }
        if Some(error.problems.len() as u64) != invalid["save_error"]["blocking"].as_u64() {
            failures.push(format!("invalid entry: {} blocking problems", error.problems.len()));
        }
    }
    let after = std::fs::read(&saved_path).unwrap();
    if sha256(&after) != baseline["sha256"] {
        failures.push("invalid entry: file hash after the save attempt differs".into());
    }
}

#[test]
fn golden_model_replays_every_feature() {
    let Ok(parity) = std::env::var("MK_PARITY_DIR") else {
        eprintln!("MK_PARITY_DIR not set; skipping");
        return;
    };
    let parity = PathBuf::from(parity);
    let schemas = Rc::new(Schemas::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas")).unwrap());
    let mut failed = Vec::new();
    for feature in schemas.by_feature.keys() {
        let mut failures = Vec::new();
        replay(feature, &parity, &schemas, &mut failures);
        if failures.is_empty() {
            eprintln!("PASS {feature}");
        } else {
            eprintln!("FAIL {feature}\n  {}", failures.join("\n  "));
            failed.push(feature.clone());
        }
    }
    assert!(failed.is_empty(), "failed features: {failed:?}");
}
