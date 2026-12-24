//! Native-consumer rules for the playable-ghoul cards.

use serde_json::{Map, Value, json};

use super::player_ghoul::{Condition, condition_data};
use super::source::{Reader, Resolver, Result, first, invalid, number, raw_hex, reference_id, u32_at, f32_at};

const CARD_KINDS: [(&str, &str); 24] = [
    ("GHL_ScienceMonsterCard", "science_monster"),
    ("GHL_WildWestHandsCard", "wild_west_hands"),
    ("GHL_RadReaverCard", "rad_reaver"),
    ("GHL_RadiationPowerCard", "radiation_power"),
    ("GHL_MadScientistCard", "mad_scientist"),
    ("GHL_RadioactiveStrengthCard", "radioactive_strength"),
    ("GHL_BombScientistCard", "bomb_scientist"),
    ("GHL_FaultySpotsCard", "faulty_spots"),
    ("GHL_FeralPresenceCard", "feral_presence"),
    ("GHL_RadSpecialistCard", "rad_specialist"),
    ("GHL_GlowingOneCard", "glowing_one"),
    ("GHL_EyeOfTheHunterCard", "eye_of_the_hunter"),
    ("GHL_GunTricksCard", "gun_tricks"),
    ("GHL_BreatheItInCard", "breathe_it_in"),
    ("GHL_ActionGhoulCard", "action_ghoul"),
    ("GHL_JaguarSpeedCard", "jaguar_speed"),
    ("GHL_BattleGenesCard", "battle_genes"),
    ("GHL_BoneShattererCard", "bone_shatterer"),
    ("GHL_BrickWallCard", "brick_wall"),
    ("GHL_GlowingCriticalsCard", "glowing_criticals"),
    ("GHL_GlowingGutCard", "glowing_gut"),
    ("GHL_ThickSkinCard", "thick_skin"),
    ("GHL_ArmsOfSteelCard", "arms_of_steel"),
    ("GHL_GlowingHunterCard", "glowing_hunter"),
];

struct Rules<'a, 'b, 'c> {
    source: &'a Reader<'b>,
    resolver: &'a Resolver<'c>,
    records: Map<String, Value>,
}

fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

impl Rules<'_, '_, '_> {
    fn record(&mut self, raw: u32) -> Result<Option<Value>> {
        if raw == 0 {
            return Ok(None);
        }
        let key = raw.to_string();
        if let Some(row) = self.records.get(&key) {
            return Ok(Some(row.clone()));
        }
        let (signature, eid, fields) = self.source.fields(raw)?;
        let mut row = Map::new();
        row.insert("signature".into(), json!(signature));
        row.insert("editor_id".into(), json!(eid));
        row.insert("form".into(), json!(self.resolver.resolve(&signature, &eid)?));
        // Reserve the slot first so dependencies are numbered after it and cycles terminate.
        self.records.insert(key.clone(), Value::Object(row.clone()));
        match signature.as_str() {
            "GLOB" => {
                row.insert("value".into(), json!(number(first(&fields, "Value"))?));
            }
            "CNDF" => {
                let mut conditions = Vec::new();
                for value in fields.get("CTDA").and_then(Value::as_array).into_iter().flatten() {
                    conditions.push(self.condition(value)?);
                }
                row.insert("conditions".into(), Value::Array(conditions));
            }
            "MGEF" => {
                let data = raw_hex(first(&fields, "Data"));
                if data.len() >= 88 {
                    let archetype = u32_at(&data, 68);
                    let stat_id = u32_at(&data, 72);
                    let associated = match archetype {
                        35 => u32_at(&data, 12),
                        20 | 45 => u32_at(&data, 80),
                        _ => 0,
                    };
                    row.insert("flags".into(), json!(u32_at(&data, 0)));
                    row.insert("archetype".into(), json!(archetype));
                    let stat = match self.record(stat_id)? {
                        Some(stat) => stat["editor_id"].clone(),
                        None => json!(""),
                    };
                    row.insert("stat".into(), stat);
                    row.insert("associated".into(), json!(associated));
                    if associated != 0 {
                        self.record(associated)?;
                    }
                }
            }
            "SPEL" => {
                let spell = self.source.record(raw)?;
                let mut effects: Vec<Map<String, Value>> = Vec::new();
                for field in spell["fields"].as_array().into_iter().flatten() {
                    if let Some(base) = field.get("BaseEffect") {
                        let effect = reference_id(base);
                        effects.push(Map::from_iter([
                            ("base".into(), json!(effect)),
                            ("magnitude".into(), json!(0)),
                            ("duration".into(), json!(0)),
                            ("area".into(), json!(0)),
                            ("conditions".into(), json!([])),
                        ]));
                        self.record(effect.unwrap_or(0))?;
                    } else if let Some(current) = effects.last_mut() {
                        if let Some(data) = field.get("EFIT") {
                            for name in ["Magnitude", "Duration", "Area"] {
                                let value = number(data.get(name).unwrap_or(&json!(0)))?;
                                current.insert(name.to_lowercase(), json!(value));
                            }
                        }
                        if let Some(global) = field.get("Magnitude") {
                            let Some(global) = reference_id(global) else { return invalid("Spell magnitude has no global") };
                            let value = self.record(global)?.map(|row| row["value"].clone()).unwrap_or(Value::Null);
                            if value.is_null() {
                                return invalid("Spell magnitude global has no value");
                            }
                            current.insert("magnitude".into(), value);
                        }
                        if let Some(ctda) = field.get("CTDA") {
                            let condition = self.condition(ctda)?;
                            current["conditions"].as_array_mut().expect("conditions is an array").push(condition);
                        }
                    }
                }
                row.insert("effects".into(), Value::Array(effects.into_iter().map(Value::Object).collect()));
            }
            _ => {}
        }
        self.records.insert(key, Value::Object(row.clone()));
        Ok(Some(Value::Object(row)))
    }

    fn condition(&mut self, value: &Value) -> Result<Value> {
        let Condition { function, mut comparison, kind, parameter } = condition_data(value);
        let raw = raw_hex(value);
        let run_on = if raw.len() == 32 {
            json!(u32_at(&raw, 20))
        } else {
            json!(i64::from(value.get("RunOn").and_then(Value::as_str) == Some("Target")))
        };
        let mut flags = kind.as_i64().unwrap_or(0);
        if flags & 4 != 0 {
            let comparison_id = if raw.len() == 32 {
                Some(u32_at(&raw, 4))
            } else {
                reference_id(&value["ComparisonValue"]["value"])
            };
            let Some(comparison_id) = comparison_id else { return invalid("Condition comparison has no global") };
            comparison = self.record(comparison_id)?.map(|row| row["value"].clone()).unwrap_or(Value::Null);
            flags &= !4;
        }
        if let Some(parameter) = parameter.filter(|parameter| *parameter != 0) {
            self.record(parameter as u32)?;
        }
        Ok(json!({"function": function, "comparison": number(&comparison)?, "flags": flags,
                  "parameter": parameter, "run_on": run_on}))
    }

    fn entries(&mut self, raw: u32) -> Result<Value> {
        let record = self.source.record(raw)?;
        let mut result = Vec::new();
        let mut current: Option<Map<String, Value>> = None;
        let mut tab = json!(0);
        for field in record["fields"].as_array().into_iter().flatten() {
            if let Some(prke) = field.get("PRKE") {
                current = Some(Map::from_iter([
                    ("type".into(), prke.get("Type").cloned().unwrap_or_else(|| json!("Quest"))),
                    ("conditions".into(), json!({})),
                ]));
                tab = json!(0);
                continue;
            }
            let Some(entry) = current.as_mut() else { continue };
            if let Some(effect_data) = field.get("EffectData") {
                let data = raw_hex(effect_data);
                match entry["type"].as_str() {
                    Some("Ability") if data.len() == 4 => {
                        let spell = u32_at(&data, 0);
                        entry.insert("spell".into(), json!(spell));
                        self.record(spell)?;
                    }
                    Some("EntryPoint") if data.len() == 4 => {
                        entry.insert("point".into(), json!(data[0]));
                        entry.insert("operation".into(), json!(data[1]));
                    }
                    _ => {}
                }
            }
            if let Some(index) = field.get("RunOnTabIndex") {
                tab = index.clone();
            }
            if let Some(ctda) = field.get("CTDA") {
                let condition = self.condition(ctda)?;
                let conditions = entry["conditions"].as_object_mut().expect("conditions is an object");
                conditions
                    .entry(py_str(&tab))
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .expect("tab conditions are an array")
                    .push(condition);
            }
            if let Some(kind) = field.get("Type") {
                entry.insert("data_type".into(), kind.clone());
            }
            if let Some(epfd) = field.get("EPFD") {
                let data = raw_hex(epfd);
                let data_type = entry.get("data_type").and_then(Value::as_str).map(str::to_owned);
                if data.len() == 4 && data_type.as_deref() == Some("SpellItem") {
                    let spell = u32_at(&data, 0);
                    entry.insert("spell".into(), json!(spell));
                    self.record(spell)?;
                } else if data.len() == 4 && data_type.as_deref() == Some("LeveledList") {
                    let form = u32_at(&data, 0);
                    entry.insert("form_value".into(), json!(form));
                    self.record(form)?;
                } else if data.len() == 4 {
                    entry.insert("value".into(), json!(number(&json!(f64::from(f32_at(&data, 0))))?));
                }
            }
            if let Some(recipient) = field.get("UnknownSpellValue") {
                entry.insert("recipient".into(), recipient.clone());
            }
            if field.get("EndMarker").is_some() {
                result.push(Value::Object(current.take().expect("entry is open")));
            }
        }
        Ok(Value::Array(result))
    }
}

/// `extra_spells` are recorded first (perk cards that carry spells outside any ghoul card).
pub fn build_native_rules(source: &Reader, resolver: &Resolver, cards: &[Value], extra_spells: &[u32]) -> Result<Value> {
    let mut rules = Rules { source, resolver, records: Map::new() };
    let mut profiles = Map::new();
    for &raw in extra_spells {
        rules.record(raw)?;
    }
    for card in cards {
        let editor_id = card["editor_id"].as_str().unwrap_or_default();
        let Some((_, kind)) = CARD_KINDS.iter().find(|(name, _)| *name == editor_id) else { continue };
        let mut ranks = Vec::new();
        for rank in card["ranks"].as_array().into_iter().flatten() {
            let id = rank["source"].as_str().and_then(|text| text.split(':').nth(1)).and_then(|hex| u32::from_str_radix(hex, 16).ok());
            let Some(id) = id else { return invalid("Card rank source is not a form key") };
            ranks.push(id);
        }
        for raw in &ranks {
            rules.record(*raw)?;
        }
        let mut entries = Vec::new();
        for raw in &ranks {
            entries.push(rules.entries(*raw)?);
        }
        profiles.insert(py_str(&card["source"]), json!({"kind": kind, "perks": ranks, "ranks": entries}));
    }
    Ok(json!({"version": 1, "cards": profiles, "records": rules.records}))
}
