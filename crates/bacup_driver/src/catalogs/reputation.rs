//! Source-derived FO76 faction reputation, written as a catalog for Fusion Framework's reputation module
//! (`F4SE/Plugins/FusionFramework/Reputation/<plugin>.json`); Tales' FO76 meter reads it through the framework's
//! reputation API, its art and sounds from each faction's `display`.

use std::path::Path;

use serde_json::{Value, json};

use super::source::*;

/// Tales' retired catalog, from before the shared reputation registry; removed from the output.
const FEATURE: &str = "Reputation";
const SCHEMA_VERSION: i64 = 1;
/// Fusion Framework reads every catalog in this folder; the converted AVs stay the storage, so FO76's own reward
/// scripts that write them keep working.
pub const KARMA_REPUTATION_DIR: &str = "F4SE/Plugins/FusionFramework/Reputation";
/// Folder of the retired B21_KarmaReputation catalog; removed from the output.
const LEGACY_KARMA_REPUTATION_DIR: &str = "F4SE/Plugins/B21_KarmaReputation";
/// FO76's seven reputation ranks (`$ReputationStatus0..6` in the source translations).
const TIER_LABELS: [&str; 7] = ["Hostile", "Unfriendly", "Neutral", "Amicable", "Cordial", "Friendly", "Ally"];

struct FactionSpec {
    code: &'static str,
    name: &'static str,
    actor_value: &'static str,
    actor_value_default: &'static str,
    faction_default: &'static str,
    tier_list: &'static str,
    faction_editor_id: &'static str,
}

const FACTIONS: [FactionSpec; 2] = [
    FactionSpec {
        code: "Crater",
        name: "$Crater",
        actor_value: "Reputation_AV_Crater",
        actor_value_default: "ReputationAVCrater_DO",
        faction_default: "ReputationFactionCrater_DO",
        tier_list: "ReputationTiersCrater",
        faction_editor_id: "W05_CraterRaiderFaction",
    },
    FactionSpec {
        code: "Foundation",
        name: "$Foundation",
        actor_value: "Reputation_AV_Foundation",
        actor_value_default: "ReputationAVFoundation_DO",
        faction_default: "ReputationFactionFoundation_DO",
        tier_list: "ReputationTiersFoundation",
        faction_editor_id: "W05_SettlerFaction",
    },
];

const SOUNDS: [(&str, &str); 3] = [
    ("increase", "UIReputationIncrease"),
    ("decrease", "UIReputationDecrease"),
    ("level_up", "UIReputationLevelUp"),
];

fn required_lookup(reader: &Reader, signature: &str, editor_id: &str) -> Result<(u32, Fields)> {
    reader
        .lookup(signature, editor_id)
        .or_else(|_| invalid(format!("Missing source {signature} {editor_id}")))
}

fn default_object(reader: &Reader, editor_id: &str, expected_signature: &str, expected_editor_id: &str) -> Result<(u32, String)> {
    let (object_id, fields) = required_lookup(reader, "DFOB", editor_id)?;
    let Some(target_id) = reference_id(first(&fields, "Object")) else {
        return invalid(format!("Source DFOB {editor_id} has no object"));
    };
    let (target_signature, target_editor_id, _) = reader.fields(target_id)?;
    if target_signature != expected_signature || target_editor_id != expected_editor_id {
        return invalid(format!(
            "Source DFOB {editor_id} points to {target_signature} {target_editor_id}, expected {expected_signature} {expected_editor_id}"
        ));
    }
    Ok((object_id, target_editor_id))
}

fn finite_number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}

pub fn build_catalog(reader: &Reader, resolver: &Resolver, output_plugin: &str, source_name: &str, source_sha256: &str) -> Result<Value> {
    let mut factions = Vec::new();
    let mut missing_converted: Vec<String> = Vec::new();
    let mut resolve = |signature: &str, editor_id: &str| -> Result<Option<String>> {
        let result = resolver.resolve(signature, editor_id)?;
        if result.is_none() {
            missing_converted.push(format!("{signature}:{editor_id}"));
        }
        Ok(result)
    };
    for spec in &FACTIONS {
        let (actor_id, actor_fields) = required_lookup(reader, "AVIF", spec.actor_value)?;
        let (actor_default_id, _) = default_object(reader, spec.actor_value_default, "AVIF", spec.actor_value)?;
        let (faction_default_id, faction_editor_id) =
            default_object(reader, spec.faction_default, "FACT", spec.faction_editor_id)?;
        let (tier_list_id, tier_list_fields) = required_lookup(reader, "FLST", spec.tier_list)?;
        let tier_ids: Vec<Option<u32>> = values(&tier_list_fields, "FormID").iter().map(reference_id).collect();
        if tier_ids.len() != 7 || tier_ids.iter().any(Option::is_none) {
            return invalid(format!("Source FLST {} must contain seven tiers", spec.tier_list));
        }
        let mut tiers = Vec::new();
        let mut previous = f64::NEG_INFINITY;
        for (index, tier_id) in tier_ids.into_iter().flatten().enumerate() {
            let (tier_signature, tier_editor_id, tier_fields) = reader.fields(tier_id)?;
            let value = finite_number(first(&tier_fields, "Value"));
            let (true, Some(value)) = (tier_signature == "GLOB" && !tier_editor_id.is_empty(), value) else {
                return invalid(format!("Invalid tier {index} in {}", spec.tier_list));
            };
            if value <= previous {
                return invalid(format!("Non-increasing tier {index} in {}", spec.tier_list));
            }
            previous = value;
            tiers.push(json!({
                "index": index,
                "label": format!("$ReputationStatus{index}"),
                "threshold": value,
                "global": resolve("GLOB", &tier_editor_id)?,
                "source_global": source_form(source_name, tier_id),
                "source_global_editor_id": tier_editor_id,
            }));
        }
        let bounds = ["MinimumValue", "MaximumValue", "DefaultValue"].map(|key| finite_number(first(&actor_fields, key)));
        let [Some(minimum), Some(maximum), Some(default)] = bounds else {
            return invalid(format!("Source AVIF {} has invalid bounds", spec.actor_value));
        };
        let actor_value = resolve("AVIF", spec.actor_value)?;
        factions.push(json!({
            "available": actor_value.is_some(),
            "code": spec.code,
            "name": spec.name,
            "actor_value": actor_value,
            "source_actor_value": source_form(source_name, actor_id),
            "source_actor_value_default": source_form(source_name, actor_default_id),
            "faction": resolve("FACT", &faction_editor_id)?,
            "source_faction_default": source_form(source_name, faction_default_id),
            "tier_list": source_form(source_name, tier_list_id),
            "minimum": minimum,
            "maximum": maximum,
            "default": default,
            "tiers": tiers,
        }));
    }
    let mut sounds = serde_json::Map::new();
    for (key, editor_id) in SOUNDS {
        let (object_id, _) = required_lookup(reader, "SNDR", editor_id)?;
        sounds.insert(
            key.into(),
            json!({"form": resolve("SNDR", editor_id)?, "source": source_form(source_name, object_id), "editor_id": editor_id}),
        );
    }
    Ok(json!({
        "schema_version": SCHEMA_VERSION,
        "source": {"plugin": source_name, "sha256": source_sha256},
        "output_plugin": output_plugin,
        "source_movie_contract": {
            "movie": "hudreputationmeter.swf",
            "root_class": "HUDReputationUpdatesWidget",
            "factions": FACTIONS.iter().map(|spec| spec.code).collect::<Vec<_>>(),
        },
        "factions": factions,
        "sounds": sounds,
        "missing_converted": missing_converted,
    }))
}

/// The reputation catalog (Fusion Framework's `docs/reputation-catalog.schema.json`): each available faction as a tiers faction stored on
/// its converted actor value, with FO76's thresholds and bounds. `display` carries what Tales' FO76 meter needs: the
/// movie's faction code, translation keys and the HUD sounds ("Plugin.esm:XXXXXX").
pub fn karma_reputation_catalog(catalog: &Value) -> Value {
    // The resolver writes "Plugin.esm:XXXXXX"; the framework reads "XXXXXX:Plugin.esm".
    let swap = |key: &str| key.rsplit_once(':').map(|(plugin, id)| format!("{id}:{plugin}"));
    let sounds: serde_json::Map<String, Value> = catalog["sounds"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, sound)| Some((key.clone(), sound["form"].as_str()?.into())))
        .collect();
    let factions: Vec<Value> = catalog["factions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|faction| {
            let actor_value = swap(faction["actor_value"].as_str()?)?;
            let tiers: Vec<Value> = faction["tiers"]
                .as_array()?
                .iter()
                .map(|tier| {
                    let index = tier["index"].as_u64().unwrap_or(0) as usize;
                    json!({"at": tier["threshold"], "label": TIER_LABELS.get(index).copied().unwrap_or("Neutral")})
                })
                .collect();
            let members: Vec<String> = faction["faction"].as_str().and_then(swap).into_iter().collect();
            Some(json!({
                "id": faction["code"].as_str()?.to_lowercase(),
                "name": faction["code"],
                "model": "tiers",
                "icon": faction["code"].as_str()?.to_lowercase(),
                "actor_value": actor_value,
                "min": faction["minimum"],
                "max": faction["maximum"],
                "start": faction["default"],
                "tiers": tiers,
                "members": members,
                "note": format!("FO76 {} reputation; Tales' converted reward scripts write the actor value", faction["code"].as_str().unwrap_or("")),
                "display": {
                    "code": faction["code"],
                    "name": faction["name"],
                    "labels": faction["tiers"].as_array()?.iter().map(|tier| tier["label"].clone()).collect::<Vec<_>>(),
                    "sounds": sounds,
                },
            }))
        })
        .collect();
    json!({"plugin": catalog["output_plugin"], "group": "Fallout 76", "factions": factions})
}

pub fn emit_reputation_catalog(source: &Plugin, converted: &Plugin, output_mod: &Path, source_sha256: &str) -> Result<Value> {
    let output_plugin = converted.file_name.clone();
    let resolver = Resolver::new(converted)?;
    let catalog = build_catalog(&Reader::new(source), &resolver, &output_plugin, &source.file_name, source_sha256)?;
    let _ = std::fs::remove_file(output_mod.join(mk_core::plugin_catalog::catalog_path(FEATURE, &output_plugin)));
    let _ = std::fs::remove_file(output_mod.join(LEGACY_KARMA_REPUTATION_DIR).join(format!("{output_plugin}.json")));
    let directory = output_mod.join(KARMA_REPUTATION_DIR);
    crate::util::named_fs::create_dir_all(&directory)?;
    crate::util::named_fs::write(directory.join(format!("{output_plugin}.json")), serde_json::to_vec_pretty(&karma_reputation_catalog(&catalog)).map_err(|error| CatalogError::Invalid(error.to_string()))?)?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::golden;

    #[test]
    fn karma_reputation_catalog_keeps_the_converted_actor_value_and_fo76_tiers() {
        let tiers: Vec<Value> = [-5000.0, -2500.0, 0.0, 1000.0, 2000.0, 3500.0, 6000.0]
            .iter()
            .enumerate()
            .map(|(index, threshold)| json!({"index": index, "threshold": threshold}))
            .collect();
        let catalog = json!({"output_plugin": "SeventySix.esm", "sounds": {"level_up": {"form": "SeventySix.esm:00F00D"}}, "factions": [
            {"code": "Crater", "name": "$Crater", "actor_value": "SeventySix.esm:55C5BF", "faction": "SeventySix.esm:000ABC",
             "minimum": -5000.0, "maximum": 8000.0, "default": 0.0, "tiers": tiers},
            {"code": "Foundation", "actor_value": null, "tiers": []}]});
        let out = karma_reputation_catalog(&catalog);
        assert_eq!(out["plugin"], "SeventySix.esm");
        let factions = out["factions"].as_array().unwrap();
        assert_eq!(factions.len(), 1, "an unconverted faction has no storage and is left out");
        assert_eq!(factions[0]["id"], "crater");
        assert_eq!(factions[0]["actor_value"], "55C5BF:SeventySix.esm");
        assert_eq!(factions[0]["members"][0], "000ABC:SeventySix.esm");
        assert_eq!(factions[0]["tiers"][6], json!({"at": 6000.0, "label": "Ally"}));
        let display = &factions[0]["display"];
        assert_eq!(display["code"], "Crater");
        assert_eq!(display["name"], "$Crater");
        assert_eq!(display["labels"].as_array().unwrap().len(), 7);
        assert_eq!(display["sounds"]["level_up"], "SeventySix.esm:00F00D");
    }

    #[test]
    fn writes_only_the_karma_reputation_catalog_on_fo76_source() {
        let Some(inputs) = golden::inputs() else { return };
        let out = tempfile::tempdir().unwrap();
        let stale = out.path().join(mk_core::plugin_catalog::catalog_path(FEATURE, "SeventySix.esm"));
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        std::fs::write(&stale, "{}").unwrap();
        let (source, converted) = (Plugin::load(&inputs.source, "fo76").unwrap(), Plugin::load(&inputs.converted, "fo4").unwrap());
        emit_reputation_catalog(&source, &converted, out.path(), &"0".repeat(64)).unwrap();
        assert!(!stale.exists(), "Tales' own reputation catalog is gone");
        let written: Value =
            serde_json::from_slice(&source_vfs::read(out.path().join(KARMA_REPUTATION_DIR).join("SeventySix.esm.json")).unwrap()).unwrap();
        let codes: Vec<&str> = written["factions"].as_array().unwrap().iter().filter_map(|f| f["display"]["code"].as_str()).collect();
        assert_eq!(codes, ["Crater", "Foundation"]);
    }
}
