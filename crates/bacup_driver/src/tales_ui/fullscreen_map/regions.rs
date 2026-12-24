use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use super::PLUGIN_ASSETS_REL;
use crate::catalogs::source::Plugin;
use crate::tales_ui::common::{Newline, write_text};
use crate::tales_ui::{Result, TalesUiError};

const EXCLUDED: [&str; 7] = ["border", "weather", "nudge", "workshop", "subregion", "test", "distant"];

fn excluded(editor_id: &str) -> bool {
    EXCLUDED.iter().any(|part| editor_id.contains(part))
}

fn reference(value: &Value) -> String {
    let reference = value.get("reference");
    let plugin = reference.and_then(|r| r.get("plugin")).and_then(Value::as_str).unwrap_or("");
    let object_id = match reference.and_then(|r| r.get("object_id")) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    format!("{}:{}", plugin.to_lowercase(), object_id.to_lowercase())
}

pub(crate) fn name(value: &Value, language: &str) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(map) => {
            if let Some(Value::String(text)) = map.get("Value") {
                return text.clone();
            }
            for candidate in [language, "English"] {
                for entry in map.get("Values").and_then(Value::as_array).into_iter().flatten() {
                    if entry.get("Language").and_then(Value::as_str) == Some(candidate) {
                        return entry.get("String").and_then(Value::as_str).unwrap_or("").to_string();
                    }
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

/// Python `str.strip()` on the location name.
fn py_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

pub(crate) fn merged_fields(record: &Value) -> Map<String, Value> {
    let mut fields = Map::new();
    for field in record.get("fields").and_then(Value::as_array).into_iter().flatten() {
        for (key, value) in field.as_object().into_iter().flatten() {
            fields.insert(key.clone(), value.clone());
        }
    }
    fields
}

pub fn build_region_catalog(
    regions: &[Value],
    locations: &HashMap<String, Map<String, Value>>,
    region_keyword: &str,
    world_key: &str,
    worldspace: &str,
    language: &str,
) -> Value {
    let mut grouped: IndexMap<String, (String, Vec<Value>)> = IndexMap::new();
    for record in regions {
        let editor_id = record.get("eid").and_then(Value::as_str).unwrap_or("").to_lowercase();
        let flags = i64::from_str_radix(record.get("flags").and_then(Value::as_str).unwrap_or("0"), 16).unwrap_or(0);
        if excluded(&editor_id) || flags & 0x20 != 0 {
            continue;
        }
        let fields = merged_fields(record);
        if reference(fields.get("WorldspaceReference").unwrap_or(&Value::Null)) != world_key {
            continue;
        }
        let location_key = reference(fields.get("Location").unwrap_or(&Value::Null));
        let Some(location) = locations.get(&location_key) else { continue };
        let has_keyword = location
            .get("Keywords")
            .and_then(Value::as_array)
            .is_some_and(|keywords| keywords.iter().any(|keyword| reference(keyword) == region_keyword));
        if !has_keyword {
            continue;
        }
        let label = py_strip(&name(location.get("Name").unwrap_or(&Value::Null), language)).to_string();
        if label.is_empty() {
            continue;
        }
        let polygons: Vec<Value> = record["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|field| field.get("Points").and_then(Value::as_array))
            .filter(|points| points.len() >= 3)
            .map(|points| Value::Array(points.iter().map(|p| json!([p["PointsX"], p["PointsY"]])).collect()))
            .collect();
        if !polygons.is_empty() {
            grouped.entry(location_key).or_insert_with(|| (label, Vec::new())).1.extend(polygons);
        }
    }
    let regions: Vec<Value> =
        grouped.into_values().map(|(label, polygons)| json!({"name": label, "polygons": polygons})).collect();
    json!({"worldspace": worldspace, "regions": regions})
}

/// `plugin`: the FO76 source plugin, opened with its strings.
pub fn export_region_labels(plugin: &Plugin, mod_root: &Path) -> Result<usize> {
    let language = "English";
    let rows = plugin.index_rows_of(Some(&["KYWD", "WRLD", "REGN", "LCTN"]))?;
    let missing = |what: &str| TalesUiError::Invalid(format!("{what} not found in {}", plugin.file_name));
    let keyword = rows.iter().find(|r| r.2 == "KYWD" && r.1 == "LocTypeRegion").ok_or_else(|| missing("LocTypeRegion"))?;
    let world = rows.iter().find(|r| r.2 == "WRLD" && r.1.to_lowercase() == "appalachia").ok_or_else(|| missing("Appalachia"))?;
    let key = |row: &(String, String, String, u32, u32)| format!("{}:{:06x}", plugin.file_name.to_lowercase(), row.3);

    let mut regions = Vec::new();
    for row in rows.iter().filter(|r| r.2 == "REGN" && !excluded(&r.1.to_lowercase())) {
        regions.push(plugin.authoring_record(row.4)?.unwrap_or_else(|| json!({})));
    }
    let referenced: BTreeSet<String> = regions
        .iter()
        .flat_map(|record| record.get("fields").and_then(Value::as_array).into_iter().flatten())
        .filter_map(|field| field.get("Location"))
        .map(reference)
        .collect();
    let mut locations = HashMap::new();
    for row in rows.iter().filter(|r| r.2 == "LCTN" && referenced.contains(&key(r))) {
        let record = plugin.authoring_record(row.4)?.unwrap_or_else(|| json!({}));
        locations.insert(key(row), merged_fields(&record));
    }
    let catalog = build_region_catalog(&regions, &locations, &key(keyword), &key(world), &world.1, language);
    let count = catalog["regions"].as_array().map_or(0, Vec::len);
    let text = serde_json::to_string(&catalog).map_err(|e| TalesUiError::Invalid(e.to_string()))?;
    write_text(&mod_root.join(PLUGIN_ASSETS_REL).join("maps/appalachia/regions.json"), &(text + "\n"), Newline::Crlf)?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(object_id: &str) -> Value {
        json!({"reference": {"plugin": "World.esm", "object_id": object_id}})
    }

    fn region(eid: &str, location: &str, world: &str) -> Value {
        json!({"eid": eid, "fields": [
            {"WorldspaceReference": reference(world)}, {"Location": reference(location)},
            {"Points": [{"PointsX": 0, "PointsY": 0}, {"PointsX": 200, "PointsY": 0}, {"PointsX": 0, "PointsY": 200}]},
        ]})
    }

    fn catalog(records: &[Value], locations: Value, language: &str) -> Value {
        let locations = locations
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.as_object().unwrap().clone()))
            .collect();
        build_region_catalog(records, &locations, "world.esm:000003", "world.esm:000001", "World", language)
    }

    #[test]
    fn only_major_region_locations_supply_labels() {
        let locations = json!({
            "world.esm:000002": {"Name": "The Forest", "Keywords": [reference("000003")]},
            "world.esm:000004": {"Name": "Local site", "Keywords": []},
        });
        let mut records: Vec<Value> = ["ForestObjectRegion", "ForestSubRegion01", "ForestBorder", "ForestWeather",
            "ForestRegionNudge01", "WorkshopForest", "ForestDistantObjectRegion", "TestForestRegion"]
            .iter()
            .map(|eid| region(eid, "000002", "000001"))
            .collect();
        records.push(region("Site", "000004", "000001"));
        records.push(region("DifferentWorld", "000002", "000099"));
        let mut deleted = region("DeletedForest", "000002", "000001");
        deleted["flags"] = json!("00000020");
        records.push(deleted);
        let result = catalog(&records, locations, "English");
        assert_eq!(result["regions"].as_array().unwrap().len(), 1);
        assert_eq!(result["regions"][0]["name"], "The Forest");
        assert_eq!(result["regions"][0]["polygons"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn regions_sharing_a_major_location_merge_and_keep_disconnected_polygons() {
        let mut records = vec![region("ForestObjectRegion", "000002", "000001"), region("ForestAddition", "000002", "000001")];
        let duplicate = records[0]["fields"][2].clone();
        records[0]["fields"].as_array_mut().unwrap().push(duplicate);
        let locations = json!({"world.esm:000002": {"Name": {"Values": [
            {"Language": "English", "String": "The Forest"}, {"Language": "French", "String": "La For\u{ea}t"}]},
            "Keywords": [reference("000003")]}});
        let result = catalog(&records, locations, "French");
        assert_eq!(result["regions"].as_array().unwrap().len(), 1);
        assert_eq!(result["regions"][0]["name"], "La For\u{ea}t");
        assert_eq!(result["regions"][0]["polygons"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn unnamed_and_missing_locations_do_not_become_editor_id_labels() {
        let records = [region("ForestObjectRegion", "000002", "000001"), region("Missing", "000099", "000001")];
        let locations = json!({"world.esm:000002": {"Keywords": [reference("000003")]}});
        assert_eq!(catalog(&records, locations, "English")["regions"], json!([]));
    }
}
