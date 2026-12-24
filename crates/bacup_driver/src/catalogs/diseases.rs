//! FO76 disease catalog for the Tales runtime (`Diseases/<plugin>.json`).
//!
//! FO76 rolled diseases on the server and the client scripts that carry the tables are hollow, so every number comes
//! from their VMAD properties in SeventySix.esm (the Player's `SURV_PlayerDiseaseScript`, the `SURV_Master` quest
//! scripts, the disease and cure MGEFs). Struct members the record leaves unset use the script's declared defaults.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::source::*;

pub const FEATURE: &str = "Diseases";

const DEFAULT_ROW_CHANCE: f64 = 5.0;
const DEFAULT_ROW_MINIMUM: f64 = 1.0;
const DEFAULT_CREATURE_MIN_LEVEL: f64 = 10.0;
const DEFAULT_TRANSMISSION_LEVEL_MULT: f64 = 0.1;
/// FO76 perk entry point 193 with function SelectSpell casts its spell on the perk owner when
/// hit (SURV_Disease_GlowingPustules_Perk). FO4 has no such entry point, so Tales casts it.
const HIT_SPELL_ENTRY_POINT: u8 = 0xC1;
const SELECT_SPELL_FUNCTION: u8 = 0x0A;
const MGEF_PERK_OFFSET: usize = 140;
const RESISTANCE_PENALTY_EFFECTS: [&str; 1] = ["SURV_ReduceDiseaseResistance_Potion_Effect"];
const TRIGGER_SCRIPT: &str = "DefaultApplyDiseaseOnTriggerEnter";
/// The *_Formula AVs the script reads are engine formulas over these plain AVs, which is what
/// FO76 perks, magazines and buffs modify.
const CHANCE_MULTIPLIERS: [(&str, &str); 8] = [
    ("generic", "SURV_DiseaseChanceMult_Generic"),
    ("food", "SURV_DiseaseChanceMult_Food"),
    ("drink", "SURV_DiseaseChanceMult_Drink"),
    ("water", "SURV_DiseaseChanceMult_InWater"),
    ("bed", "SURV_DiseaseChanceMult_Bed"),
    ("combat", "SURV_DiseaseChanceMult_Combat"),
    ("trap", "SURV_DiseaseChanceMult_Trap"),
    ("hazard", "SURV_DiseaseChanceMult_EnvironmentalHazard"),
];
const VECTORS: [(&str, &str); 3] = [
    ("SURV_DiseaseVector_Food_Effect", "food"),
    ("SURV_DiseaseVector_Drink_Effect", "drink"),
    ("SURV_DiseaseVector_Drink_Effect_WaterWitchPerk", "drink"),
];
const CURES: [(&str, &str); 2] = [
    ("SURV_DiseaseCure_Potion_Effect", "SURV_DiseaseCureEffectScript"),
    ("SURV_DiseaseCureAll_Potion_Effect", "SURV_DiseaseCureAllEffectScript"),
];
const ADDICTION_CURES: [&str; 2] = ["SURV_CureAddictionAll", "SURV_CureAddictionRandom"];
/// SPEL SURV_PlayerInWater picks dirty vs toxic from the water's contact spell.
const DIRTY_WATER_CONTACT: &str = "WaterRadiationHazard";

const SETTING_KEYS: [&str; 11] = [
    "min_player_level", "global_immunity_seconds", "intervals", "resistance", "chance_multipliers",
    "endurance_multipliers", "bed_ignore_keyword", "dirty_water_contact", "antibiotic", "allowed", "sounds",
];
const SECTION_KEYS: [&str; 10] = [
    "diseases", "chance_rows", "hits", "vectors", "cures", "addiction_cures", "addictions", "location_severity",
    "triggers", "resistance_items",
];

fn chance_type(value: Option<&Value>) -> Option<&'static str> {
    match value.and_then(Value::as_i64)? {
        1 => Some("hazard"),
        2 => Some("trap"),
        3 => Some("weather"),
        4 => Some("bed"),
        5 => Some("water"),
        _ => None,
    }
}

type Row = Map<String, Value>;

fn struct_rows(value: Option<&Value>) -> Vec<Row> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|row| {
            row.as_array()
                .into_iter()
                .flatten()
                .filter_map(|member| Some((member.get("memberName")?.as_str()?.to_string(), member.get("Value")?.clone())))
                .collect()
        })
        .collect()
}

fn object_id(value: Option<&Value>) -> Option<u32> {
    value.and_then(|v| v.get("FormID")).and_then(reference_id)
}

fn to_int(value: Option<&Value>, default: i64) -> i64 {
    match value {
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        Some(Value::Bool(flag)) => i64::from(*flag),
        _ => default,
    }
}

fn number_or(row: &Row, key: &str, default: f64) -> Result<f64> {
    match row.get(key) {
        Some(value) => number(value),
        None => Ok(default),
    }
}

fn script_properties(fields: &Fields, script_name: &str) -> Option<Row> {
    for vmad in values(fields, "VirtualMachineAdapter") {
        for script in vmad.get("Scripts").and_then(Value::as_array).into_iter().flatten() {
            let name = script.get("ScriptName").and_then(Value::as_str).unwrap_or_default();
            if name.to_lowercase() == script_name.to_lowercase() {
                return Some(
                    script
                        .get("Properties")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|row| Some((row.get("propertyName")?.as_str()?.to_string(), row.get("Value")?.clone())))
                        .collect(),
                );
            }
        }
    }
    None
}

/// The first resolver that knows a form wins: the conversion maps FO76 records onto
/// same-EditorID records in every target master (Fallout4.esm and the DLC).
pub struct ChainResolver<'a>(pub Vec<&'a Resolver<'a>>);

impl ChainResolver<'_> {
    fn resolve(&self, signature: &str, editor_id: &str) -> Result<Option<String>> {
        for resolver in &self.0 {
            if let Some(value) = resolver.resolve(signature, editor_id)? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }
}

struct Build<'a> {
    source: &'a Reader<'a>,
    resolver: &'a Resolver<'a>,
    base: &'a ChainResolver<'a>,
    races_by_keyword: HashMap<u32, Vec<String>>,
}

impl Build<'_> {
    fn editor_id(&self, raw: Option<u32>) -> Result<String> {
        match raw {
            Some(raw) => Ok(self.source.fields(raw)?.1),
            None => invalid("TypeError: record id is unset"),
        }
    }

    fn binding(&self, raw: Option<u32>) -> Result<Option<String>> {
        let Some(raw) = raw.filter(|&raw| raw != 0) else { return Ok(None) };
        let (signature, editor_id, _) = self.source.fields(raw)?;
        match self.resolver.resolve(&signature, &editor_id)? {
            Some(value) => Ok(Some(value)),
            None => self.base.resolve(&signature, &editor_id),
        }
    }

    fn required(&self, raw: Option<u32>, what: &str) -> Result<String> {
        match self.binding(raw)? {
            Some(value) => Ok(value),
            None => {
                let name = match raw.filter(|&raw| raw != 0) {
                    Some(raw) => self.editor_id(Some(raw))?,
                    None => "(unset)".to_string(),
                };
                invalid(format!("{what} {name} has no converted form"))
            }
        }
    }

    fn global_value(&self, raw: u32) -> Result<f64> {
        let (_, _, fields) = self.source.fields(raw)?;
        match first_set(&fields, "Value") {
            Some(value) => number(value.get("value").unwrap_or(value)),
            None => invalid("Invalid numeric ghoul rule"),
        }
    }

    fn chance_global(&self, raw: Option<u32>) -> Result<Option<f64>> {
        raw.filter(|&raw| raw != 0).map(|raw| self.global_value(raw)).transpose()
    }

    fn lookup(&self, signature: &str, editor_id: &str) -> Result<u32> {
        let rows: Vec<u32> =
            self.source.rows(signature, editor_id)?.into_iter().filter(|row| row.editor_id == editor_id).map(|row| row.raw_id).collect();
        if rows.len() != 1 {
            return invalid(format!("Expected one FO76 {signature} {editor_id}, found {}", rows.len()));
        }
        Ok(rows[0])
    }

    fn form_list(&self, raw: Option<u32>) -> Result<Vec<u32>> {
        let Some(raw) = raw else { return invalid("TypeError: form list id is unset") };
        let (_, _, fields) = self.source.fields(raw)?;
        Ok(values(&fields, "FormID").iter().filter_map(reference_id).filter(|&id| id != 0).collect())
    }

    fn message(&self, raw: Option<u32>) -> Result<Option<String>> {
        let Some(raw) = raw.filter(|&raw| raw != 0) else { return Ok(None) };
        let (_, _, fields) = self.source.fields(raw)?;
        let text = match first_set(&fields, "Description") {
            Some(Value::String(text)) => text.clone(),
            other => other
                .and_then(|d| d.get("Values"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|row| row.get("Language").and_then(Value::as_str) == Some("English"))
                .and_then(|row| row.get("String").and_then(Value::as_str))
                .unwrap_or_default()
                .to_string(),
        };
        Ok((!text.is_empty()).then_some(text))
    }

    fn hit_spell_from_perk(&self, effect_fields: &Fields) -> Result<Option<String>> {
        let data = raw_hex(first(effect_fields, "Data"));
        if data.len() < MGEF_PERK_OFFSET + 4 {
            return Ok(None);
        }
        let perk = try_u32_at(&data, MGEF_PERK_OFFSET).unwrap();
        let Ok((perk_signature, _, perk_fields)) = self.source.fields(perk) else { return Ok(None) };
        if perk_signature != "PERK" {
            return Ok(None);
        }
        let entry = values(&perk_fields, "EffectData").iter().map(raw_hex).find(|b| b.len() == 4);
        let spell = raw_hex(first(&perk_fields, "EPFD"));
        match entry {
            Some(entry) if entry[0] == HIT_SPELL_ENTRY_POINT && entry[1] == SELECT_SPELL_FUNCTION && spell.len() == 4 => {
                self.binding(try_u32_at(&spell, 0))
            }
            _ => Ok(None),
        }
    }

    fn symptoms(&self, spell_raw: u32) -> Result<Row> {
        let (mut timers, mut periodic_rows, mut on_hit_rows) = (Vec::new(), Vec::new(), Vec::new());
        let mut finish_message: Option<String> = None;
        let (_, _, spell_fields) = self.source.fields(spell_raw)?;
        for effect in values(&spell_fields, "BaseEffect") {
            let Some(effect_raw) = reference_id(effect).filter(|&raw| raw != 0) else { continue };
            let (_, _, effect_fields) = self.source.fields(effect_raw)?;
            let effect_fields = &effect_fields;
            if let Some(periodic) = script_properties(effect_fields, "SURV_DiseasePeriodicEffectScript").filter(|p| !p.is_empty()) {
                for timer in struct_rows(periodic.get("TimerData")) {
                    if let Some(interval) = object_id(timer.get("IntervalGlobal")).filter(|&id| id != 0) {
                        timers.push(json!({"id": to_int(timer.get("ID"), 0), "interval": self.global_value(interval)?}));
                    }
                }
                for row in struct_rows(periodic.get("PeriodicEffectData")) {
                    periodic_rows.push(json!({
                        "on_start": truthy(row.get("FireOnStart")),
                        "timer": to_int(row.get("FireOnTimerID"), -1),
                        "message": self.message(object_id(row.get("MessageToDisplay")))?,
                        "spell": self.binding(object_id(row.get("SpellToCast")))?,
                    }));
                }
                if finish_message.is_none() {
                    finish_message = self.message(object_id(periodic.get("MessageToDisplayOnFinish")))?;
                }
            }
            if let Some(on_hit) = script_properties(effect_fields, "SURV_DiseaseOnHitEffectScript").filter(|p| !p.is_empty())
                && let Some(spell) = self.binding(object_id(on_hit.get("SpellToCastOnTargetWhenHit")))?
            {
                let dispel = on_hit.get("DispelBeforeRecast").is_none_or(|v| truthy(Some(v)));
                on_hit_rows.push(json!({"spell": spell, "dispel": dispel}));
            }
            if let Some(spell) = self.hit_spell_from_perk(effect_fields)? {
                on_hit_rows.push(json!({"spell": spell, "dispel": false}));
            }
        }
        let mut result = Row::new();
        result.insert("timers".into(), Value::Array(timers));
        result.insert("periodic".into(), Value::Array(periodic_rows));
        result.insert("finish_message".into(), json!(finish_message));
        result.insert("on_hit".into(), Value::Array(on_hit_rows));
        Ok(result)
    }
}

pub fn build_catalog(source: &Reader, resolver: &Resolver, base_resolver: &ChainResolver) -> Result<Value> {
    // Repeated field names collapse here (last one wins), unlike `Reader::fields`.
    let player = source.record(7)?;
    let mut player_fields = Fields::new();
    for field in player["fields"].as_array().into_iter().flatten() {
        for (key, value) in field.as_object().into_iter().flatten() {
            player_fields.insert(key.clone(), Value::Array(vec![value.clone()]));
        }
    }
    let Some(props) = script_properties(&player_fields, "SURV_PlayerDiseaseScript") else {
        return invalid("FO76 Player has no SURV_PlayerDiseaseScript");
    };
    let required_prop = |name: &str| -> Result<&Value> {
        props.get(name).map_or_else(|| invalid(format!("KeyError: {name}")), Ok)
    };

    let mut races_by_keyword: HashMap<u32, Vec<String>> = HashMap::new();
    let mut build = Build { source, resolver, base: base_resolver, races_by_keyword: HashMap::new() };
    for race_row in source.rows("RACE", "*")? {
        let race_raw = race_row.raw_id;
        let (_, _, race_fields) = source.fields(race_raw)?;
        let mut race: Option<String> = None;
        for value in first(&race_fields, "Keywords").as_array().into_iter().flatten() {
            let Some(keyword_raw) = reference_id(value) else { continue };
            if race.is_none() {
                race = build.binding(Some(race_raw))?;
            }
            if let Some(race) = &race {
                let list = races_by_keyword.entry(keyword_raw).or_default();
                if !list.contains(race) {
                    list.push(race.clone());
                }
            }
        }
    }
    build.races_by_keyword = races_by_keyword;
    let build = build;
    let races_for = |raw: Option<u32>| raw.and_then(|raw| build.races_by_keyword.get(&raw)).cloned().unwrap_or_default();

    let mut diseases = Vec::new();
    for row in struct_rows(Some(required_prop("DiseaseData")?)) {
        let spell = object_id(row.get("Disease"));
        let immunity = object_id(row.get("ImmunityDuration")).filter(|&id| id != 0);
        let mut entry = Row::new();
        entry.insert("spell".into(), json!(build.required(spell, "Disease")?));
        entry.insert("editor_id".into(), json!(build.editor_id(spell)?));
        entry.insert("immunity_seconds".into(), json!(immunity.map_or(Ok(0.0), |id| build.global_value(id))?));
        entry.extend(build.symptoms(spell.unwrap())?);
        diseases.push(Value::Object(entry));
    }

    let water_risk = Regex::new(r"^SURV_DiseaseRiskForm_(Dirty|Toxic)Water_(Standing|Swimming|UnderWater)$").unwrap();
    let mut rows = Vec::new();
    for row in struct_rows(Some(required_prop("DiseaseChanceData")?)) {
        let kind = chance_type(row.get("ChanceType"));
        let risk = object_id(row.get("DiseaseRiskForm")).filter(|&id| id != 0);
        let disease = object_id(row.get("Disease")).filter(|&id| id != 0);
        let (Some(kind), Some(risk), Some(disease)) = (kind, risk, disease) else { continue };
        let (risk_signature, risk_editor_id, _) = source.fields(risk)?;
        let risk_form = build.binding(Some(risk))?;
        let mut entry = Row::new();
        entry.insert("type".into(), json!(kind));
        entry.insert("risk".into(), json!(risk_form));
        entry.insert("risk_editor_id".into(), json!(risk_editor_id));
        entry.insert("risk_signature".into(), json!(risk_signature));
        entry.insert("disease".into(), json!(build.required(Some(disease), "Disease")?));
        entry.insert("chance".into(), json!(number_or(&row, "DiseaseChance", DEFAULT_ROW_CHANCE)?));
        entry.insert("minimum".into(), json!(number_or(&row, "DiseaseChanceMin", DEFAULT_ROW_MINIMUM)?));
        entry.insert("prevented_by_worn".into(), json!(build.binding(object_id(row.get("PreventedByWornKeyword")))?));
        entry.insert(
            "prevented_by_effect_keyword".into(),
            json!(build.binding(object_id(row.get("PreventedByRaceMagicEffectKeyword")))?),
        );
        entry.insert("required_location".into(), json!(build.binding(object_id(row.get("RequiredLocation")))?));
        entry.insert("gained_message".into(), json!(build.message(object_id(row.get("DiseaseGainedMessage")))?));
        entry.insert("chance_message".into(), json!(build.message(object_id(row.get("MessageToShowOnChance")))?));
        entry.insert("prevented_message".into(), json!(build.message(object_id(row.get("PreventedByWornMessage")))?));
        entry.insert("spell_on_chance".into(), json!(build.binding(object_id(row.get("SpellToCastOnChance")))?));
        if kind == "water" {
            let Some(captures) = water_risk.captures(&risk_editor_id) else {
                return invalid(format!("Unrecognised water risk form {risk_editor_id}"));
            };
            entry.insert("tier".into(), json!(captures[1].to_lowercase()));
            entry.insert("state".into(), json!(captures[2].to_lowercase()));
        } else if risk_form.is_none() {
            continue;
        }
        rows.push(Value::Object(entry));
    }

    let mut hits = Vec::new();
    for row in struct_rows(Some(required_prop("DiseasedHitData")?)) {
        let aggressor = object_id(row.get("AggressorFilter")).filter(|&id| id != 0);
        let disease = object_id(row.get("Disease")).filter(|&id| id != 0);
        let chance = build.chance_global(object_id(row.get("DiseaseChance")))?;
        let keyword = build.binding(aggressor)?;
        let races = races_for(aggressor);
        let Some(chance) = chance else { continue };
        if (keyword.is_none() && races.is_empty()) || disease.is_none() {
            continue;
        }
        hits.push(json!({
            "aggressor": keyword,
            "aggressor_editor_id": build.editor_id(aggressor)?,
            "aggressor_races": races,
            "disease": build.required(disease, "Disease")?,
            "chance": chance,
            "minimum": number_or(&row, "DiseaseChanceMin", DEFAULT_ROW_MINIMUM)?,
        }));
    }

    let mut endurance: Vec<(i64, f64)> = Vec::new();
    for row in struct_rows(Some(required_prop("EnduraceDiseaseChanceMultData")?)) {
        let value = row.get("EnduranceValue").map_or_else(|| invalid("KeyError: EnduranceValue"), |v| Ok(to_int(Some(v), 0)))?;
        let mult = row.get("DiseaseChanceMult").map_or_else(|| invalid("KeyError: DiseaseChanceMult"), number)?;
        endurance.push((value, mult));
    }
    endurance.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));

    let mut multipliers = Map::new();
    for (name, editor_id) in CHANCE_MULTIPLIERS {
        multipliers.insert(name.into(), json!(resolver.resolve("AVIF", editor_id)?));
    }

    let mut vectors = Vec::new();
    let mut min_player_level: Option<f64> = None;
    for (editor_id, kind) in VECTORS {
        let raw = build.lookup("MGEF", editor_id)?;
        let vector = script_properties(&source.fields(raw)?.2, "SURV_DiseaseVectorEffectScript").unwrap_or_default();
        if let Some(level) = object_id(vector.get("SURV_Disease_MinPlayerLevel")).filter(|&id| id != 0) {
            min_player_level = Some(build.global_value(level)?);
        }
        let listed = object_id(vector.get("VectorDiseasesFormlist")).filter(|&id| id != 0);
        let effect = build.required(Some(raw), "Vector effect")?;
        let members = match listed {
            Some(listed) => build
                .form_list(Some(listed))?
                .into_iter()
                .map(|value| build.required(Some(value), "Vector disease"))
                .collect::<Result<Vec<_>>>()?,
            None => Vec::new(),
        };
        vectors.push(json!({"effect": effect, "editor_id": editor_id, "kind": kind, "diseases": members}));
    }

    let mut cures = Vec::new();
    for (editor_id, script) in CURES {
        let raw = build.lookup("MGEF", editor_id)?;
        let cure = script_properties(&source.fields(raw)?.2, script).unwrap_or_default();
        let severity = cure.get("MaxSeverityLevelToCure").filter(|v| v.is_i64() || v.is_u64()).map(|v| to_int(Some(v), 0));
        cures.push(json!({
            "effect": build.required(Some(raw), "Cure effect")?,
            "editor_id": editor_id,
            "include_incurable": truthy(cure.get("IncludeIncurable")),
            "max_severity": severity,
        }));
    }

    let mut addiction_cures = Vec::new();
    for editor_id in ADDICTION_CURES {
        let raw = build.lookup("MGEF", editor_id)?;
        let cure = script_properties(&source.fields(raw)?.2, "SURV_CureAddictionEffectScript").unwrap_or_default();
        addiction_cures.push(json!({
            "effect": build.required(Some(raw), "Addiction cure")?,
            "editor_id": editor_id,
            "all": truthy(cure.get("CureAll")),
            "random": truthy(cure.get("CureRandom")),
        }));
    }

    let master = build.lookup("QUST", "SURV_Master")?;
    let master_fields = source.fields(master)?.2;
    let addiction = script_properties(&master_fields, "SURV_AddictionScript").unwrap_or_default();
    let mut addictions = Vec::new();
    for row in struct_rows(addiction.get("AddictionData")) {
        let spell = build.binding(object_id(row.get("AddictionAbility")))?;
        let value = build.binding(object_id(row.get("AddictionActorValue")))?;
        if spell.is_some() {
            addictions.push(json!({"spell": spell, "value": value}));
        }
    }

    let creature = script_properties(&master_fields, "SURV_DiseasedCreatureScript").unwrap_or_default();
    let ignore_list = build.form_list(object_id(creature.get("SURV_DiseaseIgnoreMinCreatureLevelKeywords")).filter(|&id| id != 0))?;
    let mut ignore_min_level = Vec::new();
    for raw in ignore_list {
        ignore_min_level.extend(build.binding(Some(raw))?);
    }
    let exclude: Vec<String> = build.binding(object_id(creature.get("DailyOpsCreatureKeyword")))?.into_iter().collect();
    let mut types = Vec::new();
    for row in struct_rows(creature.get("DiseasedCreatureData")) {
        let actor_type = object_id(row.get("ActorTypeKeyword")).filter(|&id| id != 0);
        let keyword = build.binding(actor_type)?;
        let chance = build.chance_global(object_id(row.get("DiseasedCreatureChance")))?;
        let races = races_for(actor_type);
        if let (true, Some(chance)) = (keyword.is_some() || !races.is_empty(), chance) {
            types.push(json!({"actor_type": keyword, "races": races, "chance": chance}));
        }
    }
    let carriers = json!({
        "keyword": build.binding(object_id(creature.get("ActorTypeDiseaseCarrier")))?,
        "min_level": number_or(&creature, "MinCreatureLevelForDisease", DEFAULT_CREATURE_MIN_LEVEL)?,
        "ignore_min_level": ignore_min_level,
        "exclude": exclude,
        "transmission_max": number_or(&props, "DiseasedCreatureTransmissionChanceMax", 85.0)?,
        "transmission_level_mult": number_or(&props, "DiseasedCreatureTransmissionChanceLevelMult", DEFAULT_TRANSMISSION_LEVEL_MULT)?,
        "types": types,
    });

    let antibiotic_raw = build.lookup("MGEF", "AbPerkAntibiotic_ScriptEffect")?;
    let antibiotic_effect = script_properties(&source.fields(antibiotic_raw)?.2, "PerkAntibioticScript").unwrap_or_default();
    let card = build.lookup("PCRD", "AntibioticCard")?;
    let mut chances = Vec::new();
    for name in ["PerkAntibioticChance1", "PerkAntibioticChance2"] {
        let chance = build.chance_global(object_id(antibiotic_effect.get(name)))?.unwrap_or(0.0);
        chances.push(chance);
    }
    let mut stimpaks = Vec::new();
    for name in ["StimpakTypeWeak", "StimpakTypeNormal", "StimpakTypeSuper"] {
        stimpaks.extend(build.binding(object_id(antibiotic_effect.get(name)))?);
    }
    let antibiotic = json!({"card": format!("SeventySix.esm:{:06X}", card & 0xFF_FFFF), "chances": chances, "stimpaks": stimpaks});

    let allowed_level = object_id(props.get("SURV_DiseaseAllowed_PlayerLevel")).filter(|&id| id != 0);
    let allowed_distance = object_id(props.get("SURV_DiseaseAllowed_DistanceFromVault76")).filter(|&id| id != 0);
    let allowed = json!({
        "player_level": allowed_level.map_or(Ok(0.0), |id| build.global_value(id))?,
        "distance": allowed_distance.map_or(Ok(0.0), |id| build.global_value(id))?,
        "vault76_marker": build.binding(object_id(props.get("Vault76MapMarker")))?,
    });

    let mut location_severity = Vec::new();
    for row in struct_rows(props.get("LocationSeverityData")) {
        if let Some(location) = build.binding(object_id(row.get("LocationAcquired")))? {
            location_severity.push(json!({"location": location, "severity": to_int(row.get("SeverityLevel"), 0)}));
        }
    }

    let mut triggers = Vec::new();
    for row in source.rows("REFR", "*DiseaseTrigger*")? {
        let editor_id = row.editor_id;
        let (_, _, trigger_fields) = source.fields(row.raw_id)?;
        let script = script_properties(&trigger_fields, TRIGGER_SCRIPT);
        let primitive = first(&trigger_fields, "Primitive").as_object().cloned().unwrap_or_default();
        let to_apply = script.as_ref().and_then(|s| object_id(s.get("DiseaseToApply")));
        let effect = build.binding(to_apply)?;
        let reference = resolver.resolve("REFR", &editor_id)?;
        let (Some(_), Some(effect), Some(reference)) = (&script, effect, reference) else { continue };
        if primitive.get("Type").and_then(Value::as_str) != Some("Box") {
            continue;
        }
        let mut bounds = Vec::new();
        for axis in ["BoundsX", "BoundsY", "BoundsZ"] {
            bounds.push(primitive.get(axis).map_or_else(|| invalid(format!("KeyError: {axis}")), number)?);
        }
        triggers.push(json!({"ref": reference, "editor_id": editor_id, "effect": effect, "bounds": bounds}));
    }

    // RadAway lowers disease resistance in FO76; the conversion resolves FO76 RadAway onto
    // Fallout4.esm's record, which has no such effect, so Tales applies it from here.
    let mut penalty_effects: HashSet<u32> = HashSet::new();
    for editor_id in RESISTANCE_PENALTY_EFFECTS {
        penalty_effects.extend(source.rows("MGEF", editor_id)?.into_iter().filter(|row| row.editor_id == editor_id).map(|row| row.raw_id));
    }
    let mut resistance_items = Vec::new();
    for row in source.rows("ALCH", "*RadAway*")? {
        let (raw, editor_id) = (row.raw_id, row.editor_id);
        let (_, _, item_fields) = source.fields(raw)?;
        if resolver.resolve("ALCH", &editor_id)?.is_some() {
            continue;
        }
        let Some(item_form) = build.binding(Some(raw))? else { continue };
        let effects = values(&item_fields, "BaseEffect").iter();
        let efits = values(&item_fields, "EFIT").iter();
        for (effect, efit) in effects.zip(efits) {
            if reference_id(effect).is_some_and(|id| penalty_effects.contains(&id))
                && truthy(efit.get("Magnitude"))
                && truthy(efit.get("Duration"))
            {
                resistance_items.push(json!({
                    "item": item_form,
                    "editor_id": editor_id,
                    "resistance": -number(&efit["Magnitude"])?,
                    "duration": number(&efit["Duration"])?,
                }));
            }
        }
    }

    let mut sounds = Map::new();
    for (key, name) in [("contract", "UIHealthDiseaseContract"), ("cure", "UIHealthDiseaseCure")] {
        sounds.insert(key.into(), json!(build.binding(object_id(props.get(name)))?));
    }

    let contact = source
        .rows("SPEL", DIRTY_WATER_CONTACT)?
        .into_iter()
        .find(|row| row.editor_id == DIRTY_WATER_CONTACT)
        .map(|row| row.raw_id);
    let global_immunity = object_id(props.get("SURV_Disease_ImmunityDuration_Global")).filter(|&id| id != 0);
    let Some(min_player_level) = min_player_level else {
        return invalid("SURV_Disease_MinPlayerLevel missing from the vector effects");
    };
    let mut intervals = BTreeMap::from([("water", 10.0), ("hazard", 10.0)]);
    for (key, name) in [("water", "TimerDuration_InWater"), ("hazard", "TimerDuration_InHazard")] {
        if let Some(value) = props.get(name) {
            intervals.insert(key, number(value)?);
        }
    }
    Ok(json!({
        "version": 1,
        "min_player_level": min_player_level,
        "global_immunity_seconds": global_immunity.map_or(Ok(0.0), |id| build.global_value(id))?,
        "intervals": {"water": intervals["water"], "hazard": intervals["hazard"]},
        "resistance": resolver.resolve("AVIF", "SURV_DiseaseResistance")?,
        "chance_multipliers": multipliers,
        "endurance_multipliers": endurance.iter().map(|&(value, mult)| json!({"endurance": value, "mult": mult})).collect::<Vec<_>>(),
        "bed_ignore_keyword": build.binding(object_id(props.get("SURV_BedIgnoreDisease")))?,
        "dirty_water_contact": build.binding(contact)?,
        "diseases": diseases,
        "chance_rows": rows,
        "hits": hits,
        "carriers": carriers,
        "vectors": vectors,
        "cures": cures,
        "addiction_cures": addiction_cures,
        "addictions": addictions,
        "antibiotic": antibiotic,
        "allowed": allowed,
        "location_severity": location_severity,
        "triggers": triggers,
        "resistance_items": resistance_items,
        "sounds": sounds,
    }))
}

/// Tales layout: globals in `settings`, list rows as keyed sections (the carrier type rows as `carriers`).
fn to_document(catalog: &Value) -> Map<String, Value> {
    let carriers = catalog["carriers"].as_object().unwrap();
    let mut settings: Map<String, Value> = SETTING_KEYS.iter().map(|key| (key.to_string(), catalog[*key].clone())).collect();
    settings.insert(
        "carriers".into(),
        Value::Object(carriers.iter().filter(|(key, _)| *key != "types").map(|(k, v)| (k.clone(), v.clone())).collect()),
    );
    let mut document = Map::new();
    document.insert("version".into(), catalog["version"].clone());
    document.insert("settings".into(), Value::Object(settings));
    for key in SECTION_KEYS {
        document.insert(key.into(), catalog[key].clone());
    }
    document.insert("carriers".into(), carriers["types"].clone());
    document
}

/// `fallout4_data_dir` supplies the target masters (Fallout4.esm first, then the DLC the converted plugin lists)
/// for forms the conversion leaves in the base game.
pub fn emit_catalog(
    source: &Plugin,
    converted: &Plugin,
    output_mod: &Path,
    fallout4_data_dir: Option<&Path>,
    open_target: OpenTarget,
) -> Result<Value> {
    let converted_name = converted.file_name.clone();
    let resolver = Resolver::new(converted)?;

    let mut handles = Vec::new();
    if let Some(dir) = fallout4_data_dir {
        let base = dir.join("Fallout4.esm");
        if source_vfs::is_file(&base) {
            handles.push(open_target(&base)?);
        }
        for name in &resolver.masters {
            let path = dir.join(name);
            if name == "Fallout4.esm" || !source_vfs::is_file(&path) {
                continue;
            }
            handles.push(open_target(&path)?);
        }
    }
    let resolvers: Vec<Resolver> = handles.iter().map(|handle| Resolver::new(handle)).collect::<Result<_>>()?;
    let chain = ChainResolver(resolvers.iter().collect());
    let catalog = build_catalog(&Reader::new(source), &resolver, &chain)?;
    write_document(FEATURE, &converted_name, &to_document(&catalog), output_mod)?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::golden;

    #[test]
    fn struct_rows_flatten_members_by_name() {
        let value = json!([[{"memberName": "A", "Value": 1}, {"memberName": "B", "Value": {"FormID": {"reference": {"object_id": "00ABCD"}}}}]]);
        let rows = struct_rows(Some(&value));
        assert_eq!(rows[0]["A"], 1);
        assert_eq!(object_id(rows[0].get("B")), Some(0xABCD));
        assert!(struct_rows(None).is_empty());
    }

    #[test]
    fn matches_baseline_on_fo76_source() {
        let Some(inputs) = golden::inputs() else { return };
        let out = tempfile::tempdir().unwrap();
        let (source, converted) = (Plugin::load(&inputs.source, "fo76").unwrap(), Plugin::load(&inputs.converted, "fo4").unwrap());
        emit_catalog(&source, &converted, out.path(), Some(&inputs.fo4_data), &open_target).unwrap();
        golden::assert_matches("diseases", out.path(), FEATURE, "SeventySix.esm");
    }
}
