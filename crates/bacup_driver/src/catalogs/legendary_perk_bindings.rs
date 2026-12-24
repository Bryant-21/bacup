//! `LegendaryPerks/<plugin>.json`: `B21_Legendary_*` PERK/GLOB form keys.

use std::collections::BTreeMap;
use std::path::Path;

use regex::Regex;
use serde_json::{Value, json};

use super::source::*;

pub const FEATURE: &str = "LegendaryPerks";

pub fn binding_catalog(plugin: &str, records: &[(u32, String, String)]) -> Result<Value> {
    let record = Regex::new(r"^B21_Legendary_[A-Za-z]+_[1-4](_Value)?$").unwrap();
    let mut forms: BTreeMap<String, String> = BTreeMap::new();
    for (raw, signature, editor_id) in records {
        let Some(captures) = record.captures(editor_id) else { continue };
        let expected = if captures.get(1).is_some() { "GLOB" } else { "PERK" };
        if signature != expected {
            return invalid(format!("{editor_id} must be {expected}, got {signature}"));
        }
        let local = raw & 0xFF_FFFF;
        if local == 0 || forms.contains_key(editor_id) {
            return invalid(format!("Invalid or duplicate legendary binding: {editor_id}"));
        }
        forms.insert(editor_id.clone(), form_key(plugin, local));
    }
    Ok(json!({"version": 1, "plugin": plugin, "forms": forms}))
}

pub fn emit_legendary_perk_bindings(handle: &Plugin, output_mod: &Path) -> Result<Value> {
    let records: Vec<(u32, String, String)> = handle
        .search_any("B21_Legendary_*", &["PERK", "GLOB"], true)?
        .into_iter()
        .map(|row| (row.raw_id, row.signature, row.editor_id))
        .collect();
    let name = handle.file_name.clone();
    let catalog = binding_catalog(&name, &records)?;
    write_document(FEATURE, &name, &object(json!({"version": catalog["version"], "bindings": catalog["forms"]})), output_mod)?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::golden;

    #[test]
    fn rejects_wrong_signature_and_keeps_sorted_forms() {
        let rows = vec![
            (0x0100_0802, "PERK".to_string(), "B21_Legendary_Bash_2".to_string()),
            (0x0100_0801, "GLOB".to_string(), "B21_Legendary_Bash_2_Value".to_string()),
            (0x0100_0900, "KYWD".to_string(), "Other".to_string()),
        ];
        let catalog = binding_catalog("X.esm", &rows).unwrap();
        let keys: Vec<_> = catalog["forms"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["B21_Legendary_Bash_2", "B21_Legendary_Bash_2_Value"]);
        assert_eq!(catalog["forms"]["B21_Legendary_Bash_2"], "X.esm:000802");
        let wrong = vec![(1, "GLOB".to_string(), "B21_Legendary_Bash_1".to_string())];
        assert!(binding_catalog("X.esm", &wrong).is_err());
    }

    #[test]
    fn matches_baseline_on_converted_plugin() {
        let Some(inputs) = golden::inputs() else { return };
        let out = tempfile::tempdir().unwrap();
        emit_legendary_perk_bindings(&Plugin::load(&inputs.converted, "fo4").unwrap(), out.path()).unwrap();
        golden::assert_matches("legendary_perk_bindings", out.path(), FEATURE, "SeventySix.esm");
    }
}
