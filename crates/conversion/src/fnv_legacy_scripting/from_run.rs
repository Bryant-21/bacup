use conv_core::error::ConversionError;
use std::collections::BTreeSet;

use serde_json::{Map, Value};

use conv_legacy_model::errors::RecordReadError;
use crate::fnv_legacy_scripting::record_identity::{LegacyRecordIdentity, LegacyRecordTopology};
use crate::fnv_legacy_scripting::{script_synthesizer, FnvScriptingError};
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::record::{FieldValue, Record};
use crate::legacy_pair::LegacyRun;
use crate::run::form_key_to_legacy_str;
use crate::source_read::{form_key_to_read_str, read_record, read_record_relayout_by_form_key};
use conv_legacy_model::sym::StringInterner;

#[derive(Default)]
pub(crate) struct DeferredFnvInputs {
    pub(crate) script_records: Vec<(Value, String)>,
    pub(crate) quest_records: Vec<(Value, String)>,
    pub(crate) scene_records: Vec<(Value, String)>,
    pub(crate) info_records: Vec<(Value, String)>,
    pub(crate) dial_records: Vec<(Value, String)>,
    /// TERM and PACK payloads come from the record lanes, so they have no identity here.
    pub(crate) term_records: Vec<(Value, String)>,
    pub(crate) pack_records: Vec<(Value, String)>,
    pub(crate) identities: Vec<LegacyRecordIdentity>,
    /// `(signature, source key, reason)` of identities kept without a payload; the skip closure drops them and every reference to them.
    pub(crate) skipped_records: Vec<(String, String, String)>,
    /// `(target quest key, source SCPT key)` for FNV quests whose SCRI attaches a translated quest script.
    pub(crate) quest_scri_links: Vec<(String, String)>,
    /// `(signature, source key, count)` for records holding result scripts the GECK never compiled.
    pub(crate) uncompiled_result_scripts: Vec<(String, String, usize)>,
    pub(crate) decompiled_scripts: usize,
    /// `(signature source key, reason)` for compiled-only blocks that did not decompile: they convert to nothing.
    pub(crate) decompile_failures: Vec<(String, String)>,
}

type EidIndex = [(conv_legacy_model::sym::Sym, FormKey, SigCode)];

pub(crate) fn collect_deferred_inputs(
    run: &mut LegacyRun<'_>,
    deferred: &[FormKey],
) -> Result<DeferredFnvInputs, FnvScriptingError> {
    let mut inputs = DeferredFnvInputs::default();
    let options = &run.mapper_state.as_ref().ok_or_else(|| FnvScriptingError::Setup("INFO parent index requires mapper state".into()))?.options;
    let info_parents = source_info_parents(run.source_handle_id, options, &run.interner).map_err(FnvScriptingError::Setup)?;
    let source_eid_index = crate::source_read::collect_eid_index(run.source_handle_id, &run.schema_source, &run.interner)
        .map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
    let corpus = run.source != crate::game::Game::Oblivion;
    let source_quest_keys = member_owner_keys(&source_eid_index, &run.interner, corpus);
    let mut quest_scripts = QuestScripts::default();
    let mut info_quests = std::collections::HashMap::new();
    let mut info_topics = std::collections::HashMap::<String, FormKey>::new();

    for &fk in deferred {
        let source_key = form_key_to_read_str(&fk, &run.interner);
        if source_key.is_empty() {
            continue;
        }
        let mut record = read_record(
            run.source_handle_id,
            &source_key,
            &run.schema_source,
            &mut run.interner,
        )
        .map_err(fnv_read_error)?;
        let legacy_key = form_key_to_legacy_key(&source_key);
        if corpus {
            decompile_compiled_only(run, &mut record, &legacy_key, &mut inputs);
        }
        let mut payload = record_to_legacy_payload(&record, &legacy_key, &run.interner);
        expose_selected_sctx_source(&record, &mut payload);
        if corpus {
            mark_uncompiled_result_scripts(&record, &mut payload, &legacy_key, &run.interner, &mut inputs.uncompiled_result_scripts);
        }
        if record.sig.as_str() == "SCPT" {
            if let Err(error) = attach_scpt_mapped_form_keys(run, &record, &mut payload, &source_eid_index) {
                if run.source != crate::game::Game::Oblivion { return Err(error); }
                payload[script_synthesizer::REFUSAL_KEY] = Value::String(error.to_string());
            }
        }
            attach_mcm_defaults(run, &record, &mut payload);
        if corpus && matches!(record.sig.as_str(), "QUST" | "INFO") {
            if attach_scpt_mapped_form_keys(run, &record, &mut payload, &source_eid_index).is_err() {
                payload["__source_form_symbols"] = Value::Object(Map::new());
                payload["__mapped_form_keys"] = Value::Object(Map::new());
            }
            payload.as_object_mut().unwrap().remove(script_synthesizer::REFUSAL_KEY);
        }
        if (corpus || record.sig.as_str() == "SCPT") && payload.get("__source_form_symbols").is_some() {
            enrich_quest_symbols(run, &mut payload, &source_quest_keys, &mut quest_scripts);
        }
        let target_fk = run
            .mapper_state
            .as_ref()
            .and_then(|state| state.source_to_target.get(&fk))
            .copied()
            .ok_or_else(|| {
                FnvScriptingError::Setup(format!(
                    "deferred {} {} has no target identity",
                    record.sig.as_str(),
                    legacy_key
                ))
            })?;
        // A user mod's edit of a base record the converted base lacks is dropped, as translate drops every other edit of one.
        // An edited script is still read by the mod's own records, and an FNV topic hosts its INFOs under per-quest copies.
        if target_fk.local == 0 && record.sig.as_str() != "SCPT" && !(corpus && record.sig.as_str() == "DIAL") {
            inputs.skipped_records.push((record.sig.as_str().to_string(), legacy_key, "the converted base has no converted record for it".into()));
            continue;
        }
        let target_key = form_key_to_legacy_str(target_fk, &run.interner).ok_or_else(|| {
            FnvScriptingError::Setup(format!(
                "deferred {} {} target identity cannot be rendered",
                record.sig.as_str(),
                legacy_key
            ))
        })?;
        if run.source == crate::game::Game::Oblivion {
            payload["__script_form_key"] = Value::String(target_key.clone());
        }
        let topology = match record_topology(run, &record, fk, &info_parents) {
            Ok(topology) => topology,
            // A child whose parent did not convert (or has no source parent) goes with a receipt, not the run.
            Err(error) => {
                inputs.identities.push(LegacyRecordIdentity {
                    signature: record.sig.as_str().to_string(),
                    source_form_key: fk,
                    target_form_key: target_fk,
                    source_form_key_text: legacy_key.clone(),
                    target_form_key_text: target_key,
                    topology: LegacyRecordTopology::TopLevel,
                });
                inputs.skipped_records.push((record.sig.as_str().to_string(), legacy_key, error.to_string()));
                continue;
            }
        };
        if corpus && record.sig.as_str() == "QUST" {
            if let Some(script) = record_form_key_field(&record, "SCRI").and_then(|script| form_key_to_legacy_str(script, &run.interner)) {
                inputs.quest_scri_links.push((target_key.clone(), script));
            }
        }
        if corpus && record.sig.as_str() == "INFO" && let Some(quest) = record_form_key_field(&record, "QSTI") {
            info_quests.insert(fk, quest);
        }
        if corpus && record.sig.as_str() == "INFO" && let Some(topic) = info_parents.get(&fk) {
            info_topics.insert(legacy_key.clone(), *topic);
        }
        inputs.identities.push(LegacyRecordIdentity {
            signature: record.sig.as_str().to_string(),
            source_form_key: fk,
            target_form_key: target_fk,
            source_form_key_text: legacy_key.clone(),
            target_form_key_text: target_key,
            topology,
        });
        match record.sig.as_str() {
            "SCPT" => inputs.script_records.push((payload, legacy_key)),
            "QUST" => inputs.quest_records.push((payload, legacy_key)),
            "SCEN" => inputs.scene_records.push((payload, legacy_key)),
            "INFO" => inputs.info_records.push((payload, legacy_key)),
            "DIAL" => inputs.dial_records.push((payload, legacy_key)),
            _ => {}
        }
    }

    if corpus {
        collect_term_records(run, &mut inputs, &source_eid_index, &source_quest_keys, &mut quest_scripts)?;
        collect_pack_records(run, &mut inputs, &source_eid_index, &source_quest_keys, &mut quest_scripts)?;
        let mut targets = member_target_scripts(inputs.script_records.iter().chain(&inputs.quest_records).chain(&inputs.info_records).chain(&inputs.pack_records).map(|(payload, _)| payload));
        let topic_ids = source_eid_index.iter().filter(|(_, _, sig)| sig.as_str() == "DIAL")
            .filter_map(|(eid, key, _)| Some((*key, run.interner.resolve(*eid)?.to_string()))).collect::<std::collections::HashMap<_, _>>();
        let handlers = say_to_done_handlers(inputs.script_records.iter());
        targets.extend(attach_say_to_done(&handlers, inputs.info_records.iter_mut().filter_map(|(payload, key)| {
            Some((payload, topic_ids.get(info_topics.get(key.as_str())?)?.as_str()))
        })));
        for (payload, key) in &mut inputs.script_records {
            if targets.contains(&key.to_ascii_lowercase()) {
                payload[script_synthesizer::MEMBER_TARGET_KEY] = Value::Bool(true);
            }
        }
        split_topics_by_info_quest(run.mapper_state, run.interner, &mut inputs, &info_quests)?;
        drop_ownerless_topics(&mut inputs);
    }
    Ok(inputs)
}

const NOTE_TYPE_TEXT: u64 = 1;

fn is_non_text_note(run: &mut LegacyRun<'_>, note: FormKey) -> bool {
    let source_key = form_key_to_read_str(&note, &run.interner);
    let Ok(record) = read_record(run.source_handle_id, &source_key, &run.schema_source, &mut run.interner) else { return false };
    let Some(field) = record.fields.iter().find(|field| field.sig.as_str() == "DATA") else { return false };
    let note_type = match &field.value {
        FieldValue::Uint(value) => *value,
        FieldValue::Int(value) => *value as u64,
        FieldValue::Bytes(bytes) => bytes.first().copied().map_or(NOTE_TYPE_TEXT, u64::from),
        _ => NOTE_TYPE_TEXT,
    };
    note_type != NOTE_TYPE_TEXT
}

fn collect_term_records(
    run: &mut LegacyRun<'_>,
    inputs: &mut DeferredFnvInputs,
    index: &EidIndex,
    quest_keys: &QuestKeys,
    quest_scripts: &mut QuestScripts,
) -> Result<(), FnvScriptingError> {
    let terminals: Vec<FormKey> = index.iter().filter(|(_, _, signature)| signature.as_str() == "TERM").map(|(_, key, _)| *key).collect();
    for fk in terminals {
        let source_key = form_key_to_read_str(&fk, &run.interner);
        let mut record = read_record(run.source_handle_id, &source_key, &run.schema_source, &mut run.interner).map_err(fnv_read_error)?;
        decompile_compiled_only(run, &mut record, &form_key_to_legacy_key(&source_key), inputs);
        let notes: Vec<FormKey> = record.fields.iter().filter(|field| field.sig.as_str() == "INAM").filter_map(|field| match &field.value {
            FieldValue::FormKey(key) => Some(*key),
            _ => None,
        }).collect();
        let has_script = record.fields.iter().any(|field| field.sig.as_str() == "SCTX");
        let non_text: Vec<FormKey> = notes.into_iter().filter(|&note| is_non_text_note(run, note)).collect();
        if !has_script && non_text.is_empty() {
            continue;
        }
        let legacy_key = form_key_to_legacy_key(&source_key);
        let mut payload = record_to_legacy_payload(&record, &legacy_key, &run.interner);
        expose_selected_sctx_source(&record, &mut payload);
        mark_uncompiled_result_scripts(&record, &mut payload, &legacy_key, &run.interner, &mut inputs.uncompiled_result_scripts);
        if attach_scpt_mapped_form_keys(run, &record, &mut payload, index).is_err() {
            payload["__source_form_symbols"] = Value::Object(Map::new());
            payload["__mapped_form_keys"] = Value::Object(Map::new());
        }
        payload.as_object_mut().unwrap().remove(script_synthesizer::REFUSAL_KEY);
        enrich_quest_symbols(run, &mut payload, quest_keys, quest_scripts);
        if !non_text.is_empty() {
            payload[crate::fnv_legacy_scripting::terminal::NON_TEXT_NOTES_KEY] = Value::Array(non_text.iter().filter_map(|&note| form_key_to_legacy_str(note, &run.interner)).map(Value::String).collect());
        }
        inputs.term_records.push((payload, legacy_key));
    }
    Ok(())
}

/// Whether a PACK's event blocks (everything after its first POBA/POEA/POCA) carry a script, an idle or a topic.
fn has_package_event_behavior(record: &Record) -> bool {
    record.fields.iter()
        .skip_while(|field| !matches!(field.sig.as_str(), "POBA" | "POEA" | "POCA"))
        .any(|field| match field.sig.as_str() {
            "SCTX" => true,
            "INAM" | "TNAM" => matches!(&field.value, FieldValue::FormKey(key) if key.local != 0),
            _ => false,
        })
}

fn is_dialogue_package(handle: u64, source_key: &str) -> bool {
    const LEGACY_DIALOGUE_TYPE: u8 = 15;
    esp_authoring_core::plugin_runtime::plugin_handle_read_raw_subrecords_no_py(handle, source_key, "PKDT")
        .ok().and_then(|rows| rows.into_iter().next()).is_some_and(|pkdt| pkdt.get(4) == Some(&LEGACY_DIALOGUE_TYPE))
}

/// shortcut: PACKs without an EditorID are not in the index and keep their events dropped; none were seen in the masters.
fn collect_pack_records(
    run: &mut LegacyRun<'_>,
    inputs: &mut DeferredFnvInputs,
    index: &EidIndex,
    quest_keys: &QuestKeys,
    quest_scripts: &mut QuestScripts,
) -> Result<(), FnvScriptingError> {
    let mut packages: Vec<FormKey> = index.iter().filter(|(_, _, signature)| signature.as_str() == "PACK").map(|(_, key, _)| *key).collect();
    packages.sort_by_key(|key| key.local);
    for fk in packages {
        let source_key = form_key_to_read_str(&fk, &run.interner);
        let mut record = read_record(run.source_handle_id, &source_key, &run.schema_source, &mut run.interner).map_err(fnv_read_error)?;
        decompile_compiled_only(run, &mut record, &form_key_to_legacy_key(&source_key), inputs);
        if !has_package_event_behavior(&record) && !is_dialogue_package(run.source_handle_id, &source_key) {
            continue;
        }
        let legacy_key = form_key_to_legacy_key(&source_key);
        let mut payload = record_to_legacy_payload(&record, &legacy_key, &run.interner);
        expose_selected_sctx_source(&record, &mut payload);
        mark_uncompiled_result_scripts(&record, &mut payload, &legacy_key, &run.interner, &mut inputs.uncompiled_result_scripts);
        if attach_scpt_mapped_form_keys(run, &record, &mut payload, index).is_err() {
            payload["__source_form_symbols"] = Value::Object(Map::new());
            payload["__mapped_form_keys"] = Value::Object(Map::new());
        }
        payload.as_object_mut().unwrap().remove(script_synthesizer::REFUSAL_KEY);
        enrich_quest_symbols(run, &mut payload, quest_keys, quest_scripts);
        inputs.pack_records.push((payload, legacy_key));
    }
    Ok(())
}

/// FO4 runs a topic's INFOs only under its single QNAM quest, but an FNV topic is shared by every quest that adds INFOs.
/// One FO4 topic per (topic, INFO quest): the source identity keeps the last QSTI owner's group, each other quest
/// gets a generated `<EDID>_<quest>` topic (key `DIAL.quest_topic|<topic>|<quest>`) and its INFOs move under it.
/// A topic a master owns is not written (every quest gets a generated one): an override would point the master's
/// topic at the mod's quest, and two quests holding one topic crash FO4 when one of them is freed.
fn split_topics_by_info_quest(
    mapper_state: &mut Option<conv_legacy_model::formkey_mapper::MapperState>,
    interner: &StringInterner,
    inputs: &mut DeferredFnvInputs,
    info_quests: &std::collections::HashMap<FormKey, FormKey>,
) -> Result<(), FnvScriptingError> {
    use std::collections::BTreeMap;
    let mut groups = std::collections::HashMap::<FormKey, BTreeMap<u32, (FormKey, Vec<usize>)>>::new();
    for (index, identity) in inputs.identities.iter().enumerate() {
        let LegacyRecordTopology::TopicChild { source_parent, .. } = identity.topology else { continue };
        let Some(quest) = info_quests.get(&identity.source_form_key) else { continue };
        groups.entry(source_parent).or_default().entry(quest.local).or_insert((*quest, Vec::new())).1.push(index);
    }
    let Some(state) = mapper_state.as_mut() else { return Ok(()) };
    let mut mapper = conv_legacy_model::formkey_mapper::FormKeyMapper::from_state(state, interner);
    let output = mapper.output_plugin_sym();
    let form = |key: FormKey| conv_core::converter_ids::form(interner.resolve(key.plugin).unwrap_or(""), key.local).to_string();
    let mut clones = Vec::new();
    let mut master_topics = std::collections::HashSet::new();
    let mut dial_positions = std::collections::HashMap::<String, usize>::new();
    for (index, identity) in inputs.identities.iter().enumerate().filter(|(_, identity)| identity.signature == "DIAL") {
        dial_positions.entry(identity.source_form_key_text.clone()).or_insert(index);
    }
    for (payload, key) in &mut inputs.dial_records {
        let Some(&dial_index) = dial_positions.get(key.as_str()) else { continue };
        let source_dial = inputs.identities[dial_index].source_form_key;
        let master_topic = inputs.identities[dial_index].target_form_key.plugin != output;
        if master_topic {
            master_topics.insert(key.clone());
        }
        let Some(dial_groups) = groups.remove(&source_dial) else {
            set_topic_info_count(payload, 0);
            continue;
        };
        let owner = match inputs.identities[dial_index].topology {
            LegacyRecordTopology::QuestChild { source_parent, .. } => Some(source_parent),
            _ => None,
        };
        let primary = (!master_topic).then(|| owner.filter(|owner| dial_groups.contains_key(&owner.local)).map(|owner| owner.local).unwrap_or(*dial_groups.keys().next().unwrap()));
        let editor_id = payload.get("eid").and_then(Value::as_str).unwrap_or("FNVTopic").to_string();
        let template = payload.clone();
        for (local, (quest, infos)) in dial_groups {
            let Some(target_quest) = mapper.lookup(quest) else { continue };
            let Some(quest_text) = form_key_to_legacy_str(quest, interner) else { continue };
            let target_topic = if Some(local) == primary {
                set_topic_owner(payload, &quest_text);
                set_topic_info_count(payload, infos.len());
                inputs.identities[dial_index].topology = LegacyRecordTopology::QuestChild { source_parent: quest, target_parent: target_quest };
                inputs.identities[dial_index].target_form_key
            } else {
                let topic_key = conv_core::converter_ids::ConverterKey::new("DIAL.quest_topic", format_args!("{}|{}", form(source_dial), form(quest)));
                let target = crate::fixups::allocate_key(&mut mapper, &topic_key)
                    .map_err(|error| FnvScriptingError::Setup(format!("DIAL {key} copy for quest {quest_text}: {error}")))?;
                let Some(target_text) = form_key_to_legacy_str(target, interner) else { continue };
                let clone_key = format!("{key}#{local:06X}");
                let mut clone = template.clone();
                set_topic_owner(&mut clone, &quest_text);
                set_topic_info_count(&mut clone, infos.len());
                let clone_eid = format!("{editor_id}_{local:06X}");
                clone["eid"] = Value::String(clone_eid.clone());
                clone["__source_form_key"] = Value::String(clone_key.clone());
                if let Some(fields) = clone["fields"].as_array_mut() {
                    for field in fields.iter_mut().filter(|field| field.get("EDID").is_some()) {
                        *field = serde_json::json!({ "EDID": clone_eid });
                    }
                }
                clones.push((
                    (clone, clone_key.clone()),
                    LegacyRecordIdentity {
                        signature: "DIAL".into(),
                        source_form_key: source_dial,
                        target_form_key: target,
                        source_form_key_text: clone_key,
                        target_form_key_text: target_text,
                        topology: LegacyRecordTopology::QuestChild { source_parent: quest, target_parent: target_quest },
                    },
                ));
                target
            };
            for index in infos {
                inputs.identities[index].topology = LegacyRecordTopology::TopicChild { source_parent: source_dial, target_parent: target_topic };
            }
        }
    }
    // Dropped with its identity: a payload-less identity reads as a failed record and the skip closure would null references to the master's topic.
    inputs.dial_records.retain(|(_, key)| !master_topics.contains(key));
    inputs.identities.retain(|identity| identity.signature != "DIAL" || !master_topics.contains(&identity.source_form_key_text));
    for (record, identity) in clones {
        inputs.dial_records.push(record);
        inputs.identities.push(identity);
    }
    Ok(())
}

fn drop_ownerless_topics(inputs: &mut DeferredFnvInputs) {
    let ownerless: std::collections::HashSet<String> = inputs
        .identities
        .iter()
        .filter(|identity| identity.signature == "DIAL" && matches!(identity.topology, LegacyRecordTopology::TopLevel))
        .map(|identity| identity.source_form_key_text.clone())
        .collect();
    let skipped = &mut inputs.skipped_records;
    inputs.dial_records.retain(|(_, key)| {
        let keep = !ownerless.contains(key);
        if !keep {
            skipped.push(("DIAL".into(), key.clone(), "topic has no QSTI and none of its INFOs names a converted quest".into()));
        }
        keep
    });
}

fn set_topic_owner(payload: &mut Value, quest: &str) {
    let Some(fields) = payload["fields"].as_array_mut() else { return };
    fields.retain(|field| field.get("QSTI").is_none());
    let at = fields.iter().position(|field| field.get("EDID").is_some()).map_or(0, |index| index + 1);
    fields.insert(at, serde_json::json!({ "QSTI": quest }));
}

fn set_topic_info_count(payload: &mut Value, count: usize) {
    let Some(fields) = payload["fields"].as_array_mut() else { return };
    fields.retain(|field| field.get("TIFC").is_none());
    fields.push(serde_json::json!({ "TIFC": count }));
}

fn say_to_done_handlers<'a>(scripts: impl Iterator<Item = &'a (Value, String)>) -> std::collections::HashMap<String, Vec<Value>> {
    let mut handlers = std::collections::HashMap::<String, Vec<Value>>::new();
    for (payload, key) in scripts {
        for topic in script_synthesizer::say_to_done_topics(payload) {
            let function = fnv_script_native::lower::say_to_done_function(&topic);
            handlers.entry(topic.to_ascii_lowercase()).or_default().push(serde_json::json!({ "script": key, "function": function }));
        }
    }
    handlers
}

/// Gives each INFO of a handled topic its handlers, and returns the scripts they call, which must translate whole.
fn attach_say_to_done<'a>(
    handlers: &std::collections::HashMap<String, Vec<Value>>,
    infos: impl Iterator<Item = (&'a mut Value, &'a str)>,
) -> std::collections::HashSet<String> {
    let mut called = std::collections::HashSet::new();
    for (payload, topic) in infos {
        let Some(handlers) = handlers.get(&topic.to_ascii_lowercase()) else { continue };
        called.extend(handlers.iter().filter_map(|handler| handler["script"].as_str()).map(str::to_ascii_lowercase));
        payload[script_synthesizer::SAY_TO_DONE_KEY] = Value::from(handlers.clone());
    }
    called
}

/// Lowercase source keys of the scripts these payloads reach through `Owner.variable`: each must exist for them to compile.
fn member_target_scripts<'a>(payloads: impl Iterator<Item = &'a Value>) -> std::collections::HashSet<String> {
    payloads
        .filter_map(|payload| payload.get("__source_form_symbols")?.as_object())
        .flat_map(|symbols| symbols.values())
        .filter_map(|metadata| metadata.get(script_synthesizer::QUEST_SCRIPT_FORM_KEY)?.as_str())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Types every QUST symbol as its translated quest script and notes the script on a placed reference's base, so `Owner.variable` reaches it.
fn enrich_quest_symbols(
    run: &LegacyRun<'_>,
    payload: &mut Value,
    quests: &QuestKeys,
    scripts: &mut QuestScripts,
) {
    enrich_quest_symbols_from(run.source_handle_id, &run.schema_source, &run.interner, payload, quests, &mut scripts.own);
    if run.config.user_mod {
        enrich_base_quest_symbols(run, payload, scripts);
    }
}

#[derive(Default)]
pub(crate) struct QuestScripts {
    own: std::collections::HashMap<FormKey, Option<QuestScript>>,
    base: std::collections::HashMap<FormKey, Option<OwnerScript>>,
    base_masters: Option<Vec<crate::run::OwnedPluginHandle>>,
}

/// A user mod's owner (or a placed reference's base) can be in no source plugin of the run: its script is read from the
/// base masters and the member reaches the class the base conversion attached. A base with no script holds no variable.
fn enrich_base_quest_symbols(run: &LegacyRun<'_>, payload: &mut Value, scripts: &mut QuestScripts) {
    let Some(symbols) = payload.get_mut("__source_form_symbols").and_then(Value::as_object_mut) else { return };
    for metadata in symbols.values_mut() {
        if !matches!(metadata.get("signature").and_then(Value::as_str), Some("QUST" | "ACHR" | "ACRE" | "REFR"))
            || metadata.get(script_synthesizer::QUEST_SCRIPT_FORM_KEY).is_some()
        {
            continue;
        }
        let Some(owner) = metadata.get("form_key").and_then(Value::as_str)
            .and_then(|text| crate::run::parse_legacy_form_key_text(text, &run.interner).ok()) else { continue };
        if !scripts.base.contains_key(&owner) {
            let found = base_owner_script(run, owner, &mut scripts.base_masters);
            scripts.base.insert(owner, found);
        }
        match scripts.base.get(&owner).unwrap() {
            Some(OwnerScript::Script(QuestScript { form_key, members, member_types }, class)) => {
                metadata[script_synthesizer::QUEST_SCRIPT_FORM_KEY] = Value::String(form_key.clone());
                if let Some(class) = class {
                    metadata[script_synthesizer::QUEST_SCRIPT_CLASS_KEY] = Value::String(class.clone());
                }
                metadata[script_synthesizer::QUEST_SCRIPT_MEMBERS_KEY] = Value::from(members.clone());
                metadata[script_synthesizer::QUEST_SCRIPT_MEMBER_TYPES_KEY] = Value::Object(member_types.clone());
            }
            Some(OwnerScript::Unscripted) if metadata.get("signature").and_then(Value::as_str) != Some("QUST") => {
                metadata[script_synthesizer::QUEST_SCRIPT_MEMBERS_KEY] = Value::Array(Vec::new());
            }
            _ => {}
        }
    }
}

pub(crate) enum OwnerScript {
    /// The script, and the class the base conversion gave it when it is a base master's script.
    Script(QuestScript, Option<String>),
    Unscripted,
}

fn base_owner_script(run: &LegacyRun<'_>, owner: FormKey, handles: &mut Option<Vec<crate::run::OwnedPluginHandle>>) -> Option<OwnerScript> {
    // Last loaded first: a DLC's edit of a base record wins, and the user mod's own edit over all.
    let handles = handles.get_or_insert_with(|| run.config.user_mod_base_masters.iter().rev()
        .filter_map(|path| crate::run::OwnedPluginHandle::load_index(path, run.source.as_str()).ok()).collect());
    let ids: Vec<u64> = std::iter::once(run.source_handle_id).chain(handles.iter().map(crate::run::OwnedPluginHandle::id)).collect();
    let read = |key: FormKey| ids.iter().find_map(|&id| read_record(id, &form_key_to_read_str(&key, &run.interner), &run.schema_source, &run.interner).ok());
    let (script, script_owner) = owner_script(&read, owner)?;
    let Some(script) = script else { return Some(OwnerScript::Unscripted) };
    let in_base_master = run.interner.resolve(script.plugin).is_some_and(|plugin| run.config.user_mod_base_masters.iter()
        .any(|path| path.file_name().is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(plugin))));
    // A user mod's own edit of a base script is emitted as the mod's class: the base conversion's class lacks its added variables.
    let edited_by_user_mod = read_record(run.source_handle_id, &form_key_to_read_str(&script, &run.interner), &run.schema_source, &run.interner).is_ok();
    let class = if in_base_master && !edited_by_user_mod {
        // The base conversion names the script's class `<base prefix>_S_<script local>`.
        let suffix = format!("_S_{:06X}", script.local);
        let vmad_class = |key: FormKey| {
            let target = *run.mapper_state.as_ref()?.source_to_target.get(&key)?;
            run.read_target_record_if_available(target).ok()??.fields.iter()
                .find(|field| field.sig.as_str() == "VMAD")
                .and_then(|field| match &field.value {
                    FieldValue::Bytes(bytes) => crate::script_references::vmad_script_names(bytes, "").into_iter()
                        .find(|name| name.to_ascii_uppercase().ends_with(&suffix)),
                    _ => None,
                })
        };
        Some(vmad_class(script_owner).or_else(|| vmad_class(owner))?)
    } else {
        None
    };
    Some(OwnerScript::Script(script_variables(&read, &run.interner, script, script_owner != owner)?, class))
}

/// Source QUST, FLST, SCPT (and placed reference) keys by lowercase legacy key text; the first EID-index entry wins.
type QuestKeys = std::collections::HashMap<String, FormKey>;

fn member_owner_keys(index: &EidIndex, interner: &StringInterner, placed: bool) -> QuestKeys {
    let mut quests = QuestKeys::new();
    for (_, key, _) in index.iter().filter(|(_, _, signature)| matches!(signature.as_str(), "QUST" | "FLST" | "SCPT") || (placed && matches!(signature.as_str(), "ACHR" | "ACRE" | "REFR"))) {
        if let Some(text) = form_key_to_legacy_str(*key, interner) {
            quests.entry(text.to_ascii_lowercase()).or_insert(*key);
        }
    }
    quests
}

fn enrich_quest_symbols_from(
    handle: u64,
    schema: &conv_legacy_model::schema::AuthoringSchema,
    interner: &StringInterner,
    payload: &mut Value,
    quests: &QuestKeys,
    cache: &mut std::collections::HashMap<FormKey, Option<QuestScript>>,
) {
    let Some(symbols) = payload.get_mut("__source_form_symbols").and_then(Value::as_object_mut) else { return };
    for metadata in symbols.values_mut() {
        if metadata.get("signature").and_then(Value::as_str) == Some("FLST") {
            let source = metadata.get("form_key").and_then(Value::as_str).unwrap_or_default();
            if let Some(&list) = quests.get(&source.to_ascii_lowercase())
                && let Some(scripts) = script_list_entries(handle, schema, interner, list)
            {
                metadata[script_synthesizer::SCRIPT_LIST_ENTRIES_KEY] = Value::from(scripts);
            }
            continue;
        }
        if metadata.get("signature").and_then(Value::as_str) == Some("SCPT") {
            let source = metadata.get("form_key").and_then(Value::as_str).unwrap_or_default();
            if let Some(&udf) = quests.get(&source.to_ascii_lowercase())
                && let Some(int_params) = udf_int_params(handle, schema, interner, udf)
            {
                metadata[script_synthesizer::UDF_INT_PARAMS_KEY] = Value::from(int_params);
            }
            continue;
        }
        if !matches!(metadata.get("signature").and_then(Value::as_str), Some("QUST" | "ACHR" | "ACRE" | "REFR")) {
            continue;
        }
        // The SCRO identity names the quest: the symbol may be the FO3 spelling of a merge-renamed twin.
        let source = metadata.get("form_key").and_then(Value::as_str).unwrap_or_default();
        let Some(&quest) = quests.get(&source.to_ascii_lowercase()) else {
            continue;
        };
        if !cache.contains_key(&quest) {
            let script = quest_script(handle, schema, interner, quest);
            cache.insert(quest, script);
        }
        if let Some(QuestScript { form_key, members, member_types }) = cache.get(&quest).unwrap() {
            metadata[script_synthesizer::QUEST_SCRIPT_FORM_KEY] = Value::String(form_key.clone());
            metadata[script_synthesizer::QUEST_SCRIPT_MEMBERS_KEY] = Value::from(members.clone());
            metadata[script_synthesizer::QUEST_SCRIPT_MEMBER_TYPES_KEY] = Value::Object(member_types.clone());
        }
    }
}

/// Whether each `Call` parameter of a UDF script is Int, so callers cast float arguments; None for other scripts.
fn udf_int_params(
    handle: u64,
    schema: &conv_legacy_model::schema::AuthoringSchema,
    interner: &StringInterner,
    script: FormKey,
) -> Option<Vec<bool>> {
    let record = read_record(handle, &form_key_to_read_str(&script, interner), schema, interner).ok()?;
    let source = record.fields.iter().find(|field| field.sig.as_str() == "SCTX").and_then(|field| match &field.value {
        FieldValue::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    })?;
    fnv_script_native::lower::udf_int_params(&fnv_script_native::parser::parse_script(source.trim_end_matches(' ')).ok()?)
}

/// The SCPT entries (LNAM) of a FormList, as legacy source keys; None when it holds no script.
fn script_list_entries(
    handle: u64,
    schema: &conv_legacy_model::schema::AuthoringSchema,
    interner: &StringInterner,
    list: FormKey,
) -> Option<Vec<String>> {
    let record = read_record(handle, &form_key_to_read_str(&list, interner), schema, interner).ok()?;
    let scripts: Vec<String> = record
        .fields
        .iter()
        .filter(|field| field.sig.as_str() == "LNAM")
        .filter_map(|field| field_value_form_key(&field.value))
        .filter(|entry| read_record(handle, &form_key_to_read_str(entry, interner), schema, interner).is_ok_and(|entry| entry.sig.as_str() == "SCPT"))
        .filter_map(|entry| form_key_to_legacy_str(entry, interner))
        .collect();
    (!scripts.is_empty()).then_some(scripts)
}

/// A quest's (SCRI) or placed reference base's (NAME, then SCRI) script: source key, SCVR variable names and their Papyrus types.
/// None unless a reference's script is an object script that parses, so a member access never names a class the conversion will not emit.
pub(crate) struct QuestScript {
    form_key: String,
    members: Vec<String>,
    member_types: Map<String, Value>,
}

fn quest_script(
    handle: u64,
    schema: &conv_legacy_model::schema::AuthoringSchema,
    interner: &StringInterner,
    quest: FormKey,
) -> Option<QuestScript> {
    let read = |key: FormKey| read_record(handle, &form_key_to_read_str(&key, interner), schema, interner).ok();
    let (script, script_owner) = owner_script(&read, quest)?;
    script_variables(&read, interner, script?, script_owner != quest)
}

/// The script a quest or a placed reference's base names (None when the base has none), and the record naming it.
fn owner_script(read: &impl Fn(FormKey) -> Option<Record>, owner: FormKey) -> Option<(Option<FormKey>, FormKey)> {
    let owner_record = read(owner)?;
    if owner_record.sig.as_str() == "QUST" {
        return Some((Some(record_form_key_field(&owner_record, "SCRI")?), owner));
    }
    let base = record_form_key_field(&owner_record, "NAME")?;
    Some((record_form_key_field(&read(base)?, "SCRI"), base))
}

fn script_variables(read: &impl Fn(FormKey) -> Option<Record>, interner: &StringInterner, script: FormKey, placed: bool) -> Option<QuestScript> {
    let script_record = read(script)?;
    let is_quest = !placed;
    let script_kind = script_record.fields.iter().find(|field| field.sig.as_str() == "SCHR").and_then(|field| match &field.value {
        FieldValue::Bytes(bytes) => Some(u16::from_le_bytes([*bytes.get(16)?, *bytes.get(17)?])),
        _ => None,
    });
    if !is_quest && script_kind != Some(0) {
        return None;
    }
    let members = script_record
        .fields
        .iter()
        .filter(|field| field.sig.as_str() == "SCVR")
        .filter_map(|field| field_value_to_json(&field.value, interner).as_str().map(|name| name.trim_end_matches('\0').to_string()))
        .collect();
    let source = script_record.fields.iter().find(|field| field.sig.as_str() == "SCTX").and_then(|field| match &field.value {
        FieldValue::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    });
    if source.as_deref().is_some_and(|source| fnv_script_native::parser::parse_script(source.trim_end_matches('\0')).is_err()) {
        return None;
    }
    Some(QuestScript { form_key: form_key_to_legacy_str(script, interner)?, members, member_types: declared_variable_types(source.as_deref().unwrap_or_default()) })
}

fn declared_variable_types(source: &str) -> Map<String, Value> {
    let mut types = Map::new();
    for line in source.lines() {
        let line = line.split(';').next().unwrap_or_default();
        let mut words = line.split_whitespace();
        let (Some(kind), Some(name)) = (words.next(), words.next()) else { continue };
        let papyrus = match kind.to_ascii_lowercase().as_str() {
            "short" | "int" | "long" => "Int",
            "float" => "Float",
            "ref" | "reference" => "ObjectReference",
            "string_var" => "String",
            // An xNVSE array_var is an Int handle that lowers as an array.
            "array_var" => "Array",
            _ => continue,
        };
        types.insert(name.to_string(), Value::String(papyrus.into()));
    }
    // A `ref` the script only sets to numbers is a number property, as the lowering types it.
    if let Ok(script) = fnv_script_native::parser::parse_script(source.trim_end_matches(' ')) {
        for (name, papyrus) in fnv_script_native::lower::numeric_ref_member_types(&script) {
            if let Some((member, _)) = types.iter().find(|(member, _)| member.eq_ignore_ascii_case(&name)).map(|(member, ty)| (member.clone(), ty.clone())) {
                types.insert(member, Value::String(papyrus.into()));
            }
        }
    }
    types
}

/// Inserts GECK source decompiled from SCDA after each compiled script block (SCHR … SCDA) that has no SCTX (mods strip it),
/// so the block goes through the same lowering as authored source. A block that does not decompile is listed with the reason.
fn decompile_compiled_only(run: &LegacyRun<'_>, record: &mut Record, key: &str, inputs: &mut DeferredFnvInputs) {
    use fnv_script_native::decompile::{decompile, CompiledScript, Game, LocalVar, ScriptRef};
    let starts: Vec<usize> = record.fields.iter().enumerate().filter(|(_, field)| field.sig.as_str() == "SCHR").map(|(index, _)| index).collect();
    let mut inserts = Vec::new();
    for (n, &start) in starts.iter().enumerate() {
        let block = &record.fields[start..starts.get(n + 1).copied().unwrap_or(record.fields.len())];
        let Some(scda) = block.iter().position(|field| field.sig.as_str() == "SCDA") else { continue };
        if block.iter().any(|field| field.sig.as_str() == "SCTX") {
            continue;
        }
        let FieldValue::Bytes(data) = &block[scda].value else { continue };
        let read = |form: FormKey| read_record(run.source_handle_id, &form_key_to_read_str(&form, run.interner), run.schema_source, run.interner).ok();
        let uint = |value: &FieldValue| match value {
            FieldValue::Uint(value) => u32::try_from(*value).ok(),
            FieldValue::Int(value) => u32::try_from(*value).ok(),
            FieldValue::Bytes(bytes) => Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)),
            _ => None,
        };
        let mut refs = Vec::new();
        let mut owners = Vec::new();
        let mut locals = Vec::new();
        let mut failure = None;
        for (index, field) in block.iter().enumerate() {
            match (field.sig.as_str(), &field.value) {
                ("SCRO", FieldValue::FormKey(form)) => {
                    let eid = read(*form).and_then(|target| target.eid).and_then(|eid| run.interner.resolve(eid).map(str::to_string));
                    match eid {
                        Some(eid) => refs.push(ScriptRef::Form(eid)),
                        None => failure = Some(format!("SCRO {} has no readable EditorID", form_key_to_legacy_str(*form, run.interner).unwrap_or_default())),
                    }
                    owners.push(Some(*form));
                }
                ("SCRV", value) => {
                    refs.push(ScriptRef::Local(uint(value).unwrap_or_default()));
                    owners.push(None);
                }
                ("SLSD", value) => {
                    let slot = match value {
                        FieldValue::Bytes(bytes) if bytes.len() >= 17 => Some((u32::from_le_bytes(bytes[..4].try_into().unwrap()), bytes[16] & 1 == 1)),
                        FieldValue::Struct(fields) if fields.len() > 13 => Some((uint(&fields[0].1).unwrap_or_default(), uint(&fields[13].1) == Some(1))),
                        _ => None,
                    };
                    let name = block.get(index + 1).filter(|next| next.sig.as_str() == "SCVR").and_then(|next| match &next.value {
                        FieldValue::String(name) => run.interner.resolve(*name).map(|name| name.trim_end_matches('\0').to_string()),
                        FieldValue::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).trim_end_matches('\0').to_string()),
                        _ => None,
                    });
                    if let (Some((index, is_int)), Some(name)) = (slot, name) {
                        locals.push(LocalVar { index, name, is_int });
                    }
                }
                _ => {}
            }
        }
        // `Quest.var` / `REF.var`: the variable names of the referenced quest's or placed reference's base script.
        let remote = |index: usize, var: u16| -> Option<String> {
            let (script, _) = owner_script(&read, (*owners.get(index)?)?)?;
            let script = read(script?)?;
            let mut slot = None;
            for field in &script.fields {
                match (field.sig.as_str(), &field.value) {
                    ("SLSD", FieldValue::Bytes(bytes)) if bytes.len() >= 4 => slot = Some(u32::from_le_bytes(bytes[..4].try_into().unwrap())),
                    ("SLSD", FieldValue::Struct(fields)) if !fields.is_empty() => slot = uint(&fields[0].1),
                    ("SCVR", FieldValue::String(name)) if slot == Some(u32::from(var)) => return run.interner.resolve(*name).map(|name| name.trim_end_matches('\0').to_string()),
                    _ => {}
                }
            }
            None
        };
        let name = (record.sig.as_str() == "SCPT").then(|| record.eid.and_then(|eid| run.interner.resolve(eid))).flatten();
        let game = if run.source == crate::game::Game::Fo3 { Game::Fo3 } else { Game::Fnv };
        let script = CompiledScript { name, data, refs: &refs, locals: &locals, game };
        match failure.map_or_else(|| decompile(&script, &remote).map_err(|error| error.to_string()), Err) {
            Ok(source) => {
                inserts.push((start + scda + 1, source));
                inputs.decompiled_scripts += 1;
            }
            Err(reason) => inputs.decompile_failures.push((format!("{} {key}", record.sig.as_str()), reason)),
        }
    }
    for (at, source) in inserts.into_iter().rev() {
        record.fields.insert(at, conv_legacy_model::record::FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig(*b"SCTX"),
            value: FieldValue::Bytes(source.into_bytes().into()),
        });
    }
}

/// Puts [`script_synthesizer::UNCOMPILED_RESULT_SCRIPT`] in place of each result script the GECK never compiled (source text under an
/// SCHR of CompiledSize 0 with no SCDA): FNV and FO3 run only compiled code. An SCPT of CompiledSize 0 gets [`script_synthesizer::NEVER_COMPILED_KEY`].
fn mark_uncompiled_result_scripts(record: &Record, payload: &mut Value, key: &str, interner: &StringInterner, found: &mut Vec<(String, String, usize)>) {
    let Some(fields) = payload.get_mut("fields").and_then(Value::as_array_mut) else { return };
    let compiled_size = |value: &FieldValue| match value {
        FieldValue::Struct(fields) => fields.iter().find(|(name, _)| interner.resolve(*name) == Some("CompiledSize")).and_then(|(_, size)| match size {
            FieldValue::Uint(size) => Some(*size),
            FieldValue::Int(size) => u64::try_from(*size).ok(),
            _ => None,
        }),
        FieldValue::Bytes(bytes) => bytes.get(8..12).map(|size| u32::from_le_bytes(size.try_into().unwrap()) as u64),
        _ => None,
    };
    let has_text = |value: &FieldValue| match value {
        FieldValue::String(text) => interner.resolve(*text).is_some_and(|text| !text.trim().is_empty()),
        FieldValue::Bytes(bytes) => bytes.iter().any(|byte| !byte.is_ascii_whitespace() && *byte != 0),
        _ => false,
    };
    let mut count = 0;
    if record.sig.as_str() == "SCPT" {
        // An object or quest script keeps its class (other records and scripts read it); the synthesizer empties its blocks.
        let schr = record.fields.iter().find(|field| field.sig.as_str() == "SCHR");
        let sctx = record.fields.iter().find(|field| field.sig.as_str() == "SCTX");
        if let (Some(schr), Some(sctx)) = (schr, sctx) && compiled_size(&schr.value) == Some(0) && has_text(&sctx.value) {
            payload[script_synthesizer::NEVER_COMPILED_KEY] = Value::Bool(true);
            count = 1;
        }
    } else {
        for (index, pair) in record.fields.windows(2).enumerate() {
            if pair[0].sig.as_str() == "SCHR" && pair[1].sig.as_str() == "SCTX" && compiled_size(&pair[0].value) == Some(0) && has_text(&pair[1].value) {
                fields[index + 1] = serde_json::json!({ "SCTX": script_synthesizer::UNCOMPILED_RESULT_SCRIPT });
                count += 1;
            }
        }
    }
    if count > 0 {
        found.push((record.sig.as_str().to_string(), key.to_string(), count));
    }
}

fn expose_selected_sctx_source(record: &Record, payload: &mut Value) {
    let Some(fields) = payload.get_mut("fields").and_then(Value::as_array_mut) else {
        return;
    };
    for (source, field) in record.fields.iter().zip(fields.iter_mut()) {
        if source.sig.as_str() != "SCTX" {
            continue;
        }
        let FieldValue::Bytes(bytes) = &source.value else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(bytes) else {
            continue;
        };
        if let Some(object) = field.as_object_mut() {
            object.insert(
                "SCTX".to_string(),
                Value::String(text.trim_end_matches('\0').to_string()),
            );
        }
    }
}

/// `__mcm_defaults` for an MCM script: the initial value of each global it binds, which the FO4 menu opens on.
fn attach_mcm_defaults(run: &LegacyRun<'_>, record: &Record, payload: &mut Value) {
    if !payload.to_string().to_ascii_lowercase().contains("setmcm") {
        return;
    }
    let mut dependencies = Vec::new();
    for field in record.fields.iter().filter(|field| field.sig.as_str() == "SCRO") {
        collect_field_value_form_keys(&field.value, &mut dependencies);
    }
    let mut defaults = Map::new();
    for key in dependencies {
        let Ok(global) = read_record_relayout_by_form_key(run.source_handle_id, &key, &run.schema_source, &run.interner, None) else { continue };
        let value = global.fields.iter().find(|field| field.sig.as_str() == "FLTV").map(|field| &field.value);
        if global.sig.as_str() == "GLOB" && let (Some(name), Some(FieldValue::Float(value))) = (global.eid.and_then(|eid| run.interner.resolve(eid)), value) {
            defaults.insert(name.to_ascii_lowercase(), Value::from(f64::from(*value)));
        }
    }
    payload.as_object_mut().unwrap().insert(script_synthesizer::MCM_DEFAULTS_KEY.into(), Value::Object(defaults));
}

fn attach_scpt_mapped_form_keys(
    run: &LegacyRun<'_>,
    record: &Record,
    payload: &mut Value,
    index: &[(conv_legacy_model::sym::Sym, FormKey, SigCode)],
) -> Result<(), FnvScriptingError> {
    let state = run.mapper_state.as_ref().ok_or_else(|| {
        FnvScriptingError::Setup("SCPT dependency mapping requires mapper state".to_string())
    })?;
    attach_scpt_mapped_form_keys_with_state(record, payload, state, &run.interner)?;
    attach_scpt_source_form_symbols(record, payload, index, &run.interner, &|source| retargeted_symbol(run, state, source))?;
    attach_source_idle_symbols(record, payload, index, state, &run.interner, |key, signature| run.is_admitted_creature_dependency(key, signature))?;
    attach_source_global_symbols(record, payload, index, state, &run.interner)?;
    attach_source_navmesh_symbols(record, payload, state, &run.interner, || {
        SigCode::from_str("NAVM").ok()
            .and_then(|navm| crate::source_read::iter_form_keys_of_sig(run.source_handle_id, navm, &run.interner).ok())
            .unwrap_or_default()
    })
}

fn attach_source_idle_symbols(
    record: &Record,
    payload: &mut Value,
    index: &[(conv_legacy_model::sym::Sym, FormKey, SigCode)],
    state: &conv_legacy_model::formkey_mapper::MapperState,
    interner: &StringInterner,
    admitted: impl Fn(FormKey, SigCode) -> bool,
) -> Result<(), FnvScriptingError> {
    // A PlayIdle this script cannot bind refuses the script (the synthesizer records the receipt), not the whole pass.
    let names = match source_playidle_names(record, interner) {
        Ok(names) => names,
        Err(reason) => {
            payload.as_object_mut().unwrap().insert(script_synthesizer::REFUSAL_KEY.into(), Value::String(reason.to_string()));
            return Ok(());
        }
    };
    if names.is_empty() { return Ok(()); }
    let mut symbols = serde_json::Map::new();
    let mut targets = Vec::new();
    let mut unknown = Vec::new();
    // An idle this script cannot bind stays unbound: lowering comments out that PlayIdle and keeps the rest.
    for name in names {
        let matches = index.iter().filter(|(eid, _, signature)| signature.as_str() == "IDLE"
            && interner.resolve(*eid).is_some_and(|eid| eid.eq_ignore_ascii_case(&name))).collect::<Vec<_>>();
        if matches.is_empty() {
            unknown.push(name);
            continue;
        }
        let [(_, source, signature)] = matches.as_slice() else { continue };
        if !admitted(*source, *signature) { continue; }
        let Some(target) = state.source_to_target.get(source) else { continue };
        let source_text = form_key_to_legacy_str(*source, interner).ok_or_else(|| FnvScriptingError::Setup("PlayIdle source identity is unavailable".into()))?;
        let target_text = form_key_to_legacy_str(*target, interner).ok_or_else(|| FnvScriptingError::Setup("PlayIdle target identity is unavailable".into()))?;
        symbols.insert(name, Value::String(source_text.clone()));
        targets.push((source_text, Value::String(target_text)));
    }
    payload["__mapped_form_keys"].as_object_mut().unwrap().extend(targets);
    payload.as_object_mut().unwrap().insert("__source_idle_symbols".into(), Value::Object(symbols));
    add_unknown_names(payload, unknown);
    Ok(())
}

/// `__source_form_symbols` (marked [`script_synthesizer::TEXT_NAMED_KEY`]) for globals JIP `SetGlobalValue` names by EditorID text; no SCRO lists them.
fn attach_source_global_symbols(
    record: &Record,
    payload: &mut Value,
    index: &[(conv_legacy_model::sym::Sym, FormKey, SigCode)],
    state: &conv_legacy_model::formkey_mapper::MapperState,
    interner: &StringInterner,
) -> Result<(), FnvScriptingError> {
    // A script whose text does not parse is refused by the synthesizer; it binds nothing here.
    let Ok(names) = source_text_symbols(record, interner, script_synthesizer::source_global_name_symbols) else { return Ok(()) };
    for name in names {
        let matches = index.iter().filter(|(eid, _, signature)| signature.as_str() == "GLOB"
            && interner.resolve(*eid).is_some_and(|eid| eid.eq_ignore_ascii_case(&name))).collect::<Vec<_>>();
        let [(_, source, _)] = matches.as_slice() else { continue };
        let Some(target) = state.source_to_target.get(source) else { continue };
        let source_text = form_key_to_legacy_str(*source, interner).ok_or_else(|| FnvScriptingError::Setup("SetGlobalValue source identity is unavailable".into()))?;
        let target_text = form_key_to_legacy_str(*target, interner).ok_or_else(|| FnvScriptingError::Setup("SetGlobalValue target identity is unavailable".into()))?;
        payload["__source_form_symbols"].as_object_mut().unwrap().entry(name).or_insert_with(|| serde_json::json!({
            "form_key": source_text, "signature": "GLOB", script_synthesizer::TEXT_NAMED_KEY: true,
        }));
        payload["__mapped_form_keys"].as_object_mut().unwrap().insert(source_text, Value::String(target_text));
    }
    Ok(())
}

/// `__source_unknown_names`: text arguments that name no record of the source plugin; lowering comments those calls.
fn add_unknown_names(payload: &mut Value, names: Vec<String>) {
    if names.is_empty() { return; }
    let entry = payload.as_object_mut().unwrap().entry("__source_unknown_names").or_insert_with(|| Value::Object(Map::new()));
    entry.as_object_mut().unwrap().extend(names.into_iter().map(|name| (name, Value::Bool(true))));
}

/// A dependency the merge dropped because a converted master already holds it: names and signature come from the master record the
/// mapper seed points at. A user mod's base-game dependencies are in no source plugin of its run, so the seed points at the converted base or Fallout4.esm.
fn retargeted_symbol(run: &LegacyRun<'_>, state: &conv_legacy_model::formkey_mapper::MapperState, source: FormKey) -> Option<(Vec<String>, String)> {
    let target = *state.source_to_target.get(&source)?;
    let plugin = run.interner.resolve(target.plugin)?;
    if !run.config.user_mod && !run.config.converted_masters.iter().any(|master| master.eq_ignore_ascii_case(plugin)) {
        return None;
    }
    let record = run.read_target_record_if_available(target).ok()??;
    let editor_id = run.interner.resolve(record.eid?)?.to_string();
    // A script spells the FO3 EditorID, which the table lists when the FNV record is named otherwise.
    let aliases = conv_rules_legacy::fo3_retarget::table().retarget.iter()
        .filter(|row| row.fnv_editor_id().eq_ignore_ascii_case(&editor_id))
        .map(|row| row.editor_id.clone());
    Some((std::iter::once(editor_id.clone()).chain(aliases).collect(), record.sig.as_str().to_string()))
}

/// `retargeted` names a dependency absent from `index` (dropped by the merge): its symbol names and signature.
fn attach_scpt_source_form_symbols(
    record: &Record,
    payload: &mut Value,
    index: &[(conv_legacy_model::sym::Sym, FormKey, SigCode)],
    interner: &StringInterner,
    retargeted: &dyn Fn(FormKey) -> Option<(Vec<String>, String)>,
) -> Result<(), FnvScriptingError> {
    let mut dependencies = Vec::new();
    for field in record.fields.iter().filter(|field| field.sig.as_str() == "SCRO") {
        collect_field_value_form_keys(&field.value, &mut dependencies);
    }
    let mut symbols = serde_json::Map::new();
    // The index holds every source EditorID and most INFOs have no SCRO: an empty set skips the scan.
    let dependencies: std::collections::HashSet<FormKey> = dependencies.into_iter().collect();
    let index = if dependencies.is_empty() { &[][..] } else { index };
    let mut indexed = std::collections::HashSet::new();
    for (eid, source, signature) in index.iter().filter(|(_, source, _)| dependencies.contains(source)) {
        indexed.insert(*source);
        let name = interner.resolve(*eid).ok_or_else(|| FnvScriptingError::Setup("SCPT dependency EditorID is unavailable".into()))?.to_ascii_lowercase();
        let source_text = form_key_to_legacy_str(*source, interner).ok_or_else(|| FnvScriptingError::Setup("SCPT dependency source identity is unavailable".into()))?;
        let value = serde_json::json!({"form_key": source_text, "signature": signature.as_str()});
        if let Some(previous) = symbols.insert(name.clone(), value.clone()) && previous != value {
            return Err(FnvScriptingError::Setup(format!("SCPT dependency EditorID {name} has conflicting source identities")));
        }
    }
    for source in dependencies.iter().filter(|source| !indexed.contains(source)) {
        let Some((names, signature)) = retargeted(*source) else { continue };
        let source_text = form_key_to_legacy_str(*source, interner).ok_or_else(|| FnvScriptingError::Setup("SCPT dependency source identity is unavailable".into()))?;
        for name in names {
            symbols.entry(name.to_ascii_lowercase()).or_insert_with(|| serde_json::json!({"form_key": source_text, "signature": signature}));
        }
    }
    payload.as_object_mut().ok_or_else(|| FnvScriptingError::Setup("SCPT payload is not an object".into()))?
        .insert("__source_form_symbols".into(), Value::Object(symbols));
    Ok(())
}

fn attach_scpt_mapped_form_keys_with_state(
    record: &Record,
    payload: &mut Value,
    state: &conv_legacy_model::formkey_mapper::MapperState,
    interner: &StringInterner,
) -> Result<(), FnvScriptingError> {
    let source_form_key = form_key_to_legacy_str(record.form_key, interner).ok_or_else(|| {
        FnvScriptingError::Setup(format!(
            "SCPT {:06X} source identity is unresolved",
            record.form_key.local
        ))
    })?;
    let editor_id = record
        .eid
        .and_then(|eid| interner.resolve(eid))
        .unwrap_or("");
    let mut dependencies = Vec::new();
    for field in &record.fields {
        if field.sig.as_str() != "SCRO" {
            continue;
        }
        let before = dependencies.len();
        collect_field_value_form_keys(&field.value, &mut dependencies);
        if dependencies.len() == before {
            return Err(FnvScriptingError::Setup(format!(
                "SCPT {:06X} has an undecodable SCRO dependency",
                record.form_key.local
            )));
        }
    }
    let mut mapped = serde_json::Map::new();
    let mut unmapped = Vec::new();
    for source in dependencies {
        let source_text = form_key_to_legacy_str(source, interner).ok_or_else(|| {
            FnvScriptingError::Setup(format!(
                "SCPT {:06X} dependency source identity is unresolved",
                record.form_key.local
            ))
        })?;
        if crate::fnv_legacy_scripting::script_synthesizer::is_exact_compat_consumed_scro(
            editor_id,
            &source_form_key,
            &source_text,
        ) {
            continue;
        }
        // A dependency the map dropped (a skipped record type) has no target. The script synthesizer refuses any
        // script whose code binds it, with a skipped-record receipt, so this one script fails, not the whole pass.
        let Some(target) = state.source_to_target.get(&source).copied() else {
            unmapped.push(Value::String(source_text));
            continue;
        };
        let target_text = form_key_to_legacy_str(target, interner).ok_or_else(|| {
            FnvScriptingError::Setup(format!(
                "SCPT {:06X} dependency target identity is unresolved",
                record.form_key.local
            ))
        })?;
        mapped.insert(source_text, Value::String(target_text));
    }
    let payload = payload
        .as_object_mut()
        .ok_or_else(|| FnvScriptingError::Setup("SCPT payload is not an object".to_string()))?;
    payload.insert("__mapped_form_keys".to_string(), Value::Object(mapped));
    if !unmapped.is_empty() {
        payload.insert("__unmapped_form_keys".to_string(), Value::Array(unmapped));
    }
    Ok(())
}

fn collect_field_value_form_keys(value: &FieldValue, out: &mut Vec<FormKey>) {
    match value {
        FieldValue::FormKey(form_key) => out.push(*form_key),
        FieldValue::List(values) => {
            for value in values {
                collect_field_value_form_keys(value, out);
            }
        }
        FieldValue::Struct(fields) => {
            for (_, value) in fields {
                collect_field_value_form_keys(value, out);
            }
        }
        _ => {}
    }
}

/// Each source INFO's topic. Topic child group labels carry the plugin's own FormIDs, so a master's topic resolves through
/// the master index, not the INFO's plugin.
pub(crate) fn source_info_parents(
    source_handle_id: u64,
    options: &conv_legacy_model::formkey_mapper::MapperOptions,
    interner: &conv_legacy_model::sym::StringInterner,
) -> Result<std::collections::HashMap<FormKey, FormKey>, String> {
    let raw = crate::target_write::build_source_info_to_dialogue_index(source_handle_id)
        .map_err(|error| format!("INFO parent index: {error}"))?;
    Ok(raw.into_iter().filter_map(|(info, parent)| Some((
        options.source_form_key_for_raw_formid(info, interner)?,
        options.source_form_key_for_raw_formid(parent, interner)?,
    ))).collect())
}

fn record_topology(
    run: &LegacyRun<'_>,
    record: &Record,
    source_fk: FormKey,
    info_parents: &std::collections::HashMap<FormKey, FormKey>,
) -> Result<LegacyRecordTopology, FnvScriptingError> {
    let source_parent = match record.sig.as_str() {
        "DIAL" if run.source == crate::game::Game::Oblivion => match crate::run::oblivion_scripting::dial_owner(run, record)? {
            Some(owner) => Some(owner),
            None => return Ok(LegacyRecordTopology::TopLevel),
        },
        // Some FNV topics have no QSTI; the owner then comes from the INFOs' QSTI in `split_topics_by_info_quest`.
        "DIAL" => match record_form_key_field(record, "QSTI") {
            Some(owner) => Some(owner),
            None => return Ok(LegacyRecordTopology::TopLevel),
        },
        "SCEN" => record_form_key_field(record, "PNAM"),
        "INFO" => info_parents.get(&source_fk).copied(),
        _ => return Ok(LegacyRecordTopology::TopLevel),
    }
    .ok_or_else(|| {
        FnvScriptingError::Setup(format!(
            "deferred {} {:06X} has no source parent topology",
            record.sig.as_str(),
            source_fk.local
        ))
    })?;
    let target_parent = run
        .mapper_state
        .as_ref()
        .and_then(|state| state.source_to_target.get(&source_parent))
        .copied()
        .ok_or_else(|| {
            FnvScriptingError::Setup(format!(
                "deferred {} {:06X} parent {:06X} has no target identity",
                record.sig.as_str(),
                source_fk.local,
                source_parent.local
            ))
        })?;
    if record.sig.as_str() == "INFO" {
        Ok(LegacyRecordTopology::TopicChild {
            source_parent,
            target_parent,
        })
    } else {
        Ok(LegacyRecordTopology::QuestChild {
            source_parent,
            target_parent,
        })
    }
}

fn record_form_key_field(record: &Record, signature: &str) -> Option<FormKey> {
    record.fields.iter().rev().find_map(|field| {
        (field.sig.as_str() == signature)
            .then_some(&field.value)
            .and_then(field_value_form_key)
    })
}

fn field_value_form_key(value: &FieldValue) -> Option<FormKey> {
    match value {
        FieldValue::FormKey(form_key) => Some(*form_key),
        FieldValue::List(values) => values.iter().find_map(field_value_form_key),
        FieldValue::Struct(fields) => fields
            .iter()
            .find_map(|(_, value)| field_value_form_key(value)),
        _ => None,
    }
}

pub(crate) fn fnv_read_error(err: RecordReadError) -> FnvScriptingError {
    FnvScriptingError::Setup(format!("native deferred FNV read: {err}"))
}

fn form_key_to_legacy_key(source_key: &str) -> String {
    let Some((plugin, local)) = source_key.rsplit_once(':') else {
        return source_key.to_string();
    };
    format!("{}:{}", local.trim(), plugin.trim())
}

pub(crate) fn record_to_legacy_payload(
    record: &Record,
    source_form_key: &str,
    interner: &StringInterner,
) -> Value {
    let mut map = Map::new();
    if let Some(eid) = record.eid.and_then(|sym| interner.resolve(sym)) {
        map.insert("eid".to_string(), Value::String(eid.to_string()));
    }
    map.insert(
        "signature".to_string(),
        Value::String(record.sig.as_str().to_string()),
    );
    map.insert(
        "form_id".to_string(),
        Value::String(source_form_key.to_string()),
    );
    if record.sig.as_str() == "DIAL" {
        map.insert(
            "__source_form_key".to_string(),
            Value::String(source_form_key.to_string()),
        );
    }
    let fields = record
        .fields
        .iter()
        .map(|entry| {
            let mut field = Map::new();
            field.insert(
                entry.sig.as_str().to_string(),
                field_value_to_json(&entry.value, interner),
            );
            Value::Object(field)
        })
        .collect::<Vec<_>>();
    map.insert("fields".to_string(), Value::Array(fields));
    Value::Object(map)
}

fn field_value_to_json(value: &FieldValue, interner: &StringInterner) -> Value {
    match value {
        FieldValue::None => Value::Null,
        FieldValue::Bool(v) => Value::Bool(*v),
        FieldValue::Int(v) => Value::Number((*v).into()),
        FieldValue::Uint(v) => serde_json::Number::from(*v).into(),
        FieldValue::Float(v) => serde_json::Number::from_f64(*v as f64)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        FieldValue::String(sym) => interner
            .resolve(*sym)
            .map(|s| Value::String(s.to_string()))
            .unwrap_or(Value::Null),
        FieldValue::Bytes(bytes) => {
            let mut raw = Map::new();
            raw.insert(
                "encoding".to_string(),
                Value::String("raw-bytes-hex".to_string()),
            );
            raw.insert("hex".to_string(), Value::String(hex::encode_upper(bytes)));
            Value::Object(raw)
        }
        FieldValue::FormKey(fk) => {
            let plugin = interner.resolve(fk.plugin).unwrap_or("");
            Value::String(format!("{:06X}:{}", fk.local, plugin))
        }
        FieldValue::List(items) => Value::Array(
            items
                .iter()
                .map(|item| field_value_to_json(item, interner))
                .collect(),
        ),
        FieldValue::Struct(fields) => {
            let mut map = Map::new();
            for (key, value) in fields {
                if let Some(name) = interner.resolve(*key) {
                    map.insert(name.to_string(), field_value_to_json(value, interner));
                }
            }
            Value::Object(map)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn source_scro_symbols_match_identity_instead_of_index_order() {
        use conv_legacy_model::ids::SubrecordSig;
        use conv_legacy_model::record::FieldEntry;
        let interner = StringInterner::new();
        let spell = FormKey { local: 0x100, plugin: interner.intern("FalloutNV.esm") };
        let explosion = FormKey { local: 0x200, plugin: spell.plugin };
        let mut record = Record::new(SigCode::from_str("SCPT").unwrap(), FormKey { local: 0x300, plugin: spell.plugin });
        for key in [spell, explosion] {
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"SCRO"), value: FieldValue::FormKey(key) });
        }
        let mut index = vec![
            (interner.intern("SourceExplosion"), explosion, SigCode::from_str("EXPL").unwrap()),
            (interner.intern("SourceSpell"), spell, SigCode::from_str("SPEL").unwrap()),
        ];
        let mut payload = serde_json::json!({});
        attach_scpt_source_form_symbols(&record, &mut payload, &index, &interner, &|_| None).unwrap();
        assert_eq!(payload["__source_form_symbols"]["sourcespell"], serde_json::json!({"form_key":"000100:FalloutNV.esm", "signature":"SPEL"}));
        assert_eq!(payload["__source_form_symbols"]["sourceexplosion"]["form_key"], "000200:FalloutNV.esm");
        index.push((interner.intern("SOURCESPELL"), explosion, SigCode::from_str("EXPL").unwrap()));
        assert!(attach_scpt_source_form_symbols(&record, &mut payload, &index, &interner, &|_| None).unwrap_err().to_string().contains("conflicting source identities"));
    }

    #[test]
    fn a_member_of_a_base_script_the_user_mod_edits_reaches_the_mods_class() {
        use crate::game::Game;
        use crate::run::{create_run, OwnedPluginHandle, RunConfig, RunError, RunParams};
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let schr = [&[0u8; 12][..], &1u32.to_le_bytes(), &0u16.to_le_bytes(), &0u16.to_le_bytes()].concat();
        let (script, npc) = (0x13512Cu32, 0x13512Du32);
        let scpt = |variables: &[&str]| {
            let mut fields = vec![(*b"EDID", z("NVCCLucullusSCRIPT")), (*b"SCHR", schr.clone()),
                (*b"SCTX", format!("scn NVCCLucullusSCRIPT\n{}", variables.iter().map(|name| format!("short {name}\n")).collect::<String>()).into_bytes())];
            fields.extend(variables.iter().map(|name| (*b"SCVR", z(name))));
            record(*b"SCPT", script, fields)
        };
        let base = Plugin::from_records("FalloutNV.esm", &[], &[
            scpt(&["iGate"]),
            record(*b"NPC_", npc, vec![(*b"EDID", z("NVCCLucullus")), (*b"SCRI", script.to_le_bytes().to_vec())]),
        ]).unwrap();
        let base_path = temp.path().join("FalloutNV.esm");
        std::fs::write(&base_path, base.bytes()).unwrap();
        let name = b"FNV_S_13512C";
        let vmad = [&6u16.to_le_bytes()[..], &2u16.to_le_bytes(), &1u16.to_le_bytes(), &(name.len() as u16).to_le_bytes(), name, &[0], &0u16.to_le_bytes()].concat();
        let converted = Plugin::from_records("FNV.esm", &[], &[record(*b"NPC_", npc, vec![(*b"EDID", z("NVCCLucullus")), (*b"VMAD", vmad)])]).unwrap();
        let converted_path = temp.path().join("FNV.esm");
        std::fs::write(&converted_path, converted.bytes()).unwrap();
        let user_mod = Plugin::from_records("Mod.esp", &["FalloutNV.esm"], &[
            scpt(&["iCampWillowEscort", "iGate"]),
            record(*b"ACHR", 0x0100_0800, vec![(*b"EDID", z("VCCLucullusREF")), (*b"NAME", npc.to_le_bytes().to_vec())]),
        ]).unwrap();
        let mod_path = temp.path().join("Mod.esp");
        std::fs::write(&mod_path, user_mod.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&mod_path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("Mod.esp", "fo4");
        let converted = OwnedPluginHandle::load(&converted_path, "fo4", None).unwrap();
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(), master_handle_ids: vec![converted.id()],
            config: RunConfig { output_plugin_name: "Mod.esp".into(), user_mod: true, converted_masters: vec!["FNV.esm".into()], user_mod_base_masters: vec![base_path], ..Default::default() } }).unwrap();
        owned.with(|run| {
            let mut state = MapperState::new([], MapperOptions { output_plugin_name: "Mod.esp".into(), source_plugin_name: "Mod.esp".into(),
                source_master_names: vec!["FalloutNV.esm".into()], ..MapperOptions::default() });
            state.source_to_target.insert(FormKey { local: npc, plugin: run.interner.intern("FalloutNV.esm") }, FormKey { local: npc, plugin: run.interner.intern("FNV.esm") });
            run.mapper_state = Some(state);
            let mut payload = serde_json::json!({"__source_form_symbols": {"vcclucullus": {"form_key": "000800:Mod.esp", "signature": "ACHR"}}});
            enrich_base_quest_symbols(&run.legacy_run(), &mut payload, &mut QuestScripts::default());
            let symbol = &payload["__source_form_symbols"]["vcclucullus"];
            assert!(symbol.get(script_synthesizer::QUEST_SCRIPT_CLASS_KEY).is_none(), "{payload}");
            assert_eq!(symbol[script_synthesizer::QUEST_SCRIPT_MEMBERS_KEY], serde_json::json!(["iCampWillowEscort", "iGate"]), "{payload}");
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn a_user_mod_reference_of_a_base_object_reaches_the_base_objects_class() {
        use crate::game::Game;
        use crate::run::{create_run, OwnedPluginHandle, RunConfig, RunError, RunParams};
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let schr = [&[0u8; 12][..], &1u32.to_le_bytes(), &0u16.to_le_bytes(), &0u16.to_le_bytes()].concat();
        let (script, klaxon) = (0x0685E7u32, 0x0685E8u32);
        let base = Plugin::from_records("FalloutNV.esm", &[], &[
            record(*b"SCPT", script, vec![(*b"EDID", z("KlaxonLightScript")), (*b"SCHR", schr),
                (*b"SCTX", b"scn KlaxonLightScript\nshort state".to_vec()), (*b"SCVR", z("state"))]),
            record(*b"ACTI", klaxon, vec![(*b"EDID", z("KlaxonLight01")), (*b"SCRI", script.to_le_bytes().to_vec())]),
        ]).unwrap();
        let base_path = temp.path().join("FalloutNV.esm");
        std::fs::write(&base_path, base.bytes()).unwrap();
        let vmad = |class: &str| [&6u16.to_le_bytes()[..], &2u16.to_le_bytes(), &1u16.to_le_bytes(), &(class.len() as u16).to_le_bytes(), class.as_bytes(), &[0], &0u16.to_le_bytes()].concat();
        let converted = Plugin::from_records("FNV.esm", &[], &[record(*b"ACTI", klaxon, vec![(*b"EDID", z("KlaxonLight01")), (*b"VMAD", vmad("FNV_S_0685E7"))])]).unwrap();
        let converted_path = temp.path().join("FNV.esm");
        std::fs::write(&converted_path, converted.bytes()).unwrap();
        let (klaxon_ref, father, father_ref) = (0x0100_0800u32, 0x0100_0801u32, 0x0100_0802u32);
        let user_mod = Plugin::from_records("Mod.esp", &["FalloutNV.esm"], &[
            record(*b"REFR", klaxon_ref, vec![(*b"EDID", z("TFTripTunnelKlaxonREF01")), (*b"NAME", klaxon.to_le_bytes().to_vec())]),
            record(*b"NPC_", father, vec![(*b"EDID", z("TFCBPTheFatherCompanion"))]),
            record(*b"ACHR", father_ref, vec![(*b"EDID", z("FatherREF")), (*b"NAME", father.to_le_bytes().to_vec())]),
        ]).unwrap();
        let mod_path = temp.path().join("Mod.esp");
        std::fs::write(&mod_path, user_mod.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&mod_path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("Mod.esp", "fo4");
        let converted = OwnedPluginHandle::load(&converted_path, "fo4", None).unwrap();
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(), master_handle_ids: vec![converted.id()],
            config: RunConfig { output_plugin_name: "Mod.esp".into(), user_mod: true, converted_masters: vec!["FNV.esm".into()], user_mod_base_masters: vec![base_path], ..Default::default() } }).unwrap();
        owned.with(|run| {
            let mut state = MapperState::new([], MapperOptions { output_plugin_name: "Mod.esp".into(), source_plugin_name: "Mod.esp".into(),
                source_master_names: vec!["FalloutNV.esm".into()], ..MapperOptions::default() });
            state.source_to_target.insert(FormKey { local: klaxon, plugin: run.interner.intern("FalloutNV.esm") }, FormKey { local: klaxon, plugin: run.interner.intern("FNV.esm") });
            run.mapper_state = Some(state);
            let mut payload = serde_json::json!({"__source_form_symbols": {
                "tftriptunnelklaxonref01": {"form_key": "000800:Mod.esp", "signature": "REFR"},
                "fatherref": {"form_key": "000802:Mod.esp", "signature": "ACHR"}}});
            enrich_base_quest_symbols(&run.legacy_run(), &mut payload, &mut QuestScripts::default());
            let klaxon = &payload["__source_form_symbols"]["tftriptunnelklaxonref01"];
            assert_eq!(klaxon[script_synthesizer::QUEST_SCRIPT_CLASS_KEY], "FNV_S_0685E7", "{payload}");
            assert_eq!(klaxon[script_synthesizer::QUEST_SCRIPT_FORM_KEY], "0685E7:FalloutNV.esm");
            assert_eq!(klaxon[script_synthesizer::QUEST_SCRIPT_MEMBERS_KEY], serde_json::json!(["state"]));
            let father = &payload["__source_form_symbols"]["fatherref"];
            assert_eq!(father[script_synthesizer::QUEST_SCRIPT_MEMBERS_KEY], serde_json::json!([]), "{payload}");
            assert!(father.get(script_synthesizer::QUEST_SCRIPT_FORM_KEY).is_none());
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn set_global_value_text_binds_the_converted_global() {
        use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
        use conv_legacy_model::ids::SubrecordSig;
        use conv_legacy_model::record::FieldEntry;
        let interner = StringInterner::new();
        let plugin = interner.intern("Long15Reloaded.esm");
        let global = FormKey { local: 0x2BCA, plugin };
        let mut record = Record::new(SigCode::from_str("SCPT").unwrap(), FormKey { local: 0x17323, plugin });
        record.fields.push(FieldEntry { sig: SubrecordSig(*b"SCTX"), value: FieldValue::Bytes(b"scn T\nBegin OnActivate\nSetGlobalValue ALMetMorton 1\nSetGlobalValue NoSuchGlobal 1\nEnd\n".as_slice().into()) });
        let index = vec![(interner.intern("ALMetMorton"), global, SigCode::from_str("GLOB").unwrap())];
        let mut state = MapperState::new([], MapperOptions::default());
        let target = FormKey { local: 0x802BCA, plugin: interner.intern("Long15Reloaded_FO4.esm") };
        state.source_to_target.insert(global, target);
        let mut payload = serde_json::json!({"__source_form_symbols": {}, "__mapped_form_keys": {}});
        attach_source_global_symbols(&record, &mut payload, &index, &state, &interner).unwrap();
        assert_eq!(payload["__source_form_symbols"], serde_json::json!({"almetmorton": {"form_key": "002BCA:Long15Reloaded.esm", "signature": "GLOB", "text_named": true}}));
        assert_eq!(payload["__mapped_form_keys"]["002BCA:Long15Reloaded.esm"], "802BCA:Long15Reloaded_FO4.esm");

        let mut info = Record::new(SigCode::from_str("INFO").unwrap(), FormKey { local: 0xA549, plugin });
        for text in ["set n to 1", "SetGlobalValue ALMetMorton 1"] {
            info.fields.push(FieldEntry { sig: SubrecordSig(*b"SCTX"), value: FieldValue::Bytes(text.as_bytes().into()) });
        }
        let mut payload = serde_json::json!({"__source_form_symbols": {}, "__mapped_form_keys": {}});
        attach_source_global_symbols(&info, &mut payload, &index, &state, &interner).unwrap();
        assert_eq!(payload["__source_form_symbols"]["almetmorton"]["text_named"], true, "{payload}");
    }

    #[test]
    fn moved_form_references_and_typed_arguments_bind_to_the_converted_master() {
        use conv_legacy_model::ids::SubrecordSig;
        use conv_legacy_model::record::FieldEntry;
        let interner = StringInterner::new();
        let fo3 = interner.intern("Fallout3.esm");
        let parts = FormKey { local: 0x600100, plugin: fo3 };
        let flamer = FormKey { local: 0x600200, plugin: fo3 };
        let mut record = Record::new(SigCode::from_str("SCPT").unwrap(), FormKey { local: 0x300, plugin: fo3 });
        let mut fields = vec![serde_json::json!({"SCHR": {"type": 0}}), serde_json::json!({"SCTX":
            "scn MovedProbe\nBegin OnActivate\nPlayer.AddItem SpareParts 2\nPlayer.FireWeapon WeapFlamer\nEnd\n"})];
        for key in [parts, flamer] {
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"SCRO"), value: FieldValue::FormKey(key) });
            fields.push(serde_json::json!({"SCRO": form_key_to_legacy_str(key, &interner).unwrap()}));
        }
        let mut payload = serde_json::json!({"eid": "MovedProbe", "fields": fields,
            "__mapped_form_keys": {"600100:Fallout3.esm": "000900:FNV.esm", "600200:Fallout3.esm": "000901:FNV.esm"}});
        let seeded = |key: FormKey| match key.local {
            0x600100 => Some((vec!["SpareParts".to_string()], "MISC".to_string())),
            0x600200 => Some((vec!["WeapFlamer".to_string()], "WEAP".to_string())),
            _ => None,
        };
        let mut unseeded = payload.clone();
        attach_scpt_source_form_symbols(&record, &mut unseeded, &[], &interner, &|_| None).unwrap();
        assert_eq!(unseeded["__source_form_symbols"], serde_json::json!({}), "FNV-only runs seed nothing and bind nothing new");
        attach_scpt_source_form_symbols(&record, &mut payload, &[], &interner, &seeded).unwrap();
        assert_eq!(payload["__source_form_symbols"]["spareparts"], serde_json::json!({"form_key": "600100:Fallout3.esm", "signature": "MISC"}));
        let translated = script_synthesizer::translate_scpt_record_with_attachments(&payload, "B21", "000300:Fallout3.esm", &[]).unwrap();
        assert!(!translated.psc_text.contains("has no exact source reference metadata"), "{}", translated.psc_text);
        assert!(!translated.psc_text.contains("cannot be proven"), "{}", translated.psc_text);
        assert!(translated.psc_text.contains("SpareParts"), "{}", translated.psc_text);
    }

    #[test]
    fn quest_keys_match_the_linear_scan() {
        let interner = StringInterner::new();
        let (nv, fo3) = (interner.intern("FalloutNV.esm"), interner.intern("Fallout3.esm"));
        let (qust, npc) = (SigCode::from_str("QUST").unwrap(), SigCode::from_str("NPC_").unwrap());
        let index = vec![
            (interner.intern("A"), FormKey { local: 0x10, plugin: nv }, npc),
            (interner.intern("B"), FormKey { local: 0x10, plugin: nv }, qust),
            (interner.intern("C"), FormKey { local: 0xABC, plugin: fo3 }, qust),
            (interner.intern("D"), FormKey { local: 0x10, plugin: nv }, qust),
        ];
        let quests = member_owner_keys(&index, &interner, true);
        for source in ["000010:FalloutNV.esm", "000010:falloutnv.ESM", "000abc:Fallout3.esm", "000ABC:FALLOUT3.ESM", "000011:FalloutNV.esm", ""] {
            let linear = index.iter().find(|(_, key, signature)| {
                signature.as_str() == "QUST" && form_key_to_legacy_str(*key, &interner).is_some_and(|key| key.eq_ignore_ascii_case(source))
            });
            assert_eq!(quests.get(&source.to_ascii_lowercase()).copied(), linear.map(|(_, key, _)| *key), "{source}");
        }
    }

    /// The base topic is not overridden: its QNAM would move it, and every base greeting under it, to the mod's quest.
    #[test]
    fn a_user_mod_info_on_a_base_greeting_gets_a_mod_topic_and_leaves_the_base_topic_alone() {
        let interner = StringInterner::new();
        let (nv, base, frontier) = (interner.intern("FalloutNV.esm"), interner.intern("FNV.esm"), interner.intern("The Frontier.esm"));
        let source_greeting = FormKey { plugin: nv, local: 0xC8 };
        let base_greeting = FormKey { plugin: base, local: 0x90163A };
        let (quest, target_quest) = (FormKey { plugin: frontier, local: 0x956F1C }, FormKey { plugin: frontier, local: 0x956F1C });
        let info = FormKey { plugin: frontier, local: 0x956F04 };
        let mut state = Some(MapperState::new([], MapperOptions { output_plugin_name: "The Frontier.esm".into(), generated_object_id_floor: 0x990000, ..MapperOptions::default() }));
        state.as_mut().unwrap().source_to_target.insert(quest, target_quest);
        let greeting_key = form_key_to_legacy_str(source_greeting, &interner).unwrap();
        let info_key = form_key_to_legacy_str(info, &interner).unwrap();
        let identity = |signature: &str, source, target, topology| LegacyRecordIdentity {
            signature: signature.into(), source_form_key: source, target_form_key: target,
            source_form_key_text: form_key_to_legacy_str(source, &interner).unwrap(), target_form_key_text: form_key_to_legacy_str(target, &interner).unwrap(), topology,
        };
        let mut inputs = DeferredFnvInputs {
            dial_records: vec![(serde_json::json!({"eid": "GREETING", "fields": [{"EDID": "GREETING"}, {"QSTI": "11F935:FalloutNV.esm"}, {"QSTI": "956F1C:The Frontier.esm"}]}), greeting_key.clone())],
            identities: vec![
                identity("DIAL", source_greeting, base_greeting, LegacyRecordTopology::QuestChild { source_parent: quest, target_parent: target_quest }),
                identity("INFO", info, info, LegacyRecordTopology::TopicChild { source_parent: source_greeting, target_parent: base_greeting }),
            ],
            ..DeferredFnvInputs::default()
        };
        split_topics_by_info_quest(&mut state, &interner, &mut inputs, &[(info, quest)].into_iter().collect()).unwrap();

        assert!(inputs.dial_records.iter().all(|(_, key)| *key != greeting_key), "the base GREETING is not overridden");
        assert!(inputs.identities.iter().all(|identity| identity.target_form_key != base_greeting), "nor written under its identity");
        let [(topic, topic_key)] = inputs.dial_records.as_slice() else { panic!("one mod topic: {:?}", inputs.dial_records) };
        let fields = topic["fields"].as_array().unwrap();
        assert_eq!(fields.iter().filter_map(|field| field.get("QSTI")).collect::<Vec<_>>(), ["956F1C:The Frontier.esm"]);
        let topic_identity = inputs.identities.iter().find(|identity| identity.source_form_key_text == *topic_key).unwrap();
        assert_eq!(topic_identity.target_form_key.plugin, frontier, "the topic is the mod's own");
        assert!(matches!(topic_identity.topology, LegacyRecordTopology::QuestChild { target_parent, .. } if target_parent == target_quest));
        let info_identity = inputs.identities.iter().find(|identity| identity.source_form_key_text == info_key).unwrap();
        assert!(matches!(info_identity.topology, LegacyRecordTopology::TopicChild { target_parent, .. } if target_parent == topic_identity.target_form_key));
    }

    #[test]
    fn split_topic_copies_keep_their_ids_by_topic_and_quest() {
        use conv_core::converter_ids::{ConverterIds, Registry};
        let interner = StringInterner::new();
        let (nv, out) = (interner.intern("FalloutNV.esm"), interner.intern("FNV.esm"));
        let source = |local| FormKey { plugin: nv, local };
        let target = |key: FormKey| FormKey { plugin: out, local: key.local };
        let text = |key| form_key_to_legacy_str(key, &interner).unwrap();
        let identity = |signature: &str, source: FormKey, topology| LegacyRecordIdentity {
            signature: signature.into(), source_form_key: source, target_form_key: target(source),
            source_form_key_text: text(source), target_form_key_text: text(target(source)), topology,
        };
        let quests = [0x105BD0, 0x112577, 0x08D243].map(source);
        let run = |registry: Option<&str>, extra_first: bool, reversed: bool| {
            let mut state = MapperState::new([], MapperOptions { output_plugin_name: "FNV.esm".into(), ..Default::default() });
            if let Some(text) = registry {
                let registry = std::sync::Arc::new(Registry::parse(text).unwrap());
                state.next_object_id = registry.cursor_start("FNV.esm");
                state.converter_ids = ConverterIds::new(registry);
            }
            state.source_to_target.extend(quests.map(|quest| (quest, target(quest))));
            if extra_first {
                conv_legacy_model::formkey_mapper::FormKeyMapper::from_state(&mut state, &interner).allocate_generated();
            }
            let (mut inputs, mut info_quests) = (DeferredFnvInputs::default(), std::collections::HashMap::new());
            for (topic, editor_id, first_info) in [(0xC8, "GREETING", 0x900), (0xD0, "HELLO", 0x910)] {
                let topic = source(topic);
                inputs.dial_records.push((serde_json::json!({"eid": editor_id, "fields": [{"EDID": editor_id}]}), text(topic)));
                inputs.identities.push(identity("DIAL", topic, LegacyRecordTopology::QuestChild { source_parent: quests[0], target_parent: target(quests[0]) }));
                for (offset, quest) in (0..).zip(quests) {
                    let info = source(first_info + offset);
                    info_quests.insert(info, quest);
                    inputs.identities.push(identity("INFO", info, LegacyRecordTopology::TopicChild { source_parent: topic, target_parent: target(topic) }));
                }
            }
            if reversed {
                inputs.dial_records.reverse();
                inputs.identities.reverse();
            }
            let mut state = Some(state);
            split_topics_by_info_quest(&mut state, &interner, &mut inputs, &info_quests).unwrap();
            let ids: std::collections::BTreeMap<String, u32> = inputs.dial_records.iter().map(|(payload, key)| {
                let dial = inputs.identities.iter().find(|identity| identity.signature == "DIAL" && identity.source_form_key_text == *key).unwrap();
                (payload["eid"].as_str().unwrap().to_string(), dial.target_form_key.local)
            }).collect();
            (ids, state.unwrap().converter_ids.next_registry_text())
        };
        let (first, registry) = run(None, false, false);
        let names: Vec<&str> = first.keys().map(String::as_str).collect();
        assert_eq!(names, ["GREETING", "GREETING_08D243", "GREETING_112577", "HELLO", "HELLO_08D243", "HELLO_112577"]);
        assert_eq!((first["GREETING"], first["HELLO"]), (0xC8, 0xD0), "the owner's topic keeps the source id");
        assert_eq!(first.values().collect::<std::collections::BTreeSet<_>>().len(), 6, "one id per topic and quest");
        assert!(registry.contains("DIAL.quest_topic|falloutnv.esm:0000C8|falloutnv.esm:112577"), "{registry}");
        assert_eq!(run(None, false, false).0, first, "a second run");
        assert_eq!(run(Some(&registry), true, true).0, first, "an unrelated id first and another order, over the shipped registry");
    }

    use super::*;
    use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
    use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
    use conv_legacy_model::record::{FieldEntry, FieldValue, Record};

    /// The end script names a reference the master never had, so it never compiled; the begin script keeps its text.
    #[test]
    fn uncompiled_result_script_runs_nothing() {
        let interner = StringInterner::new();
        let mut record = Record::new(SigCode::from_str("INFO").unwrap(), FormKey { local: 0x15AD0D, plugin: interner.intern("FalloutNV.esm") });
        let header = |size: u64| FieldValue::Struct(vec![(interner.intern("RefCount"), FieldValue::Uint(1)), (interner.intern("CompiledSize"), FieldValue::Uint(size))]);
        let field = |sig: &str, value: FieldValue| FieldEntry { sig: SubrecordSig::from_str(sig).unwrap(), value };
        record.fields.extend([
            field("SCHR", header(12)),
            field("SCDA", FieldValue::Bytes(smallvec::SmallVec::from_slice(&[0x1D, 0, 0, 0]))),
            field("SCTX", FieldValue::String(interner.intern("set Done to 1"))),
            field("NEXT", FieldValue::None),
            field("SCHR", header(0)),
            field("SCTX", FieldValue::String(interner.intern("VES03WastelandAdventurerRef.PlayIdle LooseGestureShakeWarning"))),
        ]);
        let mut payload = record_to_legacy_payload(&record, "15AD0D:FalloutNV.esm", &interner);
        let mut found = Vec::new();
        mark_uncompiled_result_scripts(&record, &mut payload, "15AD0D:FalloutNV.esm", &interner, &mut found);
        assert_eq!(payload["fields"][2]["SCTX"], "set Done to 1");
        assert_eq!(payload["fields"][5]["SCTX"], script_synthesizer::UNCOMPILED_RESULT_SCRIPT);
        assert_eq!(found, [("INFO".to_string(), "15AD0D:FalloutNV.esm".to_string(), 1)]);
        let body = script_synthesizer::translate_fragment_body(script_synthesizer::UNCOMPILED_RESULT_SCRIPT, &payload, "B21", "15AD0D:FalloutNV.esm", script_synthesizer::PapyrusType::Actor);
        assert_eq!((body.body.as_str(), body.losses), ("; The GECK never compiled this result script, so the game runs none of it", 0));
    }

    #[test]
    fn uncompiled_scpt_is_marked_never_compiled() {
        let interner = StringInterner::new();
        let header = |size: u64| FieldValue::Struct(vec![(interner.intern("CompiledSize"), FieldValue::Uint(size))]);
        let field = |sig: &str, value: FieldValue| FieldEntry { sig: SubrecordSig::from_str(sig).unwrap(), value };
        for (size, marked) in [(0, true), (12, false)] {
            let mut record = Record::new(SigCode::from_str("SCPT").unwrap(), FormKey { local: 0x73BBCD, plugin: interner.intern("The Frontier.esm") });
            record.fields.extend([field("SCHR", header(size)), field("SCTX", FieldValue::String(interner.intern("scn T\nBegin OnTrigger player\nend")))]);
            let mut payload = record_to_legacy_payload(&record, "73BBCD:The Frontier.esm", &interner);
            let mut found = Vec::new();
            mark_uncompiled_result_scripts(&record, &mut payload, "73BBCD:The Frontier.esm", &interner, &mut found);
            assert_eq!(payload.get(script_synthesizer::NEVER_COMPILED_KEY).is_some(), marked, "{payload}");
            assert_eq!(found.len(), usize::from(marked));
            assert!(payload["fields"][1]["SCTX"].as_str().is_some_and(|text| text.starts_with("scn T")));
        }
    }

    #[test]
    fn scpt_payload_maps_scro_dependencies_or_fails_closed() {
        {
            let interner = StringInterner::new();
            let source_plugin = interner.intern("FalloutNV.esm");
            let target_plugin = interner.intern("Converted.esp");
            let script_form_key = FormKey {
                local: 0x13015B,
                plugin: source_plugin,
            };
            let source_dependency = FormKey {
                local: 0x130161,
                plugin: source_plugin,
            };
            let target_dependency = FormKey {
                local: 0x800123,
                plugin: target_plugin,
            };
            let mut record = Record::new(SigCode::from_str("SCPT").unwrap(), script_form_key);
            record.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("SCRO").unwrap(),
                value: FieldValue::FormKey(source_dependency),
            });
            let mut state = MapperState::new([], MapperOptions::default());
            state
                .source_to_target
                .insert(source_dependency, target_dependency);
            let mut payload = serde_json::json!({});

            attach_scpt_mapped_form_keys_with_state(&record, &mut payload, &state, &interner)
                .unwrap();

            assert_eq!(
                payload["__mapped_form_keys"]["130161:FalloutNV.esm"],
                "800123:Converted.esp"
            );
        }
        {
            let interner = StringInterner::new();
            let source_plugin = interner.intern("FalloutNV.esm");
            let mut record = Record::new(
                SigCode::from_str("SCPT").unwrap(),
                FormKey {
                    local: 0x13015B,
                    plugin: source_plugin,
                },
            );
            record.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("SCRO").unwrap(),
                value: FieldValue::FormKey(FormKey {
                    local: 0x130161,
                    plugin: source_plugin,
                }),
            });
            let state = MapperState::new([], MapperOptions::default());
            let mut payload = serde_json::json!({});

            attach_scpt_mapped_form_keys_with_state(&record, &mut payload, &state, &interner)
                .unwrap();

            assert_eq!(payload["__mapped_form_keys"], serde_json::json!({}));
            assert_eq!(
                payload["__unmapped_form_keys"],
                serde_json::json!(["130161:FalloutNV.esm"])
            );
        }
    }

    #[test]
    fn script_binding_an_unmapped_reputation_degrades_to_a_receipt() {
        let interner = StringInterner::new();
        let source_plugin = interner.intern("FalloutNV.esm");
        let mut record = Record::new(
            SigCode::from_str("SCPT").unwrap(),
            FormKey { local: 0x17B78B, plugin: source_plugin },
        );
        record.eid = Some(interner.intern("VFactionSquadMasterScript"));
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("SCRO").unwrap(),
            value: FieldValue::FormKey(FormKey { local: 0x0F43DD, plugin: source_plugin }),
        });
        let state = MapperState::new([], MapperOptions::default());
        let mut payload = serde_json::json!({
            "eid": "VFactionSquadMasterScript",
            "fields": [
                {"SCTX": "scn VFactionSquadMasterScript\nbegin GameMode\nAddReputation RepNVCaesarsLegion 1 1\nend\n"},
                {"SCRO": "0F43DD:FalloutNV.esm"}
            ],
            "__source_form_symbols": {"repnvcaesarslegion": {"form_key": "0F43DD:FalloutNV.esm", "signature": "REPU"}}
        });

        attach_scpt_mapped_form_keys_with_state(&record, &mut payload, &state, &interner).unwrap();
        let psc = crate::fnv_legacy_scripting::script_synthesizer::translate_scpt_record(
            &payload,
            "B21",
            "17B78B:FalloutNV.esm",
        )
        .unwrap()
        .psc_text;

        // Without the fame ActorValue mapping the REPU has no target: only that statement degrades to a receipt.
        assert!(psc.contains("; B21 unconverted:") && psc.contains("AddReputation"), "{psc}");
    }

    #[test]
    fn exact_player_scro_is_consumed_only_for_audited_script_identities() {
        let interner = StringInterner::new();
        let merged_plugin = interner.intern("FalloutNV.esm");
        let wrong_plugin = interner.intern("Fallout3.esm");
        let cases = [
            (
                0x123191,
                "TecMineHostage",
                merged_plugin,
                0x000014,
                merged_plugin,
                true,
            ),
            (
                0x134491,
                "NVTechatticupRenoldsDialogueScript",
                merged_plugin,
                0x000014,
                merged_plugin,
                true,
            ),
            (
                0x123192,
                "TecMineHostage",
                merged_plugin,
                0x000014,
                merged_plugin,
                false,
            ),
            (
                0x123191,
                "WrongHostageScript",
                merged_plugin,
                0x000014,
                merged_plugin,
                false,
            ),
            (
                0x123191,
                "TecMineHostage",
                merged_plugin,
                0x000014,
                wrong_plugin,
                false,
            ),
            (
                0x123191,
                "TecMineHostage",
                merged_plugin,
                0x000015,
                merged_plugin,
                false,
            ),
        ];

        for (
            script_local,
            editor_id,
            script_plugin,
            dependency_local,
            dependency_plugin,
            consumed,
        ) in cases
        {
            let mut record = Record::new(
                SigCode::from_str("SCPT").unwrap(),
                FormKey {
                    local: script_local,
                    plugin: script_plugin,
                },
            );
            record.eid = Some(interner.intern(editor_id));
            record.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("SCRO").unwrap(),
                value: FieldValue::FormKey(FormKey {
                    local: dependency_local,
                    plugin: dependency_plugin,
                }),
            });
            let state = MapperState::new([], MapperOptions::default());
            let mut payload = serde_json::json!({});

            let result =
                attach_scpt_mapped_form_keys_with_state(&record, &mut payload, &state, &interner);
            result.unwrap();
            assert_eq!(payload["__mapped_form_keys"], serde_json::json!({}));
            assert_eq!(payload.get("__unmapped_form_keys").is_none(), consumed);
        }
    }

}

pub(crate) fn source_playidle_names(record: &Record, interner: &StringInterner) -> Result<BTreeSet<String>, ConversionError> {
    if let Some(names) = compiled_string_arguments(record, &[0x1190], "PlayIdle")? {
        return Ok(names);
    }
    source_text_symbols(record, interner, script_synthesizer::source_idle_argument_symbols)
}

/// `symbols` of the parsed SCTX: an SCPT's script, or each result script of an INFO or QUST.
fn source_text_symbols(record: &Record, interner: &StringInterner, symbols: fn(&fnv_script_native::ast::Script) -> std::collections::HashSet<String>) -> Result<BTreeSet<String>, ConversionError> {
    let mut output = BTreeSet::new();
    let sources = record.fields.iter().filter(|field| field.sig.as_str() == "SCTX").filter_map(|field| match &field.value {
        FieldValue::String(value) => interner.resolve(*value).map(str::to_string),
        FieldValue::Bytes(bytes) => std::str::from_utf8(bytes).ok().map(|text| text.trim_end_matches('\0').to_string()),
        _ => None,
    });
    for source in sources {
        if record.sig.as_str() == "SCPT" {
            output.extend(symbols(&fnv_script_native::parser::parse_script(&source).map_err(ConversionError::external)?));
        } else if let Ok(script) = fnv_script_native::parser::parse_script(&format!("scn B21Fragment\nbegin OnInit\n{source}\nend\n")) {
            // Result scripts have no `scn` or block, so they parse wrapped; one that fails to parse gets its own receipt.
            output.extend(symbols(&script));
        }
    }
    Ok(output)
}

/// The lowercase string argument of every `opcodes` command in the compiled blocks, or `None` when it has none.
fn compiled_string_arguments(record: &Record, opcodes: &[u16], command: &str) -> Result<Option<BTreeSet<String>>, ConversionError> {
    let compiled = record.fields.iter().filter(|field| field.sig.as_str() == "SCDA").filter_map(|field| match &field.value {
        FieldValue::Bytes(bytes) => Some(bytes),
        _ => None,
    }).collect::<Vec<_>>();
    if compiled.is_empty() {
        return Ok(None);
    }
    let mut output = BTreeSet::new();
    for bytes in &compiled {
        let mut offset = 0;
        while offset + 4 <= bytes.len() {
            let opcode = u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap());
            if opcode == 0x1c {
                offset += 4;
                continue;
            }
            let length = u16::from_le_bytes(bytes[offset + 2..offset + 4].try_into().unwrap()) as usize;
            offset += 4;
            let end = offset.checked_add(length).filter(|end| *end <= bytes.len()).ok_or(ConversionError::InvalidData("source SCDA command is truncated".into()))?;
            if opcodes.contains(&opcode) {
                let args = &bytes[offset..end];
                if args.len() < 4 || u16::from_le_bytes(args[..2].try_into().unwrap()) != 1 {
                    return Err(ConversionError::Unsupported(format!("source {command} command argument layout is unsupported")));
                }
                let name_len = u16::from_le_bytes(args[2..4].try_into().unwrap()) as usize;
                if name_len + 4 != args.len() { return Err(ConversionError::InvalidData(format!("source {command} name length is invalid"))); }
                let name = std::str::from_utf8(&args[4..]).map_err(|_| ConversionError::InvalidData(format!("source {command} argument is not UTF-8")))?;
                output.insert(name.to_ascii_lowercase());
            }
            offset = end;
        }
        if offset != bytes.len() { return Err(ConversionError::InvalidData("source SCDA trailing command is truncated".into())); }
    }
    Ok(Some(output))
}

/// `__source_navmesh_symbols` for the navmeshes a script's DisableNavMesh / EnableNavMesh text names. The game reads that text as a
/// FormID whose top byte is a load-order index, which the merge turned into the DLC's slot. Release builds keep no navmesh EditorIDs.
fn attach_source_navmesh_symbols(
    record: &Record,
    payload: &mut Value,
    state: &conv_legacy_model::formkey_mapper::MapperState,
    interner: &StringInterner,
    source_navmeshes: impl FnOnce() -> Vec<FormKey>,
) -> Result<(), FnvScriptingError> {
    let Ok(Some(names)) = compiled_string_arguments(record, &[0x11BF, 0x11C0], "navmesh") else { return Ok(()) };
    if names.is_empty() { return Ok(()); }
    let navmeshes = source_navmeshes().into_iter().collect::<std::collections::HashSet<_>>();
    let mut symbols = serde_json::Map::new();
    let mut targets = Vec::new();
    let mut unknown = Vec::new();
    for name in names {
        // The lexer reads all-digit text as a number, which the synthesizer names `v<digits without leading zeros>`.
        let key = if name.bytes().all(|byte| byte.is_ascii_digit()) { name.trim_start_matches('0').to_string() } else { name.clone() };
        // FO3 / FNV DLC slots: load-order index n is 0x40_0000 + n * 0x10_0000 (source_pairs FO3_ / FNV_DLC_ID_SLOTS).
        let source = u32::from_str_radix(&name, 16).ok().filter(|_| name.len() <= 8).and_then(|value| match value >> 24 {
            0 => Some(value),
            index @ 1..=9 if value & 0xFF_FFFF < 0x10_0000 => Some(0x40_0000 + index * 0x10_0000 + (value & 0xFF_FFFF)),
            _ => None,
        }).map(|local| FormKey { local, plugin: record.form_key.plugin }).filter(|source| navmeshes.contains(source));
        let Some(source) = source else {
            unknown.push(key);
            continue;
        };
        // A navmesh the run did not convert stays unbound, so the call keeps its receipt.
        let Some(target) = state.source_to_target.get(&source) else { continue };
        let source_text = form_key_to_legacy_str(source, interner).ok_or_else(|| FnvScriptingError::Setup("navmesh source identity is unavailable".into()))?;
        let target_text = form_key_to_legacy_str(*target, interner).ok_or_else(|| FnvScriptingError::Setup("navmesh target identity is unavailable".into()))?;
        symbols.insert(key, Value::String(source_text.clone()));
        targets.push((source_text, Value::String(target_text)));
    }
    add_unknown_names(payload, unknown);
    if symbols.is_empty() { return Ok(()); }
    payload["__mapped_form_keys"].as_object_mut().unwrap().extend(targets);
    payload.as_object_mut().unwrap().insert("__source_navmesh_symbols".into(), Value::Object(symbols));
    Ok(())
}
