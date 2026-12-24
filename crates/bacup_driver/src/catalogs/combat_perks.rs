//! Source-derived Bullet Storm and Onslaught bindings for Tales (`CombatPerks/<plugin>.json`).

use std::path::Path;

use serde_json::{Map, Value, json};

use super::source::*;

pub const FEATURE: &str = "CombatPerks";
const SETTING_KEYS: [&str; 8] = [
    "source", "output_plugin", "available", "damage_ownership", "runtime_supported", "stack_contract",
    "missing_converted", "missing_source",
];

const CARDS: [(&str, &str, i64); 10] = [
    ("bullet_storm_1", "HeavyGunner01", 1),
    ("bullet_storm_2", "HeavyGunner02", 2),
    ("bullet_storm_3", "HeavyGunner03", 3),
    ("bringing_the_big_guns", "HeavyGunnerMaster01", 1),
    ("bear_arms", "BearArms01", 1),
    ("lock_and_load", "LockAndLoad01", 1),
    ("gunslinger_expert", "GunslingerExpert01", 1),
    ("gunslinger_master", "GunslingerMaster01", 1),
    ("guerrilla_expert", "GuerrillaExpert01", 1),
    ("guerrilla_master", "GuerrillaMaster01", 1),
];

const ITEMS: [(&str, &str, i64); 10] = [
    ("action_hero", "mod_Custom_TheActionHero", 0),
    ("valkyrie", "RD01_Mod_Custom_Valkyrie_CustomName", 0),
    ("final_word", "mod_Custom_FinalWord", 0),
    ("foundations_vengeance", "E08B_mod_Custom_FoundationsVengeance", 0),
    ("furious", "mod_Legendary_Weapon1_DmgConsecutiveHits", 9),
    ("elders_mark", "EldersMark_Perk", 0),
    ("ticket_to_revenge", "custom_TickettoRevenge_Perk", 0),
    ("whacker_smacker", "E09B_mod_Custom_WhackerSmacker", 0),
    ("splinter", "P62_Mod_Custom_Splinter_SpecialEffect", 10),
    ("pounders", "mod_Legendary_Weapon4_Melee_Pounders", 10),
];

/// Same-EditorID record, then the `fo76`-suffixed collision record, then the converted record at
/// the source's own object id when its EditorID starts with the source EditorID.
struct ConvertedResolver<'a> {
    by_editor_id: Resolver<'a>,
    handle: &'a Plugin,
}

impl ConvertedResolver<'_> {
    fn resolve(&self, signature: &str, editor_id: &str, source_id: u32) -> Result<Option<String>> {
        if let Some(exact) = self.by_editor_id.resolve(signature, editor_id)? {
            return Ok(Some(exact));
        }
        if let Some(collision) = self.by_editor_id.resolve(signature, &format!("{editor_id}fo76"))? {
            return Ok(Some(collision));
        }
        let Ok(Some(inspected)) = self.handle.inspect(source_id) else { return Ok(None) };
        let found_signature = inspected["signature"].as_str().unwrap_or_default();
        let found_editor_id = inspected["record"]["eid"].as_str().unwrap_or_default();
        if found_signature != signature || !found_editor_id.to_lowercase().starts_with(&editor_id.to_lowercase()) {
            return Ok(None);
        }
        Ok(Some(format!("{}:{source_id:06X}", self.by_editor_id.plugin_name)))
    }
}

struct Misses {
    converted: Vec<String>,
    source: Vec<String>,
}

fn entry(
    reader: &Reader,
    resolver: &ConvertedResolver,
    source_name: &str,
    signature: &str,
    editor_id: &str,
    extra: (&str, i64),
    misses: &mut Misses,
) -> Result<Value> {
    let (form, source, available) = match reader.lookup(signature, editor_id) {
        Err(_) => {
            misses.source.push(format!("{signature}:{editor_id}"));
            (Value::Null, Value::Null, false)
        }
        Ok((object_id, _)) => {
            let target = resolver.resolve(signature, editor_id, object_id)?;
            if target.is_none() {
                misses.converted.push(format!("{signature}:{editor_id}"));
            }
            let available = target.is_some();
            (json!(target), json!(source_form(source_name, object_id)), available)
        }
    };
    let mut row = Map::new();
    row.insert("form".into(), form);
    row.insert("source".into(), source);
    row.insert("editor_id".into(), json!(editor_id));
    row.insert(extra.0.into(), json!(extra.1));
    row.insert("available".into(), json!(available));
    Ok(Value::Object(row))
}

fn build_catalog(reader: &Reader, resolver: &ConvertedResolver, output_plugin: &str, source_name: &str, source_sha256: &str) -> Result<Value> {
    let mut misses = Misses { converted: Vec::new(), source: Vec::new() };
    let mut cards = Map::new();
    for (key, editor_id, rank) in CARDS {
        cards.insert(key.into(), entry(reader, resolver, source_name, "PERK", editor_id, ("rank", rank), &mut misses)?);
    }
    let mut items = Map::new();
    for (key, editor_id, maximum) in ITEMS {
        let signature = if matches!(key, "elders_mark" | "ticket_to_revenge") { "PERK" } else { "OMOD" };
        items.insert(key.into(), entry(reader, resolver, source_name, signature, editor_id, ("maximum_stacks", maximum), &mut misses)?);
    }
    Ok(json!({
        "schema_version": 1,
        "source": {"plugin": source_name, "sha256": source_sha256},
        "output_plugin": output_plugin,
        "available": misses.converted.is_empty() && misses.source.is_empty(),
        "cards": cards,
        "items": items,
        "damage_ownership": {
            "owner": "B21_TalesFromAppalachia",
            "effects": ["furious", "splinter"],
            "percent_per_stack": 1,
            "converted_entry_points": [189, 190],
            "converted_entry_points_active": false,
        },
        "runtime_supported": {
            "generic_projectile_damage": ["bullet_storm", "furious", "splinter"],
            "stack_rules": ["bringing_the_big_guns", "lock_and_load", "final_word", "foundations_vengeance"],
        },
        "stack_contract": {
            "bullet_storm_ammo_per_stack": 30,
            "onslaught_loss_per_second": 1,
            "onslaught_reverse_gain_per_second": 1,
        },
        "missing_converted": misses.converted,
        "missing_source": misses.source,
    }))
}

fn to_document(catalog: &Value) -> Map<String, Value> {
    let settings: Map<String, Value> = SETTING_KEYS.iter().map(|key| (key.to_string(), catalog[*key].clone())).collect();
    object(json!({"version": catalog["schema_version"], "settings": settings, "cards": catalog["cards"], "items": catalog["items"]}))
}

pub fn emit_combat_perk_catalog(source: &Plugin, converted: &Plugin, output_mod: &Path, source_sha256: &str) -> Result<Value> {
    let output_plugin = converted.file_name.clone();
    let resolver = ConvertedResolver { by_editor_id: Resolver::new(converted)?, handle: converted };
    let catalog = build_catalog(&Reader::new(source), &resolver, &output_plugin, &source.file_name, source_sha256)?;
    write_document(FEATURE, &output_plugin, &to_document(&catalog), output_mod)?;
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
        emit_combat_perk_catalog(&source, &converted, out.path(), &"0".repeat(64)).unwrap();
        golden::assert_matches("combat_perks", out.path(), FEATURE, "SeventySix.esm");
    }
}
