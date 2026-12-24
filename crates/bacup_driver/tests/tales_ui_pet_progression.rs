//! Also runs the goldens' `parse_track` cases against `catalogs::pets::parse_track`, which the board's track parser delegates to.

mod tales_ui_replay_common;

use bacup_driver::catalogs::pets::parse_track;
use bacup_driver::tales_ui::pet_progression::convert;
use serde_json::{Value, json};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn field(tag: &str, value: &[u8]) -> Value {
    json!({ tag: { "raw_hex": hex(value) } })
}

#[test]
fn absent_board_matches_the_baseline_step() {
    let Some(step) = tales_ui_replay_common::Step::load("35_pet_progression") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let result = convert(&step.inputs().source_data, mod_dir.path()).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}

#[test]
fn nodes_preserve_64bit_uid_and_ignore_fallback_and_trailing_fields() {
    let fields = vec![
        field("PGTI", &(2u64.pow(60) + 3).to_le_bytes()),
        field("NAM0", &5u32.to_le_bytes()),
        field("NAM1", b"\0\0\0\0"),
        field("NAM1", b"<ID=123>Primary\0"),
        field("NAM5", &123u32.to_le_bytes()),
        field("ITME", b""),
        field("NAM1", b"<ID=124>Fallback\0"),
        field("NAM0", b"\x01"),
    ];
    let nodes = parse_track(&fields, &|_| Ok(None)).unwrap();
    assert_eq!(
        Value::Array(nodes.into_iter().map(Value::Object).collect::<Vec<_>>()),
        json!([{"uid": (2u64.pow(60) + 3).to_string(), "level": 5, "name": "Primary", "icon_id": 123}])
    );
}

#[test]
fn incomplete_or_duplicate_node_is_rejected() {
    assert!(parse_track(&[field("PGTI", &1u64.to_le_bytes())], &|_| Ok(None)).is_err());
    let node = [
        field("PGTI", &1u64.to_le_bytes()),
        field("NAM0", &5u32.to_le_bytes()),
        field("NAM1", b"<ID=123>Test\0"),
    ];
    let duplicated: Vec<Value> = node.iter().chain(node.iter()).cloned().collect();
    assert!(parse_track(&duplicated, &|_| Ok(None)).is_err());
}

#[test]
fn prerequisites_after_primary_reward_keep_the_full_uid() {
    let uid = 2u64.pow(60) + 5;
    let fields = vec![
        field("PGTI", &1u64.to_le_bytes()),
        field("NAM0", &5u32.to_le_bytes()),
        field("NAM1", b"<ID=123>Test\0"),
        field("ITME", b""),
        field("NAME", &uid.to_le_bytes()),
    ];
    let nodes = parse_track(&fields, &|_| Ok(None)).unwrap();
    assert_eq!(nodes[0]["requires"], json!([uid.to_string()]));
}
