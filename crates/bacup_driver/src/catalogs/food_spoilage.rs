//! FO76 food spoilage catalog for the Tales runtime.
//!
//! Evidence (SeventySix.esm, FO76 client): ALCH ENIT carries `Health` (a CURV whose JASF names a
//! misc/curvetables JSON: condition points by level) and `Spoiled` (the item a stack turns into).
//! Stash activator groups set cold-storage rates through default objects; an ACTI joins a group
//! through VendableItemDatas[].VendableItemDatasUnknown (the group GLOB). Decay runs on the server
//! at GMST fFoodHealthDegradationRatePerMinute condition points per minute.

use std::collections::HashSet;
use std::path::Path;

use mk_core::plugin_catalog::write_owned_document;
use serde_json::{Map, Value, json};

use super::source::{CatalogError, Fields, Reader, Resolver, Result, first, invalid, number, reference_id};

pub const OWNER: &str = "B21_FoodSpoilage";
pub const FEATURE: &str = "FoodSpoilage";
const DECAY_POLICY: &str = "fFoodHealthDegradationRatePerMinute condition points per minute of unpaused play; the curve x is the player's level.";
const RATE_GMST: &str = "fFoodHealthDegradationRatePerMinute";

/// (group GLOB EditorID, class, spoil-rate DFOB EditorID). The pairing is the engine's.
const STORAGE_GROUPS: [(&str, &str, &str); 3] = [
    ("WorkshopStashActivatorGroup_Refrigerator", "refrigerator", "WorkshopStashActivatorGroupRefrigeratorSpoilRate_DO"),
    ("WorkshopStashActivatorGroup_Cryo_Freezer", "freezer", "WorkshopStashActivatorGroupFreezerSpoilRate_DO"),
    ("WorkshopStashActivatorGroup_Fermenter", "fermenter", "WorkshopStashActivatorGroupFermenterSpoilRate_DO"),
];

fn storage_keyword(name: &str) -> Option<&'static str> {
    match name {
        "refrigerator" => Some("Workbench_Crafting_Refrigerator"),
        "freezer" => Some("Workbench_Crafting_Freezer"),
        _ => None,
    }
}

/// Default profiles for food FO76 has no record for: (category, required keywords, excluded keywords).
const CATEGORY_KEYWORDS: [(&str, &[&str], &[&str]); 4] = [
    ("raw_meat", &["IngredientTypeMeat", "MealTypeRaw"], &[]),
    ("cooked_meat", &["IngredientTypeMeat", "MealTypeCooked"], &["MealTypeTasty"]),
    ("raw_vegetable", &["IngredientTypeVegetable", "MealTypeRaw"], &[]),
    ("cooked_vegetable", &["IngredientTypeVegetable", "MealTypeCooked"], &["MealTypeTasty", "IngredientTypeMeat"]),
];

fn read_curve(source_root: &Path, relative: &str) -> Result<Value> {
    let rel = relative.replace('\\', "/");
    // Lexical check: archived curve tables have no real path to canonicalize.
    let path = source_root.join("misc/curvetables/json").join(&rel);
    if rel.split('/').any(|part| part == "..") || Path::new(&rel).has_root() || rel.contains(':') {
        return invalid("Food curve escapes source root");
    }
    let document: Value = serde_json::from_str(&crate::util::named_fs::source::read_to_string(&path)?)
        .map_err(|error| CatalogError::Invalid(error.to_string()))?;
    let points = document["curve"].as_array().cloned().unwrap_or_default();
    let mut previous = f64::NEG_INFINITY;
    for point in &points {
        let (x, y) = (number(&point["x"])?, number(&point["y"])?);
        if x <= previous || y < 0.0 {
            return invalid(format!("Invalid food condition curve {relative}"));
        }
        previous = x;
    }
    Ok(Value::Array(points.iter().map(|point| json!({"x": point["x"], "y": point["y"]})).collect()))
}

fn keyword_ids(fields: &Fields) -> Vec<u32> {
    first(fields, "Keywords").as_array().into_iter().flatten().filter_map(reference_id).filter(|id| *id != 0).collect()
}

struct Profile {
    keywords: HashSet<String>,
    health: u32,
    spoiled: u32,
}

fn binding(
    source: &mut Reader,
    resolver: &Resolver,
    base: Option<&Resolver>,
    signature: &str,
    raw: Option<u32>,
) -> Result<Value> {
    let Some(raw) = raw.filter(|raw| *raw != 0) else { return Ok(Value::Null) };
    let (found_signature, eid, _) = source.fields(raw)?;
    if found_signature != signature {
        return Ok(Value::Null);
    }
    let mut value = resolver.resolve(signature, &eid)?;
    if let (None, "KYWD", Some(base)) = (&value, signature, base) {
        value = base.resolve(signature, &eid)?;
    }
    Ok(value.map_or(Value::Null, Value::String))
}

fn exact_row(source: &Reader, signature: &str, editor_id: &str) -> Result<Option<u32>> {
    Ok(source.rows(signature, editor_id)?.into_iter().find(|row| row.editor_id == editor_id).map(|row| row.raw_id))
}

pub fn build_catalog(
    source: &mut Reader,
    resolver: &Resolver,
    source_root: &Path,
    base: Option<&Resolver>,
) -> Result<Value> {
    let mut curves: Vec<(u32, String, Value)> = Vec::new();
    let mut foods = Vec::new();
    let mut profiles = Vec::new();
    for row in source.rows("ALCH", "*")? {
        let fields = source.fields(row.raw_id)?.2;
        let data = first(&fields, "EffectData");
        let health = data.get("Health").and_then(reference_id).filter(|id| *id != 0);
        let spoiled = data.get("Spoiled").and_then(reference_id).filter(|id| *id != 0);
        let (Some(health), Some(spoiled)) = (health, spoiled) else { continue };
        if !curves.iter().any(|(id, ..)| *id == health) {
            let curve_eid = source.editor_id(health)?;
            let curve_fields = source.fields(health)?.2;
            let relative = ["CRVE", "JASF"]
                .iter()
                .map(|key| first(&curve_fields, key))
                .find(|value| !value.is_null() && value.as_str() != Some(""));
            let Some(Value::String(relative)) = relative else {
                return invalid(format!("Food condition curve missing for {}", row.editor_id));
            };
            curves.push((health, curve_eid, read_curve(source_root, relative)?));
        }
        let (_, curve_eid, points) = curves.iter().find(|(id, ..)| *id == health).expect("curve inserted above").clone();
        let mut keywords = HashSet::new();
        for id in keyword_ids(&fields) {
            keywords.insert(source.editor_id(id)?);
        }
        profiles.push(Profile { keywords, health, spoiled });
        foods.push(json!({
            "form": resolver.resolve("ALCH", &row.editor_id)?,
            "editor_id": row.editor_id,
            "spoiled": binding(source, resolver, base, "ALCH", Some(spoiled))?,
            "curve_id": curve_eid,
            "curve": points,
        }));
    }

    let mut defaults = Map::new();
    for (category, required, excluded) in CATEGORY_KEYWORDS {
        let mut votes: Vec<((u32, u32), u32)> = Vec::new();
        for profile in &profiles {
            let matches = required.iter().all(|key| profile.keywords.contains(*key))
                && !excluded.iter().any(|key| profile.keywords.contains(*key));
            if !matches {
                continue;
            }
            let key = (profile.health, profile.spoiled);
            match votes.iter_mut().find(|(existing, _)| *existing == key) {
                Some((_, count)) => *count += 1,
                None => votes.push((key, 1)),
            }
        }
        // Counter.most_common(1): the first-inserted among equal counts.
        let mut best: Option<((u32, u32), u32)> = None;
        for vote in &votes {
            if best.is_none_or(|current| vote.1 > current.1) {
                best = Some(*vote);
            }
        }
        let Some(((health, spoiled), count)) = best else {
            return invalid(format!("No FO76 food matches the {category} default"));
        };
        let total: u32 = votes.iter().map(|(_, count)| count).sum();
        let (_, curve_eid, points) = curves.iter().find(|(id, ..)| *id == health).expect("every profile has a curve");
        defaults.insert(
            category.into(),
            json!({"curve_id": curve_eid, "curve": points,
                   "spoiled": binding(source, resolver, base, "ALCH", Some(spoiled))?,
                   "fo76_items": count, "fo76_matches": total}),
        );
    }

    let mut storage = Map::new();
    let mut group_ids: Vec<(u32, &str)> = Vec::new();
    for (group_eid, name, rate_eid) in STORAGE_GROUPS {
        let group = exact_row(source, "GLOB", group_eid)?;
        let rate_object = exact_row(source, "DFOB", rate_eid)?;
        let (Some(group), Some(rate_object)) = (group, rate_object) else {
            return invalid(format!("FO76 storage group {group_eid} or {rate_eid} missing"));
        };
        let rate_global = reference_id(first(&source.fields(rate_object)?.2, "Object"));
        let Some(rate_global) = rate_global else { return invalid("Food storage rate object has no global") };
        let rate = number(first(&source.fields(rate_global)?.2, "Value"))?;
        let keyword = match storage_keyword(name) {
            Some(keyword_eid) => {
                let raw = exact_row(source, "KYWD", keyword_eid)?;
                binding(source, resolver, base, "KYWD", raw)?
            }
            None => Value::Null,
        };
        storage.insert(name.into(), json!({"rate": rate, "group": group_eid, "bases": [], "keyword": keyword}));
        group_ids.push((group & 0xFF_FFFF, name));
    }
    for row in source.rows("ACTI", "*")? {
        let fields = source.fields(row.raw_id)?.2;
        for entry in first(&fields, "VendableItemDatas").as_array().into_iter().flatten() {
            let group = entry.get("VendableItemDatasUnknown").and_then(Value::as_u64).unwrap_or(0) & 0xFF_FFFF;
            let Some((_, name)) = group_ids.iter().find(|(id, _)| u64::from(*id) == group) else { continue };
            if let Some(form) = resolver.resolve("ACTI", &row.editor_id)? {
                let bases = storage[*name]["bases"].as_array_mut().expect("bases is an array");
                if !bases.iter().any(|existing| existing.as_str() == Some(&form)) {
                    bases.push(Value::String(form));
                }
            }
        }
    }
    for entry in storage.values_mut() {
        entry["bases"].as_array_mut().expect("bases is an array").sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    }

    let Some(rate_setting) = exact_row(source, "GMST", RATE_GMST)? else {
        return invalid(format!("FO76 GMST {RATE_GMST} missing"));
    };
    let value = first(&source.fields(rate_setting)?.2, "Value").clone();
    let points_per_minute = number(value.get("value").unwrap_or(&value))?;
    if points_per_minute < 0.0 {
        return invalid(format!("Invalid {RATE_GMST} {points_per_minute}"));
    }
    let can_spoil = exact_row(source, "KYWD", "ObjectTypeCanSpoil")?;
    Ok(json!({
        "version": 1, "decay_policy": DECAY_POLICY, "points_per_minute": points_per_minute,
        "foods": foods, "defaults": defaults, "storage": storage,
        "can_spoil_keyword": binding(source, resolver, base, "KYWD", can_spoil)?,
    }))
}

pub fn to_document(catalog: &Value) -> Value {
    let mut settings = Map::new();
    for key in ["decay_policy", "points_per_minute", "defaults", "storage", "can_spoil_keyword"] {
        settings.insert(key.into(), catalog[key].clone());
    }
    let foods: Vec<Value> = catalog["foods"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["form"].as_str().is_some_and(|form| !form.is_empty()))
        .cloned()
        .collect();
    json!({"version": catalog["version"], "settings": settings, "foods": foods})
}

pub fn emit_catalog(
    source: &mut Reader,
    resolver: &Resolver,
    output_mod: &Path,
    source_root: &Path,
    base: Option<&Resolver>,
) -> Result<Value> {
    let catalog = build_catalog(source, resolver, source_root, base)?;
    let Value::Object(document) = to_document(&catalog) else { unreachable!("to_document builds an object") };
    write_owned_document(OWNER, FEATURE, &resolver.plugin_name, &document, output_mod)?;
    Ok(catalog)
}
