use std::collections::HashSet;

use serde_json::Value;
#[cfg(test)]
use serde_json::json;

use super::form_keys::object_id_from_form_key;
use super::naming::{standalone_script_name, topic_info_fragment_name};
use super::quest::{extract_first_event_body, field_value, filtered_payload};
use super::voice::{fnv_to_fo4_voice_path, fnv_voice_source_path};
use super::{FnvScriptContext, TranslateError, translate_to_papyrus};

#[path = "dialogue_ir.rs"]
pub mod ir;
pub use ir::{
    DialogueLowerError, DialogueResponseIr, HostageGreetingProjection, LoweredInfo, LoweredTopic,
    VoiceManifestRequest, VoiceResolution, lower_dial_topic, lower_hostage_greeting_info_record,
    lower_hostage_greeting_projection, lower_hostage_greeting_topic, lower_info_record,
    response_transcripts,
};

#[derive(Debug, Clone)]
pub struct DialogueGroup {
    pub quest_owner_form_key: String,
    pub topics: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InfoFragmentPhase {
    Begin,
    End,
}

impl InfoFragmentPhase {
    pub fn psc_function_name(self) -> &'static str {
        match self {
            Self::Begin => "Fragment_Begin",
            Self::End => "Fragment_End",
        }
    }

    pub fn vmad_flag(self) -> u8 {
        match self {
            Self::Begin => 1,
            Self::End => 2,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TranslatedInfo {
    pub source_form_key: String,
    pub fragment_class_name: Option<String>,
    /// Papyrus `.psc` source text (None when the INFO has no SCTX).
    pub fragment_psc_text: Option<String>,
    pub fragment_phases: Vec<InfoFragmentPhase>,
    pub fragment_properties: Vec<InfoFragmentProperty>,
    pub voice_target_path: String,
    pub voice_source_path: String,
    pub authoring_record_payload: Option<Value>,
    pub warnings: Vec<String>,
    /// The result script opened the speaker's barter menu, so the INFO runs FO4's `VendorInfoScript`, which is how
    /// dialogue menus (XDI) know a barter topic.
    pub barter: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoFragmentProperty {
    pub name: String,
    pub papyrus_type: String,
    pub source_form_key: String,
}

pub fn group_dial_records(dial_records: &[Value]) -> Vec<DialogueGroup> {
    let mut map: indexmap::IndexMap<String, Vec<Value>> = indexmap::IndexMap::new();
    for record in dial_records {
        for owner in record_field_strings(record, "QSTI") {
            map.entry(owner).or_default().push(record.clone());
        }
    }
    map.into_iter()
        .map(|(quest_owner_form_key, topics)| DialogueGroup {
            quest_owner_form_key,
            topics,
        })
        .collect()
}

/// Drops `__source_form_key` and the `SCTX`/`VTCK`/`VMAD`/`VirtualMachineAdapter` fields the legacy scripting layer owns,
/// then lowers the FNV DIAL layout to FO4 (see `lower_dial_fields`).
pub fn dial_payload(record: &Value) -> Result<Value, String> {
    let mut payload = match record {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                if key == "__source_form_key" {
                    continue;
                }
                out.insert(key.clone(), value.clone());
            }
            Value::Object(out)
        }
        _ => return Ok(record.clone()),
    };

    if let Some(fields) = payload
        .as_object_mut()
        .and_then(|m| m.get_mut("fields"))
        .and_then(|v| v.as_array_mut())
    {
        let dropped: HashSet<&'static str> = ["SCTX", "VTCK", "VMAD", "VirtualMachineAdapter"]
            .into_iter()
            .collect();
        fields.retain(|entry| match entry.as_object() {
            Some(obj) if obj.len() == 1 => {
                let key = obj.keys().next().map(|s| s.as_str()).unwrap_or("");
                !dropped.contains(key)
            }
            _ => false, // Non-object or multi-key entries are dropped.
        });
        lower_dial_fields(fields)?;
    }
    Ok(payload)
}

/// FNV DIAL is `EDID QSTI* INFC/INFX* QSTR* FULL PNAM TDUM DATA`; FO4 DIAL is `EDID FULL PNAM QNAM DATA`.
/// The last QSTI is the owner the deferred topology places the topic under, so it becomes QNAM; FO4
/// has one owner, so the other QSTIs go. QSTR, INFC/INFX and TDUM have no FO4 DIAL slot.
fn lower_dial_fields(fields: &mut Vec<Value>) -> Result<(), String> {
    let owner = fields.iter().rev().find_map(|field| field.get("QSTI")).cloned();
    let editor_id = fields.iter().find_map(|field| field.get("EDID")).and_then(Value::as_str).unwrap_or("").to_string();
    let (topic_data, subtype_name) = ir::fo4_topic_data(&editor_id);
    let mut lowered = Vec::with_capacity(fields.len());
    for mut field in fields.drain(..) {
        let Some((sig, value)) = field.as_object_mut().and_then(|entry| entry.iter_mut().next()) else {
            continue;
        };
        match sig.as_str() {
            "QSTI" | "QSTR" | "INFC" | "INFX" | "TDUM" => continue,
            "QNAM" | "BNAM" | "KNAM" | "INOM" | "INOA" => *value = form_link_value(value, sig)?,
            "DATA" => *value = serde_json::json!({ "raw_hex": hex::encode_upper(topic_data) }),
            _ => {}
        }
        let is_data = field.get("DATA").is_some();
        if is_data && let Some(owner) = &owner {
            lowered.push(serde_json::json!({ "QNAM": form_link_value(owner, "QSTI")? }));
        }
        lowered.push(field);
        if is_data {
            lowered.push(serde_json::json!({ "SNAM": { "raw_hex": hex::encode_upper(subtype_name) } }));
        }
    }
    if let Some(owner) = owner.filter(|_| !lowered.iter().any(|field| field.get("QNAM").is_some())) {
        lowered.push(serde_json::json!({ "QNAM": form_link_value(&owner, "QSTI")? }));
    }
    *fields = lowered;
    Ok(())
}

/// Each DIAL is re-emitted without its dialogue-script subrecords; a DIAL that cannot be lowered is skipped.
pub fn accumulate_dial_records(
    ctx: &mut super::FnvLegacyScriptingContext,
    dial_records: &[(Value, String)],
) {
    for (record, form_key) in dial_records {
        match dial_payload(record) {
            Ok(payload) => ctx.translated_record_payloads.push(super::TranslatedRecordPayload {
                source_form_key: form_key.clone(),
                signature: "DIAL".into(),
                translated_record: payload,
                warnings: Vec::new(),
            }),
            Err(reason) => ctx.skipped_records.push(("DIAL".into(), form_key.clone(), reason)),
        }
    }
}

pub fn translate_info_record(
    record: &Value,
    mod_prefix: &str,
    source_plugin: &str,
    strict: bool,
    source_form_key: &str,
) -> Result<TranslatedInfo, TranslateError> {
    let short_form_id = object_id_from_form_key(source_form_key);

    let resolved_voice_type = extract_voice_type(record);
    let voice_type = resolved_voice_type
        .clone()
        .unwrap_or_else(|| format!("UNRESOLVED_{short_form_id}"));

    let voice_target =
        fnv_to_fo4_voice_path(mod_prefix, source_plugin, &voice_type, &short_form_id);
    let voice_source = fnv_voice_source_path(source_plugin, &voice_type, &short_form_id);

    if record.get("__source_form_symbols").is_some() {
        let scripts = collect_info_script_fragments(record)?;
        return translate_corpus_info_record(record, mod_prefix, strict, source_form_key, scripts, voice_target, voice_source);
    }
    let scripts = info_script_fragments(record)?;
    let fragment_properties = info_fragment_properties(record, mod_prefix, &scripts)?;
    let (fragment_class_name, fragment_psc_text, fragment_phases) = if scripts.is_empty() {
        (None, None, Vec::new())
    } else {
        let class_name = topic_info_fragment_name(mod_prefix, &short_form_id);
        let ctx =
            FnvScriptContext::load_for_exact_slice_record("INFO", source_form_key, mod_prefix)
                .map_err(|e| TranslateError::Semantic(format!("load ctx: {e}")))?;
        let mut translated = Vec::with_capacity(scripts.len());
        for (phase, source) in scripts {
            let normalized_source = normalize_info_fragment_source(&source);
            let wrapped = format!("begin GameMode\n{normalized_source}\nend\n");
            let papyrus = translate_to_papyrus(&wrapped, &ctx, &class_name, "TopicInfo")?;
            translated.push((phase, extract_first_event_body(&papyrus)));
        }
        let phases = translated.iter().map(|(phase, _)| *phase).collect();
        let psc_text = build_info_psc(&class_name, &fragment_properties, &translated);
        (Some(class_name), Some(psc_text), phases)
    };

    let mut payload = build_info_payload(record, fragment_class_name.as_deref(), strict);
    lower_response_rows(&mut payload, source_form_key)?;
    lower_info_fields(&mut payload)
        .map_err(|reason| TranslateError::Semantic(format!("INFO {source_form_key}: {reason}")))?;

    Ok(TranslatedInfo {
        source_form_key: source_form_key.to_string(),
        fragment_class_name: fragment_class_name.clone(),
        fragment_psc_text,
        fragment_phases,
        fragment_properties,
        voice_target_path: voice_target,
        voice_source_path: voice_source,
        authoring_record_payload: Some(payload),
        warnings: Vec::new(),
        barter: false,
    })
}

/// Returns early from every fragment unless the player's radio is on and tuned to the speaking transmitter.
/// `B21_LotW_Script.GetRadioFrequency` reads the ref's extra data, so it works while the transmitter's cell is unloaded.
/// Converted stations sit 0.1 MHz apart and the Pip-Boy tunes the exact frequency.
pub fn gate_fragments_on_radio_audible(psc: &str) -> String {
    const SPEAKER_LINE: &str = "    Actor akSpeaker = akSpeakerRef as Actor\n";
    const GUARD: &str = "    If Fusion:Geck.Eval(Game.GetPlayer(), \"IsPlayerRadioOn\") == 0.0 || Math.Abs(Fusion:Geck.Eval(Game.GetPlayer(), \"GetPlayerRadioFrequency\") - B21_LotW_Script.GetRadioFrequency(akSpeakerRef)) > 0.05\n        Return\n    EndIf\n";
    psc.replace(SPEAKER_LINE, &format!("{SPEAKER_LINE}{GUARD}"))
}

fn build_info_psc(
    class_name: &str,
    properties: &[InfoFragmentProperty],
    fragments: &[(InfoFragmentPhase, String)],
) -> String {
    let mut out = format!("ScriptName {class_name} extends TopicInfo\n\n");
    for property in properties {
        out.push_str(&format!(
            "{} Property {} Auto Const\n",
            property.papyrus_type, property.name
        ));
    }
    if !properties.is_empty() {
        out.push('\n');
    }
    for (phase, body) in fragments {
        out.push_str(&format!("Function {}()\n", phase.psc_function_name()));
        for line in body.lines() {
            if line.trim().is_empty() {
                out.push('\n');
            } else if line.starts_with("    ") {
                out.push_str(line);
                out.push('\n');
            } else {
                out.push_str(&format!("    {}\n", line.trim_start()));
            }
        }
        out.push_str("EndFunction\n\n");
    }
    out.trim_end().to_string() + "\n"
}

fn build_info_payload(record: &Value, _fragment_class_name: Option<&str>, _strict: bool) -> Value {
    let drop_fields: HashSet<&str> = [
        "SCHR",
        "SCDA",
        "SCTX",
        "SCRO",
        "SCRV",
        "SLSD",
        "SCVR",
        "NEXT",
        "ScriptBegins",
        "ScriptEnds",
        "VTCK",
        "VMAD",
        "VirtualMachineAdapter",
        // FNV-only INFO subrecords with no FO4 slot: the owner is the parent DIAL's QNAM, add-topics (NAME) and choices
        // (TCLT/TCLF/TCFU) are FO4 scene/dialogue-view links, and SNDD/KNAM have no counterpart.
        "QSTI",
        "NAME",
        "TCLT",
        "TCLF",
        "TCFU",
        "SNDD",
        "KNAM",
        // FNV DNAM is the speech-challenge enum; FO4 DNAM is a Shared INFO FormID.
        "DNAM",
    ]
    .into_iter()
    .collect();
    filtered_payload(record, &drop_fields)
}

/// FO4 INFO FormID subrecords the FNV source shares by signature and meaning.
const INFO_FORM_LINKS: [&str; 5] = ["TPIC", "PNAM", "ANAM", "SNAM", "LNAM"];

/// The source read renders FormKeys as `ObjectID:Plugin` strings; the FO4 authoring writer only accepts
/// `{"reference": {...}}` objects (or a null integer) for FormID subrecords. FNV DATA becomes FO4 ENAM.
fn lower_info_fields(payload: &mut Value) -> Result<(), String> {
    let Some(fields) = payload.get_mut("fields").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for field in fields.iter_mut() {
        let Some((sig, value)) = field.as_object_mut().and_then(|entry| entry.iter_mut().next()) else {
            continue;
        };
        if INFO_FORM_LINKS.contains(&sig.as_str()) {
            *value = form_link_value(value, sig)?;
        } else if sig == "DATA" {
            let (flags_1, flags_2) = fnv_info_data_flags(value).ok_or("DATA has no flags_1/flags_2")?;
            let (flags, reset_hours) = ir::fo4_info_response_flags(flags_1, flags_2);
            *field = serde_json::json!({ "ENAM": { "flags": flags, "reset_hours": reset_hours } });
        }
    }
    Ok(())
}

/// A FormID (string) or FormID array (list of strings) value; anything else is already authoring-shaped.
fn form_link_value(value: &Value, sig: &str) -> Result<Value, String> {
    match value {
        Value::String(form_key) => form_link(form_key, sig),
        Value::Array(items) => items.iter().map(|item| form_link_value(item, sig)).collect::<Result<_, _>>().map(Value::Array),
        _ => Ok(value.clone()),
    }
}

fn form_link(form_key: &str, sig: &str) -> Result<Value, String> {
    let (object_id, _) = form_key.split_once(':').ok_or_else(|| format!("{sig} {form_key} is not ObjectID:Plugin"))?;
    if u32::from_str_radix(object_id.trim(), 16) == Ok(0) {
        return Ok(0.into());
    }
    super::quest::parse_authoring_form_reference(form_key, sig).map_err(|error| error.to_string())
}

/// FNV DATA is `type, next_speaker, flags_1, flags_2` (u8 each), parsed or raw-hex.
fn fnv_info_data_flags(value: &Value) -> Option<(u8, u8)> {
    if let Some(hex) = value.get("hex").and_then(Value::as_str) {
        let bytes = hex::decode(hex).ok()?;
        return Some((*bytes.get(2)?, bytes.get(3).copied().unwrap_or(0)));
    }
    let flag = |name| value.get(name).and_then(Value::as_u64).and_then(|v| u8::try_from(v).ok());
    Some((flag("flags_1")?, flag("flags_2").unwrap_or(0)))
}

/// Source INFO CTDA rows are raw 28-byte FNV/FO3 conditions: the run's source game's function ids (`family`),
/// source-relative FormIDs (master index 00 is Fallout4.esm in the output). Each becomes a 32-byte FO4 row with
/// remapped refs; an INFO whose condition cannot be lowered is skipped whole, since dropping one condition widens it.
pub fn lower_translated_info_conditions(
    ctx: &mut super::FnvLegacyScriptingContext,
    family: super::fnv_conditions::LegacyConditionFamily,
    mapper: &mut crate::formkey_mapper::FormKeyMapper<'_>,
) {
    let mut skipped = Vec::new();
    ctx.translated_record_payloads.retain_mut(|payload| {
        if payload.signature != "INFO" {
            return true;
        }
        let Err(reason) = lower_info_conditions(&mut payload.translated_record, family, mapper) else {
            return true;
        };
        skipped.push((payload.source_form_key.clone(), reason));
        false
    });
    for (source_form_key, reason) in skipped {
        ctx.translated_infos.retain(|info| info.source_form_key != source_form_key);
        ctx.skipped_records.push(("INFO".into(), source_form_key, reason));
    }
}

fn lower_info_conditions(
    payload: &mut Value,
    family: super::fnv_conditions::LegacyConditionFamily,
    mapper: &mut crate::formkey_mapper::FormKeyMapper<'_>,
) -> Result<(), String> {
    use super::fnv_conditions::normalize_legacy_condition_value;
    use crate::record::FieldValue;
    let Some(fields) = payload.get_mut("fields").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    resolve_response_sounds(fields, mapper)?;
    for (index, ctda) in fields.iter_mut().filter_map(|field| field.get_mut("CTDA")).enumerate() {
        let bytes = super::quest_ir::raw_bytes(ctda).ok_or_else(|| format!("CTDA {index} is not raw bytes"))?;
        let (lowered, _) = normalize_legacy_condition_value(&FieldValue::Bytes(bytes.into_iter().collect()), family, mapper)
            .map_err(|error| format!("CTDA {index}: {error:?}"))?;
        let FieldValue::Bytes(bytes) = lowered else {
            return Err(format!("CTDA {index} did not lower to raw bytes"));
        };
        *ctda = serde_json::json!({ "raw_hex": hex::encode_upper(bytes) });
    }
    Ok(())
}

/// The two games never show a line's `{notes for the voice actor}`; FO4 would. Some notes close with `)` or twice.
fn without_actor_notes(text: &str) -> String {
    if !text.contains('{') {
        return text.to_string();
    }
    let mut spoken = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, note)) = rest.split_once('{') {
        spoken.push_str(before);
        let own = note.find('{').unwrap_or(note.len());
        rest = match note[..own].find('}').or_else(|| note[..own].find(')')) {
            Some(end) => note[end + 1..].trim_start_matches('}'),
            None => note,
        };
        if spoken.is_empty() || spoken.ends_with(' ') {
            rest = rest.trim_start_matches(' ');
        }
    }
    spoken.push_str(rest);
    // A line that is nothing but a note is still voiced, so it keeps a text.
    if spoken.trim().is_empty() { " ".to_string() } else { spoken.trim_end().to_string() }
}

/// FNV/FO3 response rows are `TRDT NAM1 NAM2 NAM3 [SNAM] [LNAM]`; FO4 rows are
/// `TRDA NAM1 NAM2 NAM3 NAM4 [SNAM] [LNAM]`. FO4 has no TRDT, so the source bytes must be re-laid out.
fn lower_response_rows(payload: &mut Value, source_form_key: &str) -> Result<(), TranslateError> {
    let source_plugin = source_form_key.rsplit_once(':').map_or("", |(_, plugin)| plugin.trim());
    let Some(fields) = payload.get_mut("fields").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let mut lowered = Vec::with_capacity(fields.len());
    for field in fields.drain(..) {
        if let Some(trdt) = field.get("TRDT") {
            let trda = fo4_response_data(trdt, source_plugin)
                .map_err(|reason| TranslateError::Semantic(format!("INFO {source_form_key} TRDT: {reason}")))?;
            lowered.push(serde_json::json!({ "TRDA": trda }));
        } else {
            let is_nam3 = field.get("NAM3").is_some();
            let mut field = field;
            if let Some(Value::String(text)) = field.get_mut("NAM1") {
                *text = without_actor_notes(text);
            }
            lowered.push(field);
            if is_nam3 {
                lowered.push(serde_json::json!({ "NAM4": "" }));
            }
        }
    }
    *fields = lowered;
    Ok(())
}

const RAW_SOUND_KEY: &str = "__source_sound_raw";

/// Names the plugin of each TRDA sound that kept its source FormID's master index ([`RAW_SOUND_KEY`]); a sound whose
/// index names no master of the source plugin fails the INFO.
fn resolve_response_sounds(fields: &mut [Value], mapper: &crate::formkey_mapper::FormKeyMapper<'_>) -> Result<(), String> {
    for trda in fields.iter_mut().filter_map(|field| field.get_mut("TRDA")).filter_map(Value::as_object_mut) {
        let Some(raw) = trda.remove(RAW_SOUND_KEY).and_then(|raw| raw.as_u64()).and_then(|raw| u32::try_from(raw).ok()) else { continue };
        let Some((plugin, object_id)) = mapper.source_plugin_and_id_for_raw_formid(raw) else {
            return Err(format!("TRDT: sound {raw:08X} names a master the source plugin does not have"));
        };
        trda.insert("sound_file".into(), serde_json::json!({ "reference": { "plugin": plugin, "object_id": format!("{object_id:06X}") } }));
    }
    Ok(())
}

/// FNV TRDT (24 bytes): emotion type u32 @0, emotion value i32 @4, response number u8 @12,
/// SOUN u32 @16, use-emotion-animation u8 @20. FO4 TRDA (20 bytes): emotion KYWD @0,
/// response number u8 @4, SNDR @5, unknown u8 @9, interrupt % u16 @10, camera target/location aliases i32 @12/@16.
fn fo4_response_data(trdt: &Value, source_plugin: &str) -> Result<Value, String> {
    let hex = trdt
        .get("hex")
        .and_then(Value::as_str)
        .filter(|_| trdt.get("encoding").and_then(Value::as_str) == Some("raw-bytes-hex"))
        .ok_or("expected raw-bytes-hex payload")?;
    let bytes = hex::decode(hex).map_err(|error| format!("bad hex: {error}"))?;
    // FO3 rows end before the sound (16 bytes) or before use-emotion-animation (20 bytes).
    if ![16, 20, 24].contains(&bytes.len()) {
        return Err(format!("expected 16, 20 or 24 bytes, found {}", bytes.len()));
    }
    let emotion_type = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let sound = bytes.get(16..20).map_or(0, |sound| u32::from_le_bytes(sound.try_into().unwrap()));
    let mut trda = serde_json::Map::new();
    trda.insert(
        "emotion".into(),
        serde_json::json!({ "reference": { "plugin": "Fallout4.esm", "object_id": format!("{:06X}", ir::emotion_keyword(emotion_type)) } }),
    );
    trda.insert("response_number".into(), bytes[12].into());
    if sound != 0 {
        trda.insert(
            "sound_file".into(),
            serde_json::json!({ "reference": { "plugin": source_plugin, "object_id": format!("{:06X}", sound & 0x00FF_FFFF) } }),
        );
        // A merged base-game source has no masters (high byte 0). A user mod's FormIDs carry the mod's own master
        // index, which only the mapper knows: [`resolve_response_sounds`] names the plugin once it runs.
        if sound >> 24 != 0 {
            trda.insert(RAW_SOUND_KEY.into(), sound.into());
        }
    }
    // Every sampled vanilla Fallout4.esm TRDA stores 1 here.
    trda.insert("unknown_u8_3".into(), 1.into());
    trda.insert("interrupt_percentage".into(), 0.into());
    trda.insert("camera_target_alias".into(), (-1).into());
    trda.insert("camera_location_alias".into(), (-1).into());
    Ok(Value::Object(trda))
}

fn extract_voice_type(record: &Value) -> Option<String> {
    if let Some(resolved) = record
        .get("__target_voice_folder")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    {
        return Some(resolved.to_string());
    }
    if let Some(fields) = record.get("fields").and_then(|f| f.as_array()) {
        for field in fields {
            if let Some(vtck) = field_value(field, "VTCK") {
                if let Some(s) = vtck.as_str() {
                    return Some(s.to_string());
                }
                if let Some(obj) = vtck.as_object() {
                    if let Some(vt) = obj.get("voice_type").and_then(|v| v.as_str()) {
                        return Some(vt.to_string());
                    }
                }
            }
        }
    }
    None
}

fn record_field_strings(record: &Value, sig: &str) -> Vec<String> {
    record
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|field| field_value(field, sig).and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

fn info_script_fragments(
    record: &Value,
) -> Result<Vec<(InfoFragmentPhase, String)>, TranslateError> {
    let fragments = collect_info_script_fragments(record)?;
    for phase in [InfoFragmentPhase::Begin, InfoFragmentPhase::End] {
        if fragments
            .iter()
            .filter(|(found, _)| *found == phase)
            .count()
            > 1
        {
            return Err(TranslateError::Semantic(format!(
                "INFO contains multiple {:?} result scripts; FO4 has one fragment slot per phase",
                phase
            )));
        }
    }
    Ok(fragments)
}

/// Every Begin/End result-script source of an INFO, in phase order (a phase may repeat).
fn collect_info_script_fragments(
    record: &Value,
) -> Result<Vec<(InfoFragmentPhase, String)>, TranslateError> {
    let mut fragments = Vec::new();
    let Some(fields) = record.get("fields").and_then(Value::as_array) else {
        return Ok(fragments);
    };
    let mut flat_phase = InfoFragmentPhase::Begin;
    for field in fields {
        let Some(object) = field.as_object().filter(|object| object.len() == 1) else {
            continue;
        };
        let (signature, value) = object.iter().next().unwrap();
        let phase = match signature.as_str() {
            "ScriptBegins" => {
                flat_phase = InfoFragmentPhase::Begin;
                Some(flat_phase)
            }
            "ScriptEnds" | "NEXT" => {
                flat_phase = InfoFragmentPhase::End;
                Some(flat_phase)
            }
            "SCHR" => Some(flat_phase),
            "SCTX" | "EmbeddedScriptSource" => {
                let source = decode_script_source(value)?;
                if !source.trim().is_empty() {
                    fragments.push((flat_phase, source));
                }
                None
            }
            _ => None,
        };
        let Some(phase) = phase else { continue };
        let mut sources = Vec::new();
        collect_nested_script_sources(value, &mut sources)?;
        for source in sources {
            if !source.trim().is_empty() {
                fragments.push((phase, source));
            }
        }
    }
    fragments.sort_by_key(|(phase, _)| phase.vmad_flag());
    Ok(fragments)
}

/// INFO payload key set by [`attach_conversation_replies`]: `reply`, `fallback` (INFO keys) and `keep_speaker`.
pub const CONVERSATION_REPLY_KEY: &str = "__conversation_reply";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ConversationReplyCounts {
    /// Conversation INFOs with a TCLT into a conversation topic that are not Goodbyes.
    pub chains: usize,
    pub replies: usize,
    pub fallbacks: usize,
    /// Replies whose topic has several INFOs with a result script: no fallback, only the dead-replier pick.
    pub ambiguous: usize,
    pub no_reply_info: usize,
}

impl ConversationReplyCounts {
    pub fn summary(&self, infos: &[(Value, String)], translated: &[TranslatedInfo]) -> String {
        let attached: HashSet<&str> = infos.iter().filter(|(info, _)| info.get(CONVERSATION_REPLY_KEY).is_some()).map(|(_, key)| key.as_str()).collect();
        let (calling, missing): (Vec<_>, Vec<_>) = translated.iter().filter(|info| attached.contains(info.source_form_key.as_str()))
            .partition(|info| info.fragment_psc_text.as_deref().is_some_and(|psc| psc.contains("Fusion:Geck.SayReply(")));
        format!(
            "fnv_conversation_replies: {} conversation INFOs lead on (TCLT, not Goodbye): {} reply through Fusion:Geck.SayReply ({} with a fallback INFO, {} with several result-script replies), {} name a reply topic without INFOs; {} fragments call SayReply, {} translated without it",
            self.chains, self.replies, self.fallbacks, self.ambiguous, self.no_reply_info, calling.len(), missing.len()
        )
    }
}

/// GECK conversation choices: when a conversation-topic (DIAL type 1) line with a TCLT into another one ends, the
/// partner says that topic back, until a Goodbye line or no TCLT. FO4 INFOs have no TCLT, so each such INFO of a
/// converted Scene topic (engine topics are the engine's to play) gets [`CONVERSATION_REPLY_KEY`]: `reply`, an INFO of
/// the reply topic (the one under the same quest, since split topics move INFOs); `fallback`, the reply topic's only
/// INFO with a result script, run when nobody can say the reply; and `keep_speaker`, FNV next speaker Self. `topic_of`
/// maps an INFO key to its source DIAL key.
/// shortcut: only the first conversation TCLT is followed (FO3 has 53 INFOs with several); upgrade if those matter.
pub fn attach_conversation_replies(
    infos: &mut [(Value, String)],
    dials: &[(Value, String)],
    topic_of: &std::collections::HashMap<String, String>,
) -> ConversationReplyCounts {
    const CONVERSATION: u8 = 1;
    const GOODBYE: u8 = 0x01;
    const SELF: u8 = 1;
    let dial_type = |dial: &Value| {
        let data = dial["fields"].as_array()?.iter().find_map(|field| field_value(field, "DATA"))?;
        super::quest_ir::raw_bytes(data).and_then(|bytes| bytes.first().copied()).or_else(|| u8::try_from(data.get("type")?.as_u64()?).ok())
    };
    let conversation: HashSet<&str> = dials.iter().filter(|(dial, _)| dial_type(dial) == Some(CONVERSATION)).map(|(_, key)| key.as_str()).collect();
    let scene_topics: HashSet<&str> = dials.iter()
        .filter(|(dial, key)| conversation.contains(key.as_str()) && ir::fo4_topic_data(dial["eid"].as_str().unwrap_or("")).1 == b"SCEN")
        .map(|(_, key)| key.as_str())
        .collect();
    let mut topic_infos = std::collections::HashMap::<&str, Vec<usize>>::new();
    for (index, (_, key)) in infos.iter().enumerate() {
        if let Some(topic) = topic_of.get(key) {
            topic_infos.entry(topic.as_str()).or_default().push(index);
        }
    }
    let has_result = |info: &Value| collect_info_script_fragments(info).is_ok_and(|scripts| scripts.iter().any(|(_, source)| super::quest::has_script_code(source)));
    let mut result_infos = std::collections::HashMap::<&str, Vec<usize>>::new();
    let mut counts = ConversationReplyCounts::default();
    let mut replies = Vec::new();
    for (index, (info, key)) in infos.iter().enumerate() {
        if !topic_of.get(key).is_some_and(|topic| scene_topics.contains(topic.as_str())) {
            continue;
        }
        let data = info["fields"].as_array().into_iter().flatten().find_map(|field| field_value(field, "DATA"));
        if data.and_then(fnv_info_data_flags).is_none_or(|(flags_1, _)| flags_1 & GOODBYE != 0) {
            continue;
        }
        let Some(reply_topic) = record_field_strings(info, "TCLT").into_iter().find(|topic| conversation.contains(topic.as_str())) else { continue };
        counts.chains += 1;
        let Some((&reply_topic, candidates)) = topic_infos.get_key_value(reply_topic.as_str()) else {
            counts.no_reply_info += 1;
            continue;
        };
        let quest = record_field_strings(info, "QSTI");
        let reply = candidates.iter().copied().find(|&other| !quest.is_empty() && record_field_strings(&infos[other].0, "QSTI") == quest).unwrap_or(candidates[0]);
        let with_result = result_infos.entry(reply_topic).or_insert_with(|| candidates.iter().copied().filter(|&other| has_result(&infos[other].0)).collect());
        let fallback = (with_result.len() == 1).then(|| with_result[0]);
        counts.replies += 1;
        counts.fallbacks += usize::from(fallback.is_some());
        counts.ambiguous += usize::from(with_result.len() > 1);
        let keep_speaker = data.and_then(fnv_info_next_speaker) == Some(SELF);
        replies.push((index, reply, fallback, keep_speaker));
    }
    for (index, reply, fallback, keep_speaker) in replies {
        let reply = serde_json::json!({
            "reply": infos[reply].1,
            "fallback": fallback.map(|fallback| infos[fallback].1.clone()),
            "keep_speaker": keep_speaker,
        });
        infos[index].0[CONVERSATION_REPLY_KEY] = reply;
    }
    counts
}

/// FNV INFO DATA next speaker (0 Target, 1 Self, 2 Either), parsed or raw-hex.
fn fnv_info_next_speaker(value: &Value) -> Option<u8> {
    match value.get("hex").and_then(Value::as_str) {
        Some(hex) => hex::decode(hex).ok()?.get(1).copied(),
        None => u8::try_from(value.get("next_speaker")?.as_u64()?).ok(),
    }
}

/// A corpus INFO (its payload carries the run's SCRO symbol table): result scripts lowered by the SCPT
/// pipeline with the speaker as the implicit reference; a phase's repeated sources run in order.
#[allow(clippy::too_many_arguments)]
fn translate_corpus_info_record(
    record: &Value,
    mod_prefix: &str,
    strict: bool,
    source_form_key: &str,
    scripts: Vec<(InfoFragmentPhase, String)>,
    voice_target_path: String,
    voice_source_path: String,
) -> Result<TranslatedInfo, TranslateError> {
    use super::script_synthesizer::{PapyrusType, translate_fragment_body};
    static SPEAKER: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\bSelf\b").unwrap());
    let speaker = &*SPEAKER;
    let mut warnings = Vec::new();
    let mut properties: Vec<InfoFragmentProperty> = Vec::new();
    let mut bodies: Vec<(InfoFragmentPhase, String)> = Vec::new();
    let mut barter = false;
    for (phase, source) in scripts {
        if !super::quest::has_script_code(&source) {
            continue;
        }
        let translated = translate_fragment_body(&source, record, mod_prefix, source_form_key, PapyrusType::Actor);
        if translated.losses > 0 {
            warnings.push(format!("INFO {source_form_key} {phase:?}: {} result-script statement(s) unconverted", translated.losses));
        }
        for property in translated.properties {
            if !properties.iter().any(|known| known.name.eq_ignore_ascii_case(&property.papyrus_name)) {
                properties.push(InfoFragmentProperty {
                    name: property.papyrus_name,
                    papyrus_type: property.papyrus_type,
                    source_form_key: property.source_form_key,
                });
            }
        }
        let body = speaker.replace_all(&translated.body, "akSpeaker").into_owned();
        let (body, opens_barter) = without_speaker_barter(&body);
        barter |= opens_barter;
        match bodies.iter_mut().find(|(known, _)| *known == phase) {
            Some((_, existing)) => {
                existing.push('\n');
                existing.push_str(&body);
            }
            None => bodies.push((phase, body)),
        }
    }
    // GECK ran the speaker's `SayToDone <topic>` block once the line was said, after the end result script.
    let said = record.get(super::script_synthesizer::SAY_TO_DONE_KEY).and_then(Value::as_array).into_iter().flatten().enumerate()
        .filter_map(|(index, handler)| {
            let local = u32::from_str_radix(handler.get("script")?.as_str()?.split(':').next()?, 16).ok()?;
            let (script, function) = (standalone_script_name(mod_prefix, local & 0x00FF_FFFF), handler.get("function")?.as_str()?);
            Some(format!("{script} b21SaidBy{index} = akSpeakerRef as {script}\nIf b21SaidBy{index}\nb21SaidBy{index}.{function}()\nEndIf"))
        })
        .collect::<Vec<_>>();
    // GECK said a conversation line's choice (TCLT) back once the line ended, after its result script.
    let reply = record.get(CONVERSATION_REPLY_KEY).and_then(|reply| Some((reply, reply.get("reply")?.as_str()?)));
    let said = said.into_iter().chain(reply.map(|(reply, reply_info)| {
        let topic_info = |name: String, source: &str| InfoFragmentProperty { name, papyrus_type: "TopicInfo".into(), source_form_key: source.into() };
        let keep_speaker = if reply["keep_speaker"].as_bool() == Some(true) { "True" } else { "False" };
        properties.push(topic_info(format!("{mod_prefix}Reply"), reply_info));
        match reply.get("fallback").and_then(Value::as_str) {
            Some(fallback) => {
                properties.push(topic_info(format!("{mod_prefix}ReplyFallback"), fallback));
                format!("Fusion:Geck.SayReply(Self, akSpeaker, {mod_prefix}Reply, {keep_speaker}, {mod_prefix}ReplyFallback)")
            }
            None => format!("Fusion:Geck.SayReply(Self, akSpeaker, {mod_prefix}Reply, {keep_speaker})"),
        }
    })).collect::<Vec<_>>();
    if !said.is_empty() {
        let said = said.join("\n");
        match bodies.iter_mut().find(|(phase, _)| *phase == InfoFragmentPhase::End) {
            Some((_, existing)) => {
                existing.push('\n');
                existing.push_str(&said);
            }
            None => bodies.push((InfoFragmentPhase::End, said)),
        }
    }
    let short_form_id = object_id_from_form_key(source_form_key);
    let (fragment_class_name, fragment_psc_text) = if bodies.is_empty() {
        (None, None)
    } else {
        let class_name = topic_info_fragment_name(mod_prefix, &short_form_id);
        let mut out = format!("ScriptName {class_name} extends TopicInfo Hidden\n\n");
        for property in &properties {
            out.push_str(&format!("{} Property {} Auto Const\n", property.papyrus_type, property.name));
        }
        // FO4 can run a line's end twice; a second run of a say-once line would start the next line early.
        let says_once = record.get("fields").and_then(Value::as_array).into_iter().flatten()
            .filter_map(|field| field_value(field, "DATA").and_then(fnv_info_data_flags))
            .any(|(flags_1, flags_2)| flags_1 & 0x04 != 0 && flags_2 & 0x01 == 0);
        if says_once && bodies.iter().any(|(phase, _)| *phase == InfoFragmentPhase::End) {
            out.push_str("Bool B21Said = False\n");
        }
        for (phase, body) in &bodies {
            out.push_str(&format!("\nFunction {}(ObjectReference akSpeakerRef)\n    Actor akSpeaker = akSpeakerRef as Actor\n", phase.psc_function_name()));
            if says_once && *phase == InfoFragmentPhase::End {
                out.push_str("    If B21Said\n        Return\n    EndIf\n    B21Said = True\n");
            }
            for line in body.lines().filter(|line| !line.trim().is_empty()) {
                out.push_str(&format!("    {}\n", line.trim_start()));
            }
            out.push_str("EndFunction\n");
        }
        (Some(class_name), Some(out))
    };
    let mut payload = build_info_payload(record, fragment_class_name.as_deref(), strict);
    lower_response_rows(&mut payload, source_form_key)?;
    lower_info_fields(&mut payload)
        .map_err(|reason| TranslateError::Semantic(format!("INFO {source_form_key}: {reason}")))?;
    Ok(TranslatedInfo {
        source_form_key: source_form_key.to_string(),
        fragment_class_name,
        fragment_psc_text,
        fragment_phases: bodies.iter().map(|(phase, _)| *phase).collect(),
        fragment_properties: properties,
        voice_target_path,
        voice_source_path,
        authoring_record_payload: Some(payload),
        warnings,
        barter,
    })
}

/// Drops an unconditional `ShowBarterMenu` on the speaker; true when there was one.
fn without_speaker_barter(body: &str) -> (String, bool) {
    let mut depth = 0_usize;
    let mut found = false;
    let mut kept = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("endif") || lower.starts_with("endwhile") {
            depth = depth.saturating_sub(1);
        } else if lower.starts_with("if ") || lower.starts_with("if(") || lower.starts_with("while ") || lower.starts_with("while(") {
            depth += 1;
        }
        if depth == 0 && matches!(trimmed, "(akSpeaker as Actor).ShowBarterMenu()" | "akSpeaker.ShowBarterMenu()") {
            found = true;
            continue;
        }
        kept.push(line);
    }
    (kept.join("\n"), found)
}

fn normalize_info_fragment_source(source: &str) -> String {
    let normalized = source
        .lines()
        .map(|line| {
            let parts = line.split_whitespace().collect::<Vec<_>>();
            if parts.len() == 3
                && parts[0].eq_ignore_ascii_case("setstage")
                && parts[1].eq_ignore_ascii_case("VTechatticup")
            {
                let indentation = &line[..line.len() - line.trim_start().len()];
                format!("{indentation}SetStage(VTechatticup, {})", parts[2])
            } else if parts.len() == 4
                && parts[0].eq_ignore_ascii_case("set")
                && parts[1].eq_ignore_ascii_case("VTechatticup.HostageStorVar")
                && parts[2].eq_ignore_ascii_case("to")
            {
                let indentation = &line[..line.len() - line.trim_start().len()];
                format!("{indentation}SetVTechatticupHostageStorVar({})", parts[3])
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    super::quest::normalize_fragment_command_syntax(&normalized)
}

fn info_fragment_properties(
    record: &Value,
    mod_prefix: &str,
    scripts: &[(InfoFragmentPhase, String)],
) -> Result<Vec<InfoFragmentProperty>, TranslateError> {
    if !scripts.iter().any(|(_, source)| {
        source
            .to_ascii_lowercase()
            .contains("vtechatticup.hostagestorvar")
    }) {
        return Ok(Vec::new());
    }
    let mut references = Vec::new();
    if let Some(fields) = record.get("fields") {
        collect_nested_script_references(fields, &mut references);
    }
    references.sort();
    references.dedup();
    let source_form_key = references
        .into_iter()
        .find(|reference| reference.eq_ignore_ascii_case("11F935:FalloutNV.esm"))
        .ok_or_else(|| {
            TranslateError::Semantic(
                "INFO HostageStorVar result script is missing exact SCRO 11F935:FalloutNV.esm"
                    .to_string(),
            )
        })?;
    Ok(vec![InfoFragmentProperty {
        name: "VTechatticup".to_string(),
        papyrus_type: standalone_script_name(mod_prefix, 0x11FC64),
        source_form_key,
    }])
}

fn collect_nested_script_references(value: &Value, output: &mut Vec<String>) {
    match value {
        Value::Array(values) => {
            for value in values {
                collect_nested_script_references(value, output);
            }
        }
        Value::Object(object) => {
            if let Some(reference) = object.get("SCRO").and_then(script_form_key) {
                output.push(reference);
            }
            for value in object.values() {
                collect_nested_script_references(value, output);
            }
        }
        _ => {}
    }
}

fn script_form_key(value: &Value) -> Option<String> {
    if let Some(value) = value.as_str() {
        return Some(value.to_string());
    }
    let reference = value.get("reference").unwrap_or(value);
    let plugin = reference.get("plugin")?.as_str()?;
    let local = reference
        .get("object_id")
        .or_else(|| reference.get("local"))?
        .as_str()?;
    Some(format!("{local}:{plugin}"))
}

fn collect_nested_script_sources(
    value: &Value,
    output: &mut Vec<String>,
) -> Result<(), TranslateError> {
    match value {
        Value::Array(values) => {
            for value in values {
                collect_nested_script_sources(value, output)?;
            }
        }
        Value::Object(object) => {
            for (key, value) in object {
                if matches!(key.as_str(), "SCTX" | "EmbeddedScriptSource") {
                    output.push(decode_script_source(value)?);
                } else {
                    collect_nested_script_sources(value, output)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn decode_script_source(value: &Value) -> Result<String, TranslateError> {
    if let Some(source) = value.as_str() {
        return Ok(source.trim_end_matches('\0').to_string());
    }
    let bytes = super::quest_ir::raw_bytes(value).ok_or_else(|| {
        TranslateError::Semantic("INFO SCTX is not a raw-bytes-hex payload".to_string())
    })?;
    let (decoded, _, _) = conv_core::legacy_text::code_page().decode(&bytes);
    Ok(decoded.trim_end_matches('\0').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_for_the_voice_actor_are_not_shown() {
        for (line, spoken) in [
            ("No notes (none).", "No notes (none)."),
            ("{Small Fry}Hey, hey!{Friendly} Here, have one.", "Hey, hey! Here, have one."),
            ("Hail {KAI-zar} Caesar.", "Hail Caesar."),
            ("{Self Justification)It's cramped (a bit).", "It's cramped (a bit)."),
            ("{thrilled}}It is?", "It is?"),
            ("{beat}", " "),
        ] {
            assert_eq!(without_actor_notes(line), spoken);
        }
    }

    #[test]
    fn info_fragments_split_speaker_barter_and_gate_on_radio() {
        assert_eq!(without_speaker_barter("(akSpeaker as Actor).ShowBarterMenu()"), (String::new(), true));
        assert_eq!(without_speaker_barter("SetStage(Q, 10)\n(akSpeaker as Actor).ShowBarterMenu()"), ("SetStage(Q, 10)".into(), true));
        let conditional = "If x\n    (akSpeaker as Actor).ShowBarterMenu()\nEndIf";
        assert_eq!(without_speaker_barter(conditional), (conditional.into(), false));
        assert_eq!(without_speaker_barter("(Other as Actor).ShowBarterMenu()").1, false, "another actor's barter stays in the fragment");

        let record = json!({
            "fields": [
                { "SCHR": { "encoding": "raw-bytes-hex", "hex": "0000000000000000000000000000000000000100" } },
                { "SCTX": "ShowBarterMenu 75" },
            ],
            "__source_form_symbols": {},
            "__mapped_form_keys": {}
        });
        let info = translate_info_record(&record, "B21", "FalloutNV.esm", false, "0BBCA0:FalloutNV.esm").unwrap();
        let psc = info.fragment_psc_text.unwrap();
        assert!(info.barter && !psc.contains("ShowBarterMenu"), "{psc}");
        let corpus = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let compiled = papyrus_core::compiler::compile_source(&psc, &[corpus.to_string_lossy().into_owned()], papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);

        {
            let psc = "ScriptName TIF extends TopicInfo Hidden\n\nFunction Fragment_Begin(ObjectReference akSpeakerRef)\n    Actor akSpeaker = akSpeakerRef as Actor\n    Msg.Show()\nEndFunction\n\nFunction Fragment_End(ObjectReference akSpeakerRef)\n    Actor akSpeaker = akSpeakerRef as Actor\n    Msg.Show()\nEndFunction\n";
            let gated = gate_fragments_on_radio_audible(psc);
            assert_eq!(gated.matches("IsPlayerRadioOn").count(), 2);
            assert!(gated.find("GetRadioFrequency(akSpeakerRef)").unwrap() < gated.find("Msg.Show()").unwrap());
        }
    }

    #[test]
    fn corpus_info_result_scripts_become_compiling_topic_info_fragments() {
        let record = json!({
            "eid": "Info3",
            "__target_voice_folder": "MaleAdult01",
            "fields": [
                { "SCHR": { "encoding": "raw-bytes-hex", "hex": "0000000000000000000000000000000000000100" } },
                { "SCTX": "; give the player caps\r\nSetStage VCG01 20\r\nset VCG01.fTimer to 2\r\nSelf.EvaluatePackage\r\nSomeUnmappedCommand 1" },
                { "SCRO": "000902:FalloutNV.esm" },
                { "NEXT": "" },
                { "SCHR": { "encoding": "raw-bytes-hex", "hex": "0000000000000000000000000000000000000100" } },
                { "SCTX": "; comment only" },
            ],
            "__source_form_symbols": {
                "vcg01": { "form_key": "000902:FalloutNV.esm", "signature": "QUST", "script_form_key": "000903:FalloutNV.esm", "members": ["fTimer"] }
            },
            "__mapped_form_keys": { "000902:FalloutNV.esm": "000902:FalloutNV.esm" }
        });
        let info = translate_info_record(&record, "B21", "FalloutNV.esm", false, "000A01:FalloutNV.esm").unwrap();
        let psc = info.fragment_psc_text.unwrap();
        assert_eq!(info.fragment_phases, [InfoFragmentPhase::Begin], "{psc}");
        assert!(psc.contains("Function Fragment_Begin(ObjectReference akSpeakerRef)"), "{psc}");
        assert!(psc.contains("VCG01.SetStage(20)"), "{psc}");
        assert!(psc.contains("Fusion:Geck.EvaluatePackage(akSpeaker as Actor)"), "{psc}");
        assert!(psc.contains("B21 unconverted:"), "{psc}");
        assert_eq!(info.fragment_properties.len(), 1);
        assert_eq!(info.fragment_properties[0].papyrus_type, "B21_S_000903");
        assert!(info.warnings.iter().any(|warning| warning.contains("unconverted")));

        let imports = tempfile::tempdir().unwrap();
        std::fs::write(imports.path().join("B21_S_000903.psc"), "ScriptName B21_S_000903 extends Quest\nFloat Property fTimer Auto\n").unwrap();
        let natives = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let corpus = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let compiled = papyrus_core::compiler::compile_source(
            &psc,
            &[natives.to_string(), imports.path().to_string_lossy().into_owned(), corpus.to_string_lossy().into_owned()],
            papyrus_core::profile::Game::Fo4,
            None,
        );
        assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);
    }

    #[test]
    fn translate_info_record_scripts_and_voice_resolution() {
        {
            let record = json!({
                "eid": "Info1",
                "__target_voice_folder": "VTechatticupRenolds",
                "fields": []
            });
            let result = translate_info_record(&record, "B21", "FNV.esm", false, "001234:FNV.esm");
            let ti = result.expect("translate ok");
            assert!(ti.fragment_class_name.is_none());
            assert!(ti.fragment_psc_text.is_none());
            assert!(ti.fragment_phases.is_empty());
            assert!(ti.voice_target_path.contains("FNV.esm"));
        }
        {
            let record = json!({
                "eid": "Info2",
                "__target_voice_folder": "VTechatticupRenolds",
                "fields": [
                    { "SCTX": "set x to 1" },
                ]
            });
            let result = translate_info_record(&record, "B21", "FNV.esm", false, "001234:FNV.esm");
            let ti = result.expect("translate ok");
            assert!(ti.fragment_class_name.is_some());
            let class = ti.fragment_class_name.as_ref().unwrap();
            assert_eq!(class, "TIF_B21_001234");
            let psc = ti.fragment_psc_text.as_ref().unwrap();
            assert!(psc.contains("extends TopicInfo"));
            assert!(psc.contains("Fragment_Begin"));
            assert_eq!(ti.fragment_phases, [InfoFragmentPhase::Begin]);
            let fields = ti
                .authoring_record_payload
                .as_ref()
                .and_then(|payload| payload.get("fields"))
                .and_then(Value::as_array)
                .unwrap();
            assert!(fields.iter().all(|field| {
                !field
                    .as_object()
                    .is_some_and(|field| field.contains_key("VirtualMachineAdapter"))
            }));
        }
        {
            let record = json!({
                "fields": []
            });
            let translated =
                translate_info_record(&record, "B21", "FNV.esm", false, "001234:FNV.esm")
                    .expect("legacy wrapper records unresolved voice metadata");
            assert!(translated.voice_target_path.contains("UNRESOLVED_001234"));
            assert!(!translated.voice_target_path.contains("MaleEvenToned"));
            assert!(translated.warnings.is_empty());
        }
        {
            let record = json!({
                "fields": [
                    { "VTCK": "FemaleSultry" },
                ]
            });
            let ti = translate_info_record(&record, "B21", "FNV.esm", false, "001234:FNV.esm")
                .expect("ok");
            assert!(ti.voice_target_path.contains("FemaleSultry"));
        }
        {
            let psc = build_info_psc(
                "TIF__001234",
                &[],
                &[(InfoFragmentPhase::End, "x = 1".to_string())],
            );
            assert!(psc.contains("ScriptName TIF__001234 extends TopicInfo"));
            assert!(psc.contains("Function Fragment_End()"));
            assert!(psc.contains("    x = 1"));
            assert!(psc.contains("EndFunction"));
        }
    }

    #[test]
    fn source_read_info_form_keys_and_fnv_only_fields_write_as_fo4_info() {
        use esp_authoring_core::plugin_runtime::{
            insert_authoring_record_value, plugin_handle_add_master_no_py, plugin_handle_close_native,
            plugin_handle_new_no_py, plugin_handle_read_authoring_record_value_json, plugin_handle_read_raw_subrecords_no_py,
        };
        // Shaped like `record_to_legacy_payload`: FormKeys are `ObjectID:Plugin` strings.
        let record = json!({
            "signature": "INFO",
            "form_id": "000801:FalloutNV.esm",
            "fields": [
                { "DATA": { "type": 0, "next_speaker": 1, "flags_1": 0x01 | 0x02 | 0x08 | 0x20, "flags_2": 0x01 | 0x10 } },
                { "QSTI": "000902:FalloutNV.esm" },
                { "TPIC": "000900:FalloutNV.esm" },
                { "PNAM": "000000:FalloutNV.esm" },
                { "NAME": "000903:FalloutNV.esm" },
                fnv_trdt(0, 0, 1, 0),
                { "NAM1": "Hi." },
                { "NAM2": "" },
                { "NAM3": "" },
                { "SNAM": "000905:FalloutNV.esm" },
                { "TCLT": "000904:FalloutNV.esm" },
                { "ANAM": "000901:FalloutNV.esm" },
                { "KNAM": "000906:FalloutNV.esm" },
                { "DNAM": 2 },
            ]
        });
        let info = translate_info_record(&record, "B21", "FalloutNV.esm", false, "000801:FalloutNV.esm").unwrap();
        let mut payload = info.authoring_record_payload.unwrap();
        payload["form_id"] = json!("000801:Out.esp");

        let handle = plugin_handle_new_no_py("Out.esp", Some("fo4"));
        plugin_handle_add_master_no_py(handle, "Fallout4.esm", None).unwrap();
        plugin_handle_add_master_no_py(handle, "FalloutNV.esm", None).unwrap();
        let inserted = insert_authoring_record_value(handle, &payload);
        let read = |sig| plugin_handle_read_raw_subrecords_no_py(handle, "Out.esp:000801", sig).unwrap_or_default();
        let subrecords = ["TPIC", "PNAM", "ANAM", "SNAM", "ENAM", "QSTI", "NAME", "TCLT", "KNAM", "DNAM", "DATA"].map(read);
        let authoring = plugin_handle_read_authoring_record_value_json(handle, "Out.esp:000801").unwrap().unwrap();
        plugin_handle_close_native(handle);
        inserted.unwrap();
        // FO4 parses TRDA by form version; a version-0 INFO reads its voice sound from the camera aliases.
        assert_eq!(authoring["form_version"], 131);

        let [tpic, pnam, anam, snam, enam, dropped @ ..] = subrecords;
        assert_eq!(tpic, [vec![0x00, 0x09, 0x00, 0x01]]);
        assert_eq!(pnam, [vec![0, 0, 0, 0]]);
        assert_eq!(anam, [vec![0x01, 0x09, 0x00, 0x01]]);
        assert_eq!(snam, [vec![0x05, 0x09, 0x00, 0x01]]);
        // Random | Random End | Say Once (from Say Once a Day), 24 h reset.
        assert_eq!(enam, [[(0x02_u16 | 0x20 | 0x04).to_le_bytes(), u16::MAX.to_le_bytes()].concat()]);
        assert!(dropped.iter().all(Vec::is_empty), "{dropped:?}");

        {
            assert_eq!(ir::fo4_info_response_flags(0xFF, 0), (0x26, 0));
            assert_eq!(ir::fo4_info_response_flags(0x01, 0x01), (0x04, 65535));
            assert_eq!(ir::fo4_info_response_flags(0, 0xFE), (0, 0));
        }

        {
            let record = json!({ "fields": [{ "ANAM": "Speaker" }] });
            let error = translate_info_record(&record, "B21", "FalloutNV.esm", false, "000801:FalloutNV.esm").unwrap_err();
            assert!(error.to_string().contains("ANAM"), "{error}");
        }
    }

    #[test]
    fn source_read_dial_writes_fo4_owner_data_and_drops_fnv_only_fields() {
        use esp_authoring_core::plugin_runtime::{
            insert_authoring_record_value, plugin_handle_add_master_no_py, plugin_handle_close_native,
            plugin_handle_new_no_py, plugin_handle_record_subrecords_no_py,
        };
        // Shaped like `record_to_legacy_payload`: FormKeys are strings, struct codecs raw hex.
        let record = json!({
            "eid": "VTopic",
            "signature": "DIAL",
            "form_id": "000801:FalloutNV.esm",
            "__source_form_key": "000801:FalloutNV.esm",
            "fields": [
                { "EDID": "VTopic" },
                { "QSTI": "000902:FalloutNV.esm" },
                { "INFC": "000903:FalloutNV.esm" },
                { "INFX": 0 },
                { "QSTI": "000904:FalloutNV.esm" },
                { "QSTR": "000905:FalloutNV.esm" },
                { "FULL": "Hello" },
                { "PNAM": 50.0 },
                { "TDUM": "" },
                { "DATA": { "encoding": "raw-bytes-hex", "hex": "0702" } },
            ]
        });
        let mut payload = dial_payload(&record).unwrap();
        payload["form_id"] = json!("000801:Out.esp");

        let handle = plugin_handle_new_no_py("Out.esp", Some("fo4"));
        plugin_handle_add_master_no_py(handle, "Fallout4.esm", None).unwrap();
        plugin_handle_add_master_no_py(handle, "FalloutNV.esm", None).unwrap();
        let inserted = insert_authoring_record_value(handle, &payload);
        let subrecords = plugin_handle_record_subrecords_no_py(handle, 0x0200_0801);
        plugin_handle_close_native(handle);
        inserted.unwrap();

        let subrecords = subrecords.unwrap().unwrap();
        let sigs: Vec<&str> = subrecords.iter().map(|(sig, _, _)| sig.as_str()).collect();
        assert_eq!(sigs, ["EDID", "FULL", "PNAM", "QNAM", "DATA", "SNAM"]);
        let data = |sig| subrecords.iter().find(|(s, _, _)| s == sig).unwrap().1.clone();
        // The last QSTI is the topology owner; a non-engine topic is a branchless FO4 Scene topic.
        assert_eq!(data("QNAM"), [0x04, 0x09, 0x00, 0x01]);
        assert_eq!(data("DATA"), [0x00, 0x02, 0x0E, 0x00]);
        assert_eq!(data("SNAM"), b"SCEN");

        let mut greeting = record.clone();
        greeting["fields"][0] = json!({ "EDID": "GREETING" });
        let payload = dial_payload(&greeting).unwrap();
        let fields = payload["fields"].as_array().unwrap();
        assert!(fields.contains(&json!({ "DATA": { "raw_hex": "00077600" } })));
        assert!(fields.contains(&json!({ "SNAM": { "raw_hex": hex::encode_upper(b"GREE") } })));
        let mut attack = record.clone();
        attack["fields"][0] = json!({ "EDID": "Attack" });
        let fields = dial_payload(&attack).unwrap()["fields"].as_array().unwrap().clone();
        assert!(fields.contains(&json!({ "DATA": { "raw_hex": "00031500" } })));
        assert!(fields.contains(&json!({ "SNAM": { "raw_hex": hex::encode_upper(b"ATCK") } })));

        {
            for (editor_id, snam) in [
                ("Attack", b"ATCK"), ("Attack_104C66", b"ATCK"), ("GREETING_104C66", b"GREE"), ("Hello_104C66", b"HELO"),
                ("AlertIdle_0A1B2C", b"ALIL"), ("IdleChatter", b"IDLE"), ("MurderNoCrime_104C66", b"MUNC"),
                ("VFreeformGoodspringsGSEasyPeteTopic000", b"SCEN"), ("HealthQuarter", b"SCEN"), ("PLAYERTHROWGRENADE_104C66", b"SCEN"),
                ("Topic_XYZ123", b"SCEN"),
            ] {
                assert_eq!(ir::fo4_topic_data(editor_id).1, snam, "{editor_id}");
            }
        }
    }

    #[test]
    fn info_conditions_lower_to_fo4_rows_or_skip_the_info() {
        use crate::formkey_mapper::{FormKeyMapper, MapperOptions, ResolutionMode};
        use crate::ids::FormKey;
        use crate::sym::StringInterner;
        let interner = StringInterner::new();
        let source = interner.intern("FalloutNV.esm");
        let mut mapper = FormKeyMapper::new(
            std::iter::empty(),
            MapperOptions {
                output_plugin_name: "FalloutNV.esm".into(),
                source_plugin_name: "FalloutNV.esm".into(),
                target_master_names: vec!["Fallout4.esm".into()],
                resolution_mode: ResolutionMode::Strict,
                ..MapperOptions::default()
            },
            &interner,
        );
        mapper.add_mapping(FormKey { local: 0x058FDF, plugin: source }, FormKey { local: 0x158FDF, plugin: source });
        mapper.add_mapping(
            FormKey { local: 0x000014, plugin: source },
            FormKey { local: 0x000014, plugin: interner.intern("Fallout4.esm") },
        );
        // GetQuestCompleted-style row whose parameter and run-on reference are FNV-relative FormIDs.
        let mapped = "0000000000000000C1010000DF8F0500000000000200000014000000";
        let unmapped = "0000000000000000C1010000AAAAAA00000000000200000014000000";
        let mut ctx = crate::FnvLegacyScriptingContext::new("B21", "FalloutNV.esm", false);
        for (form_key, ctda) in [("000801:FalloutNV.esm", mapped), ("000802:FalloutNV.esm", unmapped)] {
            let record = json!({ "fields": [{ "CTDA": { "encoding": "raw-bytes-hex", "hex": ctda } }, { "NAM1": "" }] });
            crate::translate_all_dial(&mut ctx, &[(record, form_key.to_string())]);
        }
        lower_translated_info_conditions(&mut ctx, crate::fnv_conditions::LegacyConditionFamily::Fnv, &mut mapper);

        let [kept] = ctx.translated_record_payloads.as_slice() else { panic!("{:?}", ctx.skipped_records) };
        assert_eq!(kept.source_form_key, "000801:FalloutNV.esm");
        assert_eq!(
            kept.translated_record["fields"][0]["CTDA"]["raw_hex"],
            "0000000000000000C0010000DF8F1501000000000200000014000000FFFFFFFF"
        );
        assert_eq!(ctx.translated_infos.len(), 1);
        assert_eq!(ctx.skipped_records.len(), 1);
        assert!(ctx.skipped_records[0].2.contains("UnmappedRequiredReference"), "{:?}", ctx.skipped_records);

        // Function 612 is FNV-only: the FNV run lowers it, the FO3 run (FO3's function table) skips the INFO.
        let fnv_only = "000000000000000064020000DF8F0500000000000200000014000000";
        for (family, kept) in [
            (crate::fnv_conditions::LegacyConditionFamily::Fnv, true),
            (crate::fnv_conditions::LegacyConditionFamily::Fo3, false),
        ] {
            let mut ctx = crate::FnvLegacyScriptingContext::new("B21", "FalloutNV.esm", false);
            let record = json!({ "fields": [{ "CTDA": { "encoding": "raw-bytes-hex", "hex": fnv_only } }, { "NAM1": "" }] });
            crate::translate_all_dial(&mut ctx, &[(record, "000803:FalloutNV.esm".to_string())]);
            lower_translated_info_conditions(&mut ctx, family, &mut mapper);
            assert_eq!(ctx.translated_record_payloads.len(), usize::from(kept), "{family:?}: {:?}", ctx.skipped_records);
            if !kept {
                assert!(ctx.skipped_records[0].2.contains("UnsupportedFunction { source: 612 }"), "{:?}", ctx.skipped_records);
            }
        }
    }

    fn fnv_trdt(emotion_type: u32, emotion_value: i32, number: u8, sound: u32) -> Value {
        let mut bytes = [0_u8; 24];
        bytes[0..4].copy_from_slice(&emotion_type.to_le_bytes());
        bytes[4..8].copy_from_slice(&emotion_value.to_le_bytes());
        bytes[8..12].copy_from_slice(&[0xA2, 0x2C, 0x06, 0x00]);
        bytes[12] = number;
        bytes[16..20].copy_from_slice(&sound.to_le_bytes());
        bytes[20] = 1;
        json!({ "TRDT": { "encoding": "raw-bytes-hex", "hex": hex::encode_upper(bytes) } })
    }

    #[test]
    fn fnv_trdt_rows_lower_to_fo4_trda_bytes() {
        use esp_authoring_core::plugin_runtime::{
            insert_authoring_record_value, plugin_handle_add_master_no_py, plugin_handle_close_native,
            plugin_handle_new_no_py, plugin_handle_read_raw_subrecords_no_py,
        };
        // FalloutNV.esm 130161 (Happy, 20, response 1), then a Pained response 3 with a SOUN.
        let record = json!({
            "signature": "INFO",
            "form_id": "000801",
            "fields": [
                fnv_trdt(5, 20, 1, 0),
                { "NAM1": "That's already more than I was expecting." },
                { "NAM2": "" },
                { "NAM3": "" },
                fnv_trdt(7, 50, 3, 0x0015_9B2E),
                { "NAM1": "Ow." },
                { "NAM2": "notes" },
                { "NAM3": "" },
                { "SNAM": { "reference": { "plugin": "FalloutNV.esm", "object_id": "000123" } } },
            ]
        });
        let info = translate_info_record(&record, "B21", "FalloutNV.esm", false, "130161:FalloutNV.esm").unwrap();
        let payload = info.authoring_record_payload.unwrap();
        let sigs: Vec<&str> = payload["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field.as_object().unwrap().keys().next().unwrap().as_str())
            .collect();
        assert_eq!(sigs, ["TRDA", "NAM1", "NAM2", "NAM3", "NAM4", "TRDA", "NAM1", "NAM2", "NAM3", "NAM4", "SNAM"]);

        let handle = plugin_handle_new_no_py("Out.esp", Some("fo4"));
        plugin_handle_add_master_no_py(handle, "Fallout4.esm", None).unwrap();
        plugin_handle_add_master_no_py(handle, "FalloutNV.esm", None).unwrap();
        insert_authoring_record_value(handle, &payload).unwrap();
        let read = |sig| plugin_handle_read_raw_subrecords_no_py(handle, "Out.esp:000801", sig).unwrap();
        let (trda, nam4, trdt) = (read("TRDA"), read("NAM4"), read("TRDT"));
        plugin_handle_close_native(handle);

        // Vanilla Fallout4.esm 0013A43C response 1 has this layout:
        // KYWD 0FA853 | 01 | SNDR 00000000 | 01 | 0000 | FFFFFFFF | FFFFFFFF.
        let fo4_trda = |emotion: u32, number: u8, sound: u32| {
            let mut bytes = emotion.to_le_bytes().to_vec();
            bytes.push(number);
            bytes.extend(sound.to_le_bytes());
            bytes.push(1);
            bytes.extend(0_u16.to_le_bytes());
            bytes.extend((-1_i32).to_le_bytes());
            bytes.extend((-1_i32).to_le_bytes());
            bytes
        };
        assert_eq!(trda, [fo4_trda(0x000F_A847, 1, 0), fo4_trda(0x0010_0286, 3, 0x0115_9B2E)]);
        assert!(trda.iter().all(|row| row.len() == 20));
        assert_eq!(nam4, [vec![0_u8], vec![0_u8]]);
        assert!(trdt.is_empty());
    }

    /// A user mod's TRDT sound carries the mod's own master index (The Frontier: 5 masters, so 05 is the mod itself).
    fn lowered_response_sounds(masters: &[&str], sounds: &[u32]) -> (crate::FnvLegacyScriptingContext, Vec<serde_json::Value>) {
        use crate::formkey_mapper::{FormKeyMapper, MapperOptions, ResolutionMode};
        use crate::sym::StringInterner;
        let interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(
            std::iter::empty(),
            MapperOptions {
                output_plugin_name: "The Frontier.esm".into(),
                source_plugin_name: "The Frontier.esm".into(),
                source_master_names: masters.iter().map(|master| master.to_string()).collect(),
                target_master_names: vec!["Fallout4.esm".into()],
                resolution_mode: ResolutionMode::Strict,
                ..MapperOptions::default()
            },
            &interner,
        );
        let mut fields: Vec<serde_json::Value> = Vec::new();
        for (index, sound) in sounds.iter().enumerate() {
            fields.extend([fnv_trdt(0, 0, index as u8 + 1, *sound), json!({ "NAM1": "" }), json!({ "NAM2": "" }), json!({ "NAM3": "" })]);
        }
        let mut ctx = crate::FnvLegacyScriptingContext::new("B21", "The Frontier.esm", false);
        crate::translate_all_dial(&mut ctx, &[(json!({ "fields": fields }), "73DF52:The Frontier.esm".to_string())]);
        lower_translated_info_conditions(&mut ctx, crate::fnv_conditions::LegacyConditionFamily::Fnv, &mut mapper);
        let sounds = ctx.translated_record_payloads.iter().flat_map(|payload| payload.translated_record["fields"].as_array().unwrap().clone())
            .filter_map(|field| field.get("TRDA").cloned()).collect();
        (ctx, sounds)
    }

    #[test]
    fn fnv_trdt_sound_master_index_resolves_or_fails_closed() {
        let masters = ["FalloutNV.esm", "DeadMoney.esm", "HonestHearts.esm", "OldWorldBlues.esm", "LonesomeRoad.esm"];
        let (ctx, trdas) = lowered_response_sounds(&masters, &[0x0573_DF68, 0x0100_0042]);
        assert!(ctx.skipped_records.is_empty(), "{:?}", ctx.skipped_records);
        let sound = |trda: &serde_json::Value| (trda["sound_file"]["reference"]["plugin"].as_str().unwrap().to_string(), trda["sound_file"]["reference"]["object_id"].as_str().unwrap().to_string());
        assert_eq!(sound(&trdas[0]), ("The Frontier.esm".to_string(), "73DF68".to_string()));
        assert_eq!(sound(&trdas[1]), ("DeadMoney.esm".to_string(), "000042".to_string()));
        assert!(trdas.iter().all(|trda| trda.get(RAW_SOUND_KEY).is_none()));

        {
            let (ctx, trdas) = lowered_response_sounds(&["FalloutNV.esm"], &[0x0573_DF68]);
            assert!(trdas.is_empty() && ctx.skipped_records.iter().any(|(_, _, reason)| reason.contains("names a master")), "{:?}", ctx.skipped_records);
        }
    }

    #[test]
    fn group_dial_records_groups_by_repeated_quest_owners() {
        let records = vec![
            json!({ "fields": [{ "QSTI": "001:FNV.esm" }] }),
            json!({ "fields": [{ "QSTI": "002:FNV.esm" }] }),
            json!({ "fields": [{ "QSTI": "001:FNV.esm" }, { "QSTI": "002:FNV.esm" }] }),
        ];
        let groups = group_dial_records(&records);
        assert_eq!(groups.len(), 2);
        let grp1 = groups
            .iter()
            .find(|g| g.quest_owner_form_key == "001:FNV.esm")
            .unwrap();
        assert_eq!(grp1.topics.len(), 2);
        let grp2 = groups
            .iter()
            .find(|g| g.quest_owner_form_key == "002:FNV.esm")
            .unwrap();
        assert_eq!(grp2.topics.len(), 2);
    }

    #[test]
    fn info_result_scripts_keep_begin_and_end_phases() {
        {
            let record = json!({
                "__target_voice_folder": "VTechatticupRenolds",
                "fields": [{
                    "SCHR": [{
                        "SCHR": { "RefCount": 1, "CompiledSize": 28 },
                        "SCTX": { "encoding": "raw-bytes-hex", "hex": "7365747374616765207674656368617474696375702031300D0A736574207674656368617474696375702E486F737461676553746F7256617220746F2032" },
                        "SCRO": { "reference": { "plugin": "FalloutNV.esm", "object_id": "11F935" } }
                    }]
                }]
            });
            let translated = translate_info_record(
                &record,
                "FNV_FO3",
                "FalloutNV.esm",
                true,
                "130161:FalloutNV.esm",
            )
            .unwrap();
            assert_eq!(translated.fragment_phases, [InfoFragmentPhase::Begin]);
            let psc = translated.fragment_psc_text.as_deref().unwrap();
            assert!(psc.contains("Function Fragment_Begin()"));
            assert!(psc.contains("VTechatticup.SetStage(10)"));
            assert!(psc.contains("VTechatticup.HostageStorVar = 2"));
            assert!(psc.contains("FNV_FO3_S_11FC64 Property VTechatticup Auto Const"));
            assert_eq!(
                translated.fragment_properties,
                [InfoFragmentProperty {
                    name: "VTechatticup".into(),
                    papyrus_type: "FNV_FO3_S_11FC64".into(),
                    source_form_key: "11F935:FalloutNV.esm".into(),
                }]
            );
            assert!(translated.fragment_properties[0].papyrus_type.len() <= 38);
            assert!(!psc.contains("Fragment_End"));
        }
        {
            let record = json!({
                "__target_voice_folder": "VTechatticupRenolds",
                "fields": [
                    { "SCHR": [{ "SCHR": { "Flags": ["Enabled"] } }] },
                    { "NEXT": [{
                        "Marker": true,
                        "SCHR": { "RefCount": 1, "CompiledSize": 28 },
                        "SCTX": { "encoding": "raw-bytes-hex", "hex": "736574537461676520565465636861747469637570203130300D0A736574207674656368617474696375702E486F737461676553746F7256617220746F2033" },
                        "SCRO": { "reference": { "plugin": "FalloutNV.esm", "object_id": "11F935" } }
                    }] }
                ]
            });
            let translated = translate_info_record(
                &record,
                "FNV_FO3",
                "FalloutNV.esm",
                true,
                "134B9B:FalloutNV.esm",
            )
            .unwrap();
            assert_eq!(translated.fragment_phases, [InfoFragmentPhase::End]);
            let psc = translated.fragment_psc_text.as_deref().unwrap();
            assert!(psc.contains("Function Fragment_End()"));
            assert!(psc.contains("VTechatticup.SetStage(100)"));
            assert!(psc.contains("VTechatticup.HostageStorVar = 3"));
            assert!(!psc.contains("Fragment_Begin"));
        }
        {
            let record = json!({
                "__target_voice_folder": "VTechatticupRenolds",
                "fields": [
                    { "SCHR": { "Flags": ["Enabled"], "RefCount": 0 } },
                    { "NEXT": null },
                    { "SCHR": { "Flags": ["Enabled"], "RefCount": 1, "CompiledSize": 28 } },
                    { "SCDA": { "encoding": "raw-bytes-hex", "hex": "01020304" } },
                    { "SCTX": { "encoding": "raw-bytes-hex", "hex": "736574537461676520565465636861747469637570203130300D0A736574207674656368617474696375702E486F737461676553746F7256617220746F2033" } },
                    { "SCRO": { "reference": { "plugin": "FalloutNV.esm", "object_id": "11F935" } } }
                ]
            });
            let translated = translate_info_record(
                &record,
                "FNV_FO3",
                "FalloutNV.esm",
                true,
                "134B9B:FalloutNV.esm",
            )
            .unwrap();
            assert_eq!(translated.fragment_phases, [InfoFragmentPhase::End]);
            let psc = translated.fragment_psc_text.unwrap();
            assert!(psc.contains("Function Fragment_End()"));
            assert!(!psc.contains("Fragment_Begin"));
        }
    }

    #[test]
    fn dial_payload_strips_scripts_and_accumulates_one_payload_per_record() {
        {
            let record = json!({
                "__source_form_key": "001234:FNV.esm",
                "form_id": "001234",
                "fields": [
                    { "EDID": "GreetingTopic" },
                    { "QNAM": "001:FNV.esm" },
                    { "SCTX": "begin GameMode\nset x to 1\nend\n" },
                    { "VTCK": "FemaleSultry" },
                    { "VMAD": { "version": 5 } },
                    { "VirtualMachineAdapter": {} },
                    { "FULL": "Hello there" },
                ]
            });
            let payload = dial_payload(&record).unwrap();
            let obj = payload.as_object().expect("object");
            assert!(!obj.contains_key("__source_form_key"));
            assert_eq!(obj.get("form_id").and_then(|v| v.as_str()), Some("001234"));

            let fields = obj.get("fields").and_then(|v| v.as_array()).unwrap();
            let keys: Vec<&str> = fields
                .iter()
                .filter_map(|f| f.as_object()?.keys().next().map(|s| s.as_str()))
                .collect();
            assert!(!keys.contains(&"SCTX"));
            assert!(!keys.contains(&"VTCK"));
            assert!(!keys.contains(&"VMAD"));
            assert!(!keys.contains(&"VirtualMachineAdapter"));
            assert!(keys.contains(&"EDID"));
            assert!(keys.contains(&"QNAM"));
            assert!(keys.contains(&"FULL"));
        }
        {
            let record = json!({ "form_id": "001234" });
            let payload = dial_payload(&record).unwrap();
            assert_eq!(
                payload
                    .as_object()
                    .unwrap()
                    .get("form_id")
                    .and_then(|v| v.as_str()),
                Some("001234")
            );
        }
        {
            let record = json!({
                "fields": [
                    { "EDID": "Topic", "QNAM": "stray" },
                    { "FULL": "Hello" },
                ]
            });
            let payload = dial_payload(&record).unwrap();
            let fields = payload
                .as_object()
                .unwrap()
                .get("fields")
                .and_then(|v| v.as_array())
                .unwrap();
            assert_eq!(fields.len(), 1);
            assert_eq!(
                fields[0].as_object().unwrap().keys().next().unwrap(),
                "FULL"
            );
        }
        {
            use crate::FnvLegacyScriptingContext;
            let mut ctx = FnvLegacyScriptingContext::new("B21", "FNV.esm", false);
            let records = vec![
                (
                    json!({ "fields": [{ "EDID": "T1" }, { "SCTX": "dead" }] }),
                    "001:FNV.esm".to_string(),
                ),
                (
                    json!({ "fields": [{ "EDID": "T2" }] }),
                    "002:FNV.esm".to_string(),
                ),
            ];
            accumulate_dial_records(&mut ctx, &records);
            assert_eq!(ctx.translated_record_payloads.len(), 2);
            assert_eq!(ctx.translated_record_payloads[0].signature, "DIAL");
            assert_eq!(
                ctx.translated_record_payloads[0].source_form_key,
                "001:FNV.esm"
            );
            let fields = ctx.translated_record_payloads[0]
                .translated_record
                .get("fields")
                .and_then(|v| v.as_array())
                .unwrap();
            let keys: Vec<&str> = fields
                .iter()
                .filter_map(|f| f.as_object()?.keys().next().map(|s| s.as_str()))
                .collect();
            assert!(!keys.contains(&"SCTX"));
            assert!(keys.contains(&"EDID"));
        }

        {
            let record = json!({ "fields": [{ "NAM1": "Hi" }, { "SLSD": "" }, { "SCVR": "iNum" }, { "SCRV": 1 }, { "NAM2": "" }] });
            let payload = build_info_payload(&record, None, false);
            let keys: Vec<&str> = payload["fields"].as_array().unwrap().iter().filter_map(|f| f.as_object()?.keys().next().map(String::as_str)).collect();
            assert_eq!(keys, ["NAM1", "NAM2"]);
        }
    }

    /// Goodsprings: Joe's GSJoeCobbIntro line (TCLT GSTrudyToJoe) is answered by Trudy.
    #[test]
    fn conversation_lines_with_choices_get_their_reply_and_fallback() {
        let dial = |key: &str, eid: &str, kind: &str| (json!({ "eid": eid, "fields": [{ "EDID": eid }, { "DATA": { "encoding": "raw-bytes-hex", "hex": kind } }] }), format!("{key}:FalloutNV.esm"));
        let info = |key: &str, next_speaker: u8, flags_1: u8, extra: Vec<Value>| {
            let mut fields = vec![json!({ "DATA": { "type": 1, "next_speaker": next_speaker, "flags_1": flags_1, "flags_2": 0 } })];
            fields.extend(extra);
            (json!({ "fields": fields }), format!("{key}:FalloutNV.esm"))
        };
        let tclt = |key: &str| json!({ "TCLT": format!("{key}:FalloutNV.esm") });
        let quest = |key: &str| json!({ "QSTI": format!("{key}:FalloutNV.esm") });
        let result = json!({ "SCTX": "set VFreeformGoodsprings.bArgumentOver to 1\nGSJoeCobbRef.evp" });
        let dials = vec![
            dial("104DE7", "GSJoeCobbIntro", "0100"),
            dial("105216", "GSTrudyToJoe", "0100"),
            dial("104E00", "PlayerChoice", "0000"),
            dial("104E01", "TwoResults", "0100"),
            dial("104E02", "HELLO", "0100"),
            dial("104E05", "NoInfos", "0100"),
        ];
        let mut infos = vec![
            info("105219", 0, 0, vec![quest("104C66"), tclt("105216")]),
            info("10521A", 0, 0, vec![quest("104C99")]),
            info("105218", 0, 0, vec![quest("104C66"), result.clone()]),
            info("105300", 0, 0x01, vec![tclt("105216")]),
            info("105301", 1, 0, vec![tclt("104E00"), tclt("104E01")]),
            info("105302", 0, 0, vec![result.clone()]),
            info("105303", 0, 0, vec![result]),
            info("105304", 0, 0, vec![tclt("105216")]),
            info("105305", 0, 0, vec![tclt("104E05")]),
        ];
        let topic_of = [
            ("105219", "104DE7"), ("10521A", "105216"), ("105218", "105216"), ("105300", "104DE7"), ("105301", "104DE7"),
            ("105302", "104E01"), ("105303", "104E01"), ("105304", "104E02"), ("105305", "104DE7"),
        ]
        .into_iter()
        .map(|(info, topic)| (format!("{info}:FalloutNV.esm"), format!("{topic}:FalloutNV.esm")))
        .collect();

        let counts = attach_conversation_replies(&mut infos, &dials, &topic_of);
        assert_eq!(counts, ConversationReplyCounts { chains: 3, replies: 2, fallbacks: 1, ambiguous: 1, no_reply_info: 1 });
        // The reply INFO under Joe's quest stands for the topic; Trudy's only result-script INFO is the fallback.
        assert_eq!(infos[0].0[CONVERSATION_REPLY_KEY], json!({ "reply": "105218:FalloutNV.esm", "fallback": "105218:FalloutNV.esm", "keep_speaker": false }));
        // Next speaker Self keeps the speaker talking; the player-choice TCLT is passed over; two result scripts: no fallback.
        assert_eq!(infos[4].0[CONVERSATION_REPLY_KEY], json!({ "reply": "105302:FalloutNV.esm", "fallback": null, "keep_speaker": true }));
        // Goodbye lines and engine topics (HELLO) carry none.
        assert!(infos[3].0.get(CONVERSATION_REPLY_KEY).is_none() && infos[7].0.get(CONVERSATION_REPLY_KEY).is_none());

        let joe = translate_info_record(&json!({ "fields": [], "__source_form_symbols": {}, "__mapped_form_keys": {}, CONVERSATION_REPLY_KEY: infos[0].0[CONVERSATION_REPLY_KEY] }), "B21", "FalloutNV.esm", false, "105219:FalloutNV.esm").unwrap();
        let fragment = joe.fragment_psc_text.clone().unwrap();
        assert_eq!(joe.fragment_phases, [InfoFragmentPhase::End], "{fragment}");
        assert!(fragment.contains("    Fusion:Geck.SayReply(Self, akSpeaker, B21Reply, False, B21ReplyFallback)\n"), "{fragment}");
        let properties: Vec<_> = joe.fragment_properties.iter().map(|p| (p.name.as_str(), p.papyrus_type.as_str(), p.source_form_key.as_str())).collect();
        assert_eq!(properties, [("B21Reply", "TopicInfo", "105218:FalloutNV.esm"), ("B21ReplyFallback", "TopicInfo", "105218:FalloutNV.esm")]);
        let natives = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let corpus = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let compiled = papyrus_core::compiler::compile_source(&fragment, &[natives.to_string(), corpus.to_string_lossy().into_owned()], papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{fragment}", compiled.diagnostics);

        let mut lost = joe.clone();
        lost.fragment_psc_text = None;
        assert!(counts.summary(&infos, &[joe, lost]).ends_with("1 fragments call SayReply, 1 translated without it"));
    }
}
