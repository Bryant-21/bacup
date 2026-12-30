//! `RealtimeVATS/SeventySix.esm.json`: the Luck critical-charge curve.

use std::path::Path;

use serde_json::{Value, json};

use super::source::*;

pub const FEATURE: &str = "RealtimeVATS";
const PLUGIN: &str = "SeventySix.esm";
const LUCK_CURVE: &str = "LuckVATSCriticalChargeCurve_DO";

pub fn build_catalog(reader: &Reader, source_root: &Path) -> Result<Value> {
    let (_, default_object) = reader.lookup("DFOB", LUCK_CURVE)?;
    let Some(curve_id) = reference_id(first(&default_object, "Object")) else {
        return invalid(format!("{LUCK_CURVE} has no curve"));
    };
    let (curve_signature, curve_editor_id, curve_fields) = reader.fields(curve_id)?;
    let relative = first_set(&curve_fields, "JASF")
        .or_else(|| first_set(&curve_fields, "CRVE"))
        .and_then(Value::as_str)
        .filter(|_| curve_signature == "CURV");
    let Some(relative) = relative else {
        return invalid(format!("{LUCK_CURVE} does not name a curve table"));
    };
    let rel = relative.replace('\\', "/");
    // Lexical check: archived curve tables have no real path to canonicalize.
    let path = source_root.join("misc/curvetables/json").join(&rel);
    if rel.split('/').any(|part| part == "..") || Path::new(&rel).has_root() || rel.contains(':') {
        return invalid("Luck critical curve escapes the source root");
    }
    let table: Value = serde_json::from_str(&crate::util::named_fs::source::read_to_string(&path)?)
        .map_err(|error| CatalogError::Invalid(error.to_string()))?;
    let mut points: Vec<(f64, f64)> = Vec::new();
    for point in table["curve"].as_array().into_iter().flatten() {
        let (Some(x), Some(y)) = (point["x"].as_f64(), point["y"].as_f64()) else {
            return invalid(format!("Invalid Luck critical curve {relative}"));
        };
        if !x.is_finite() || !y.is_finite() || y < 0.0 || points.last().is_some_and(|last| x <= last.0) {
            return invalid(format!("Invalid Luck critical curve {relative}"));
        }
        points.push((x, y));
    }
    if points.is_empty() {
        return invalid(format!("Empty Luck critical curve {relative}"));
    }
    let curve_points: Vec<Value> = points.iter().map(|&(x, y)| json!({"x": x, "y": y})).collect();
    Ok(json!({"version": 1, "luck_critical_charge_curve": curve_points,
              "source": {"default_object": LUCK_CURVE, "curve": curve_editor_id, "file": relative}}))
}

pub fn emit_from_plugin(handle: &Plugin, output_mod: &Path, source_root: &Path) -> Result<Value> {
    let catalog = build_catalog(&Reader::new(handle), source_root)?;
    let mut settings = catalog.as_object().unwrap().clone();
    settings.shift_remove("version");
    write_document(FEATURE, PLUGIN, &object(json!({"version": catalog["version"], "settings": settings})), output_mod)?;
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
        emit_from_plugin(&Plugin::load(&inputs.source, "fo76").unwrap(), out.path(), &inputs.source_root).unwrap();
        golden::assert_matches("realtime_vats", out.path(), FEATURE, PLUGIN);
    }
}
