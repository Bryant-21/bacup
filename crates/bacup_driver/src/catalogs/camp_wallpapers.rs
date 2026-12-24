//! FO76 CAMP wallpapers for Tales (`CampWallpapers/<plugin>.json`); catalog half.
//!
//! A FO76 wallpaper is an OMOD on an interior wall. It adds a model swap (MDSP: each wall mesh to
//! its `_wallpaper` variant) and a material swap (MSWP). FO4 cannot attach those OMODs to a wall
//! and has no MDSP, so Tales applies both swaps to the reference from this catalog. The mesh half
//! is in `wallpaper_meshes`.

use std::path::Path;

use serde_json::{Map, Value, json};

use super::source::*;
use super::wallpaper_meshes::prepare_wallpaper_meshes;

pub const FEATURE: &str = "CampWallpapers";
const WALLPAPER_LIST: &str = "ATX_workshop_LL_Wallpapers";
const FORM_SET: i64 = 0;
const FORM_ADD: i64 = 2;
const FORM_VALUE: i64 = 4;

fn mesh_path(path: &str) -> String {
    let path = path.trim().replace('/', "\\").to_lowercase();
    path.strip_prefix("meshes\\").map(str::to_string).unwrap_or(path)
}

fn added_forms(fields: &Fields) -> Vec<u32> {
    let mut forms = Vec::new();
    for data in values(fields, "Data") {
        for row in data.get("Properties").and_then(Value::as_array).into_iter().flatten() {
            let function = row.get("FunctionType").and_then(Value::as_i64).unwrap_or(FORM_SET);
            let value = row.get("Value1").and_then(Value::as_u64).filter(|&value| value != 0);
            if row.get("ValueType").and_then(Value::as_i64) == Some(FORM_VALUE) && (function == FORM_SET || function == FORM_ADD) {
                forms.extend(value.map(|value| value as u32));
            }
        }
    }
    forms
}

fn model_pairs(fields: &Fields) -> Vec<Value> {
    let strings = |key: &str| -> Vec<String> {
        values(fields, key).iter().map(|v| v.as_str().unwrap_or_default().to_string()).collect()
    };
    strings("InitialModel")
        .iter()
        .zip(strings("NewModel"))
        .filter_map(|(original, replacement)| {
            let (original, replacement) = (mesh_path(original), mesh_path(&replacement));
            (!original.is_empty() && !replacement.is_empty() && original != replacement).then(|| json!([original, replacement]))
        })
        .collect()
}

/// The wallpapers in FO76's menu order, Remove first (`strip`: it takes the swaps off), and the
/// mesh pairs each one swaps.
pub fn build_catalog(reader: &Reader, resolver: &Resolver) -> Result<Value> {
    let (_, listing) = reader.lookup("LVLI", WALLPAPER_LIST)?;
    let mut wallpapers = Vec::new();
    let mut model_swaps = Map::new();
    let mut missing: Vec<String> = Vec::new();
    for entry in values(&listing, "LVLO") {
        let Some(object_id) = entry.get("value").and_then(reference_id) else { continue };
        let (record_signature, record_editor_id, record_fields) = reader.fields(object_id)?;
        if record_signature != "OMOD" {
            continue;
        }
        let (mut swap, mut models): (Option<String>, Option<String>) = (None, None);
        for form in added_forms(&record_fields) {
            let (target_signature, target_editor_id, target_fields) = reader.fields(form)?;
            match target_signature.as_str() {
                "MSWP" => {
                    swap = resolver.resolve("MSWP", &target_editor_id)?;
                    if swap.is_none() {
                        missing.push(target_editor_id.clone());
                    }
                }
                "MDSP" => {
                    models = Some(target_editor_id.clone());
                    if !model_swaps.contains_key(&target_editor_id) {
                        model_swaps.insert(target_editor_id.clone(), Value::Array(model_pairs(&target_fields)));
                    }
                }
                _ => {}
            }
        }
        let art = match reference_id(first(&record_fields, "ArtObject")) {
            Some(art_id) => resolver.resolve("ARTO", &reader.fields(art_id)?.1)?,
            None => None,
        };
        let Some(form) = resolver.resolve("OMOD", &record_editor_id)? else {
            missing.push(record_editor_id.clone());
            continue;
        };
        match (swap, models) {
            (None, None) => wallpapers.push(json!({"form": form, "editor_id": record_editor_id, "strip": true, "art": art})),
            (Some(swap), Some(models)) => wallpapers.push(json!({
                "form": form, "editor_id": record_editor_id, "material_swap": swap, "model_swap": models, "art": art,
            })),
            _ => {}
        }
    }
    Ok(json!({"wallpapers": wallpapers, "model_swaps": model_swaps, "missing_converted": missing}))
}

/// Also repairs the `_wallpaper` meshes under `<output_mod>/data/Meshes`; the returned catalog carries the mesh report.
pub fn emit_camp_wallpapers(source: &Plugin, converted: &Plugin, output_mod: &Path) -> Result<Value> {
    let name = converted.file_name.clone();
    let mut catalog = build_catalog(&Reader::new(source), &Resolver::new(converted)?)?;
    let model_swaps = catalog["model_swaps"].as_object().cloned().unwrap_or_default();
    let meshes = prepare_wallpaper_meshes(&output_mod.join("data").join("Meshes"), &model_swaps)?;
    let document = json!({"version": 1, "wallpapers": catalog["wallpapers"], "model_swaps": catalog["model_swaps"]});
    write_document(FEATURE, &name, &object(document), output_mod)?;
    catalog["missing_meshes"] = meshes["missing"].clone();
    catalog["repaired_meshes"] = meshes["repaired"].clone();
    catalog["unchanged_meshes"] = meshes["unchanged"].clone();
    catalog["unrepaired_meshes"] = meshes["unrepaired"].clone();
    Ok(catalog)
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
        emit_camp_wallpapers(&source, &converted, out.path()).unwrap();
        golden::assert_matches("camp_wallpapers", out.path(), FEATURE, "SeventySix.esm");
    }
}
