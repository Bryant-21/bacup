//! `CampVariants/<plugin>.json`: expanded workshop recipes grouped under their parent recipe.

use std::collections::BTreeMap;
use std::path::Path;

use regex::Regex;
use serde_json::{Value, json};

use super::source::*;

pub const FEATURE: &str = "CampVariants";

pub fn build_document(records: &BTreeMap<u32, String>, plugin: &str) -> Value {
    let expanded = Regex::new(r"^B21_FO76Workshop_([0-9A-Fa-f]{6})_([0-9A-Fa-f]{6})_([0-9]{3,})$").unwrap();
    let mut recipes: BTreeMap<String, String> = BTreeMap::new();
    for (&recipe_id, editor_id) in records {
        let Some(captures) = expanded.captures(editor_id) else { continue };
        let parent = u32::from_str_radix(&captures[1], 16).unwrap();
        let member = u32::from_str_radix(&captures[2], 16).unwrap();
        let ordinal_is_zero = captures[3].bytes().all(|digit| digit == b'0');
        if parent == 0 || member == 0 || ordinal_is_zero || parent == recipe_id || !records.contains_key(&parent) {
            continue;
        }
        let group = form_key(plugin, parent);
        recipes.insert(group.clone(), group.clone());
        recipes.insert(form_key(plugin, recipe_id), group);
    }
    json!({"version": 1, "recipes": recipes})
}

pub fn emit_camp_variants(handle: &Plugin, output_mod: &Path) -> Result<Value> {
    let self_index = handle.masters()?.len() as u32;
    let records: BTreeMap<u32, String> = handle
        .index_rows("COBJ")?
        .into_iter()
        .filter(|row| row.4 >> 24 == self_index)
        .map(|row| (row.4 & 0xFF_FFFF, row.1))
        .collect();
    let name = handle.file_name.clone();
    let document = build_document(&records, &name);
    write_document(FEATURE, &name, &object(document.clone()), output_mod)?;
    Ok(document)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::golden;

    #[test]
    fn groups_expanded_recipes_under_existing_parent() {
        let mut records = BTreeMap::new();
        records.insert(0x10, "Parent".to_string());
        records.insert(0x20, "B21_FO76Workshop_000010_000011_001".to_string());
        records.insert(0x21, "B21_FO76Workshop_000099_000011_001".to_string());
        records.insert(0x22, "B21_FO76Workshop_000010_000011_000".to_string());
        let doc = build_document(&records, "X.esm");
        assert_eq!(doc["recipes"], json!({"X.esm:000010": "X.esm:000010", "X.esm:000020": "X.esm:000010"}));
    }

    #[test]
    fn matches_baseline_on_converted_plugin() {
        let Some(inputs) = golden::inputs() else { return };
        let out = tempfile::tempdir().unwrap();
        emit_camp_variants(&Plugin::load(&inputs.converted, "fo4").unwrap(), out.path()).unwrap();
        golden::assert_matches("camp_variants", out.path(), FEATURE, "SeventySix.esm");
    }
}
