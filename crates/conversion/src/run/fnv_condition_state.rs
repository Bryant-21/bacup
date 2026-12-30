//! FNV/FO3 condition values FO4 cannot query (objectives, crime counts, JohnnyGuitar's GetQuestFailed) are kept in
//! synthesized GLOBs that conditions read with GetGlobalValue, refreshed by the generated start-game quest
//! [`state_script_name`]. A stopped quest's variables are mirrored into GLOBs because `GetVMQuestVariable` is false once it stops.
//!
//! shortcut: the GECK crime counts are per actor; FO4 keeps only the player's totals, which is what the vanilla
//! dialogue asks about.

use super::*;
use crate::fnv_legacy_scripting::fnv_conditions::{normalize_legacy_condition_value, LegacyConditionFamily};
use conv_codecs::vmad::{Fragments, Object, Property, QuestFragments, Script, Tail, Value as VmadValue, Vmad, PROPERTY_EDITED, SCRIPT_LOCAL};
use conv_codecs::Codec;
use conv_core::converter_ids::{form, ConverterKey};
use esp_authoring_core::plugin_runtime as runtime;
use serde_json::{json, Value};
use std::collections::HashSet;

/// The synthetic source (`000001:__b21_keyed__:<key>` as legacy text) a keyed converter record maps from; the VMAD remap resolves it like any source form.
pub(super) fn keyed_source(key: &ConverterKey, interner: &StringInterner) -> FormKey {
    FormKey { plugin: interner.intern(&format!("__b21_keyed__:{key}")), local: 1 }
}

/// FO4 QUST `VMAD` (version 6, object format 2): `script` with its `properties`, then an empty quest-fragment block.
pub(super) fn quest_vmad(script: &str, properties: Vec<(String, VmadValue)>) -> Vec<u8> {
    let properties = properties.into_iter().map(|(name, value)| Property { name: name.into_bytes(), flags: PROPERTY_EDITED, value }).collect();
    let empty = Script { name: Vec::new(), flags: SCRIPT_LOCAL, properties: Vec::new() };
    Vmad {
        game: conv_codecs::Game::Fo4,
        version: 6,
        object_format: 2,
        scripts: vec![Script { name: script.as_bytes().to_vec(), flags: SCRIPT_LOCAL, properties }],
        tail: Tail::Fragments(Fragments::Quest(QuestFragments { version: 2, script: empty, fragments: Vec::new(), aliases: Vec::new() })),
    }
    .encode()
}

pub(super) fn vmad_object(raw: u32) -> Object {
    Object { form_id: raw, alias: -1, unused: 0 }
}

pub(crate) fn state_script_name(tag: &str) -> String {
    format!("B21_{tag}_ConditionState")
}

/// The name tag of a legacy output's generated names: its plugin's stem. The FNV and FO3 outputs share `Data/Scripts`.
pub(crate) fn legacy_name_tag(output_plugin_name: &str) -> String {
    let stem = output_plugin_name.rsplit_once('.').map_or(output_plugin_name, |(stem, _)| stem);
    conv_fnv_scripting::naming::shortened(&editor_id_part(stem), LEGACY_NAME_TAG_MAX)
}

/// Papyrus class names are at most 38 characters: `B21_<tag>_ConditionState` is the longest class built on the tag.
const LEGACY_NAME_TAG_MAX: usize = 38 - "B21_".len() - "_ConditionState".len();

const REFRESH_SECONDS: f32 = 5.0;
const GET_QUEST_VARIABLE: u16 = 79;
const GET_MINOR_CRIME_COUNT: u16 = 116;
const GET_MAJOR_CRIME_COUNT: u16 = 117;
const GET_OBJECTIVE_COMPLETED: u16 = 420;
const GET_OBJECTIVE_DISPLAYED: u16 = 421;
const GET_QUEST_FAILED: u16 = 8549;
const GET_CASINO_WINNING_STAGE: u16 = 610;
const GET_GLOBAL_VALUE: u16 = 74;
const CONDITION_SIGNATURES: [&str; 6] = ["INFO", "QUST", "PACK", "MESG", "TERM", "CPTH"];
const SCRIPT_SIGNATURES: [&str; 5] = ["SCPT", "QUST", "INFO", "TERM", "PACK"];
/// Papyrus arrays hold at most 128 elements.
const CHUNK: usize = 128;

/// The GLOBs converted conditions read, FormIDs as the output plugin writes them.
#[derive(Debug, Default, Clone)]
pub(crate) struct FnvConditionState {
    /// (source quest raw FormID, objective index, displayed) → GLOB.
    pub objectives: BTreeMap<(u32, u32, bool), u32>,
    /// GetMinorCrimeCount, GetMajorCrimeCount.
    pub crime: [Option<u32>; 2],
    /// (source quest raw FormID, variable index) → the mirror GLOB of a stopped quest's variable.
    pub mirrors: HashMap<(u32, u32), u32>,
    /// source quest raw FormID → the GLOB holding whether it failed (JohnnyGuitar GetQuestFailed).
    pub failed: BTreeMap<u32, u32>,
    /// source casino raw FormID → the GLOB B21_LegendsOfTheWasteland keeps the player's winnings level in.
    pub casinos: BTreeMap<u32, u32>,
}

fn u16_at(row: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([row[at], row[at + 1]])
}

fn u32_at(row: &[u8], at: usize) -> u32 {
    row.get(at..at + 4).map_or(0, |bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Read {
    Objective(u32, u32, bool),
    Crime(usize),
    Variable(u32, u32),
    Failed(u32),
    Casino(u32),
}

fn classify(row: &[u8], owner: Option<u32>) -> Option<Read> {
    if row.len() < 20 {
        return None;
    }
    let (param1, param2) = (u32_at(row, 12), u32_at(row, 16));
    let quest = if param1 == 0 { owner } else { Some(param1) };
    match u16_at(row, 8) {
        GET_OBJECTIVE_COMPLETED => Some(Read::Objective(quest?, param2, false)),
        GET_OBJECTIVE_DISPLAYED => Some(Read::Objective(quest?, param2, true)),
        GET_MINOR_CRIME_COUNT => Some(Read::Crime(0)),
        GET_MAJOR_CRIME_COUNT => Some(Read::Crime(1)),
        GET_QUEST_VARIABLE => Some(Read::Variable(quest?, param2)),
        GET_QUEST_FAILED => Some(Read::Failed(quest?)),
        GET_CASINO_WINNING_STAGE => Some(Read::Casino(param1)),
        _ => None,
    }
}

impl FnvConditionState {
    /// `owner` is the quest a null quest parameter means.
    pub(crate) fn global_for(&self, row: &[u8], owner: Option<u32>) -> Option<u32> {
        match classify(row, owner)? {
            Read::Objective(quest, index, displayed) => self.objectives.get(&(quest, index, displayed)).copied(),
            Read::Crime(at) => self.crime[at],
            Read::Variable(quest, variable) => self.mirrors.get(&(quest, variable)).copied(),
            Read::Failed(quest) => self.failed.get(&quest).copied(),
            Read::Casino(casino) => self.casinos.get(&casino).copied(),
        }
    }

    pub(crate) fn reads(function: u16) -> bool {
        matches!(function, GET_MINOR_CRIME_COUNT | GET_MAJOR_CRIME_COUNT | GET_OBJECTIVE_COMPLETED | GET_OBJECTIVE_DISPLAYED | GET_QUEST_FAILED | GET_CASINO_WINNING_STAGE)
    }
}

/// `row` (raw legacy) as FO4 GetGlobalValue on `global`, with its OR bit, comparison and comparison global kept.
pub(crate) fn global_row(row: &[u8], global: u32, mapper: &mut FormKeyMapper<'_>) -> Result<Vec<Value>, String> {
    let mut legacy = vec![0u8; 28];
    legacy[0] = row[0] & 0xE5;
    legacy[4..8].copy_from_slice(&row[4..8]);
    legacy[8..10].copy_from_slice(&GET_GLOBAL_VALUE.to_le_bytes());
    let lowered = match normalize_legacy_condition_value(&FieldValue::Bytes(legacy.into_iter().collect()), LegacyConditionFamily::Fnv, mapper) {
        Ok((FieldValue::Bytes(bytes), _)) => bytes.to_vec(),
        Ok(_) => return Err("normalised condition is not raw bytes".into()),
        Err(error) => return Err(format!("GetGlobalValue row: {error:?}")),
    };
    let mut lowered = lowered;
    lowered[12..16].copy_from_slice(&global.to_le_bytes());
    Ok(vec![json!({ "CTDA": { "encoding": "raw-bytes-hex", "hex": hex::encode_upper(&lowered) } })])
}

fn stop_quest_targets(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let code = line.split(';').next().unwrap_or_default();
        let mut words = code.split(|c: char| c.is_whitespace() || c == ',').filter(|word| !word.is_empty());
        while let Some(word) = words.next() {
            if word.eq_ignore_ascii_case("stopquest") {
                if let Some(quest) = words.next() {
                    out.push(quest.to_ascii_lowercase());
                }
            }
        }
    }
    out
}

/// Replaces the auto property `name` (Int, Float or Bool) of a translated quest script with a full property whose setter
/// also writes the mirror GLOB property `B21MirrorGlobal_<name>`. Returns the source, the property type and the GLOB name.
fn mirror_property(psc: &str, name: &str) -> Option<(String, &'static str, String)> {
    let mut found = None;
    let mut out = String::with_capacity(psc.len() + 512);
    for line in psc.split_inclusive('\n') {
        let words: Vec<&str> = line.split_whitespace().collect();
        // Quest variables are emitted `Auto Conditional`. The replacement needs no flag because conditions read the GLOB.
        let declared = found.is_none() && matches!(words.len(), 4 | 5) && words[1].eq_ignore_ascii_case("property") && words[2].eq_ignore_ascii_case(name)
            && words[3].eq_ignore_ascii_case("auto") && words[4..].iter().all(|word| word.eq_ignore_ascii_case("conditional"));
        let ty = match words.first().map(|word| word.to_ascii_lowercase()) {
            Some(word) if declared && word == "int" => "Int",
            Some(word) if declared && word == "float" => "Float",
            Some(word) if declared && word == "bool" => "Bool",
            _ => {
                out.push_str(line);
                continue;
            }
        };
        let name = words[2];
        let global = format!("B21MirrorGlobal_{name}");
        found = Some((ty, global.clone()));
        out.push_str(&format!(
            "{ty} B21Mirror_{name}\nGlobalVariable Property {global} Auto Const\n{ty} Property {name}\n\t{ty} Function Get()\n\t\tReturn B21Mirror_{name}\n\tEndFunction\n\tFunction Set({ty} aValue)\n\t\tB21Mirror_{name} = aValue\n\t\t{global}.SetValue(aValue as Float)\n\tEndFunction\nEndProperty\n"
        ));
    }
    found.map(|(ty, global)| (out, ty, global))
}

/// One tracked quest of [`state_script_source`]: `raw` is its FormID as the output writes it, `objectives` (objective, displayed, GLOB slot).
struct TrackedQuest {
    raw: u32,
    objectives: Vec<(u32, bool, usize)>,
    failed: Option<usize>,
}

/// The state quest's `VMAD`: the script's `Quests<n>` and `Globals<n>` arrays (128 per chunk) and the crime GLOBs.
fn state_vmad(script: &str, quests: &[TrackedQuest], globals: &[u32], crime: [Option<u32>; 2]) -> Vec<u8> {
    let quest_ids: Vec<u32> = quests.iter().map(|quest| quest.raw).collect();
    let mut properties = Vec::new();
    for (array, ids) in [("Quests", &quest_ids[..]), ("Globals", globals)] {
        for (chunk, ids) in ids.chunks(CHUNK).enumerate() {
            properties.push((format!("{array}{chunk}"), VmadValue::ObjectArray(ids.iter().map(|&raw| vmad_object(raw)).collect())));
        }
    }
    for (name, global) in ["MinorCrime", "MajorCrime"].into_iter().zip(crime) {
        properties.extend(global.map(|raw| (name.to_string(), VmadValue::Object(vmad_object(raw)))));
    }
    quest_vmad(script, properties)
}

/// `{array}{index / 128}[{index % 128}]` access as an If chain over the chunks; `body` uses `ELEMENT`.
fn chunked_access(out: &mut String, array: &str, count: usize, index: &str, body: &str) {
    for chunk in 0..count.div_ceil(CHUNK) {
        let keyword = if chunk == 0 { "If" } else { "ElseIf" };
        out.push_str(&format!("\t{keyword} {index} < {}\n", (chunk + 1) * CHUNK));
        out.push_str(&body.replace("ELEMENT", &format!("{array}{chunk}[{index} - {}]", chunk * CHUNK)));
    }
    if count > 0 {
        out.push_str("\tEndIf\n");
    }
}

/// The state quest's script. [`state_vmad`] fills its quest and GLOB properties (`globals` is the GLOB count).
fn state_script_source(script: &str, quests: &[TrackedQuest], globals: usize) -> String {
    let quest_chunks = quests.len().div_ceil(CHUNK);
    let global_chunks = globals.div_ceil(CHUNK);
    let mut out = format!(
        "Scriptname {script} extends Quest Hidden\n{{Keeps the globals converted FNV/FO3 conditions read for GetObjectiveCompleted, GetObjectiveDisplayed and the crime counts.}}\n\n"
    );
    for chunk in 0..quest_chunks {
        out.push_str(&format!("Quest[] Property Quests{chunk} Auto Const\n"));
    }
    for chunk in 0..global_chunks {
        out.push_str(&format!("GlobalVariable[] Property Globals{chunk} Auto Const\nBool[] Values{chunk}\n"));
    }
    out.push_str("GlobalVariable Property MinorCrime Auto Const\nGlobalVariable Property MajorCrime Auto Const\n\n");
    out.push_str("Event OnQuestInit()\n");
    for chunk in 0..global_chunks {
        out.push_str(&format!("\tValues{chunk} = new Bool[{}]\n", (globals - chunk * CHUNK).min(CHUNK)));
    }
    out.push_str("\tRegisterForRemoteEvent(Game.GetPlayer(), \"OnPlayerLoadGame\")\n\tInt i = 0\n");
    out.push_str(&format!("\tWhile i < {}\n\t\tQuest akQuest = QuestAt(i)\n\t\tIf akQuest\n", quests.len()));
    out.push_str("\t\t\tRegisterForRemoteEvent(akQuest, \"OnStageSet\")\n\t\t\tRegisterForRemoteEvent(akQuest, \"OnQuestShutdown\")\n\t\t\tRefreshQuest(i)\n\t\tEndIf\n\t\ti += 1\n\tEndWhile\n");
    out.push_str(&format!("\tRefreshCrime()\n\tStartTimer({REFRESH_SECONDS:.1})\nEndEvent\n\n"));
    out.push_str(&format!("Event Actor.OnPlayerLoadGame(Actor akSender)\n\tStartTimer({REFRESH_SECONDS:.1})\nEndEvent\n\n"));
    out.push_str("Event Quest.OnStageSet(Quest akSender, Int auiStageID, Int auiItemID)\n\tRefreshQuest(QuestIndex(akSender))\nEndEvent\n\n");
    out.push_str("Event Quest.OnQuestShutdown(Quest akSender)\n\tRefreshQuest(QuestIndex(akSender))\nEndEvent\n\n");
    out.push_str("Event OnTimer(Int aiTimerID)\n\tRefreshCrime()\n\tInt i = 0\n");
    out.push_str(&format!("\tWhile i < {}\n\t\tQuest akQuest = QuestAt(i)\n\t\tIf akQuest && akQuest.IsRunning()\n\t\t\tRefreshQuest(i)\n\t\tEndIf\n\t\ti += 1\n\tEndWhile\n", quests.len()));
    out.push_str(&format!("\tStartTimer({REFRESH_SECONDS:.1})\nEndEvent\n\n"));
    out.push_str("Function RefreshCrime()\n\tIf MinorCrime\n\t\tMinorCrime.SetValue((Game.QueryStat(\"Items Stolen\") + Game.QueryStat(\"Pockets Picked\") + Game.QueryStat(\"Trespasses\")) as Float)\n\tEndIf\n");
    out.push_str("\tIf MajorCrime\n\t\tMajorCrime.SetValue((Game.QueryStat(\"Murders\") + Game.QueryStat(\"Assaults\")) as Float)\n\tEndIf\nEndFunction\n\n");
    out.push_str("Quest Function QuestAt(Int aiIndex)\n");
    chunked_access(&mut out, "Quests", quests.len(), "aiIndex", "\t\tReturn ELEMENT\n");
    out.push_str("\tReturn None\nEndFunction\n\n");
    out.push_str("Int Function QuestIndex(Quest akQuest)\n\tInt at = -1\n");
    for chunk in 0..quest_chunks {
        out.push_str(&format!("\tat = Quests{chunk}.Find(akQuest)\n\tIf at >= 0\n\t\tReturn at + {}\n\tEndIf\n", chunk * CHUNK));
    }
    out.push_str("\tReturn -1\nEndFunction\n\n");
    out.push_str("Function SetFlag(Int aiGlobal, Bool abValue)\n");
    chunked_access(&mut out, "Values", globals, "aiGlobal", "\t\tIf ELEMENT != abValue\n\t\t\tELEMENT = abValue\n\t\t\tGLOBAL.SetValue(abValue as Float)\n\t\tEndIf\n");
    out.push_str("EndFunction\n\n");
    // The Values chain's body names the matching Globals element.
    for chunk in 0..global_chunks {
        out = out.replacen("GLOBAL", &format!("Globals{chunk}[aiGlobal - {}]", chunk * CHUNK), 1);
    }
    out.push_str("Function RefreshQuest(Int aiIndex)\n\tQuest akQuest = QuestAt(aiIndex)\n\tIf !akQuest\n\t\tReturn\n\tEndIf\n");
    for (index, quest) in quests.iter().enumerate() {
        let keyword = if index == 0 { "If" } else { "ElseIf" };
        out.push_str(&format!("\t{keyword} aiIndex == {index}\n"));
        for (objective, displayed, slot) in &quest.objectives {
            let call = if *displayed { "IsObjectiveDisplayed" } else { "IsObjectiveCompleted" };
            out.push_str(&format!("\t\tSetFlag({slot}, akQuest.{call}({objective}))\n"));
        }
        if let Some(slot) = quest.failed {
            out.push_str(&format!("\t\tSetFlag({slot}, Fusion:JohnnyGuitar.GetQuestFailed(akQuest))\n"));
        }
    }
    if !quests.is_empty() {
        out.push_str("\tEndIf\n");
    }
    out.push_str("EndFunction\n");
    out
}

fn zstring(text: &str) -> Vec<u8> {
    text.bytes().chain([0]).collect()
}

fn editor_id_part(text: &str) -> String {
    text.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect()
}

impl ConversionRun {
    fn source_text(&self, key: FormKey) -> String {
        format!("{}:{:06X}", self.interner.resolve(key.plugin).unwrap_or_default(), key.local)
    }

    pub(super) fn read_source(&self, key: FormKey, signature: &str) -> Vec<Vec<u8>> {
        runtime::plugin_handle_read_raw_subrecords_no_py(self.source_handle_id, &self.source_text(key), signature).unwrap_or_default()
    }

    pub(super) fn source_keys(&self, signature: &str) -> Result<Vec<FormKey>, FnvScriptingError> {
        let sig = SigCode::from_str(signature).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
        crate::source_read::iter_form_keys_of_sig(self.source_handle_id, sig, &self.interner).map_err(crate::fnv_legacy_scripting::from_run::fnv_read_error)
    }

    /// The output FormID of the target record a raw source FormID names: converted into the output or in a target master.
    fn target_of_raw(&mut self, raw: u32) -> Option<u32> {
        let state = self.mapper_state.as_mut()?;
        let key = FormKeyMapper::from_state(state, &self.interner).target_formkey_for_raw_formid(raw)?;
        encode_form_key_for_handle(self.target_handle_id, key, &self.interner).ok()
    }

    pub(super) fn allocate_keyed(&mut self, key: &ConverterKey) -> Result<FormKey, String> {
        let state = self.mapper_state.as_mut().ok_or("no mapper state")?;
        FormKeyMapper::from_state(state, &self.interner).allocate_keyed(keyed_source(key, &self.interner), key)
    }

    /// A source record as the identity part of a key: `plugin:OBJECTID`.
    pub(super) fn source_form(&self, key: FormKey) -> String {
        form(self.interner.resolve(key.plugin).unwrap_or_default(), key.local).to_string()
    }

    fn scan_condition_reads(&self) -> Result<BTreeSet<Read>, FnvScriptingError> {
        let mut reads = BTreeSet::new();
        for signature in CONDITION_SIGNATURES {
            for key in self.source_keys(signature)? {
                let rows = self.read_source(key, "CTDA");
                if !rows.iter().any(|row| classify(row, Some(0)).is_some()) {
                    continue;
                }
                let owner = match signature {
                    "INFO" => self.read_source(key, "QSTI").first().map(|raw| u32_at(raw, 0)).filter(|raw| *raw != 0),
                    "QUST" => self.source_raw_formid(key),
                    _ => None,
                };
                reads.extend(rows.iter().filter_map(|row| classify(row, owner)).map(Read::from));
            }
        }
        Ok(reads)
    }

    fn stopped_quests(&self, quests: &HashMap<String, Vec<FormKey>>) -> Result<HashSet<FormKey>, FnvScriptingError> {
        let mut stopped = HashSet::new();
        for signature in SCRIPT_SIGNATURES {
            for key in self.source_keys(signature)? {
                for text in self.read_source(key, "SCTX") {
                    stopped.extend(stop_quest_targets(&String::from_utf8_lossy(&text)).iter().filter_map(|name| quests.get(name)).flatten().copied());
                }
            }
        }
        Ok(stopped)
    }

    pub(crate) fn legacy_name_tag(&self) -> String {
        legacy_name_tag(&self.config.output_plugin_name)
    }

    pub(crate) fn condition_state_script(&self) -> String {
        state_script_name(&self.legacy_name_tag())
    }

    /// Writes a short or float GLOB, 0 at start, keyed by `key`. Returns its FormID as written and its FormKey.
    pub(super) fn new_global(&mut self, editor_id: &str, float: bool, key: &ConverterKey, records: &mut Vec<crate::target_write::PlacedRawRecord>) -> Result<(u32, FormKey), FnvScriptingError> {
        let setup = |error: String| FnvScriptingError::Setup(format!("{editor_id}: {error}"));
        let key = self.allocate_keyed(key).map_err(setup)?;
        let raw = encode_form_key_for_handle(self.target_handle_id, key, &self.interner).map_err(|error| setup(error.to_string()))?;
        records.push(crate::target_write::PlacedRawRecord {
            signature: "GLOB".into(),
            form_id: raw,
            subrecords: vec![("EDID".into(), zstring(editor_id)), ("FNAM".into(), vec![if float { b'f' } else { b's' }]), ("FLTV".into(), 0f32.to_le_bytes().to_vec())],
            placement: ExistingAuthoringRecordPlacement::TopLevel,
        });
        Ok((raw, key))
    }

    /// A rebuilt station scene loops whether or not anyone listens, so its INFO fragments wait for the player to be tuned to that transmitter.
    pub(super) fn gate_radio_station_fragments(&self, infos: &mut [conv_fnv_scripting::dialogue::TranslatedInfo]) -> Result<(), FnvScriptingError> {
        const GET_IS_ID: u16 = 72;
        const RADIO_TAB: u8 = 7;
        let activators: HashSet<u32> = self.source_keys("TACT")?.into_iter().filter_map(|key| self.source_raw_formid(key)).collect();
        let stations: HashSet<u32> = self.source_keys("QUST")?.into_iter().filter(|key| {
            self.read_source(*key, "CTDA").iter().any(|row| row.len() >= 16 && u16::from_le_bytes([row[8], row[9]]) == GET_IS_ID && activators.contains(&u32_at(row, 12)))
        }).filter_map(|key| self.source_raw_formid(key)).collect();
        // A quest conditioned on a talking activator is not always a station: only Radio-tab lines depend on the tuner.
        let radio_topics: HashSet<u32> = self.source_keys("DIAL")?.into_iter()
            .filter(|key| self.read_source(*key, "DATA").first().and_then(|data| data.first()) == Some(&RADIO_TAB))
            .filter_map(|key| self.source_raw_formid(key)).collect();
        let topic_of = crate::target_write::build_source_info_to_dialogue_index(self.source_handle_id)
            .map_err(|error| FnvScriptingError::Setup(format!("radio station topics: {error}")))?;
        let station_infos: HashSet<String> = self.source_keys("INFO")?.into_iter()
            .filter(|key| self.source_raw_formid(*key).and_then(|raw| topic_of.get(&raw)).is_some_and(|topic| radio_topics.contains(topic)))
            .filter(|key| self.read_source(*key, "QSTI").first().is_some_and(|raw| stations.contains(&u32_at(raw, 0))))
            .filter_map(|key| form_key_to_legacy_str(key, &self.interner).map(|text| text.to_ascii_uppercase()))
            .collect();
        for info in infos.iter_mut().filter(|info| station_infos.contains(&info.source_form_key.to_ascii_uppercase())) {
            if let Some(text) = &info.fragment_psc_text {
                info.fragment_psc_text = Some(conv_fnv_scripting::dialogue::gate_fragments_on_radio_audible(text));
            }
        }
        Ok(())
    }

    fn source_objective_indexes(&self, key: &FormKey) -> HashSet<u32> {
        let Ok(record) = crate::source_read::read_record_relayout_by_form_key(self.source_handle_id, key, &self.schema_source, &self.interner, None) else {
            return HashSet::new();
        };
        record.fields.iter().filter(|field| field.sig.as_str() == "QOBJ").filter_map(|field| match &field.value {
            FieldValue::Int(index) => u32::try_from(*index).ok(),
            FieldValue::Uint(index) => u32::try_from(*index).ok(),
            FieldValue::Bytes(bytes) if bytes.len() >= 4 => Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
            _ => None,
        }).collect()
    }

    /// Writes the GLOBs and the state quest for the source conditions FO4 cannot query, and rewrites stopped quests' read
    /// variables in `translated` as mirrored properties. Returns the state script's source when there is anything to track.
    pub(super) fn prepare_fnv_condition_state(&mut self, translated: &mut [conv_fnv_scripting::TranslatedScript],
        scripts: &super::fnv_script_variable_conditions::VariableScripts) -> Result<Option<String>, FnvScriptingError> {
        if !matches!(self.source, Game::Fnv | Game::Fo3) {
            return Ok(None);
        }
        let reads = self.scan_condition_reads()?;
        let eids = crate::source_read::collect_eid_index(self.source_handle_id, &self.schema_source, &self.interner)
            .map_err(crate::fnv_legacy_scripting::from_run::fnv_read_error)?;
        let mut quest_eids = HashMap::new();
        let mut eid_of = HashMap::new();
        for (eid, key, _) in eids.into_iter().filter(|(_, _, sig)| sig.as_str() == "QUST") {
            let Some(eid) = self.interner.resolve(eid) else { continue };
            let eid_lower = eid.to_ascii_lowercase();
            quest_eids.entry(eid_lower).or_insert_with(Vec::new).push(key);
            eid_of.insert(key, eid.to_string());
        }
        let quest_key = |run: &Self, raw: u32| run.mapper_state.as_ref().and_then(|state| state.options.source_form_key_for_raw_formid(raw, &run.interner));
        let tag = self.legacy_name_tag();
        let script = state_script_name(&tag);
        let mut records = Vec::new();
        let mut state = FnvConditionState::default();

        let stopped = if reads.iter().any(|read| matches!(read, Read::Variable(..))) { self.stopped_quests(&quest_eids)? } else { HashSet::new() };
        for read in &reads {
            let Read::Variable(quest, variable) = *read else { continue };
            let Some(key) = quest_key(self, quest).filter(|key| stopped.contains(key)) else { continue };
            let Some(script) = self.source_script(&key) else { continue };
            let Some(script_text) = form_key_to_legacy_str(script, &self.interner) else { continue };
            let Some((_, names)) = scripts.quest_script(&script_text) else { continue };
            let Some(name) = names.get(&variable).cloned() else { continue };
            let Some(at) = translated.iter().position(|t| t.papyrus_type == conv_fnv_scripting::PapyrusType::Quest && t.source_form_key.eq_ignore_ascii_case(&script_text)) else { continue };
            let quest_eid = eid_of.get(&key).map_or_else(|| format!("{:06X}", key.local), |eid| editor_id_part(eid));
            let Some((text, ty, property)) = mirror_property(&translated[at].psc_text, &name) else { continue };
            let global_key = ConverterKey::new("GLOB.fnv_qv", format_args!("{}|{variable}", self.source_form(key)));
            let (raw, global) = self.new_global(&format!("B21_{tag}_QV_{quest_eid}_{}", editor_id_part(&name)), ty == "Float", &global_key, &mut records)?;
            let target = form_key_to_legacy_str(global, &self.interner).ok_or_else(|| FnvScriptingError::Setup(format!("{global_key}: no FormKey text")))?;
            translated[at].psc_text = text;
            translated[at].properties.push(conv_fnv_scripting::script_synthesizer::TranslatedProperty {
                source_name: property.clone(), papyrus_name: property, papyrus_type: "GlobalVariable".into(), source_form_key: target.clone(), target_form_key: Some(target),
            });
            state.mirrors.insert((quest, variable), raw);
        }

        let mut tracked: BTreeMap<u32, TrackedQuest> = BTreeMap::new();
        let mut objective_indexes: HashMap<FormKey, HashSet<u32>> = HashMap::new();
        let mut globals = Vec::new();
        for read in &reads {
            match *read {
                Read::Crime(at) => {
                    let kind = if at == 0 { "Minor" } else { "Major" };
                    let key = ConverterKey::new("GLOB.fnv_crime", kind);
                    state.crime[at] = Some(self.new_global(&format!("B21_{tag}_{kind}CrimeCount"), false, &key, &mut records)?.0);
                }
                Read::Objective(quest, objective, displayed) => {
                    let Some(key) = quest_key(self, quest) else { continue };
                    let Some(quest_raw) = self.target_of_raw(quest) else { continue };
                    let quest_eid = eid_of.get(&key).map_or_else(|| format!("{:06X}", key.local), |eid| editor_id_part(eid));
                    let suffix = if displayed { "Shown" } else { "Done" };
                    let global_key = ConverterKey::new("GLOB.fnv_obj", format_args!("{}|{objective}|{suffix}", self.source_form(key)));
                    let (raw, _) = self.new_global(&format!("B21_{tag}_Obj_{quest_eid}_{objective}_{suffix}"), false, &global_key, &mut records)?;
                    state.objectives.insert((quest, objective, displayed), raw);
                    // A row may name an objective the quest lacks: the GLOB stays 0, as the GECK read would, and FO4 logs an error if polled.
                    // shortcut: a master's quest (FalloutNV.esm) is not in this run's source, so its objectives go unchecked.
                    let known = objective_indexes.entry(key).or_insert_with(|| self.source_objective_indexes(&key));
                    if known.is_empty() || known.contains(&objective) {
                        tracked.entry(quest).or_insert(TrackedQuest { raw: quest_raw, objectives: Vec::new(), failed: None }).objectives.push((objective, displayed, globals.len()));
                    }
                    globals.push(raw);
                }
                Read::Failed(quest) => {
                    let Some(key) = quest_key(self, quest) else { continue };
                    let Some(quest_raw) = self.target_of_raw(quest) else { continue };
                    let quest_eid = eid_of.get(&key).map_or_else(|| format!("{:06X}", key.local), |eid| editor_id_part(eid));
                    let global_key = ConverterKey::new("GLOB.fnv_failed", self.source_form(key));
                    let (raw, _) = self.new_global(&format!("B21_{tag}_Failed_{quest_eid}"), false, &global_key, &mut records)?;
                    state.failed.insert(quest, raw);
                    tracked.entry(quest).or_insert(TrackedQuest { raw: quest_raw, objectives: Vec::new(), failed: None }).failed = Some(globals.len());
                    globals.push(raw);
                }
                Read::Casino(casino) => {
                    let Some(key) = quest_key(self, casino) else { continue };
                    let Some(name) = self.read_source(key, "EDID").first().map(|raw| editor_id_part(String::from_utf8_lossy(raw).trim_end_matches('\0'))) else { continue };
                    let global_key = ConverterKey::new("GLOB.fnv_casino", self.source_form(key));
                    let (raw, _) = self.new_global(&conv_rules_legacy::creature::minigames::winnings_global(&tag, &name), false, &global_key, &mut records)?;
                    state.casinos.insert(casino, raw);
                }
                Read::Variable(..) => {}
            }
        }
        let source = if tracked.is_empty() && state.crime.iter().all(Option::is_none) {
            None
        } else {
            let setup = |error: String| FnvScriptingError::Setup(format!("{script}: {error}"));
            let key = self.allocate_keyed(&ConverterKey::new("QUST.singleton", "condition_state")).map_err(setup)?;
            let raw = encode_form_key_for_handle(self.target_handle_id, key, &self.interner).map_err(|error| setup(error.to_string()))?;
            let mut dnam = 0x0011u16.to_le_bytes().to_vec();
            dnam.extend([0, 0]);
            dnam.extend(0f32.to_le_bytes());
            dnam.extend([0; 4]);
            let quests: Vec<TrackedQuest> = tracked.into_values().collect();
            records.push(crate::target_write::PlacedRawRecord {
                signature: "QUST".into(),
                form_id: raw,
                subrecords: vec![("EDID".into(), zstring(&script)), ("VMAD".into(), state_vmad(&script, &quests, &globals, state.crime)), ("DNAM".into(), dnam), ("NEXT".into(), Vec::new()), ("ANAM".into(), 0u32.to_le_bytes().to_vec())],
                placement: ExistingAuthoringRecordPlacement::TopLevel,
            });
            Some(state_script_source(&script, &quests, globals.len()))
        };
        crate::target_write::add_placed_raw_records_native(self.target_handle_id, records)
            .map_err(|error| FnvScriptingError::Setup(format!("{script}: add records: {error}")))?;
        self.warnings.push(self.interner.intern(&format!(
            "fnv_condition_state: {} objective, {} quest-failed, {} crime-count, {} casino-winnings and {} stopped-quest variable globals",
            state.objectives.len(), state.failed.len(), state.crime.iter().flatten().count(), state.casinos.len(), state.mirrors.len()
        )));
        self.fnv_condition_state = state;
        Ok(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions};
    use conv_legacy_model::sym::StringInterner;

    fn row(flags: u8, value: f32, function: u16, param1: u32, param2: u32) -> Vec<u8> {
        let mut row = vec![0u8; 28];
        row[0] = flags;
        row[4..8].copy_from_slice(&value.to_le_bytes());
        row[8..10].copy_from_slice(&function.to_le_bytes());
        row[12..16].copy_from_slice(&param1.to_le_bytes());
        row[16..20].copy_from_slice(&param2.to_le_bytes());
        row
    }

    const SPEAKER_LINE: &str = "    Actor akSpeaker = akSpeakerRef as Actor\n";

    fn record(signature: &[u8; 4], form_id: u32, subrecords: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let body: Vec<u8> = subrecords.iter().flat_map(|(sig, data)| [&sig[..], &(data.len() as u16).to_le_bytes(), data].concat()).collect();
        [&signature[..], &(body.len() as u32).to_le_bytes(), &[0; 4], &form_id.to_le_bytes(), &[0; 8], &body].concat()
    }

    fn group(label: [u8; 4], group_type: u32, children: &[Vec<u8>]) -> Vec<u8> {
        let body = children.concat();
        [&b"GRUP"[..], &(body.len() as u32 + 24).to_le_bytes(), &label, &group_type.to_le_bytes(), &[0; 8], &body].concat()
    }

    fn fragment(info: &str) -> conv_fnv_scripting::dialogue::TranslatedInfo {
        conv_fnv_scripting::dialogue::TranslatedInfo {
            source_form_key: info.to_string(),
            fragment_class_name: None,
            fragment_psc_text: Some(SPEAKER_LINE.to_string()),
            fragment_phases: Vec::new(),
            fragment_properties: Vec::new(),
            voice_target_path: String::new(),
            voice_source_path: String::new(),
            authoring_record_payload: None,
            warnings: Vec::new(),
            barter: false,
        }
    }

    fn radio_test_run(game: Game, source: u64) -> crate::run::OwnedRun {
        let target = runtime::plugin_handle_new_native("GateTest.esp", Some("fo4")).unwrap();
        runtime::plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
        create_run(RunParams {
            source: game,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![],
            config: RunConfig { output_plugin_name: "GateTest.esp".to_string(), target_master_names: vec!["Fallout4.esm".to_string()], preserve_source_ids: true, ..Default::default() },
        }).unwrap()
    }

    #[test]
    fn only_radio_tab_lines_of_a_station_quest_wait_for_the_tuner() {
        let dial = |id: u32, tab: u8| record(b"DIAL", id, &[(b"DATA", vec![tab, 0])]);
        let info = |id: u32, quest: u32| record(b"INFO", id, &[(b"QSTI", quest.to_le_bytes().to_vec())]);
        let quest = |id: u32| record(b"QUST", id, &[(b"CTDA", { let mut row = row(0, 1.0, 72, 0x800, 0); row.resize(28, 0); row })]);
        let header = record(b"TES4", 0, &[(b"HEDR", [1.34f32.to_le_bytes(), [0; 4], 0x1000u32.to_le_bytes()].concat())]);
        let topic = |id: u32, tab: u8, child: Vec<u8>| vec![dial(id, tab), group(id.to_le_bytes(), 7, &[child])];
        let radio = [info(0xB00, 0x900), info(0xB03, 0x902), record(b"INFO", 0xB04, &[])].concat();
        let dials = [topic(0xA00, 7, radio), topic(0xA01, 0, info(0xB01, 0x901)), topic(0xA02, 1, info(0xB02, 0x901))].concat();
        let bytes = [header, group(*b"TACT", 0, &[record(b"TACT", 0x800, &[])]), group(*b"QUST", 0, &[quest(0x900), quest(0x901)]), group(*b"DIAL", 0, &dials)].concat();
        for (game, code) in [(Game::Fnv, "fnv"), (Game::Fo3, "fo3")] {
            let source = runtime::plugin_handle_from_bytes_native(&bytes, "GateTest.esm", Some(code), false, None, None, None).unwrap();
            radio_test_run(game, source).with(|run| {
                run.init_mapper_state()?;
                let mut infos = ["000B00:GateTest.esm", "000B01:GateTest.esm", "000B02:GateTest.esm", "000B03:GateTest.esm", "000B04:GateTest.esm"].map(fragment);
                run.gate_radio_station_fragments(&mut infos).unwrap();
                let gated = |at: usize| infos[at].fragment_psc_text.as_deref() != Some(SPEAKER_LINE);
                assert!(gated(0), "a radio line waits for the tuner");
                assert!(!gated(1), "Mr House's Topic-tab conversation does not");
                assert!(!gated(2), "nor his Conversation-tab line");
                assert!(!gated(3), "a different quest on the Radio tab is ungated");
                assert!(!gated(4), "a Radio-tab INFO without QSTI is ungated");
                Ok::<_, RunError>(())
            }).unwrap();
        }
    }

    #[test]
    fn stop_quest_statements_name_their_quests() {
        let text = "begin GameMode\n  if L38Timer >= 3 ; StopQuest Commented\n    StopQuest L38TimerQuest\n  endif\n\tstopquest  VMS01, ; trailing\nend";
        assert_eq!(stop_quest_targets(text), ["l38timerquest", "vms01"]);
        assert!(stop_quest_targets("set StopQuestFlag to 1").is_empty());
    }

    pub(crate) fn assert_compiles(psc: &str) {
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap().to_string_lossy().into_owned();
        let compiled = papyrus_core::compiler::compile_source(psc, std::slice::from_ref(&headers), papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);
    }

    #[test]
    fn a_stopped_quest_variable_becomes_a_mirrored_property() {
        let psc = "Scriptname B21_S_14B095 extends Quest Conditional\n\nInt Property bSterilize Auto Conditional\nObjectReference Property rDoor Auto\nFloat Property fTimer Auto Const\nFunction Touch()\n\tbSterilize = 2\nEndFunction\n";
        let (text, ty, global) = mirror_property(psc, "bsterilize").unwrap();
        assert_eq!((ty, global.as_str()), ("Int", "B21MirrorGlobal_bSterilize"));
        assert!(text.contains("Int B21Mirror_bSterilize\nGlobalVariable Property B21MirrorGlobal_bSterilize Auto Const\nInt Property bSterilize\n\tInt Function Get()"));
        assert!(text.contains("\t\tB21MirrorGlobal_bSterilize.SetValue(aValue as Float)\n"));
        assert!(!text.contains("Int Property bSterilize Auto") && !text.contains("GetFormFromFile"));
        assert!(text.contains("ObjectReference Property rDoor Auto\n"));
        assert_compiles(&text);
        // Only mutable Int/Float/Bool auto properties mirror.
        assert!(mirror_property(psc, "rDoor").is_none());
        assert!(mirror_property(psc, "fTimer").is_none());
    }

    #[test]
    fn condition_globals_keep_their_ids_from_run_to_run() {
        use conv_core::converter_ids::{ConverterIds, Registry};
        let header = record(b"TES4", 0, &[(b"HEDR", [1.34f32.to_le_bytes(), [0; 4], 0x1000u32.to_le_bytes()].concat())]);
        let quest = record(b"QUST", 0x900, &[(b"EDID", b"TestQuest\0".to_vec()), (b"CTDA", row(0, 1.0, 117, 0, 0)), (b"CTDA", row(0, 1.0, 420, 0, 10))]);
        let bytes = [header, group(*b"QUST", 0, &[quest])].concat();
        let convert = |registry: std::sync::Arc<Registry>, ahead: bool| {
            let source = runtime::plugin_handle_from_bytes_native(&bytes, "GateTest.esm", Some("fnv"), false, None, None, None).unwrap();
            radio_test_run(Game::Fnv, source).with(|run| {
                run.init_mapper_state()?;
                let state = run.mapper_state.as_mut().unwrap();
                state.next_object_id = registry.cursor_start("GateTest.esp");
                state.converter_ids = ConverterIds::new(registry.clone());
                let (source_quest, target_quest) = (FormKey { plugin: run.interner.intern("GateTest.esm"), local: 0x900 }, FormKey { plugin: run.interner.intern("GateTest.esp"), local: 0x900 });
                state.source_to_target.insert(source_quest, target_quest);
                if ahead {
                    run.allocate_keyed(&ConverterKey::new("GLOB.test", "ahead")).unwrap();
                }
                let script = run.prepare_fnv_condition_state(&mut [], &super::super::fnv_script_variable_conditions::VariableScripts::new(&[], &[])).unwrap().unwrap();
                assert!(!script.contains("GetFormFromFile"), "{script}");
                assert_compiles(&script);
                let quest = runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(run.target_handle_id, "QUST", "B21_GateTest_ConditionState").unwrap().unwrap();
                let subs = runtime::plugin_handle_record_subrecords_no_py(run.target_handle_id, 0x0100_0000 | quest).unwrap().unwrap();
                let vmad = subs.iter().find(|(sig, ..)| sig == "VMAD").map(|(_, data, _)| Vmad::parse(data, (conv_codecs::Game::Fo4, *b"QUST")).unwrap()).unwrap();
                let state = &run.fnv_condition_state;
                let globals = (state.objectives.values().copied().collect::<Vec<_>>(), state.crime);
                let resolved = run.mapper_state.as_ref().unwrap().converter_ids.resolved().to_vec();
                Ok::<_, RunError>((quest, globals, vmad, resolved))
            }).unwrap()
        };
        let (quest, (objectives, crime), vmad, resolved) = convert(std::sync::Arc::new(Registry::default()), false);
        assert_eq!(objectives.len(), 1);
        let property = |name: &str| vmad.scripts[0].properties.iter().find(|p| p.name == name.as_bytes()).map(|p| p.value.clone());
        assert_eq!(property("Globals0"), Some(VmadValue::ObjectArray(vec![vmad_object(objectives[0])])));
        assert_eq!(property("Quests0"), Some(VmadValue::ObjectArray(vec![vmad_object(0x0100_0900)])));
        assert_eq!(property("MajorCrime"), Some(VmadValue::Object(vmad_object(crime[1].unwrap()))));
        assert_eq!(property("MinorCrime"), None);
        let registry = std::sync::Arc::new(Registry::from_entries(resolved).unwrap());
        let (again, (objectives_again, crime_again), _, _) = convert(registry, true);
        assert_eq!((again, objectives_again, crime_again), (quest, objectives, crime));
    }

    #[test]
    fn objective_crime_and_mirrored_variable_rows_read_their_globals() {
        let mut state = FnvConditionState::default();
        state.objectives.insert((0x0015_ECC9, 75, false), 0x0100_0800);
        state.objectives.insert((0x0015_ECC9, 75, true), 0x0100_0801);
        state.crime[1] = Some(0x0100_0802);
        state.mirrors.insert((0x0014_B095, 4), 0x0100_0803);
        state.failed.insert(0x0600_874C, 0x0100_0804);
        assert_eq!(state.global_for(&row(0, 0.0, 8549, 0x0600_874C, 0), None), Some(0x0100_0804), "JohnnyGuitar GetQuestFailed reads the quest's failed GLOB");
        assert_eq!(state.global_for(&row(0, 0.0, 8549, 0x0600_874D, 0), None), None);
        assert!(FnvConditionState::reads(8549));
        state.casinos.insert(0x0011_8FD7, 0x0100_0805);
        assert_eq!(state.global_for(&row(0, 1.0, 610, 0x0011_8FD7, 0), None), Some(0x0100_0805), "GetCasinoWinningStage reads that casino's level");
        assert_eq!(state.global_for(&row(0, 1.0, 420, 0x0015_ECC9, 75), None), Some(0x0100_0800));
        assert_eq!(state.global_for(&row(0, 1.0, 421, 0, 75), Some(0x0015_ECC9)), Some(0x0100_0801), "a null quest reads the owner");
        assert_eq!(state.global_for(&row(0, 1.0, 117, 0, 0), None), Some(0x0100_0802));
        assert_eq!(state.global_for(&row(0, 1.0, 116, 0, 0), None), None);
        assert_eq!(state.global_for(&row(0, 1.0, 79, 0x0014_B095, 4), None), Some(0x0100_0803));
        assert_eq!(state.global_for(&row(0, 1.0, 79, 0x0014_B095, 5), None), None, "other variables keep GetVMQuestVariable");
        assert!(FnvConditionState::reads(420) && FnvConditionState::reads(116) && !FnvConditionState::reads(79));

        let interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(std::iter::empty(), MapperOptions { output_plugin_name: "FalloutNV.esm".into(), source_plugin_name: "FalloutNV.esm".into(),
            target_master_names: vec!["Fallout4.esm".into()], preserve_source_ids: true, ..MapperOptions::default() }, &interner);
        let lowered = global_row(&row(1 << 5 | 0x01, 1.0, 420, 0x0015_ECC9, 75), 0x0100_0800, &mut mapper).unwrap();
        let bytes = hex::decode(lowered[0]["CTDA"]["hex"].as_str().unwrap()).unwrap();
        assert_eq!(bytes.len(), 32);
        assert_eq!((bytes[0], u16_at(&bytes, 8), u32_at(&bytes, 12), u32_at(&bytes, 16), u32_at(&bytes, 20)), (1 << 5 | 0x01, 74, 0x0100_0800, 0, 0));
        assert_eq!(f32::from_le_bytes(bytes[4..8].try_into().unwrap()), 1.0);
    }

    #[test]
    fn a_quest_vmad_binds_the_script_with_its_object_properties() {
        let vmad = quest_vmad("B21_FNV_Runner", vec![("Weap".into(), VmadValue::Object(vmad_object(0x0100_0ABC)))]);
        assert_eq!(&vmad[..6], &[6, 0, 2, 0, 1, 0]);
        let property = vmad.windows(4).position(|window| window == b"Weap").unwrap();
        assert_eq!(&vmad[property + 4..property + 6], &[1, 1]);
        assert_eq!(&vmad[property + 6..property + 12], &[0, 0, 0xFF, 0xFF, 0xBC, 0x0A]);
        // header 6, script name 2+14, flags 1, property count 2, property 2+4+2+8, fragment tail 7.
        assert_eq!(vmad.len(), 6 + 16 + 1 + 2 + 16 + 7);
        assert_eq!(&vmad[vmad.len() - 7..], &[2, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn the_state_script_tracks_each_objective_and_chunks_its_arrays() {
        let quests = [TrackedQuest { raw: 0x0015_ECC9, objectives: vec![(75, false, 0), (75, true, 1)], failed: Some(2) }];
        let source = state_script_source("B21_FNV_ConditionState", &quests, 3);
        assert!(source.starts_with("Scriptname B21_FNV_ConditionState extends Quest Hidden\n"));
        assert!(source.contains("Quest[] Property Quests0 Auto Const\nGlobalVariable[] Property Globals0 Auto Const\nBool[] Values0\n"));
        assert!(source.contains("GlobalVariable Property MinorCrime Auto Const\nGlobalVariable Property MajorCrime Auto Const\n"));
        assert!(source.contains("\t\tSetFlag(0, akQuest.IsObjectiveCompleted(75))\n\t\tSetFlag(1, akQuest.IsObjectiveDisplayed(75))\n"));
        assert!(source.contains("\t\tSetFlag(2, Fusion:JohnnyGuitar.GetQuestFailed(akQuest))\n"));
        assert!(source.contains("\t\t\tGlobals0[aiGlobal - 0].SetValue(abValue as Float)\n"));
        assert!(!source.contains("GLOBAL") && !source.contains("ELEMENT") && !source.contains("GetFormFromFile"));
        let tracked = [TrackedQuest { raw: 0x0015_ECC9, objectives: vec![(75, false, 0)], failed: None }];
        let big = state_script_source("B21_P_ConditionState", &tracked, 130);
        assert!(big.contains("\tValues0 = new Bool[128]\n\tValues1 = new Bool[2]\n") && big.contains("\tElseIf aiGlobal < 256\n\t\tIf Values1[aiGlobal - 128] != abValue\n"));
        assert!(big.contains("\t\t\tGlobals1[aiGlobal - 128].SetValue(abValue as Float)\n"));
        assert_compiles(&big);
        assert_compiles(&state_script_source("B21_TestCrimeOnly", &[], 0));
        let master = [TrackedQuest { raw: 0x0115_1403, objectives: Vec::new(), failed: Some(0) }];
        let vmad = Vmad::parse(&state_vmad("B21_Long15_ConditionState", &master, &[0x0200_0800], [None, Some(0x0200_0801)]), (conv_codecs::Game::Fo4, *b"QUST")).unwrap();
        let properties: Vec<_> = vmad.scripts[0].properties.iter().map(|p| (String::from_utf8_lossy(&p.name).into_owned(), p.value.clone())).collect();
        assert_eq!(properties, [
            ("Quests0".to_string(), VmadValue::ObjectArray(vec![vmad_object(0x0115_1403)])),
            ("Globals0".to_string(), VmadValue::ObjectArray(vec![vmad_object(0x0200_0800)])),
            ("MajorCrime".to_string(), VmadValue::Object(vmad_object(0x0200_0801))),
        ]);
        assert!(matches!(vmad.tail, Tail::Fragments(Fragments::Quest(_))));
    }

    #[test]
    fn generated_names_follow_the_output_plugin() {
        assert_eq!(legacy_name_tag("FNV.esm"), "FNV");
        assert_eq!(legacy_name_tag("FO3.esm"), "FO3");
        assert_eq!(state_script_name(&legacy_name_tag("FNV.esm")), "B21_FNV_ConditionState");
        assert_eq!(state_script_name(&legacy_name_tag("FO3.esm")), "B21_FO3_ConditionState");
        assert_eq!(legacy_name_tag("My Port-1.esp"), "MyPort1");
        let tag = legacy_name_tag("WAP F4NV Recharger Weaponry - Main file.esp");
        assert_eq!(tag.len(), 19);
        assert!(tag.starts_with("WAPF4NVRecharg_"), "{tag}");
        assert_eq!(state_script_name(&tag).len(), 38);
        assert!(format!("B21_{tag}_Runner").len() <= 38);
    }
}
