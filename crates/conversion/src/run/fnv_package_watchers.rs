//! Oblivion and FNV/FO3 re-picked an AI package as soon as a script variable its conditions read changed; FO4 re-picks only on
//! `EvaluatePackage`. Each translated `set` of a (script, variable) a source package's conditions read is followed by
//! `EvaluatePackage` on every placed actor whose base lists the package ([`conv_fnv_scripting::script_synthesizer::PACKAGE_WATCHERS_KEY`]).
//! The same pass finds each quest's escorts ([`QuestEscorts`]): a quest script's `SetPlayerTeammate 1` on one keeps it a plain teammate.

use super::*;
use crate::fnv_legacy_scripting::from_run::fnv_read_error;
use conv_legacy_model::record::{FieldValue, Record};
use serde_json::Value;
use std::collections::BTreeSet;

const GET_SCRIPT_VARIABLE: u16 = 53;
const GET_STAGE: u16 = 58;
const GET_STAGE_DONE: u16 = 59;
const GET_QUEST_VARIABLE: u16 = 79;
const RUN_ON_SUBJECT: u32 = 0;
/// FO3/FNV `PKDT` package type Escort. Travel is left out: companions' go-home packages run on the follower quests.
const ESCORT: u8 = 2;

/// `"<SCPT source key>|<variable>"` (key upper case, variable lower case) to statements, in a stable order.
pub(crate) type PackageWatchers = BTreeMap<String, Vec<String>>;
/// Quest source key to the source keys of placed actors whose Escort package runs on that quest's stages or variables (all upper case).
pub(crate) type QuestEscorts = BTreeMap<String, BTreeSet<String>>;

fn form_key_field(record: &Record, sig: &str) -> Option<FormKey> {
    record.fields.iter().find(|field| field.sig.as_str() == sig).and_then(|field| match field.value { FieldValue::FormKey(key) => Some(key), _ => None })
}

fn u32_at(row: &[u8], at: usize) -> u32 {
    row.get(at..at + 4).map_or(0, |bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
}

/// Variable names of a source SCPT by `SLSD` index (each `SLSD` is followed by its `SCVR`).
fn script_variable_names(record: &Record, interner: &StringInterner) -> HashMap<u32, String> {
    let mut names = HashMap::new();
    let mut index = None;
    for field in &record.fields {
        match (field.sig.as_str(), &field.value) {
            ("SLSD", FieldValue::Bytes(bytes)) if bytes.len() >= 4 => index = Some(u32_at(bytes, 0)),
            ("SCVR", value) => {
                let name = match value {
                    FieldValue::String(sym) => interner.resolve(*sym).map(str::to_string),
                    FieldValue::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
                    _ => None,
                };
                if let (Some(index), Some(name)) = (index.take(), name) {
                    names.insert(index, name.trim_end_matches('\0').to_ascii_lowercase());
                }
            }
            _ => {}
        }
    }
    names
}

impl ConversionRun {
    pub(crate) fn fnv_package_watchers(&self, mod_prefix: &str) -> Result<(PackageWatchers, QuestEscorts), FnvScriptingError> {
        let Some(state) = self.mapper_state.as_ref() else { return Ok(Default::default()) };
        package_watchers(mod_prefix, self.source_handle_id, &self.schema_source, &self.interner, &state.options, &|source| state.source_to_target.get(&source).copied())
    }
}

/// Every (script, variable) a source package's conditions read, with the statements that re-evaluate its placed actors
/// (by FormID, so no script gains a property); plus the quests' escorts.
pub(crate) fn package_watchers(
    mod_prefix: &str,
    handle: u64,
    schema: &conv_legacy_model::schema::AuthoringSchema,
    interner: &StringInterner,
    options: &conv_legacy_model::formkey_mapper::MapperOptions,
    target_of: &dyn Fn(FormKey) -> Option<FormKey>,
) -> Result<(PackageWatchers, QuestEscorts), FnvScriptingError> {
    let mut watchers = PackageWatchers::new();
    let read = |key: &FormKey| crate::source_read::read_record_relayout_by_form_key(handle, key, schema, interner, None).ok();
    let script_of = |key: &FormKey| read(key).and_then(|record| form_key_field(&record, "SCRI"));
    let keys_of = |signature: &str| -> Result<Vec<FormKey>, FnvScriptingError> {
        let sig = SigCode::from_str(signature).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
        let mut keys = crate::source_read::iter_form_keys_of_sig(handle, sig, interner).map_err(fnv_read_error)?;
        keys.sort_by_key(|key| key.local);
        Ok(keys)
    };
    let mut runners: HashMap<FormKey, Vec<(FormKey, Option<FormKey>)>> = HashMap::new();
    for signature in ["NPC_", "CREA"] {
        for actor in keys_of(signature)? {
            let Some(record) = read(&actor) else { continue };
            let script = form_key_field(&record, "SCRI");
            for field in record.fields.iter().filter(|field| field.sig.as_str() == "PKID") {
                if let FieldValue::FormKey(package) = field.value {
                    runners.entry(package).or_default().push((actor, script));
                }
            }
        }
    }
    let mut watched: HashMap<(FormKey, u32), FxHashSet<FormKey>> = HashMap::new();
    let mut watched_bases = FxHashSet::default();
    let mut escorted: HashMap<FormKey, FxHashSet<FormKey>> = HashMap::new();
    for package in keys_of("PACK")? {
        let Some(bases) = runners.get(&package) else { continue };
        let Some(record) = read(&package) else { continue };
        let escort = record.fields.iter().any(|field| field.sig.as_str() == "PKDT" && matches!(&field.value, FieldValue::Bytes(pkdt) if pkdt.get(4) == Some(&ESCORT)));
        for field in record.fields.iter().filter(|field| field.sig.as_str() == "CTDA") {
            let FieldValue::Bytes(row) = &field.value else { continue };
            if row.len() < 24 {
                continue;
            }
            let function = u16::from_le_bytes([row[8], row[9]]);
            let (param1, variable, run_on) = (u32_at(row, 12), u32_at(row, 16), u32_at(row, 20));
            if escort
                && matches!(function, GET_STAGE | GET_STAGE_DONE | GET_QUEST_VARIABLE)
                && param1 != 0
                && let Some(quest) = options.source_form_key_for_raw_formid(param1, interner)
            {
                escorted.entry(quest).or_default().extend(bases.iter().map(|(base, _)| *base));
            }
            let scripts: Vec<FormKey> = match (function, param1) {
                (GET_SCRIPT_VARIABLE, 0) if run_on == RUN_ON_SUBJECT => bases.iter().filter_map(|(_, script)| *script).collect(),
                (GET_SCRIPT_VARIABLE, 0) => Vec::new(),
                (GET_SCRIPT_VARIABLE, reference) => options.source_form_key_for_raw_formid(reference, interner)
                    .and_then(|reference| form_key_field(&read(&reference)?, "NAME"))
                    .and_then(|base| script_of(&base))
                    .into_iter().collect(),
                (GET_QUEST_VARIABLE, quest) if quest != 0 => options.source_form_key_for_raw_formid(quest, interner)
                    .and_then(|quest| script_of(&quest)).into_iter().collect(),
                _ => Vec::new(),
            };
            for script in scripts {
                let entry = watched.entry((script, variable)).or_default();
                for (base, _) in bases {
                    entry.insert(*base);
                    watched_bases.insert(*base);
                }
            }
        }
    }
    if watched.is_empty() && escorted.is_empty() {
        return Ok(Default::default());
    }
    // Placed actors of the watched bases, as their emitted targets, and of the escorts, as their source keys.
    let escort_bases: FxHashSet<FormKey> = escorted.values().flatten().copied().collect();
    let mut placed: HashMap<FormKey, Vec<String>> = HashMap::new();
    let mut escort_refs: HashMap<FormKey, Vec<String>> = HashMap::new();
    for signature in ["ACHR", "ACRE"] {
        for reference in keys_of(signature)? {
            let read_key = crate::source_read::form_key_to_read_str(&reference, interner);
            let Ok(names) = esp_authoring_core::plugin_runtime::plugin_handle_read_raw_subrecords_no_py(handle, &read_key, "NAME") else { continue };
            let Some(raw) = names.first().filter(|name| name.len() == 4).map(|name| u32_at(name, 0)) else { continue };
            let Some(base) = options.source_form_key_for_raw_formid(raw, interner) else { continue };
            if escort_bases.contains(&base) && let Some(source) = form_key_to_legacy_str(reference, interner) {
                escort_refs.entry(base).or_default().push(source.to_ascii_uppercase());
            }
            if !watched_bases.contains(&base) {
                continue;
            }
            let Some(target) = target_of(reference).and_then(|target| form_key_to_legacy_str(target, interner)) else { continue };
            placed.entry(base).or_default().push(target);
        }
    }
    let escorts: QuestEscorts = escorted
        .into_iter()
        .filter_map(|(quest, bases)| {
            let refs: BTreeSet<String> = bases.iter().flat_map(|base| escort_refs.get(base).into_iter().flatten().cloned()).collect();
            Some((form_key_to_legacy_str(quest, interner)?.to_ascii_uppercase(), refs)).filter(|(_, refs)| !refs.is_empty())
        })
        .collect();
    let mut names: HashMap<FormKey, HashMap<u32, String>> = HashMap::new();
    for ((script, index), bases) in watched {
        let names = names.entry(script).or_insert_with(|| read(&script).map(|record| script_variable_names(&record, interner)).unwrap_or_default());
        let (Some(variable), Some(script_text)) = (names.get(&index), form_key_to_legacy_str(script, interner)) else { continue };
        let statements = watchers.entry(format!("{}|{variable}", script_text.to_ascii_uppercase())).or_default();
        statements.extend(bases.iter().flat_map(|base| placed.get(base).into_iter().flatten()).filter_map(|target| conv_fnv_scripting::package::evaluate_package_statement(mod_prefix, target)));
    }
    for statements in watchers.values_mut() {
        statements.sort();
        statements.dedup();
    }
    watchers.retain(|_, statements| !statements.is_empty());
    Ok((watchers, escorts))
}

/// Names on `payload` ([`conv_fnv_scripting::script_synthesizer::QUEST_TEAMMATES_KEY`]) the escorts among its
/// symbols of a quest it names, or of its own quest (a stage script).
pub(crate) fn attach_quest_teammates(payload: &mut Value, own_key: &str, escorts: &QuestEscorts) {
    let Some(symbols) = payload.get("__source_form_symbols").and_then(Value::as_object).filter(|_| !escorts.is_empty()) else { return };
    let key = |metadata: &Value| metadata.get("form_key").and_then(Value::as_str).map(str::to_ascii_uppercase);
    let quests: Vec<&BTreeSet<String>> = std::iter::once(own_key.to_ascii_uppercase())
        .chain(symbols.values().filter(|metadata| metadata.get("signature").and_then(Value::as_str) == Some("QUST")).filter_map(key))
        .filter_map(|quest| escorts.get(&quest))
        .collect();
    let teammates: Vec<Value> = symbols
        .iter()
        .filter(|(_, metadata)| key(metadata).is_some_and(|reference| quests.iter().any(|refs| refs.contains(&reference))))
        .map(|(name, _)| Value::String(name.clone()))
        .collect();
    if !teammates.is_empty() {
        payload[conv_fnv_scripting::script_synthesizer::QUEST_TEAMMATES_KEY] = Value::Array(teammates);
    }
}

/// Copies onto `payload` the watchers of the scripts it can write: its own (an SCPT) and every script its symbols type.
pub(crate) fn attach_package_watchers(payload: &mut Value, own_key: &str, watchers: &PackageWatchers) {
    if watchers.is_empty() {
        return;
    }
    let mut scripts: Vec<String> = vec![own_key.to_ascii_uppercase()];
    for metadata in payload.get("__source_form_symbols").and_then(Value::as_object).into_iter().flat_map(|symbols| symbols.values()) {
        if let Some(script) = metadata.get(conv_fnv_scripting::script_synthesizer::QUEST_SCRIPT_FORM_KEY).and_then(Value::as_str) {
            scripts.push(script.to_ascii_uppercase());
        }
    }
    let mut attached = serde_json::Map::new();
    for script in scripts {
        for (key, statements) in watchers.range(format!("{script}|")..format!("{script}|\u{10FFFF}")) {
            attached.insert(key.clone(), Value::from(statements.clone()));
        }
    }
    if !attached.is_empty() {
        payload[conv_fnv_scripting::script_synthesizer::PACKAGE_WATCHERS_KEY] = Value::Object(attached);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_fnv_scripting::script_synthesizer::QUEST_TEAMMATES_KEY;

    #[test]
    fn a_quest_names_its_escorts_as_plain_teammates() {
        let escorts = QuestEscorts::from([("014E8E:FALLOUT3.ESM".into(), BTreeSet::from(["02D9CF:FALLOUT3.ESM".into()]))]);
        let symbols = |quest: &str| serde_json::json!({"__source_form_symbols": {
            "mq08fawkesref": {"form_key": "02D9CF:Fallout3.esm", "signature": "ACHR"},
            "quest": {"form_key": quest, "signature": "QUST"},
        }});
        let teammates = |mut payload: Value, own_key: &str| {
            attach_quest_teammates(&mut payload, own_key, &escorts);
            payload.get(QUEST_TEAMMATES_KEY).cloned()
        };
        assert_eq!(teammates(symbols("014E8E:Fallout3.esm"), "02D9C5:Fallout3.esm"), Some(serde_json::json!(["mq08fawkesref"])), "MQ08's own dialogue");
        assert_eq!(teammates(symbols("0371D1:Fallout3.esm"), "014E8E:Fallout3.esm"), Some(serde_json::json!(["mq08fawkesref"])), "an MQ08 stage");
        assert_eq!(teammates(symbols("0371D1:Fallout3.esm"), "07FC97:Fallout3.esm"), None, "the Followers hire");
    }
}
