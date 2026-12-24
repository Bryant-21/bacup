//! `PerkCardExtras/<plugin>.json`: Mystery Fission-style meat rewards and the survival spells.

use std::path::Path;

use serde_json::{Map, Value, json};

use super::source::*;
use super::player_ghoul_native::build_native_rules;

pub const FEATURE: &str = "PerkCardExtras";
const SOURCE_PLUGIN: &str = "SeventySix.esm";
const SURVIVAL_SPELLS: [u32; 2] = [0x026841, 0x054DF3];

fn members(row: &Value) -> Map<String, Value> {
    row.as_array()
        .into_iter()
        .flatten()
        .filter_map(|member| Some((member.get("memberName")?.as_str()?.to_string(), member.get("Value")?.clone())))
        .collect()
}

fn form_id(value: &Value) -> Option<u32> {
    value.get("FormID").and_then(reference_id)
}

pub fn build_catalog(source: &Reader, resolver: &Resolver, base_resolver: Option<&Resolver>) -> Result<Value> {
    let binding = |raw: Option<u32>| -> Result<Option<String>> {
        let Some(raw) = raw.filter(|&raw| raw != 0) else { return Ok(None) };
        let (signature, editor_id, _) = source.fields(raw)?;
        let mut value = resolver.resolve(&signature, &editor_id)?;
        if value.is_none()
            && matches!(signature.as_str(), "AVIF" | "KYWD")
            && let Some(base) = base_resolver
        {
            value = base.resolve(&signature, &editor_id)?;
        }
        Ok(value)
    };

    let player = source.record(7)?;
    // The last value per field name wins here.
    let vmad = player["fields"].as_array().into_iter().flatten().rev().find_map(|field| field.get("VirtualMachineAdapter"));
    let script = vmad
        .and_then(|vmad| vmad["Scripts"].as_array())
        .and_then(|scripts| scripts.iter().find(|row| row["ScriptName"] == "Perks_PlayerSpecificPerkFunctions"))
        .map_or_else(|| invalid("StopIteration"), Ok)?;
    let properties: Map<String, Value> = script["Properties"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((row.get("propertyName")?.as_str()?.to_string(), row.get("Value")?.clone())))
        .collect();
    let property = |name: &str| -> Result<&Value> { properties.get(name).map_or_else(|| invalid(format!("KeyError: '{name}'")), Ok) };

    let mut meat = Vec::new();
    for row in property("MeatDataTableArray")?.as_array().into_iter().flatten() {
        let values = members(row);
        let raw = values.get("MeatType").and_then(form_id);
        meat.push(json!({
            "form": binding(raw)?,
            "maximum": values.get("MaxQuantity").cloned().unwrap_or(json!(3)),
            "source": raw,
        }));
    }
    let mut chances = Vec::new();
    for row in property("MysteryMeatPerksArray")?.as_array().into_iter().flatten() {
        let values = members(row);
        let chance = values.get("standardChance").map_or_else(|| invalid("KeyError: 'standardChance'"), number)?;
        chances.push(chance);
    }
    let mut survival = build_native_rules(source, resolver, &[], &SURVIVAL_SPELLS)?;
    for (raw, record) in survival["records"].as_object_mut().unwrap() {
        if matches!(record["signature"].as_str(), Some("AVIF" | "KYWD")) {
            let form = binding(raw.parse::<u32>().ok())?;
            record["form"] = json!(form);
        }
    }
    Ok(json!({
        "version": 1,
        "mystery_meat": {
            "meat": meat,
            "chances": chances,
            "stimpak_keyword": binding(form_id(property("ObjectTypeStimpak")?))?,
            "cooldown": properties.get("cooldownSeconds").cloned().unwrap_or(json!(60)),
            "radiation_maximum": 1000,
            "radiation_multiplier": [0.5, 1.5],
        },
        "survival": survival,
        "survival_spells": SURVIVAL_SPELLS,
    }))
}

/// Tales layout: meat rewards and survival spells are keyed sections, the rest are settings.
fn to_document(catalog: &Value) -> Map<String, Value> {
    let mut mystery = catalog["mystery_meat"].as_object().unwrap().clone();
    let meat: Vec<Value> = mystery
        .shift_remove("meat")
        .and_then(|rows| rows.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|row| !row["form"].is_null())
        .map(|row| json!({"form": row["form"], "maximum": row["maximum"], "source": form_key(SOURCE_PLUGIN, row["source"].as_u64().unwrap_or(0) as u32)}))
        .collect();
    let spells: Vec<Value> = catalog["survival_spells"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|id| json!({"form": form_key(SOURCE_PLUGIN, id.as_u64().unwrap() as u32)}))
        .collect();
    object(json!({
        "version": catalog["version"],
        "settings": {"mystery_meat": mystery, "survival": catalog["survival"]},
        "meat": meat,
        "survival_spells": spells,
    }))
}

/// `base_plugin` (Fallout4.esm) resolves AVIF/KYWD records the conversion leaves in the base game.
pub fn emit_catalog(source: &Plugin, converted: &Plugin, output_mod: &Path, base: Option<&Plugin>) -> Result<Value> {
    let name = converted.file_name.clone();
    let resolver = Resolver::new(converted)?;
    let base_resolver = base.map(Resolver::new).transpose()?;
    let catalog = build_catalog(&Reader::new(source), &resolver, base_resolver.as_ref())?;
    write_document(FEATURE, &name, &to_document(&catalog), output_mod)?;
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
        let base = Plugin::load(&inputs.fo4_data.join("Fallout4.esm"), "fo4").unwrap();
        emit_catalog(&source, &converted, out.path(), Some(&base)).unwrap();
        golden::assert_matches("perk_card_extras", out.path(), FEATURE, "SeventySix.esm");
    }
}
