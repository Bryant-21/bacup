use serde_json::{Value, json};

use super::*;
use crate::forms::FormSource;

fn example_row() -> Value {
    json!({
        "source": "MyMod.esp:000800", "target": "MyMod.esp:000800", "signature": "LVLI", "scope": "always", "flags": 1,
        "chance_none": {"value": 0}, "max_count": {"value": 0}, "conditions": [],
        "entries": [
            {"form": "Fallout4.esm:023736", "level": {"value": 1}, "count": {"value": 1}, "chance_none": {"value": 0}, "conditions": []},
            {"form": "MyMod.esp:000820", "level": {"value": 1}, "count": {"value": 1}, "chance_none": {"value": 0}, "conditions": [
                {"function": 448, "op": "==", "value": 1.0, "run_on": "reference", "reference": "Fallout4.esm:000014",
                 "params": [{"source": "MyMod.esp:000810", "form": "MyMod.esp:000810"}, null]}
            ]}
        ]
    })
}

#[test]
fn extra_keeps_rank_over_global_and_drops_it_without_owner() {
    assert_eq!(
        normalized_extra(&json!({"owner": "A.esp:1", "rank": 2, "global": "A.esp:2", "health": 0.5})),
        Some(json!({"health": 0.5, "owner": "A.esp:1", "rank": 2}))
    );
    assert_eq!(
        normalized_extra(&json!({"owner": "A.esp:1", "global": "A.esp:2"})),
        Some(json!({"health": 1.0, "owner": "A.esp:1", "global": "A.esp:2"}))
    );
    assert_eq!(normalized_extra(&json!({"rank": 3, "global": "A.esp:2", "health": 0.25})), Some(json!({"health": 0.25})));
    assert_eq!(normalized_extra(&json!({})), None);
    assert_eq!(owner_kind(Some(&json!({"owner": "A.esp:1", "rank": 0}))), "faction");
    assert_eq!(owner_kind(Some(&json!({"owner": "A.esp:1"}))), "other");
    assert_eq!(owner_kind(None), "none");
}

struct Globals;

impl FormSource for Globals {
    fn search(&self, _: &str, _: &[&str], _: usize) -> Vec<(String, String)> {
        Vec::new()
    }
    fn describe(&self, _: &str) -> Option<String> {
        None
    }
    fn resolves(&self, _: &str) -> bool {
        false
    }
    fn global_value(&self, key: &str) -> Option<f64> {
        (key == "A.esp:700").then_some(3.0)
    }
}

#[test]
fn the_situation_reads_only_the_globals_the_list_names() {
    use crate::features::EntryView;
    use crate::model::{FeatureDocument, FeatureSource, Row, Schemas};
    use std::rc::Rc;

    let schemas = Rc::new(Schemas::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas")).unwrap());
    let source = FeatureSource {
        plugin: "My.esp".into(),
        author_path: "My_LeveledLists.json".into(),
        layers: Vec::new(),
        layer_problems: Vec::new(),
        author_doc: None,
        author_problems: Vec::new(),
    };
    let doc = FeatureDocument::new("LeveledLists", schemas, source).unwrap();
    let mut entry = example_row();
    entry["entries"][0]["conditions"] = json!([{"function": 77, "op": "<=", "value": 0.0, "run_on": "subject", "global": "A.esp:700", "params": [null, null]}]);
    let row = Row { key: "k".into(), entry: entry.clone(), source: String::new(), status: crate::model::Status::Added, inherited: None, origin: String::new() };
    let forms = Globals;
    let view = EntryView::new(&doc, "lists", &row, Some(&forms), false, "");
    let mut state = SituationState::new();
    state.hour = 2;
    state.assume = 1;
    let situation = state.situation(&view, &entry, &json!({}), &["x".to_owned()]);
    assert_eq!(situation.globals.get("A.esp:700"), Some(&3.0));
    assert_eq!(situation.globals.len(), 1);
    assert_eq!((situation.hour, situation.level, situation.assume.get("x")), (Some(23), 25, Some(&true)));
    assert_eq!(state.signature(), "25/true//2/true/1");
}

#[test]
fn the_preview_and_the_sample_run_through_the_hooks() {
    let row = example_row();
    let situation = Situation { document: json!({}), ..Situation::default() };
    let (preview, note) = run_preview(&row, &situation, &|_| None);
    let preview = preview.expect("preview");
    assert!(note.is_empty() && preview.used_by_tales && !preview.falls_back);
    assert_eq!(preview.entries.len(), 2);
    let counts = run_sample(&row, &situation, &|_| None).unwrap();
    assert_eq!(counts.values().sum::<i64>(), ROLLS);

    let mut falling = row;
    falling["entries"][0]["conditions"] = json!([{"function": 105, "op": "==", "value": 1.0, "run_on": "subject", "params": [null, null]}]);
    let (preview, _) = run_preview(&falling, &situation, &|_| None);
    let preview = preview.unwrap();
    assert!(preview.falls_back);
    assert!(preview.fallback_reasons[0].ends_with("can't be answered by Tales"), "{:?}", preview.fallback_reasons);
}
