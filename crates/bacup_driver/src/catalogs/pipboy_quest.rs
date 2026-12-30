//! `QuestCategories/<plugin>.json`: the Pip-Boy quest categories. The quest walk itself is `conversion_native`'s
//! `pipboy_quest_catalog::build`; this wraps it with the SWF presentation check and the envelope.

use std::path::Path;

use serde_json::{Map, Value, json};

use super::source::*;
use crate::model::translations::{merge_packaged, translation_path};

pub const FEATURE: &str = "QuestCategories";
const PLUGIN: &str = "SeventySix.esm";

const QUEST_TAB_LABELS: [&str; 5] = ["$QUESTS_PRIMARY", "$QUESTS_SECONDARY", "$QUESTS_DAILY", "$QUESTS_LEADS", "$QUESTS_MISC"];

pub fn inspect_presentation(source_root: &Path) -> Result<Value> {
    let movie = source_root.join("interface/newpipboy_datapage.swf");
    let source = crate::util::named_fs::source::read(&movie)?;
    let classes = swf_native::abc_class_names(&source).map_err(CatalogError::Invalid)?;
    let required = ["NewPipBoy_DataPage", "NewPipBoyShared", "QuestsList", "ObjectivesList"];
    if !required.iter().all(|name| classes.iter().any(|class| class == name)) {
        return invalid("FO76 quest presentation classes are unavailable");
    }
    let listing = swf_native::abc_disassemble(&source, "NewPipBoyShared", Some("static initializer")).map_err(CatalogError::Invalid)?;
    let methods: Value = serde_json::from_str(&listing).map_err(|error| CatalogError::Invalid(error.to_string()))?;
    let code: Vec<&str> = methods
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|method| method["code"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    let code = code.join("\n");
    if QUEST_TAB_LABELS.iter().any(|key| !code.contains(&format!("PushString \"{key}\""))) {
        return invalid("Unsupported FO76 quest tab contract");
    }
    Ok(json!({
        "available": true,
        "source_movie": file_name(&movie),
        "sha256": sha256_bytes(&source),
        "source_labels": QUEST_TAB_LABELS,
        "component_owner": "vanilla_fo4",
        "converted_movies": [],
    }))
}

fn to_document(catalog: &Value) -> Map<String, Value> {
    let settings: Map<String, Value> = ["categories", "presentation", "missing_converted", "source_sha256"]
        .iter()
        .filter_map(|key| catalog.get(*key).map(|value| (key.to_string(), value.clone())))
        .collect();
    object(json!({"version": catalog["schema_version"], "settings": settings, "quests": catalog["quests"]}))
}

pub fn emit_quest_catalog(
    source: &Plugin,
    converted: &Plugin,
    source_sha256: &str,
    source_root: &Path,
    output_mod: &Path,
) -> Result<Value> {
    // Never let a previous successful catalog enable a partial/new failed conversion.
    let _ = std::fs::remove_file(output_mod.join(mk_core::plugin_catalog::catalog_path(FEATURE, PLUGIN)));
    let presentation = inspect_presentation(source_root)?;
    let mut result = conversion_native::pipboy_quest_catalog::build(source.id(), converted.id(), presentation)
        .map_err(|error| CatalogError::Invalid(error.to_string()))?;
    result["source_sha256"] = json!(source_sha256);
    merge_packaged(&translation_path(&output_mod.join("data"), "en"))?;
    write_document(FEATURE, &converted.file_name, &to_document(&result), output_mod)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::golden;

    #[test]
    fn matches_baseline_on_fo76_source() {
        let Some(inputs) = golden::inputs() else { return };
        let out = tempfile::tempdir().unwrap();
        let (source, converted) = (Plugin::load(&inputs.source, "fo76").unwrap(), Plugin::load(&inputs.converted, "fo4").unwrap());
        let digest = sha256_file(&inputs.source).unwrap();
        emit_quest_catalog(&source, &converted, &digest, &inputs.source_root, out.path()).unwrap();
        golden::assert_matches("pipboy_quest", out.path(), FEATURE, "SeventySix.esm");
    }
}
