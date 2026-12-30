//! Wraps the `emit_challenge_catalog` conversion phase's record walk into the Challenges document.

use std::path::Path;

use mk_core::plugin_catalog::{form_key, write_owned_document};
use serde_json::{Value, json};

use super::source::{CatalogError, OpenTarget, Plugin, Result, invalid};

pub const OWNER: &str = "B21_Challenges";
pub const FEATURE: &str = "Challenges";
const RAW_CATALOG: &str = "debug/challenges_native.json";
const REPORT: &str = "debug/challenges_report.json";

fn link(output_plugin: &str, value: &Value) -> Result<Value> {
    match value.as_str() {
        Some(hex) if !hex.is_empty() => {
            let id = u32::from_str_radix(hex, 16).map_err(|_| CatalogError::Invalid(format!("bad form id {hex}")))?;
            Ok(Value::String(form_key(output_plugin, id)))
        }
        _ => Ok(value.clone()),
    }
}

fn links(output_plugin: &str, value: &Value) -> Result<Value> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| link(output_plugin, item))
        .collect::<Result<Vec<_>>>()
        .map(Value::Array)
}

/// `raw` has bare hex ids relative to the output plugin.
pub fn to_document(raw: &Value, output_plugin: &str) -> Result<Value> {
    let mut challenges = Vec::new();
    for row in raw["challenges"].as_array().into_iter().flatten() {
        let mut row = row.as_object().cloned().unwrap_or_default();
        let id = link(output_plugin, row.get("id").unwrap_or(&Value::Null))?;
        let parent = link(output_plugin, row.get("parent").unwrap_or(&Value::Null))?;
        let prerequisites = links(output_plugin, row.get("prerequisites").unwrap_or(&Value::Null))?;
        let sub_challenges = links(output_plugin, row.get("sub_challenges").unwrap_or(&Value::Null))?;
        row.insert("id".into(), id);
        row.insert("parent".into(), parent);
        row.insert("prerequisites".into(), prerequisites);
        row.insert("sub_challenges".into(), sub_challenges);
        challenges.push(Value::Object(row));
    }
    Ok(json!({
        "version": 1,
        "settings": {"source": raw.get("source").cloned().unwrap_or_else(|| json!({})), "output_plugin": output_plugin},
        "categories": raw.get("categories").cloned().unwrap_or_else(|| json!([])),
        "challenges": challenges,
    }))
}

/// `converted` is the converted plugin (`converted_mod/output_plugin_name`); the converted forms
/// also resolve through its masters in `target_data_dir`.
pub fn emit_challenge_catalog(
    source: &Plugin,
    converted: &Plugin,
    converted_mod: &Path,
    target_data_dir: Option<&Path>,
    output_plugin_name: &str,
    source_sha256: &str,
    open_target: OpenTarget,
) -> Result<Value> {
    if let Some(dir) = target_data_dir.filter(|dir| !source_vfs::is_dir(&dir)) {
        return invalid(format!("Challenge catalog target data directory is missing: {}", dir.display()));
    }
    let catalog_path = converted_mod.join(RAW_CATALOG);
    match std::fs::remove_file(&catalog_path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let mut masters = Vec::new();
    if let Some(data) = target_data_dir {
        for master in converted.masters()? {
            let path = data.join(master);
            if source_vfs::is_file(&path) {
                masters.push(open_target(&path)?);
            }
        }
    }
    let lookups: Vec<u64> = std::iter::once(converted.id()).chain(masters.iter().map(|master| master.id())).collect();
    conversion_native::phase::challenges::emit_catalog_handles(
        source.id(),
        &lookups,
        &catalog_path,
        &converted_mod.join(REPORT),
        source_sha256,
    )
    .map_err(|error| CatalogError::Invalid(error.to_string()))?;
    let raw: Value = serde_json::from_str(&crate::util::named_fs::source::read_to_string(&catalog_path)?)
        .map_err(|error| CatalogError::Invalid(error.to_string()))?;
    let document = to_document(&raw, output_plugin_name)?;
    let Value::Object(map) = &document else { unreachable!("to_document builds an object") };
    write_owned_document(OWNER, FEATURE, output_plugin_name, map, converted_mod)?;
    Ok(document)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::catalogs::source::{open_target, sha256_file};

    #[test]
    fn document_links_hex_ids_to_form_keys() {
        let raw = json!({"source": {"a": 1}, "categories": [], "challenges": [
            {"id": "00ABCD", "name": "x", "prerequisites": ["1"], "sub_challenges": []}]});
        let doc = to_document(&raw, "SeventySix.esm").unwrap();
        let row = &doc["challenges"][0];
        assert_eq!(row["id"], "SeventySix.esm:00ABCD");
        assert_eq!(row["parent"], Value::Null);
        assert_eq!(row["prerequisites"][0], "SeventySix.esm:000001");
    }

    #[test]
    fn matches_baseline_on_fo76_source() {
        let dir = parity::skip_unless_parity!();
        let source = PathBuf::from(std::env::var_os("MK_CATALOG_FO76_ESM").unwrap_or_else(|| r"C:\Games\Fallout76\Data\SeventySix.esm".into()));
        let converted = PathBuf::from(std::env::var_os("MK_REPO_ROOT").unwrap_or_default()).join("mods/SeventySix/SeventySix.esm");
        let fo4_data = PathBuf::from(std::env::var_os("MK_CATALOG_FO4_DATA").unwrap_or_else(|| r"C:\Games\Fallout 4\Data".into()));
        let golden_path = dir.join("b2").join("challenge.json");
        if !source_vfs::is_file(&source) || !source_vfs::is_file(&converted) || !source_vfs::is_dir(&fo4_data) || !source_vfs::is_file(&golden_path) {
            eprintln!("skipped: FO76/FO4 data or golden not available");
            return;
        }
        let work = tempfile::tempdir().unwrap();
        source_vfs::copy(&converted, work.path().join("SeventySix.esm")).unwrap();
        let golden: Value = serde_json::from_str(&source_vfs::read_to_string(golden_path).unwrap()).unwrap();
        let digest = sha256_file(&source).unwrap();
        let (source, converted) = (Plugin::load(&source, "fo76").unwrap(), Plugin::load(&work.path().join("SeventySix.esm"), "fo4").unwrap());
        let actual = emit_challenge_catalog(&source, &converted, work.path(), Some(&fo4_data), "SeventySix.esm", &digest, &open_target)
            .unwrap();
        let diff = parity::json_diff(&golden["document"], &actual);
        assert_eq!(diff.iter().take(20).collect::<Vec<_>>(), Vec::<&String>::new());
    }
}
