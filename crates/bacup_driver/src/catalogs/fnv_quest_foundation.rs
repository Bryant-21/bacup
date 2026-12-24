//! Inventory of the source semantics FNV quests need before they can be admitted to FO4.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;

use esp_authoring_core::plugin_runtime::{
    plugin_handle_close_native, plugin_handle_extract_dialogue_text_native, plugin_handle_get_referenced_form_keys_native,
    plugin_handle_get_referencing_form_keys_native, plugin_handle_load_native, plugin_handle_record_index_rows_native,
    plugin_handle_record_subrecords_native,
};
use serde_json::{Value, json};

use super::source::{CatalogError, Result, invalid};

pub const SCHEMA_VERSION: i64 = 1;
pub const INTEGRATION_STATE: &str = "inventory_only_not_wired_to_mvp";
const STORY_MANAGER_SIGNATURES: [&str; 3] = ["SMBN", "SMEN", "SMQN"];
const DIRECT_SCRIPT_SIGNATURES: [&str; 1] = ["SCPT"];
const DIALOGUE_SIGNATURES: [&str; 2] = ["DIAL", "INFO"];
const EVENT_PRODUCER_SIGNATURES: [&str; 8] = ["ACHR", "ACRE", "ACTI", "CONT", "DOOR", "PACK", "REFR", "TERM"];

#[derive(Clone, Debug, PartialEq)]
pub struct QuestRecord {
    pub form_key: String,
    pub editor_id: Option<String>,
    pub signature: String,
}

impl QuestRecord {
    fn to_json(&self) -> Value {
        json!({"form_key": self.form_key, "editor_id": self.editor_id, "signature": self.signature})
    }
}

pub trait QuestReader {
    fn plugin_name(&self) -> &str;
    fn records(&self, signatures: Option<&[&str]>) -> Vec<QuestRecord>;
    fn references(&self, form_key: &str) -> Vec<String>;
    fn referencing(&self, form_key: &str) -> Vec<String>;
    fn quest_start_game_enabled(&self, form_key: &str) -> bool;
    fn dialogue_info_form_keys(&self, dialogue_form_key: &str) -> Vec<String>;
}

fn fold(text: &str) -> String {
    text.to_lowercase()
}

fn sorted_folded<I: IntoIterator<Item = String>>(values: I) -> Vec<String> {
    let mut values: Vec<String> = values.into_iter().collect();
    values.sort_by_key(|value| fold(value));
    values
}

pub struct NativeQuestReader {
    handle: u64,
    plugin_name: String,
    rows: Vec<(String, Option<String>, String, u32)>,
    index_by_key: HashMap<String, usize>,
    dialogue_infos: HashMap<String, Vec<String>>,
}

fn native<T>(result: std::result::Result<T, impl std::fmt::Display>) -> Result<T> {
    result.map_err(|error| CatalogError::Invalid(error.to_string()))
}

fn canonical_form_key(plugin_name: &str, raw_form_id: u32, by_raw_id: &HashMap<u32, String>) -> String {
    by_raw_id
        .get(&raw_form_id)
        .cloned()
        .unwrap_or_else(|| format!("{plugin_name}:{:06X}", raw_form_id & 0xFF_FFFF))
}

impl NativeQuestReader {
    pub fn load(path: &Path) -> Result<Self> {
        let handle = native(plugin_handle_load_native(&path.to_string_lossy(), Some("fnv"), None, None, true))?;
        let plugin_name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let mut reader = Self {
            handle,
            plugin_name,
            rows: Vec::new(),
            index_by_key: HashMap::new(),
            dialogue_infos: HashMap::new(),
        };
        // A dict keyed by case-folded form key: a later duplicate replaces the value, keeping the position.
        for (form_key, editor_id, signature, _object_id, raw_form_id) in
            native(plugin_handle_record_index_rows_native(handle, None, None))?
        {
            let row = (form_key.clone(), Some(editor_id).filter(|id| !id.is_empty()), signature.to_uppercase(), raw_form_id);
            match reader.index_by_key.get(&fold(&form_key)) {
                Some(index) => reader.rows[*index] = row,
                None => {
                    reader.index_by_key.insert(fold(&form_key), reader.rows.len());
                    reader.rows.push(row);
                }
            }
        }
        let by_raw_id: HashMap<u32, String> = reader.rows.iter().map(|row| (row.3, row.0.clone())).collect();
        let payload: Value = native(serde_json::from_str(&native(plugin_handle_extract_dialogue_text_native(handle, "json"))?))?;
        for topic in payload.as_array().into_iter().flatten() {
            let parse = |value: &Value| -> Result<u32> {
                let text = value.as_str().unwrap_or_default();
                u32::from_str_radix(text.trim_start_matches("0x"), 16)
                    .map_err(|_| CatalogError::Invalid(format!("bad form id {text}")))
            };
            let dialogue_key = canonical_form_key(&reader.plugin_name, parse(&topic["dial_form_id"])?, &by_raw_id);
            let mut info_keys = Vec::new();
            for info in topic.get("infos").and_then(Value::as_array).into_iter().flatten() {
                info_keys.push(canonical_form_key(&reader.plugin_name, parse(&info["form_id"])?, &by_raw_id));
            }
            reader.dialogue_infos.insert(fold(&dialogue_key), sorted_folded(info_keys));
        }
        Ok(reader)
    }
}

impl Drop for NativeQuestReader {
    fn drop(&mut self) {
        plugin_handle_close_native(self.handle);
    }
}

impl QuestReader for NativeQuestReader {
    fn plugin_name(&self) -> &str {
        &self.plugin_name
    }

    fn records(&self, signatures: Option<&[&str]>) -> Vec<QuestRecord> {
        self.rows
            .iter()
            .filter(|row| signatures.is_none_or(|wanted| wanted.iter().any(|signature| signature.eq_ignore_ascii_case(&row.2))))
            .map(|row| QuestRecord { form_key: row.0.clone(), editor_id: row.1.clone(), signature: row.2.clone() })
            .collect()
    }

    fn references(&self, form_key: &str) -> Vec<String> {
        plugin_handle_get_referenced_form_keys_native(self.handle, form_key).unwrap_or_default()
    }

    fn referencing(&self, form_key: &str) -> Vec<String> {
        plugin_handle_get_referencing_form_keys_native(self.handle, form_key).unwrap_or_default()
    }

    fn quest_start_game_enabled(&self, form_key: &str) -> bool {
        let Some(index) = self.index_by_key.get(&fold(form_key)) else { return false };
        let Ok(Some(subrecords)) = plugin_handle_record_subrecords_native(self.handle, self.rows[*index].3) else {
            return false;
        };
        subrecords
            .iter()
            .find(|(signature, data, _)| signature.eq_ignore_ascii_case("DATA") && !data.is_empty())
            .is_some_and(|(_, data, _)| data[0] & 1 != 0)
    }

    fn dialogue_info_form_keys(&self, dialogue_form_key: &str) -> Vec<String> {
        self.dialogue_infos.get(&fold(dialogue_form_key)).cloned().unwrap_or_default()
    }
}

type RecordIndex = HashMap<String, QuestRecord>;

fn records_for_signatures(readers: &[&dyn QuestReader], signatures: &[&str]) -> Vec<QuestRecord> {
    let mut order: Vec<String> = Vec::new();
    let mut records: HashMap<String, QuestRecord> = HashMap::new();
    for reader in readers {
        for record in reader.records(Some(signatures)) {
            let key = fold(&record.form_key);
            if records.insert(key.clone(), record).is_none() {
                order.push(key);
            }
        }
    }
    order.into_iter().map(|key| records.remove(&key).expect("recorded above")).collect()
}

fn resolve_records(form_keys: &[String], index: &RecordIndex) -> Vec<QuestRecord> {
    let mut records: BTreeMap<String, QuestRecord> = BTreeMap::new();
    for form_key in form_keys {
        if let Some(record) = index.get(&fold(form_key)) {
            records.insert(fold(&record.form_key), record.clone());
        }
    }
    let mut sorted: Vec<QuestRecord> = records.into_values().collect();
    sorted.sort_by_key(|record| fold(&record.form_key));
    sorted
}

fn merged(
    readers: &[&dyn QuestReader],
    form_key: &str,
    lookup: impl Fn(&dyn QuestReader, &str) -> Vec<String>,
) -> Vec<String> {
    let mut unique: HashMap<String, String> = HashMap::new();
    for reader in readers {
        for reference in lookup(*reader, form_key) {
            unique.insert(fold(&reference), reference);
        }
    }
    sorted_folded(unique.into_values())
}

fn all_references(readers: &[&dyn QuestReader], form_key: &str) -> Vec<String> {
    merged(readers, form_key, |reader, key| reader.references(key))
}

fn all_referencing(readers: &[&dyn QuestReader], form_key: &str) -> Vec<String> {
    merged(readers, form_key, |reader, key| reader.referencing(key))
}

fn has_signature(producers: &[QuestRecord], signatures: &[&str]) -> bool {
    producers.iter().any(|producer| signatures.contains(&producer.signature.as_str()))
}

fn startup_mechanisms(start_game_enabled: bool, producers: &[QuestRecord]) -> Vec<&'static str> {
    let mut mechanisms = Vec::new();
    if start_game_enabled {
        mechanisms.push("start_game_enabled");
    }
    if has_signature(producers, &DIRECT_SCRIPT_SIGNATURES) {
        mechanisms.push("legacy_script_callsite");
    }
    if has_signature(producers, &DIALOGUE_SIGNATURES) {
        mechanisms.push("dialogue_result_script");
    }
    if has_signature(producers, &EVENT_PRODUCER_SIGNATURES) {
        mechanisms.push("object_or_actor_event");
    }
    if mechanisms.is_empty() {
        mechanisms.push("unresolved");
    }
    mechanisms
}

fn target_startup_strategy(start_game_enabled: bool, producers: &[QuestRecord]) -> (&'static str, &'static str) {
    if start_game_enabled {
        ("preserve_quest_autostart", "not_required")
    } else if has_signature(producers, &DIRECT_SCRIPT_SIGNATURES) {
        ("translate_direct_papyrus_callsite", "not_required")
    } else if has_signature(producers, &DIALOGUE_SIGNATURES) {
        ("translate_dialogue_fragment", "not_required")
    } else if has_signature(producers, &EVENT_PRODUCER_SIGNATURES) {
        ("translate_event_producer", "candidate_blocked_pending_event_proof")
    } else {
        ("manual_startup_reconstruction_required", "blocked_no_source_event_proof")
    }
}

fn records_json(records: &[QuestRecord]) -> Value {
    Value::Array(records.iter().map(QuestRecord::to_json).collect())
}

fn plan_quest(quest: &QuestRecord, readers: &[&dyn QuestReader], index: &RecordIndex) -> Value {
    let start_game_enabled = readers.iter().any(|reader| reader.quest_start_game_enabled(&quest.form_key));
    let direct_dependencies = resolve_records(&all_references(readers, &quest.form_key), index);
    let inbound_producers = resolve_records(&all_referencing(readers, &quest.form_key), index);
    let topic_keys: Vec<String> = readers
        .iter()
        .flat_map(|reader| reader.referencing(&quest.form_key))
        .filter(|form_key| index.get(&fold(form_key)).is_some_and(|record| record.signature == "DIAL"))
        .collect();
    let topics = resolve_records(&topic_keys, index);
    let info_keys: Vec<String> = topics
        .iter()
        .flat_map(|topic| readers.iter().flat_map(|reader| reader.dialogue_info_form_keys(&topic.form_key)))
        .collect();
    let infos = resolve_records(&info_keys, index);
    let (target, story) = target_startup_strategy(start_game_enabled, &inbound_producers);
    json!({
        "quest": quest.to_json(),
        "start_game_enabled": start_game_enabled,
        "startup_mechanisms": startup_mechanisms(start_game_enabled, &inbound_producers),
        "target_startup_strategy": target,
        "story_manager_strategy": story,
        "direct_dependencies": records_json(&direct_dependencies),
        "inbound_producers": records_json(&inbound_producers),
        "dialogue_topics": records_json(&topics),
        "dialogue_infos": records_json(&infos),
    })
}

fn dependency_closure(
    roots: &[String],
    readers: &[&dyn QuestReader],
    index: &RecordIndex,
    max_records: usize,
) -> (Vec<QuestRecord>, Vec<String>, bool) {
    let mut pending: VecDeque<String> = sorted_folded(roots.iter().cloned()).into();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut unresolved: BTreeMap<String, String> = BTreeMap::new();
    let mut records: BTreeMap<String, QuestRecord> = BTreeMap::new();
    let mut truncated = false;
    while let Some(form_key) = pending.pop_front() {
        let normalized = fold(&form_key);
        if visited.contains(&normalized) {
            continue;
        }
        if visited.len() >= max_records {
            truncated = true;
            break;
        }
        visited.insert(normalized.clone());
        let Some(record) = index.get(&normalized) else {
            unresolved.insert(normalized, form_key);
            continue;
        };
        records.insert(normalized, record.clone());
        let mut neighbors: BTreeSet<String> = all_references(readers, &record.form_key).into_iter().collect();
        if record.signature == "QUST" {
            neighbors.extend(all_referencing(readers, &record.form_key));
        }
        if record.signature == "DIAL" {
            for reader in readers {
                neighbors.extend(reader.dialogue_info_form_keys(&record.form_key));
            }
        }
        pending.extend(sorted_folded(neighbors));
    }
    let mut closure: Vec<QuestRecord> = records.into_values().collect();
    closure.sort_by_key(|record| fold(&record.form_key));
    (closure, sorted_folded(unresolved.into_values()), truncated)
}

pub fn audit_fnv_quest_readers(readers: &[&dyn QuestReader], max_closure_records: usize) -> Result<Value> {
    if readers.is_empty() {
        return invalid("at least one FNV source plugin is required");
    }
    if max_closure_records < 1 {
        return invalid("max_closure_records must be positive");
    }
    let mut index = RecordIndex::new();
    for reader in readers {
        for record in reader.records(None) {
            index.insert(fold(&record.form_key), record);
        }
    }
    let mut quests = records_for_signatures(readers, &["QUST"]);
    quests.sort_by_key(|record| fold(&record.form_key));
    let mut story_counts: BTreeMap<&str, usize> = STORY_MANAGER_SIGNATURES.iter().map(|signature| (*signature, 0)).collect();
    for record in records_for_signatures(readers, &STORY_MANAGER_SIGNATURES) {
        if let Some(count) = story_counts.get_mut(record.signature.as_str()) {
            *count += 1;
        }
    }
    let plans: Vec<Value> = quests.iter().map(|quest| plan_quest(quest, readers, &index)).collect();
    let roots: Vec<String> = quests.iter().map(|quest| quest.form_key.clone()).collect();
    let (closure, unresolved, truncated) = dependency_closure(&roots, readers, &index, max_closure_records);
    let mut signature_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for record in &closure {
        *signature_counts.entry(record.signature.as_str()).or_default() += 1;
    }
    Ok(json!({
        "schema_version": SCHEMA_VERSION,
        "integration_state": INTEGRATION_STATE,
        "source_plugins": readers.iter().map(|reader| reader.plugin_name()).collect::<Vec<_>>(),
        "source_story_manager_counts": story_counts,
        "quests": plans,
        "dependency_closure": records_json(&closure),
        "dependency_signature_counts": signature_counts,
        "unresolved_form_keys": unresolved,
        "closure_truncated": truncated,
    }))
}

pub fn audit_fnv_quest_plugins(paths: &[&Path], max_closure_records: usize) -> Result<Value> {
    let readers = paths.iter().map(|path| NativeQuestReader::load(path)).collect::<Result<Vec<_>>>()?;
    let refs: Vec<&dyn QuestReader> = readers.iter().map(|reader| reader as &dyn QuestReader).collect();
    audit_fnv_quest_readers(&refs, max_closure_records)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    struct Fake {
        records: Vec<QuestRecord>,
        references: HashMap<String, Vec<String>>,
        referencing: HashMap<String, Vec<String>>,
        autostart: Vec<String>,
    }

    impl QuestReader for Fake {
        fn plugin_name(&self) -> &str {
            "Fake.esm"
        }
        fn records(&self, signatures: Option<&[&str]>) -> Vec<QuestRecord> {
            self.records.iter().filter(|r| signatures.is_none_or(|s| s.contains(&r.signature.as_str()))).cloned().collect()
        }
        fn references(&self, form_key: &str) -> Vec<String> {
            self.references.get(form_key).cloned().unwrap_or_default()
        }
        fn referencing(&self, form_key: &str) -> Vec<String> {
            self.referencing.get(form_key).cloned().unwrap_or_default()
        }
        fn quest_start_game_enabled(&self, form_key: &str) -> bool {
            self.autostart.iter().any(|key| key == form_key)
        }
        fn dialogue_info_form_keys(&self, _: &str) -> Vec<String> {
            Vec::new()
        }
    }

    fn record(key: &str, signature: &str) -> QuestRecord {
        QuestRecord { form_key: key.into(), editor_id: None, signature: signature.into() }
    }

    #[test]
    fn startup_strategy_follows_producers() {
        let fake = Fake {
            records: vec![record("A:000001", "QUST"), record("A:000002", "SCPT"), record("A:000003", "QUST")],
            references: HashMap::from([("A:000001".into(), vec!["A:000009".into()])]),
            referencing: HashMap::from([("A:000001".into(), vec!["A:000002".into()])]),
            autostart: vec!["A:000003".into()],
        };
        let report = audit_fnv_quest_readers(&[&fake], 100).unwrap();
        assert_eq!(report["quests"][0]["target_startup_strategy"], "translate_direct_papyrus_callsite");
        assert_eq!(report["quests"][1]["target_startup_strategy"], "preserve_quest_autostart");
        assert_eq!(report["unresolved_form_keys"], json!(["A:000009"]));
        assert_eq!(report["closure_truncated"], false);
    }

    #[test]
    fn matches_baseline_on_fnv_source() {
        let dir = parity::skip_unless_parity!();
        let plugin = PathBuf::from(std::env::var_os("FNV_ESM").unwrap_or_else(|| r"C:\Games\Fallout New Vegas\Data\FalloutNV.esm".into()));
        let golden_path = dir.join("b2").join("fnv_quest_foundation.json");
        if !source_vfs::is_file(&plugin) || !source_vfs::is_file(&golden_path) {
            eprintln!("skipped: FNV data or golden not available");
            return;
        }
        let golden: Value = serde_json::from_str(&source_vfs::read_to_string(golden_path).unwrap()).unwrap();
        let actual = audit_fnv_quest_plugins(&[plugin.as_path()], 100_000).unwrap();
        let diff = parity::json_diff(&golden, &actual);
        assert_eq!(diff.into_iter().take(20).collect::<Vec<_>>(), Vec::<String>::new());
    }
}
