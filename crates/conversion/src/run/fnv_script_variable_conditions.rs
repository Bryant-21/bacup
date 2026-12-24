//! FNV/FO3 `GetScriptVariable` and `GetQuestVariable` conditions, lowered through the Oblivion conversion's path: a row
//! whose script kept the variable as an auto property becomes FO4 `GetVMScriptVariable` / `GetVMQuestVariable`.
//! Pass A lowers some record types row by row before the scripts translate and writes each such row never-true; the post
//! pass here upgrades it. The source's n-th `CTDA` is the output's, so a record with another row count is left alone.
//! A null reference or quest reads the condition owner's own script; a package's or message's null quest reads 0.
//! Oblivion's packages take the same pass, with the other functions its dialogue lowering expresses.

use super::fnv_condition_state::{global_row, FnvConditionState};
use super::oblivion_scripting::{conditions, script_properties, ScriptProperties};
use super::*;
use crate::fnv_legacy_scripting::from_run::fnv_read_error;
use conv_legacy_model::record::FieldValue;
use conv_rules_legacy::translate::conditions::TES4_RUN_ON_TARGET;
use crate::fnv_legacy_scripting::fnv_conditions::{compare_condition, constant_row, prelower_row, Prelowered};
use serde_json::{json, Value};

const GET_SCRIPT_VARIABLE: u16 = 53;
const GET_QUEST_VARIABLE: u16 = 79;
const RUN_ON_SUBJECT: u32 = 0;

pub(super) const SIGNATURES: [&str; 4] = ["PACK", "MESG", "TERM", "CPTH"];

/// Per signature: records with script or quest variable rows, and those whose every such row reads the script.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScriptVariableConditionCounts {
    pub records: BTreeMap<String, (usize, usize)>,
    /// Why rows stayed never-true: "<signature>: <reason>" → rows.
    pub unlowered: BTreeMap<String, usize>,
    pub unreachable: Vec<UnreachableRecord>,
    /// Per signature: records unreachable only through by-design folds (constants, null forms).
    pub unreachable_by_design: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreachableRecord {
    pub signature: String,
    pub source: String,
    pub reasons: Vec<String>,
    /// A package no actor's `PKID` lists: the source never runs it either.
    pub listed_by_no_actor: bool,
}

const LOGGED_UNREACHABLE: usize = 25;

impl ScriptVariableConditionCounts {
    fn unreachable_in(&self, signature: &str) -> Vec<&UnreachableRecord> {
        self.unreachable.iter().filter(|record| record.signature == signature).collect()
    }

    pub fn unreachable_log_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for signature in SIGNATURES {
            let lost = self.unreachable_in(signature);
            let by_design = self.unreachable_by_design.get(signature).copied().unwrap_or(0);
            if lost.is_empty() && by_design == 0 {
                continue;
            }
            let unlisted = lost.iter().filter(|record| record.listed_by_no_actor).count();
            lines.push(format!("fnv_condition_unreachable: {signature} {} records can never run because a condition row did not lower ({unlisted} are listed by no actor); {by_design} more are unreachable only through by-design folds", lost.len()));
        }
        for record in self.unreachable.iter().take(LOGGED_UNREACHABLE) {
            lines.push(format!("fnv_condition_unreachable: {} {}: {}", record.signature, record.source, record.reasons.join("; ")));
        }
        if self.unreachable.len() > LOGGED_UNREACHABLE {
            lines.push(format!("fnv_condition_unreachable: {} more records are listed in conversion_report.md", self.unreachable.len() - LOGGED_UNREACHABLE));
        }
        lines
    }

    pub fn report_lines(&self) -> Vec<String> {
        if self.unlowered.is_empty() && self.unreachable.is_empty() && self.unreachable_by_design.is_empty() {
            return Vec::new();
        }
        let mut lines = vec!["## Condition lowering".to_string(), String::new(), "### Rows left never-true".into(), String::new(), "| Reason | Rows |".into(), "|---|---:|".into()];
        lines.extend(self.unlowered.iter().map(|(reason, rows)| format!("{reason} | {rows}")));
        lines.extend([String::new(), "### Unreachable records".into(), String::new(),
            "A record is unreachable when a condition group can never hold. `lost` rows did not lower; `by design` records only fold constants and null forms.".into(),
            String::new(), "| Signature | Lost to unlowered rows | Listed by no actor | By design |".into(), "|---|---:|---:|---:|".into()]);
        for signature in SIGNATURES {
            let lost = self.unreachable_in(signature);
            let by_design = self.unreachable_by_design.get(signature).copied().unwrap_or(0);
            if !lost.is_empty() || by_design > 0 {
                lines.push(format!("{signature} | {} | {} | {by_design}", lost.len(), lost.iter().filter(|record| record.listed_by_no_actor).count()));
            }
        }
        if !self.unreachable.is_empty() {
            lines.extend([String::new(), "| Record | Reasons |".into(), "|---|---|".into()]);
            lines.extend(self.unreachable.iter().map(|record| format!("{} {}{} | {}", record.signature, record.source,
                if record.listed_by_no_actor { " (listed by no actor)" } else { "" }, record.reasons.join("; "))));
        }
        lines
    }
}

pub(super) struct VariableScripts {
    objects: ScriptProperties,
    quests: ScriptProperties,
    /// A user mod's base-game masters, last loaded first: a condition on a base quest reads the base's quest script.
    base_masters: Vec<OwnedPluginHandle>,
    /// The converted base plugins: a base object's VMAD names the class the base conversion gave its script.
    converted_masters: Vec<OwnedPluginHandle>,
    /// Oblivion's engine-state globals and generated actor values (FormIDs as written).
    tes4_globals: HashMap<&'static str, u32>,
    tes4_actor_values: HashMap<u32, u32>,
}

impl VariableScripts {
    pub(super) fn new(scripts: &[(Value, String)], translated: &[conv_fnv_scripting::TranslatedScript]) -> Self {
        Self { objects: script_properties(scripts, translated, false), quests: script_properties(scripts, translated, true),
            base_masters: Vec::new(), converted_masters: Vec::new(), tes4_globals: HashMap::new(), tes4_actor_values: HashMap::new() }
    }

    pub(super) fn quest_script(&self, script: &str) -> Option<&(String, HashMap<u32, String>)> {
        self.quests.get(&script.to_ascii_uppercase())
    }
}

#[derive(Default)]
struct VariableOwner {
    subject: Option<(String, HashMap<u32, String>)>,
    quest: Option<u32>,
    /// Why `subject` is `None` when the owner is a package.
    subject_missing: &'static str,
}

fn source_rows(record: &conv_legacy_model::record::Record) -> Vec<Vec<u8>> {
    record.fields.iter().filter(|field| matches!(field.sig.as_str(), "CTDA" | "CTDT"))
        .map(|field| match &field.value { FieldValue::Bytes(bytes) => bytes.to_vec(), _ => Vec::new() })
        .collect()
}

/// A TES4 row (run-on-target is a flag bit) in the FNV layout, which has a run-on field.
fn widen_tes4_row(row: &mut Vec<u8>) {
    if row.len() < 20 { return; }
    let run_on = u32::from(row[0] & TES4_RUN_ON_TARGET != 0);
    row[0] &= !TES4_RUN_ON_TARGET;
    row.truncate(20);
    row.extend(run_on.to_le_bytes());
    row.resize(28, 0);
}

fn function(row: &[u8]) -> Option<u16> {
    (row.len() >= 20).then(|| u16::from_le_bytes([row[8], row[9]]))
}

const GET_GLOBAL_VALUE: u16 = 74;

/// Rows the output puts before the source's own `source_rows`: `talk_scenes` gives a force greet's package a latch (a
/// `GetGlobalValue` row) before this pass runs. `None` when the rows do not line up.
fn rows_before_source(signature: &str, subrecords: &[(String, Vec<u8>)], source_rows: usize) -> Option<usize> {
    let mut output = subrecords.iter().filter(|(signature, _)| signature == "CTDA");
    let first = output.next();
    match (usize::from(first.is_some()) + output.count()).checked_sub(source_rows)? {
        0 => Some(0),
        1 if signature == "PACK" && first.is_some_and(|(_, row)| function(row) == Some(GET_GLOBAL_VALUE)) => Some(1),
        _ => None,
    }
}

/// Rows this pass lowers: script and quest variables, and the values [`FnvConditionState`] keeps in globals.
fn reads_variable(oblivion: bool, row: &[u8]) -> bool {
    if oblivion {
        return function(row).is_some_and(conditions::needs_script_stage);
    }
    function(row).is_some_and(|function| matches!(function, GET_SCRIPT_VARIABLE | GET_QUEST_VARIABLE) || FnvConditionState::reads(function))
}

fn u32_at(row: &[u8], at: usize) -> u32 {
    row.get(at..at + 4).map_or(0, |bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn unlowered_reason(error: &str) -> String {
    error.split_whitespace().filter(|word| !word.chars().any(|c| c.is_ascii_digit())).collect::<Vec<_>>().join(" ")
}

fn is_condition(field: &Value) -> bool {
    field.as_object().is_some_and(|object| object.len() == 1 && object.contains_key("CTDA"))
}

fn splice_condition(fields: &mut Vec<Value>, index: usize, lowered: Vec<Value>) -> bool {
    let Some(at) = fields.iter().enumerate().filter(|(_, field)| is_condition(field))
        .nth(index).map(|(at, _)| at) else { return false };
    fields.splice(at..=at, lowered);
    true
}

fn lowered_subrecords(lowered: &[Value]) -> Vec<(String, Vec<u8>)> {
    lowered.iter().filter_map(Value::as_object).flatten().filter_map(|(signature, value)| {
        let bytes = conv_fnv_scripting::quest_ir::raw_bytes(value).or_else(|| value.as_str().map(|text| [text.as_bytes(), &[0]].concat()))?;
        Some((signature.clone(), bytes))
    }).collect()
}

fn splice_condition_subrecords(subrecords: &mut Vec<(String, Vec<u8>)>, index: usize, lowered: Vec<(String, Vec<u8>)>) {
    if let Some((at, _)) = subrecords.iter().enumerate().filter(|(_, (signature, _))| signature == "CTDA").nth(index) {
        subrecords.splice(at..=at, lowered);
    }
}

fn lower_variable_row(row: &[u8], objects: &conditions::ObjectVariables, quests: &conditions::QuestVariables, owner: &VariableOwner,
    globals: &FnvConditionState, mapper: &mut FormKeyMapper<'_>) -> Result<Vec<Value>, String> {
    if let Some(global) = globals.global_for(row, owner.quest) {
        return global_row(row, global, mapper);
    }
    if function(row).is_some_and(FnvConditionState::reads) {
        return Err(format!("condition function {:?} has no runtime global", function(row)));
    }
    let (flags, value, param1, param2, run_on) = (row[0], row[4..8].try_into().unwrap(), u32_at(row, 12), u32_at(row, 16), u32_at(row, 20));
    match (function(row), param1) {
        (Some(GET_SCRIPT_VARIABLE), 0) => {
            let (class, names) = owner.subject.as_ref().filter(|_| run_on == RUN_ON_SUBJECT)
                .ok_or(if owner.subject_missing.is_empty() { "GetScriptVariable with no reference has no run-on script" } else { owner.subject_missing })?;
            let name = names.get(&param2).ok_or_else(|| format!("GetScriptVariable variable {param2} is not an auto property of {class}"))?;
            conditions::script_variable_row(flags, value, 0, RUN_ON_SUBJECT, class, name, mapper)
        }
        (Some(GET_SCRIPT_VARIABLE), reference) => conditions::script_variable(flags, value, reference, param2, objects, mapper),
        (_, 0) => match owner.quest {
            Some(quest) => conditions::quest_variable(flags, value, quest, param2, 0, quests, mapper),
            None => null_quest_row(flags, value),
        },
        (_, quest) => conditions::quest_variable(flags, value, quest, param2, 0, quests, mapper),
    }
}

/// A null quest with no owning quest (a package's or message's) reads 0: the row is the constant truth of `0 <op> value`.
fn null_quest_row(flags: u8, value: [u8; 4]) -> Result<Vec<Value>, String> {
    if flags & 0x04 != 0 {
        return Err("GetQuestVariable with no quest compared against a global cannot fold".into());
    }
    let holds = compare_condition(flags >> 5, 0.0, f32::from_le_bytes(value)).ok_or("GetQuestVariable with no quest has an invalid comparison")?;
    Ok(vec![json!({ "CTDA": { "encoding": "raw-bytes-hex", "hex": hex::encode_upper(constant_row(flags, holds)) } })])
}

fn never_true(row: &[u8]) -> bool {
    row.len() >= 12 && row[0] >> 5 == 4 && row[0] & 0x04 == 0 && function(row) == Some(77) && row[4..8] == [0; 4]
}

/// A source row whose never-true output is the intended value (constants, null forms, the null-quest fold), not a loss.
fn folds_by_design(row: &[u8], owner_has_quest: bool) -> bool {
    if function(row) == Some(GET_QUEST_VARIABLE) && u32_at(row, 12) == 0 && !owner_has_quest && row[0] & 0x04 == 0 {
        return true;
    }
    let mut legacy = row.to_vec();
    legacy.resize(legacy.len().max(28), 0);
    matches!(prelower_row(&mut legacy), Ok(Prelowered::Fo4(_)))
}

/// The AND/OR groups of `rows` (FO4 `CTDA`s: OR bit 0x01 joins a row to the next) in which no row can hold.
fn never_true_groups(rows: &[&[u8]]) -> Vec<std::ops::Range<usize>> {
    let (mut groups, mut start) = (Vec::new(), 0);
    for (index, row) in rows.iter().enumerate() {
        if row[0] & 0x01 == 0 || index + 1 == rows.len() {
            if rows[start..=index].iter().all(|row| never_true(row)) {
                groups.push(start..index + 1);
            }
            start = index + 1;
        }
    }
    groups
}

impl ConversionRun {
    pub(super) fn source_raw_formid(&self, key: FormKey) -> Option<u32> {
        let options = &self.mapper_state.as_ref()?.options;
        let plugin = self.interner.resolve(key.plugin)?;
        let index = options.source_master_names.iter().position(|master| master.eq_ignore_ascii_case(plugin))
            .or_else(|| options.source_plugin_name.eq_ignore_ascii_case(plugin).then_some(options.source_master_names.len()))?;
        Some(u32::try_from(index).ok()? << 24 | key.local)
    }

    pub(super) fn source_script(&self, key: &FormKey) -> Option<FormKey> {
        let record = crate::source_read::read_record_relayout_by_form_key(self.source_handle_id, key, &self.schema_source, &self.interner, None).ok()?;
        record.fields.iter().find(|field| field.sig.as_str() == "SCRI").and_then(|field| match field.value { FieldValue::FormKey(key) => Some(key), _ => None })
    }

    fn translated_script(&self, scripts: &ScriptProperties, script: FormKey) -> Option<(String, HashMap<u32, String>)> {
        scripts.get(&form_key_to_legacy_str(script, &self.interner)?.to_ascii_uppercase()).cloned()
    }

    pub(super) fn fnv_variable_scripts(&self, scripts: &[(Value, String)], translated: &[conv_fnv_scripting::TranslatedScript]) -> Result<VariableScripts, FnvScriptingError> {
        let mut out = VariableScripts::new(scripts, translated);
        out.base_masters = self.config.user_mod_base_masters.iter().rev()
            .map(|path| OwnedPluginHandle::load_index(path, self.source.as_str()))
            .collect::<Result<_, _>>()
            .map_err(|error| FnvScriptingError::Setup(format!("user mod base masters: {error}")))?;
        out.converted_masters = self.config.converted_master_plugins.iter()
            .map(|path| OwnedPluginHandle::load_index(path, self.target.as_str()))
            .collect::<Result<_, _>>()
            .map_err(|error| FnvScriptingError::Setup(format!("converted masters: {error}")))?;
        Ok(out)
    }

    pub(super) fn add_tes4_condition_values(&mut self, scripts: &mut VariableScripts) -> Result<(), FnvScriptingError> {
        for editor_id in conditions::SYNTHESIZED_GLOBALS {
            scripts.tes4_globals.insert(editor_id, self.synthesize_global(editor_id).map_err(FnvScriptingError::Setup)?.0);
        }
        scripts.tes4_actor_values = self.oblivion_actor_values().map_err(FnvScriptingError::Setup)?;
        Ok(())
    }

    fn read_first(&self, handles: impl IntoIterator<Item = u64>, key: &FormKey) -> Option<conv_legacy_model::record::Record> {
        handles.into_iter().find_map(|handle| crate::source_read::read_record_relayout_by_form_key(handle, key, &self.schema_source, &self.interner, None).ok())
    }

    fn form_key_field(record: &conv_legacy_model::record::Record, signature: &str) -> Option<FormKey> {
        record.fields.iter().find(|field| field.sig.as_str() == signature).and_then(|field| match field.value { FieldValue::FormKey(key) => Some(key), _ => None })
    }

    fn base_script_variables(&self, scripts: &VariableScripts, script: FormKey) -> Option<HashMap<u32, String>> {
        let text = form_key_to_legacy_str(script, &self.interner)?;
        let record = self.read_first(scripts.base_masters.iter().map(OwnedPluginHandle::id), &script)?;
        Some(super::oblivion_scripting::base_script_variables(&crate::fnv_legacy_scripting::from_run::record_to_legacy_payload(&record, &text, &self.interner)))
    }

    /// A user mod's `GetScriptVariable` references (source raw FormIDs) on base objects whose script the run did not
    /// translate, to the class in the converted base object's VMAD (`<base prefix>_S_<script local>`) and its variables.
    fn base_object_variables(&self, scripts: &VariableScripts, references: impl Iterator<Item = u32>) -> conditions::ObjectVariables {
        let mut out = conditions::ObjectVariables::new();
        let Some(state) = self.mapper_state.as_ref() else { return out };
        let source_and_base = || std::iter::once(self.source_handle_id).chain(scripts.base_masters.iter().map(OwnedPluginHandle::id));
        for raw in references {
            let resolved = (|| {
                let reference = state.options.source_form_key_for_raw_formid(raw, &self.interner)?;
                let base = Self::form_key_field(&self.read_first(source_and_base(), &reference)?, "NAME")?;
                let script = Self::form_key_field(&self.read_first(source_and_base(), &base)?, "SCRI")?;
                let variables = self.base_script_variables(scripts, script)?;
                let target = *state.source_to_target.get(&base)?;
                let suffix = format!("_S_{:06X}", script.local);
                let class = scripts.converted_masters.iter().find_map(|handle| {
                    let form_id = encode_form_key_for_handle(handle.id(), target, &self.interner).ok()?;
                    let subrecords = esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(handle.id(), form_id).ok()??;
                    let (_, vmad, _) = subrecords.into_iter().find(|(sig, ..)| sig == "VMAD")?;
                    crate::script_references::vmad_script_names(&vmad, "" /* a base object has no fragment block */).into_iter().find(|name| name.to_ascii_uppercase().ends_with(&suffix))
                })?;
                Some((class, variables))
            })();
            if let Some(resolved) = resolved { out.insert(raw, resolved); }
        }
        out
    }

    /// Each `GetQuestVariable` quest (a source raw FormID) to the variables its translated quest script kept as auto
    /// properties, keyed by local id as [`conditions::quest_variable`] reads them; a base quest reads the base masters.
    fn quest_variables(&self, scripts: &VariableScripts, quests: impl Iterator<Item = u32>) -> conditions::QuestVariables {
        let mut out = conditions::QuestVariables::new();
        let Some(options) = self.mapper_state.as_ref().map(|state| &state.options) else { return out };
        let base_masters = || scripts.base_masters.iter().map(OwnedPluginHandle::id);
        for raw in quests {
            let resolved = options.source_form_key_for_raw_formid(raw, &self.interner)
                .and_then(|quest| self.read_first(std::iter::once(self.source_handle_id).chain(base_masters()), &quest))
                .and_then(|quest| Self::form_key_field(&quest, "SCRI"))
                .and_then(|script| self.translated_script(&scripts.quests, script).map(|(_, variables)| variables)
                    .or_else(|| self.base_script_variables(scripts, script)));
            if let Some(variables) = resolved { out.insert(raw & 0x00FF_FFFF, variables); }
        }
        out
    }

    /// Lowers `rows` (raw, in order) for `owner`: the lowered rows by row index, and the reason of each row that did not lower.
    fn lower_variable_rows(&mut self, signature: &str, rows: &[Vec<u8>], scripts: &VariableScripts, owner: &VariableOwner, unlowered: &mut BTreeMap<String, usize>) -> Result<(Vec<(usize, Vec<Value>)>, Vec<(usize, String)>), FnvScriptingError> {
        let parameters = |wanted: u16| rows.iter().filter(move |row| function(row) == Some(wanted)).map(|row| u32_at(row, 12));
        let mut objects = self.object_variables(&scripts.objects, parameters(GET_SCRIPT_VARIABLE).filter(|reference| *reference != 0));
        let base_objects = self.base_object_variables(scripts, parameters(GET_SCRIPT_VARIABLE).filter(|reference| *reference != 0 && !objects.contains_key(reference)));
        objects.extend(base_objects);
        let quests = self.quest_variables(scripts, parameters(GET_QUEST_VARIABLE).map(|quest| if quest == 0 { owner.quest.unwrap_or(0) } else { quest }));
        let state = self.mapper_state.as_mut().ok_or_else(|| FnvScriptingError::Setup("condition lowering requires mapper state".into()))?;
        let mut mapper = FormKeyMapper::from_state(state, &self.interner);
        let globals = &self.fnv_condition_state;
        let (mut lowered, mut failed) = (Vec::new(), Vec::new());
        let oblivion = self.source == Game::Oblivion;
        let tes4 = conditions::Variables { quests: &quests, objects: &objects, globals: &scripts.tes4_globals, actor_values: &scripts.tes4_actor_values, race_voices: &HashMap::new() };
        for (index, row) in rows.iter().enumerate().filter(|(_, row)| reads_variable(oblivion, row)) {
            let result = if oblivion && !matches!(function(row), Some(GET_SCRIPT_VARIABLE | GET_QUEST_VARIABLE)) {
                let mut narrow = row[..24].to_vec();
                if u32_at(row, 20) != RUN_ON_SUBJECT { narrow[0] |= TES4_RUN_ON_TARGET; }
                conditions::lower(&[narrow], &tes4, &mut mapper)
            } else {
                lower_variable_row(row, &objects, &quests, owner, globals, &mut mapper)
            };
            match result {
                Ok(rows) => lowered.push((index, rows)),
                Err(error) => {
                    let reason = unlowered_reason(&error);
                    *unlowered.entry(format!("{signature}: {reason}")).or_default() += 1;
                    failed.push((index, reason));
                }
            }
        }
        Ok((lowered, failed))
    }

    fn lower_variable_fields(&mut self, signature: &str, fields: &mut Vec<Value>, scripts: &VariableScripts, owner: &VariableOwner, unlowered: &mut BTreeMap<String, usize>) -> Result<(usize, usize), FnvScriptingError> {
        let rows: Vec<Vec<u8>> = fields.iter().filter(|field| is_condition(field))
            .map(|field| conv_fnv_scripting::quest_ir::raw_bytes(&field["CTDA"]).unwrap_or_default()).collect();
        let found = rows.iter().filter(|row| reads_variable(false, row)).count();
        if found == 0 {
            return Ok((0, 0));
        }
        let (lowered, _) = self.lower_variable_rows(signature, &rows, scripts, owner, unlowered)?;
        let count = lowered.len();
        for (index, rows) in lowered.into_iter().rev() {
            splice_condition(fields, index, rows);
        }
        Ok((found, count))
    }

    /// INFO payloads (null quest: the INFO's `QSTI`) and quests (null quest: itself), before the dialogue and quest
    /// lowerings. Returns (rows, lowered) per signature.
    pub(super) fn lower_fnv_info_and_quest_variable_conditions(&mut self, infos: &mut [crate::fnv_legacy_scripting::TranslatedRecordPayload],
        info_records: &[(Value, String)], quests: &mut [(Value, String)], scripts: &VariableScripts, unlowered: &mut BTreeMap<String, usize>) -> Result<BTreeMap<&'static str, (usize, usize)>, FnvScriptingError> {
        let mut counts = BTreeMap::new();
        if !matches!(self.source, Game::Fnv | Game::Fo3) {
            return Ok(counts);
        }
        let own_quest = |run: &Self, key: &str| parse_legacy_form_key_text(key, &run.interner).ok().and_then(|key| run.source_raw_formid(key));
        let mut info_by_key = FxHashMap::default();
        for (record, key) in info_records {
            info_by_key.entry(key.to_ascii_uppercase()).or_insert(record);
        }
        for payload in infos.iter_mut().filter(|payload| payload.signature == "INFO") {
            let quest = info_by_key.get(&payload.source_form_key.to_ascii_uppercase())
                .and_then(|record| record["fields"].as_array()?.iter().find_map(|field| field.get("QSTI")).and_then(conv_fnv_scripting::quest_ir::form_key_text))
                .and_then(|key| own_quest(self, &key));
            let Some(fields) = payload.translated_record.get_mut("fields").and_then(Value::as_array_mut) else { continue };
            let (found, lowered) = self.lower_variable_fields("INFO", fields, scripts, &VariableOwner { quest, ..VariableOwner::default() }, unlowered)?;
            let entry = counts.entry("INFO").or_insert((0, 0));
            (entry.0, entry.1) = (entry.0 + found, entry.1 + lowered);
        }
        for (record, key) in quests.iter_mut() {
            let quest = own_quest(self, key);
            let Some(fields) = record.get_mut("fields").and_then(Value::as_array_mut) else { continue };
            let (found, lowered) = self.lower_variable_fields("QUST", fields, scripts, &VariableOwner { quest, ..VariableOwner::default() }, unlowered)?;
            let entry = counts.entry("QUST").or_insert((0, 0));
            (entry.0, entry.1) = (entry.0 + found, entry.1 + lowered);
        }
        Ok(counts)
    }

    fn package_actor_scripts(&self) -> Result<HashMap<FormKey, Vec<Option<FormKey>>>, FnvScriptingError> {
        let mut out: HashMap<FormKey, Vec<Option<FormKey>>> = HashMap::new();
        for signature in ["NPC_", "CREA"] {
            let sig = SigCode::from_str(signature).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
            for actor in crate::source_read::iter_form_keys_of_sig(self.source_handle_id, sig, &self.interner).map_err(fnv_read_error)? {
                let record = crate::source_read::read_record_relayout_by_form_key(self.source_handle_id, &actor, &self.schema_source, &self.interner, None)
                    .map_err(fnv_read_error)?;
                let script = record.fields.iter().find(|field| field.sig.as_str() == "SCRI").and_then(|field| match field.value { FieldValue::FormKey(key) => Some(key), _ => None });
                for field in record.fields.iter().filter(|field| field.sig.as_str() == "PKID") {
                    if let FieldValue::FormKey(package) = field.value { out.entry(package).or_default().push(script); }
                }
            }
        }
        Ok(out)
    }

    /// The script a package's null `GetScriptVariable` reference (run on Subject) reads: the one every actor listing the package shares, or why none.
    fn package_subject(&self, actors: &HashMap<FormKey, Vec<Option<FormKey>>>, package: &FormKey, scripts: &ScriptProperties) -> Result<(String, HashMap<u32, String>), &'static str> {
        let listed = actors.get(package).filter(|listed| !listed.is_empty()).ok_or("GetScriptVariable with no reference: no actor lists the package")?;
        if listed.iter().any(|script| *script != listed[0]) {
            return Err("GetScriptVariable with no reference: the actors listing the package run different scripts");
        }
        let script = listed[0].ok_or("GetScriptVariable with no reference: no actor listing the package has a script")?;
        self.translated_script(scripts, script).ok_or("GetScriptVariable with no reference: the shared actor script did not translate")
    }

    pub(super) fn lower_fnv_script_variable_conditions(&mut self, scripts: &VariableScripts) -> Result<ScriptVariableConditionCounts, FnvScriptingError> {
        let mut counts = ScriptVariableConditionCounts::default();
        let oblivion = self.source == Game::Oblivion;
        if !oblivion && !matches!(self.source, Game::Fnv | Game::Fo3) {
            return Ok(counts);
        }
        let mut package_actors = None;
        // Replaced in one batch: a replace per record drops the record index, so every next read rebuilds it.
        let mut pending: HashMap<u32, Vec<(String, Vec<u8>)>> = HashMap::new();
        for signature in SIGNATURES.into_iter().filter(|signature| !oblivion || *signature == "PACK") {
            let sig = SigCode::from_str(signature).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
            let keys = crate::source_read::iter_form_keys_of_sig(self.source_handle_id, sig, &self.interner).map_err(fnv_read_error)?;
            for source in keys {
                let record = crate::source_read::read_record_relayout_by_form_key(self.source_handle_id, &source, &self.schema_source, &self.interner, None)
                    .map_err(fnv_read_error)?;
                let mut rows = source_rows(&record);
                if oblivion { rows.iter_mut().for_each(widen_tes4_row); }
                if rows.is_empty() {
                    continue;
                }
                let variable_rows = rows.iter().filter(|row| reads_variable(oblivion, row)).count();
                let Some(target) = self.oblivion_target_text(source) else { continue };
                if variable_rows > 0 {
                    counts.records.entry(signature.to_string()).or_default().0 += 1;
                }
                let target = parse_legacy_form_key_text(&target, &self.interner).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
                let form_id = encode_form_key_for_handle(self.target_handle_id, target, &self.interner).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
                if pending.contains_key(&form_id) {
                    set_condition_records(self.target_handle_id, &mut pending)?;
                }
                let Some(subrecords) = esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(self.target_handle_id, form_id)
                    .map_err(|error| FnvScriptingError::Setup(format!("read {form_id:08X}: {error}")))? else { continue };
                let mut subrecords: Vec<(String, Vec<u8>)> = subrecords.into_iter().map(|(signature, data, _)| (signature, data)).collect();
                let Some(before) = rows_before_source(signature, &subrecords, rows.len()) else {
                    if variable_rows > 0 {
                        *counts.unlowered.entry(format!("{signature}: output has a different number of condition rows")).or_default() += variable_rows;
                    }
                    continue;
                };
                let mut owner = VariableOwner::default();
                if signature == "PACK" && rows.iter().any(|row| function(row) == Some(GET_SCRIPT_VARIABLE) && u32_at(row, 12) == 0) {
                    let actors = match &package_actors { Some(actors) => actors, None => package_actors.insert(self.package_actor_scripts()?) };
                    match self.package_subject(actors, &source, &scripts.objects) {
                        Ok(subject) => owner.subject = Some(subject),
                        Err(reason) => owner.subject_missing = reason,
                    }
                }
                let (lowered, failed) = if variable_rows > 0 { self.lower_variable_rows(signature, &rows, scripts, &owner, &mut counts.unlowered)? } else { Default::default() };
                let changed = !lowered.is_empty();
                if variable_rows > 0 {
                    counts.records.entry(signature.to_string()).or_default().1 += usize::from(lowered.len() == variable_rows);
                }
                // Later rows first: each splice adds CIS1/CIS2 after its row.
                for (index, lowered) in lowered.into_iter().rev() {
                    splice_condition_subrecords(&mut subrecords, before + index, lowered_subrecords(&lowered));
                }
                let output: Vec<&[u8]> = subrecords.iter().filter(|(signature, _)| signature == "CTDA").skip(before).map(|(_, data)| data.as_slice()).collect();
                let dead = never_true_groups(&output);
                if !dead.is_empty() {
                    let mut reasons = Vec::new();
                    for index in dead.iter().flat_map(|group| group.clone()).filter(|index| !folds_by_design(&rows[*index], owner.quest.is_some())) {
                        let reason = failed.iter().find(|(row, _)| *row == index).map_or_else(
                            || format!("condition function {} did not lower", function(&rows[index]).unwrap_or(0)), |(_, reason)| reason.clone());
                        if !reasons.contains(&reason) {
                            reasons.push(reason);
                        }
                    }
                    if reasons.is_empty() {
                        *counts.unreachable_by_design.entry(signature.to_string()).or_default() += 1;
                    } else {
                        let listed_by_no_actor = signature == "PACK" && {
                            let actors = match &package_actors { Some(actors) => actors, None => package_actors.insert(self.package_actor_scripts()?) };
                            actors.get(&source).is_none_or(Vec::is_empty)
                        };
                        let source = form_key_to_legacy_str(source, &self.interner).unwrap_or_default();
                        counts.unreachable.push(UnreachableRecord { signature: signature.to_string(), source, reasons, listed_by_no_actor });
                    }
                }
                if changed {
                    pending.insert(form_id, subrecords);
                }
            }
        }
        set_condition_records(self.target_handle_id, &mut pending)?;
        Ok(counts)
    }
}

fn set_condition_records(target_handle_id: u64, pending: &mut HashMap<u32, Vec<(String, Vec<u8>)>>) -> Result<(), FnvScriptingError> {
    let edits = std::mem::take(pending);
    let count = edits.len();
    crate::target_write::set_records_subrecords_native(target_handle_id, edits)
        .map_err(|error| FnvScriptingError::Setup(format!("replace {count} condition records: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn indexed_info_owners_match_the_linear_scan_in_payload_order() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        for (game, plugin_name) in [(Game::Fnv, "FalloutNV.esm"), (Game::Fo3, "Fallout3.esm")] {
            let temp = tempfile::tempdir().unwrap();
            let record = |id, script: u32| Rec { sig: *b"QUST", form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
                subs: vec![Sub { sig: *b"SCRI", data: script.to_le_bytes().to_vec() }] };
            let plugin = Plugin::from_records(plugin_name, &[], &[record(0x900, 0xA00), record(0x901, 0xA01)]).unwrap();
            let path = temp.path().join(plugin_name);
            std::fs::write(&path, plugin.bytes()).unwrap();
            let source = OwnedPluginHandle::load(&path, game.as_str(), None).unwrap();
            let target = OwnedPluginHandle::new("Out.esm", "fo4");
            let owned = create_run(RunParams { source: game, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(),
                master_handle_ids: vec![], config: RunConfig { output_plugin_name: "Out.esm".into(), ..Default::default() } }).unwrap();
            owned.with(|run| {
                run.mapper_state = Some(MapperState::new([], MapperOptions { source_plugin_name: plugin_name.into(), output_plugin_name: "Out.esm".into(), ..Default::default() }));
                for local in [0x900, 0x901] {
                    run.mapper_state.as_mut().unwrap().source_to_target.insert(FormKey { local, plugin: run.interner.intern(plugin_name) }, FormKey { local, plugin: run.interner.intern("Out.esm") });
                }
                let key = |local| format!("{local:06X}:{plugin_name}");
                let mut scripts = VariableScripts::new(&[], &[]);
                for (script, class) in [(0xA00, "FirstQuest"), (0xA01, "SecondQuest")] {
                    scripts.quests.insert(key(script).to_ascii_uppercase(), (class.into(), HashMap::from([(1, class.into())])));
                }
                let mut records = vec![
                    (json!({"fields": [{"QSTI": key(0x900)}]}), key(0x801)),
                    (json!({"fields": []}), key(0x802)),
                    (json!({"fields": [{"QSTI": {}}]}), key(0x803)),
                    (json!({"fields": [{"QSTI": "invalid"}]}), key(0x804)),
                    (json!({"fields": [{"QSTI": "000900:Missing.esm"}]}), key(0x805)),
                    (json!({"fields": null}), key(0x806)),
                    (json!({"fields": [{"QSTI": null}, {"QSTI": key(0x900)}]}), key(0x807)),
                    (json!({"fields": [{"QSTI": {"Target": key(0x901)}}]}), key(0x808)),
                    (json!({"fields": [{"QSTI": key(0x900)}]}), key(0x80A)),
                ];
                for local in 0x801..=0x807 {
                    records.push((json!({"fields": [{"QSTI": key(0x901)}]}), key(local).to_ascii_lowercase()));
                }
                let mut row = vec![0u8; 28];
                row[8] = GET_QUEST_VARIABLE as u8;
                row[16] = 1;
                let mut infos: Vec<_> = [0x808, 0x801, 0x802, 0x803, 0x804, 0x805, 0x806, 0x807, 0x809, 0x80A].into_iter().map(|local| {
                    let mut row = row.clone();
                    if local == 0x80A { row[16] = 2; }
                    crate::fnv_legacy_scripting::TranslatedRecordPayload { source_form_key: key(local).to_ascii_lowercase(), signature: "INFO".into(),
                        translated_record: json!({"fields": [{"EDID": key(local)}, {"CTDA": {"encoding": "raw-bytes-hex", "hex": hex::encode_upper(&row)}}]}), warnings: vec![] }
                }).collect();
                infos.push(crate::fnv_legacy_scripting::TranslatedRecordPayload { source_form_key: key(0x801), signature: "INFO".into(), translated_record: json!({}), warnings: vec![] });
                infos.push(crate::fnv_legacy_scripting::TranslatedRecordPayload { signature: "DIAL".into(), ..infos[0].clone() });
                let mut expected = infos.clone();
                let (mut expected_counts, mut expected_unlowered) = (BTreeMap::new(), BTreeMap::new());
                for payload in expected.iter_mut().filter(|payload| payload.signature == "INFO") {
                    let quest = records.iter().find(|(_, key)| key.eq_ignore_ascii_case(&payload.source_form_key))
                        .and_then(|(record, _)| record["fields"].as_array()?.iter().find_map(|field| field.get("QSTI")).and_then(conv_fnv_scripting::quest_ir::form_key_text))
                        .and_then(|key| parse_legacy_form_key_text(&key, &run.interner).ok()).and_then(|key| run.source_raw_formid(key));
                    let Some(fields) = payload.translated_record.get_mut("fields").and_then(Value::as_array_mut) else { continue };
                    let (found, lowered) = run.lower_variable_fields("INFO", fields, &scripts, &VariableOwner { quest, ..Default::default() }, &mut expected_unlowered).unwrap();
                    let entry = expected_counts.entry("INFO").or_insert((0, 0));
                    (entry.0, entry.1) = (entry.0 + found, entry.1 + lowered);
                }
                let mut unlowered = BTreeMap::new();
                let counts = run.lower_fnv_info_and_quest_variable_conditions(&mut infos, &records, &mut [], &scripts, &mut unlowered).unwrap();
                assert!(!unlowered.is_empty(), "an unresolved variable still reports its lowering failure");
                assert_eq!((counts, unlowered), (expected_counts, expected_unlowered));
                assert_eq!(infos.iter().map(|payload| (&payload.source_form_key, &payload.translated_record)).collect::<Vec<_>>(),
                    expected.iter().map(|payload| (&payload.source_form_key, &payload.translated_record)).collect::<Vec<_>>());
                assert_eq!(infos[0].translated_record["fields"][2], json!({"CIS2": "::SecondQuest_var"}));
                assert_eq!(infos[1].translated_record["fields"][2], json!({"CIS2": "::FirstQuest_var"}));
                for payload in &infos[2..9] {
                    assert_eq!(conv_fnv_scripting::quest_ir::raw_bytes(&payload.translated_record["fields"][1]["CTDA"]).unwrap(), constant_row(0, true));
                }
                Ok::<_, RunError>(())
            }).unwrap();
        }
    }

    #[test]
    fn old_fo3_condition_rows_read_as_28_bytes() {
        use crate::store2::source::test_fixture::{group, plugin, record, subrecord};
        use esp_authoring_core::plugin_runtime::{parse_plugin_file, plugin_handle_new_native, plugin_handle_store_ref};
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Fallout3.esm");
        let mut row = vec![0u8; 24];
        row[8] = 72;
        let body = [subrecord(b"CTDA", &row[..20]), subrecord(b"CTDA", &row), subrecord(b"CTDA", &[row.clone(), vec![0; 4]].concat())].concat();
        std::fs::write(&path, plugin(&[], &[group(b"INFO", 0, &[record(b"INFO", 0x800, 0, &body)])])).unwrap();
        let parsed = parse_plugin_file(&path.to_string_lossy(), Some("fo3".into()), true).unwrap();
        let source = plugin_handle_new_native(&parsed.plugin_name, Some("fo3")).unwrap();
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&source).unwrap();
            slot.parsed = parsed;
            slot.invalidate_sections();
        }
        let owned = create_run(RunParams {
            source: Game::Fo3, target: Game::Fo4, source_handle_id: source,
            target_handle_id: plugin_handle_new_native("Out.esm", Some("fo4")).unwrap(), master_handle_ids: vec![],
            config: RunConfig { output_plugin_name: "Out.esm".into(), ..Default::default() },
        }).unwrap();
        owned.with(|run| {
            let key = FormKey { local: 0x800, plugin: run.interner.intern("Fallout3.esm") };
            let record = crate::source_read::read_record_relayout_by_form_key(source, &key, &run.schema_source, &run.interner, None).unwrap();
            let rows = source_rows(&record);
            assert_eq!(rows.iter().map(Vec::len).collect::<Vec<_>>(), [28, 28, 28]);
            assert!(rows.iter().all(|row| function(row) == Some(72)));
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn package_conditions_fold_null_quests_report_unlisted_packages_and_lower_the_player_enemy_row() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let mut pkdt = vec![0u8; 12];
        pkdt[4] = 1;
        let row = |function: u16, comparison: f32, param1: u32, param2: u32| {
            let mut row = vec![0u8; 28];
            row[4..8].copy_from_slice(&comparison.to_le_bytes());
            row[8..10].copy_from_slice(&function.to_le_bytes());
            row[12..16].copy_from_slice(&param1.to_le_bytes());
            row[16..20].copy_from_slice(&param2.to_le_bytes());
            row
        };
        let pack = |id: u32, name: &str, condition: Vec<u8>| record(*b"PACK", id, vec![(*b"EDID", z(name)), (*b"PKDT", pkdt.clone()), (*b"CTDA", condition)]);
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            pack(0x14C49B, "VRRCMessengerDialogue", row(79, 1.0, 0, 1)),
            pack(0x071EE1, "FollowersJerichoFollowPlayerLONGsmoke", row(53, 1.0, 0, 8)),
            pack(0x168AE6, "VTopsGamblerFlee", row(460, 1.0, 0, 0)),
        ]).unwrap();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let conditions = |local: u32| esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(target.id(), 0x0100_0000 | local).unwrap().unwrap()
                .into_iter().filter(|(sig, ..)| sig == "CTDA").map(|(_, data, _)| data).collect::<Vec<_>>();
            let function_of = |data: &[u8]| u16::from_le_bytes([data[8], data[9]]);
            let enemy = &conditions(0x168AE6)[0];
            assert_eq!((function_of(enemy), enemy[0] >> 5, u32::from_le_bytes(enemy[12..16].try_into().unwrap())), (449, 0, 0x14), "pass A: GetFactionRelation(PlayerRef) == 1");
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            let null_quest = &conditions(0x14C49B)[0];
            assert_eq!((function_of(null_quest), null_quest[0] >> 5, null_quest[4..8].to_vec()), (77, 4, vec![0; 4]), "0 == 1 never holds");
            let unlisted = &conditions(0x071EE1)[0];
            assert_eq!((function_of(unlisted), unlisted[0] >> 5), (77, 4), "no actor lists the package: it stays never-true");
            let lines = result.warnings.iter().filter(|warning| warning.starts_with("fnv_condition_unreachable")).collect::<Vec<_>>();
            assert_eq!(lines.len(), 2, "{lines:?}");
            assert!(lines[0].contains("PACK 1 records can never run") && lines[0].contains("(1 are listed by no actor)") && lines[0].contains("1 more are unreachable only through by-design folds"), "{lines:?}");
            assert!(lines[1].contains("071EE1:FalloutNV.esm") && lines[1].contains("no actor lists the package"), "{lines:?}");
            assert!(result.warnings.iter().any(|warning| warning == "fnv_script_variable_conditions: 1 rows stay never-true: PACK: GetScriptVariable with no reference: no actor lists the package"), "{:?}", result.warnings);
            let report = result.condition_findings.join("\n");
            assert!(report.contains("## Condition lowering") && report.contains("PACK 071EE1:FalloutNV.esm (listed by no actor)"), "{report}");
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn multi_condition_message_button_keeps_its_rows_for_the_variable_pass() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let schr = [&[0u8; 12][..], &1u32.to_le_bytes(), &1u16.to_le_bytes(), &0u16.to_le_bytes()].concat();
        let mut slsd = 3u32.to_le_bytes().to_vec();
        slsd.extend([0u8; 12]);
        slsd.extend([1, 0, 0, 0, 0, 0, 0, 0]);
        let row = |text: &str| hex::decode(text).unwrap();
        let rows = [row("00000000000000004F0000005BF91100030000000000000000000000"), row("000000000000803FA50100005BF911000A0000000000000000000000"), row("0000000000000000A40100005BF911000A0000000000000000000000")];
        let (quest, script, message, package): (u32, u32, u32, u32) = (0x11F95B, 0x11F95C, 0x1205C3, 0x1205C4);
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            record(*b"SCPT", script, vec![(*b"EDID", z("VFSFollowerScript")), (*b"SCHR", schr),
                (*b"SCTX", b"scn VFSFollowerScript\nshort iPacer\nbegin GameMode\nset iPacer to 1\nend".to_vec()), (*b"SLSD", slsd), (*b"SCVR", z("iPacer"))]),
            record(*b"QUST", quest, vec![(*b"EDID", z("VFSFollower")), (*b"SCRI", script.to_le_bytes().to_vec()), (*b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
            record(*b"MESG", message, vec![(*b"EDID", z("VFSFollowerFilesMainMsg")), (*b"DESC", z("Patient Records")), (*b"INAM", vec![0; 4]), (*b"DNAM", 1u32.to_le_bytes().to_vec()),
                (*b"ITXT", z("Leave the filing cabinet alone.")), (*b"ITXT", z("Search for Pacer's patient file.")),
                (*b"CTDA", rows[0].clone()), (*b"CTDA", rows[1].clone()), (*b"CTDA", rows[2].clone())]),
            record(*b"PACK", package, vec![(*b"EDID", z("VFSForceGreet")), (*b"PKDT", vec![0; 12]), (*b"CTDA", rows[0].clone())]),
        ]).unwrap();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let raw = 0x0100_0000 | message;
            let shape = || esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(target.id(), raw).unwrap().unwrap()
                .into_iter().filter(|(sig, ..)| matches!(sig.as_str(), "ITXT" | "CTDA" | "CIS2")).map(|(sig, data, _)| (sig, data)).collect::<Vec<_>>();
            let sigs = |rows: &[(String, Vec<u8>)]| rows.iter().map(|(sig, _)| sig.as_str().to_owned()).collect::<Vec<_>>();
            assert_eq!(sigs(&shape()), ["ITXT", "ITXT", "CTDA", "CTDA", "CTDA"], "pass A keeps every row on its button");
            let greet = || esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(target.id(), 0x0100_0000 | package).unwrap().unwrap()
                .into_iter().map(|(sig, data, _)| (sig, data)).collect::<Vec<_>>();
            let mut latched = greet();
            let at = latched.iter().position(|(sig, _)| sig == "CTDA").unwrap();
            let mut latch = vec![0u8; 32];
            latch[8] = GET_GLOBAL_VALUE as u8;
            latched.insert(at, ("CTDA".into(), latch.clone()));
            set_condition_records(target.id(), &mut HashMap::from([(0x0100_0000 | package, latched)])).unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            let greet = greet().into_iter().filter(|(sig, _)| sig == "CTDA").map(|(_, row)| row).collect::<Vec<_>>();
            assert_eq!((greet.len(), &greet[0], function(&greet[1])), (2, &latch, Some(629)), "a force greet keeps its latch and reads the quest variable after it");
            let rows = shape();
            assert_eq!(sigs(&rows), ["ITXT", "ITXT", "CTDA", "CIS2", "CTDA", "CTDA"], "{:?}", result.warnings);
            assert_eq!(u16::from_le_bytes([rows[2].1[8], rows[2].1[9]]), 629, "row 0 reads the quest variable");
            assert_eq!(u32::from_le_bytes(rows[2].1[12..16].try_into().unwrap()), 0x0111_F95B);
            assert_eq!(rows[3].1, b"::iPacer_var\0");
            assert!(!result.warnings.iter().any(|warning| warning.contains("different number of condition rows")), "{:?}", result.warnings);
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn a_user_mod_condition_on_a_base_quest_reads_the_base_masters_script() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let slsd = |index: u32| [&index.to_le_bytes()[..], &[0u8; 12], &[1, 0, 0, 0, 0, 0, 0, 0]].concat();
        let schr = [&[0u8; 12][..], &2u32.to_le_bytes(), &1u16.to_le_bytes(), &0u16.to_le_bytes()].concat();
        let (quest, script) = (0x0E1234u32, 0x1209D1u32);
        let base = Plugin::from_records("FalloutNV.esm", &[], &[
            record(*b"SCPT", script, vec![(*b"EDID", z("VNPCFollowersQuestScript")), (*b"SCHR", schr),
                (*b"SCTX", b"scn VNPCFollowersQuestScript\nshort 2ndChance\nshort bCassHired".to_vec()),
                (*b"SLSD", slsd(1)), (*b"SCVR", z("2ndChance")), (*b"SLSD", slsd(3)), (*b"SCVR", z("bCassHired"))]),
            record(*b"QUST", quest, vec![(*b"EDID", z("VNPCFollowers")), (*b"SCRI", script.to_le_bytes().to_vec()), (*b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
        ]).unwrap();
        let base_path = temp.path().join("FalloutNV.esm");
        std::fs::write(&base_path, base.bytes()).unwrap();
        let own_quest = 0x0100_0800u32;
        let user_mod = Plugin::from_records("Mod.esp", &["FalloutNV.esm"], &[
            record(*b"QUST", own_quest, vec![(*b"EDID", z("ModQuest")), (*b"SCRI", 0x0100_0801u32.to_le_bytes().to_vec()), (*b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
        ]).unwrap();
        let mod_path = temp.path().join("Mod.esp");
        std::fs::write(&mod_path, user_mod.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&mod_path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("Mod.esp", "fo4");
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(), master_handle_ids: vec![],
            config: RunConfig { output_plugin_name: "Mod.esp".into(), user_mod: true, user_mod_base_masters: vec![base_path], ..Default::default() } }).unwrap();
        owned.with(|run| {
            run.mapper_state = Some(MapperState::new([], MapperOptions { output_plugin_name: "Mod.esp".into(), source_plugin_name: "Mod.esp".into(),
                source_master_names: vec!["FalloutNV.esm".into()], ..MapperOptions::default() }));
            let scripts = run.fnv_variable_scripts(&[], &[]).unwrap();
            let variables = run.quest_variables(&scripts, [quest, own_quest].into_iter());
            assert_eq!(variables.get(&quest), Some(&HashMap::from([(1, "v2ndChance".to_string()), (3, "bCassHired".to_string())])), "{variables:?}");
            assert!(!variables.contains_key(&(own_quest & 0x00FF_FFFF)), "the mod's own untranslated script is not read raw");
            assert!(run.quest_variables(&VariableScripts::new(&[], &[]), [quest].into_iter()).is_empty(), "without base masters the base quest stays unknown");
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn a_user_mod_condition_on_a_base_reference_reads_the_converted_base_class() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let slsd = |index: u32| [&index.to_le_bytes()[..], &[0u8; 12], &[1, 0, 0, 0, 0, 0, 0, 0]].concat();
        let schr = [&[0u8; 12][..], &1u32.to_le_bytes(), &0u16.to_le_bytes(), &0u16.to_le_bytes()].concat();
        let (script, npc, reference) = (0x1209E0u32, 0x0092BDu32, 0x0092BEu32);
        let base = Plugin::from_records("FalloutNV.esm", &[], &[
            record(*b"SCPT", script, vec![(*b"EDID", z("CassScript")), (*b"SCHR", schr),
                (*b"SCTX", b"scn CassScript\nshort bWaiting".to_vec()), (*b"SLSD", slsd(2)), (*b"SCVR", z("bWaiting"))]),
            record(*b"NPC_", npc, vec![(*b"EDID", z("RoseofSharonCassidy")), (*b"SCRI", script.to_le_bytes().to_vec())]),
            record(*b"ACHR", reference, vec![(*b"NAME", npc.to_le_bytes().to_vec())]),
        ]).unwrap();
        let base_path = temp.path().join("FalloutNV.esm");
        std::fs::write(&base_path, base.bytes()).unwrap();
        let vmad = |class: &str| [&6u16.to_le_bytes()[..], &2u16.to_le_bytes(), &1u16.to_le_bytes(), &(class.len() as u16).to_le_bytes(), class.as_bytes(), &[0, 0, 0]].concat();
        let converted = |class: &str| {
            std::fs::create_dir_all(temp.path().join(class)).unwrap();
            let path = temp.path().join(class).join("FNV.esm");
            let plugin = Plugin::from_records("FNV.esm", &["Fallout4.esm"], &[
                record(*b"NPC_", 0x0100_0000 | npc, vec![(*b"EDID", z("RoseofSharonCassidy")), (*b"VMAD", vmad(class))]),
            ]).unwrap();
            std::fs::write(&path, plugin.bytes()).unwrap();
            path
        };
        let mod_path = temp.path().join("Mod.esp");
        std::fs::write(&mod_path, Plugin::from_records("Mod.esp", &["FalloutNV.esm"], &[]).unwrap().bytes()).unwrap();
        let source = OwnedPluginHandle::load(&mod_path, "fnv", None).unwrap();
        for (class, expected) in [("FNV_S_1209E0", true), ("FNV_S_0ABCDE", false)] {
            let target = OwnedPluginHandle::new("Mod.esp", "fo4");
            let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(), master_handle_ids: vec![],
                config: RunConfig { output_plugin_name: "Mod.esp".into(), user_mod: true, user_mod_base_masters: vec![base_path.clone()],
                    converted_master_plugins: vec![converted(class)], ..Default::default() } }).unwrap();
            owned.with(|run| {
                let mut state = MapperState::new([], MapperOptions { output_plugin_name: "Mod.esp".into(), source_plugin_name: "Mod.esp".into(),
                    source_master_names: vec!["FalloutNV.esm".into()], ..MapperOptions::default() });
                state.source_to_target.insert(FormKey { local: npc, plugin: run.interner.intern("FalloutNV.esm") }, FormKey { local: npc, plugin: run.interner.intern("FNV.esm") });
                run.mapper_state = Some(state);
                let scripts = run.fnv_variable_scripts(&[], &[]).unwrap();
                let objects = run.base_object_variables(&scripts, [reference].into_iter());
                if expected {
                    assert_eq!(objects.get(&reference), Some(&("FNV_S_1209E0".to_string(), HashMap::from([(2, "bWaiting".to_string())]))), "{objects:?}");
                } else {
                    assert!(objects.is_empty(), "the converted actor carries another script: {objects:?}");
                }
                Ok::<_, RunError>(())
            }).unwrap();
        }
    }

    #[test]
    fn null_parameters_read_the_owner_or_fail() {
        let interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(std::iter::empty(), MapperOptions { output_plugin_name: "Out.esm".into(), source_plugin_name: "FalloutNV.esm".into(),
            target_master_names: vec!["Fallout4.esm".into()], preserve_source_ids: true, ..MapperOptions::default() }, &interner);
        let mut row = vec![0u8; 28];
        row[8] = GET_SCRIPT_VARIABLE as u8;
        row[16] = 3;
        let none = (conditions::ObjectVariables::new(), conditions::QuestVariables::new());
        assert!(lower_variable_row(&row, &none.0, &none.1, &VariableOwner::default(), &FnvConditionState::default(), &mut mapper).is_err());
        let missing = VariableOwner { subject_missing: "GetScriptVariable with no reference: no actor lists the package", ..VariableOwner::default() };
        assert_eq!(lower_variable_row(&row, &none.0, &none.1, &missing, &FnvConditionState::default(), &mut mapper).unwrap_err(), missing.subject_missing);
        let owner = VariableOwner { subject: Some(("B21_S_Guard".into(), HashMap::from([(3, "bAlert".to_string())]))), ..VariableOwner::default() };
        let lowered = lower_variable_row(&row, &none.0, &none.1, &owner, &FnvConditionState::default(), &mut mapper).unwrap();
        assert_eq!(lowered[1], json!({"CIS1": "B21_S_Guard"}));
        assert_eq!(lowered[2], json!({"CIS2": "::bAlert_var"}));
        row[20] = 1;
        assert!(lower_variable_row(&row, &none.0, &none.1, &owner, &FnvConditionState::default(), &mut mapper).is_err(), "run on Target has no known script");
    }

    #[test]
    fn a_null_quest_without_an_owner_folds_to_the_constant_truth_of_zero() {
        let interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(std::iter::empty(), MapperOptions { output_plugin_name: "Out.esm".into(), source_plugin_name: "FalloutNV.esm".into(),
            target_master_names: vec!["Fallout4.esm".into()], preserve_source_ids: true, ..MapperOptions::default() }, &interner);
        let none = (conditions::ObjectVariables::new(), conditions::QuestVariables::new());
        let lower = |mapper: &mut FormKeyMapper<'_>, flags: u8, value: f32, owner: &VariableOwner| {
            let mut row = vec![0u8; 28];
            row[0] = flags;
            row[4..8].copy_from_slice(&value.to_le_bytes());
            row[8] = GET_QUEST_VARIABLE as u8;
            row[16] = 1;
            lower_variable_row(&row, &none.0, &none.1, owner, &FnvConditionState::default(), mapper)
        };
        let ctda = |lowered: &[Value]| hex::decode(lowered[0]["CTDA"]["hex"].as_str().unwrap()).unwrap();
        let no_owner = VariableOwner::default();
        assert_eq!(lower(&mut mapper, 0, 1.0, &no_owner).unwrap().len(), 1);
        assert_eq!(ctda(&lower(&mut mapper, 0, 1.0, &no_owner).unwrap()), constant_row(0, false));
        assert_eq!(ctda(&lower(&mut mapper, 0x01, 1.0, &no_owner).unwrap()), constant_row(0x01, false), "the OR bit stays");
        assert_eq!(ctda(&lower(&mut mapper, 1 << 5, 1.0, &no_owner).unwrap()), constant_row(0, true), "!= 1 holds for 0");
        assert_eq!(ctda(&lower(&mut mapper, 5 << 5, 0.0, &no_owner).unwrap()), constant_row(0, true), "<= 0 holds for 0");
        assert!(lower(&mut mapper, 0x04, 1.0, &no_owner).is_err(), "a global comparison cannot fold");
        // With an owning quest the null quest is that quest, whose variables are not known here.
        assert!(lower(&mut mapper, 0, 1.0, &VariableOwner { quest: Some(0x1234), ..VariableOwner::default() }).is_err());
    }

    #[test]
    fn unreachable_groups_need_every_row_of_an_and_or_group_to_never_hold() {
        let never = constant_row(0, false);
        let never_or = constant_row(0x01, false);
        let always = constant_row(0, true);
        let always_or = constant_row(0x01, true);
        let groups = |rows: &[[u8; 32]]| never_true_groups(&rows.iter().map(|row| row.as_slice()).collect::<Vec<_>>());
        assert_eq!(groups(&[always, never]), [1..2]);
        assert_eq!(groups(&[never_or, always]), Vec::<std::ops::Range<usize>>::new(), "an OR'd true row keeps the group alive");
        assert_eq!(groups(&[never_or, never, always]), [0..2]);
        assert_eq!(groups(&[always_or, never]), Vec::<std::ops::Range<usize>>::new());
        assert_eq!(groups(&[never_or]), [0..1], "a trailing OR bit still ends the list");
    }
}
