use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};

use fnv_script_native::ast::{BinOp, Block, Expr, FunctionCall, LValue, Script, Stmt};
use fnv_script_native::context::{
    FnvScriptContext as NativeScriptContext, SymbolMetadata, TargetMetadata,
};
use fnv_script_native::emit::emit_psc;
use fnv_script_native::lower::lower;
use fnv_script_native::parser::parse_script;
use serde::Serialize;
use serde_json::Value;

use super::TranslateError;
use super::function_map::{
    load_native_actor_value_map, load_native_function_map_for_corpus_record, load_native_function_map_for_scpt_record,
};
use super::naming::{HOSTAGE_FREED_GREETING_KEYWORD, generated_editor_id, standalone_script_name};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PapyrusType {
    ObjectReference,
    Actor,
    Quest,
    ActiveMagicEffect,
}

impl PapyrusType {
    pub fn extends_class(self) -> &'static str {
        match self {
            Self::ObjectReference => "ObjectReference",
            Self::Actor => "Actor",
            Self::Quest => "Quest",
            Self::ActiveMagicEffect => "ActiveMagicEffect",
        }
    }

    pub fn from_schr_type(value: i64) -> Self {
        match value {
            1 => Self::Quest,
            0x100 => Self::ActiveMagicEffect,
            _ => Self::ObjectReference,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptCompileStatus {
    SourceGeneratedPendingCompile,
    CompiledSuccess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptTerminalStatus {
    SourceGeneratedPendingCompile,
    MissingSource,
    ScdaOnlyUnsupported,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslatedProperty {
    pub source_name: String,
    pub papyrus_name: String,
    pub papyrus_type: String,
    pub source_form_key: String,
    pub target_form_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScptAttachmentEvidence {
    pub source_target_form_key: String,
    pub target_signature: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExactConsumedScroDependency {
    pub source_symbol: &'static str,
    pub source_local: u32,
    pub semantic: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackageDataAliasContract {
    pub source_script_form_key: String,
    pub owner_quest_property: String,
    pub source_quest_form_key: String,
    pub target_quest_form_key: String,
    pub actor_expression: String,
    pub property_name: String,
    pub requested_package_property: String,
    pub source_package_form_key: String,
    pub target_package_form_key: String,
    pub alias_package_subrecord: String,
    pub operation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DedicatedTopicResponseContract {
    pub source_info_form_key: String,
    pub response_text: String,
    pub goodbye: bool,
    pub random: bool,
    pub random_end: bool,
    pub emotion: String,
    pub emotion_value: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DedicatedTopicContract {
    pub source_script_form_key: String,
    pub keyword_property_name: String,
    pub generated_keyword_editor_id: String,
    pub source_dialogue_form_key: String,
    pub owner_quest_form_key: String,
    pub condition_function_id: u16,
    pub condition_actor_form_key: String,
    pub source_voice_type_form_key: String,
    pub target_info_count: u16,
    pub route_to_scene: bool,
    pub invocation: String,
    pub responses: Vec<DedicatedTopicResponseContract>,
}

#[derive(Debug, Clone)]
pub struct TranslatedScript {
    pub source_editor_id: String,
    pub source_form_key: String,
    pub script_class_name: String,
    pub papyrus_type: PapyrusType,
    pub psc_text: String,
    pub properties: Vec<TranslatedProperty>,
    pub package_data_aliases: Vec<PackageDataAliasContract>,
    pub dedicated_topics: Vec<DedicatedTopicContract>,
    pub deferred_creature_quest: Option<super::deferred_creature_quests::DeferredCreatureQuest>,
    pub compile_status: ScriptCompileStatus,
    pub terminal_status: ScriptTerminalStatus,
}

#[derive(Debug, Clone)]
pub struct ScptTranslationOutcome {
    pub source_editor_id: String,
    pub source_form_key: String,
    pub status: ScriptTerminalStatus,
    pub translated: Option<TranslatedScript>,
    pub diagnostic: Option<String>,
}

/// The Weapon Repair Kit is a B21_CND misc item in FO4, spent only from the repair menu.
pub fn alch_becomes_misc(editor_id: &str) -> bool {
    editor_id.eq_ignore_ascii_case("NVRepairKit")
}

pub fn translate_scpt_record(
    record: &Value,
    mod_prefix: &str,
    source_form_key: &str,
) -> Result<TranslatedScript, TranslateError> {
    let mapped = mapped_form_keys_from_payload(record);
    translate_scpt_record_with_form_key_map(record, mod_prefix, source_form_key, &mapped)
}

pub fn translate_scpt_record_with_form_key_map(
    record: &Value,
    mod_prefix: &str,
    source_form_key: &str,
    mapped_form_keys: &HashMap<String, String>,
) -> Result<TranslatedScript, TranslateError> {
    translate_scpt_record_with_form_key_map_and_attachments(
        record,
        mod_prefix,
        source_form_key,
        mapped_form_keys,
        &[],
    )
}

pub fn translate_scpt_record_with_form_key_map_and_attachments(
    record: &Value,
    mod_prefix: &str,
    source_form_key: &str,
    mapped_form_keys: &HashMap<String, String>,
    attachments: &[ScptAttachmentEvidence],
) -> Result<TranslatedScript, TranslateError> {
    let outcome = translate_scpt_record_outcome_with_attachments(
        record,
        mod_prefix,
        source_form_key,
        mapped_form_keys,
        attachments,
    );
    match outcome.translated {
        Some(translated) => Ok(translated),
        None => Err(TranslateError::Semantic(outcome.diagnostic.unwrap_or_else(
            || format!("SCPT translation ended as {:?}", outcome.status),
        ))),
    }
}

pub fn translate_scpt_record_with_attachments(
    record: &Value,
    mod_prefix: &str,
    source_form_key: &str,
    attachments: &[ScptAttachmentEvidence],
) -> Result<TranslatedScript, TranslateError> {
    let mapped = mapped_form_keys_from_payload(record);
    translate_scpt_record_with_form_key_map_and_attachments(
        record,
        mod_prefix,
        source_form_key,
        &mapped,
        attachments,
    )
}

pub fn translate_scpt_record_outcome(
    record: &Value,
    mod_prefix: &str,
    source_form_key: &str,
    mapped_form_keys: &HashMap<String, String>,
) -> ScptTranslationOutcome {
    translate_scpt_record_outcome_with_attachments(
        record,
        mod_prefix,
        source_form_key,
        mapped_form_keys,
        &[],
    )
}

pub fn translate_scpt_record_outcome_with_attachments(
    record: &Value,
    mod_prefix: &str,
    source_form_key: &str,
    mapped_form_keys: &HashMap<String, String>,
    attachments: &[ScptAttachmentEvidence],
) -> ScptTranslationOutcome {
    let eid = extract_eid(record);
    match translate_scpt_record_inner(
        record,
        mod_prefix,
        source_form_key,
        mapped_form_keys,
        attachments,
    ) {
        Ok(translated) => ScptTranslationOutcome {
            source_editor_id: eid,
            source_form_key: source_form_key.to_string(),
            status: ScriptTerminalStatus::SourceGeneratedPendingCompile,
            translated: Some(translated),
            diagnostic: None,
        },
        Err((status, diagnostic)) => ScptTranslationOutcome {
            source_editor_id: eid,
            source_form_key: source_form_key.to_string(),
            status,
            translated: None,
            diagnostic: Some(diagnostic),
        },
    }
}

/// Payload key: the reader already knows the script cannot be bound; the value is the receipt reason.
pub const REFUSAL_KEY: &str = "__refusal";
/// Payload key a reader sets to the delay of the quest a script is attached to, in seconds.
pub const QUEST_DELAY_KEY: &str = "__quest_delay";

fn translate_scpt_record_inner(
    record: &Value,
    mod_prefix: &str,
    source_form_key: &str,
    mapped_form_keys: &HashMap<String, String>,
    attachments: &[ScptAttachmentEvidence],
) -> Result<TranslatedScript, (ScriptTerminalStatus, String)> {
    let eid = extract_eid(record);
    // Quest scripts are exempt from refusal: other scripts use their variables as property types.
    let schr = field_value_any(record, &["SCHR", "BasicScriptData"]);
    let is_quest = schr.and_then(schr_raw_type).or_else(|| schr.and_then(|v| v.get("type")).and_then(Value::as_i64)) == Some(1);
    let kept_whole = record.get(MEMBER_TARGET_KEY).and_then(Value::as_bool) == Some(true);
    if !is_quest && !kept_whole && let Some(reason) = record.get(REFUSAL_KEY).and_then(Value::as_str) {
        return Err((ScriptTerminalStatus::Unsupported, format!("SCPT '{eid}': {reason}")));
    }
    let source_local = record.get("__script_form_key").and_then(Value::as_str).unwrap_or(source_form_key)
        .split([':', '@'])
        .next()
        .and_then(|local| {
            u32::from_str_radix(local.trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
        })
        .filter(|local| *local <= 0x00FF_FFFF)
        .ok_or_else(|| {
            (
                ScriptTerminalStatus::Unsupported,
                format!("SCPT '{eid}' has invalid source FormKey '{source_form_key}'"),
            )
        })?;
    let class_name = standalone_script_name(mod_prefix, source_local);
    if class_name.len() > 38 {
        return Err((
            ScriptTerminalStatus::Unsupported,
            format!(
                "SCPT '{eid}' compact class name '{class_name}' exceeds the FO4 Papyrus 38-character limit"
            ),
        ));
    }
    let source = match extract_script_source(record) {
        SourcePayload::Decoded(source) if !source.trim().is_empty() => source,
        SourcePayload::ScdaOnly => {
            return Err((
                ScriptTerminalStatus::ScdaOnlyUnsupported,
                format!(
                    "SCPT '{eid}' has SCDA bytes but no SCTX source; SCDA decompilation is unsupported"
                ),
            ));
        }
        SourcePayload::Missing | SourcePayload::Decoded(_) => {
            return Err((
                ScriptTerminalStatus::MissingSource,
                format!("SCPT '{eid}' has no usable SCTX source"),
            ));
        }
        SourcePayload::Invalid(error) => {
            return Err((
                ScriptTerminalStatus::Unsupported,
                format!("SCPT '{eid}': {error}"),
            ));
        }
    };

    let mcm_mod_name = mcm_mod_name(mod_prefix, &eid);
    let (source, mcm) = match super::mcm::extract(&source, &mcm_mod_name, &mcm_defaults(record)) {
        Some(mcm) => (mcm.source.clone(), Some((mcm_mod_name, mcm))),
        None => (source, None),
    };
    let (source, deferred_creature_quest) = super::deferred_creature_quests::partition(
        &source, source_form_key, &eid,
        !attachments.is_empty() && attachments.iter().all(|item| matches!(item.target_signature.as_str(), "CREA" | "NPC_")),
    ).map_err(|error| (ScriptTerminalStatus::Unsupported, error.to_string()))?;
    let mut script = parse_script(&source).map_err(|error| {
        (
            ScriptTerminalStatus::Unsupported,
            format!("SCPT '{eid}' parse failed: {error}"),
        )
    })?;
    validate_exact_slice_source(&eid, source_form_key, &source)
        .map_err(|error| (ScriptTerminalStatus::Unsupported, error.to_string()))?;
    normalize_exact_slice_ast(&mut script, &eid, source_form_key)
        .map_err(|error| (ScriptTerminalStatus::Unsupported, error.to_string()))?;
    let papyrus_type = papyrus_type_for_record(record, &script, &eid, source_form_key, attachments)
        .map_err(|error| (ScriptTerminalStatus::Unsupported, error.to_string()))?;
    if record.get(NEVER_COMPILED_KEY).and_then(Value::as_bool) == Some(true) {
        script.blocks.retain(|block| block.event.eq_ignore_ascii_case("Function") || block.event.eq_ignore_ascii_case("SayToDone"));
        script.blocks.iter_mut().for_each(|block| block.statements.clear());
    }
    // Quest and member-target scripts keep the corpus function map and untyped arguments.
    let lenient = papyrus_type == PapyrusType::Quest || kept_whole;
    let mut target = TargetMetadata::for_extends(papyrus_type.extends_class());
    // Never skip a script for one construct: what cannot be lowered becomes a `B21 unconverted` comment.
    target.lenient_statements = true;
    register_package_watchers(&mut target, record, Some(source_form_key), mod_prefix);
    target.form_ref_members = record.get(super::form_ref_members::FORM_REF_MEMBERS_KEY).and_then(Value::as_array).into_iter().flatten()
        .filter_map(Value::as_str).map(str::to_ascii_lowercase).collect();
    if papyrus_type == PapyrusType::Quest
        && let Some(delay) = record.get(QUEST_DELAY_KEY).and_then(Value::as_f64)
    {
        // shortcut: sub-second delays keep the 1 s floor; honour them only if a VM-load budget is agreed.
        target.game_mode_timer_seconds = delay.max(target.game_mode_timer_seconds);
    }
    if papyrus_type == PapyrusType::Quest && crate::function_map::LEGENDS_SCRIPT_NATIVES_ENABLED {
        target.game_mode_timer_interval = Some(format!(
            "Fusion:Geck.GetQuestDelay(Self, {:.1})",
            target.game_mode_timer_seconds
        ));
    }
    target.game_mode_native_frames = !attachments.is_empty()
        && attachments.iter().all(|attachment| matches!(attachment.target_signature.as_str(), "CREA" | "NPC_"));
    target.weapon_item = !attachments.is_empty() && attachments.iter().all(|attachment| attachment.target_signature == "WEAP");
    target.source_plugin = source_form_key.split_once([':', '@']).map(|(_, plugin)| plugin.to_string());
    let function_map = match source_function_map_overlay(record) {
        Some(overlay) => crate::function_map::load_native_function_map_with_overlay(overlay),
        None if lenient => load_native_function_map_for_corpus_record(&eid, source_form_key, mod_prefix),
        None => load_native_function_map_for_scpt_record(&eid, source_form_key, mod_prefix),
    }
    .map_err(|error| (ScriptTerminalStatus::Unsupported, format!("SCPT '{eid}' load function map: {error}")))?;
    quoted_form_arguments_as_names(&mut script, &function_map);
    if exact_source_identity(source_form_key, 0x123191)
        && eid.eq_ignore_ascii_case("TecMineHostage")
    {
        target.insert_symbol(
            "akKiller",
            SymbolMetadata::new("akKiller", "Actor").intrinsic(),
        );
    }
    let mut properties = populate_external_symbols(
        &script,
        record,
        &eid,
        source_form_key,
        mod_prefix,
        papyrus_type,
        mapped_form_keys,
        &function_map,
        &mut target,
        true,
    )
    .map_err(|error| (ScriptTerminalStatus::Unsupported, error.to_string()))?;
    let package_data_aliases = exact_package_data_aliases(&eid, source_form_key, &properties)
        .map_err(|error| (ScriptTerminalStatus::Unsupported, error.to_string()))?;
    let dedicated_topics = exact_dedicated_topic_contracts(&eid, source_form_key, mod_prefix);
    add_exact_slice_bindings(
        &eid,
        source_form_key,
        mod_prefix,
        &mut target,
        &mut properties,
    )
    .map_err(|error| (ScriptTerminalStatus::Unsupported, error.to_string()))?;

    let mut actor_value_map = load_native_actor_value_map().map_err(|error| {
        (
            ScriptTerminalStatus::Unsupported,
            format!("SCPT '{eid}' load actor values: {error}"),
        )
    })?;
    for (name, binding) in record.get("__actor_value_bindings").and_then(Value::as_object).into_iter().flatten() {
        if let Some(property) = binding.get(0).and_then(Value::as_str) {
            actor_value_map.insert(name.to_ascii_lowercase(), property.to_string());
        }
    }
    let ctx = NativeScriptContext {
        function_map,
        actor_value_map,
        mod_prefix: mod_prefix.to_string(),
        strict: !lenient,
        script_class_name: class_name.clone(),
        papyrus_extends: papyrus_type.extends_class().to_string(),
        target,
    };
    let module = lower(&script, &ctx).map_err(|error| {
        (
            ScriptTerminalStatus::Unsupported,
            format!("SCPT '{eid}' lowering failed: {error}"),
        )
    })?;

    let mut psc_text = emit_psc(&module);
    if let Some((mod_name, mcm)) = &mcm {
        for warning in &mcm.warnings {
            psc_text.push_str(&format!("; {}\n", warning.replace(['\r', '\n'], " ")));
        }
        psc_text.push_str(&super::mcm::files_marker(mod_name, &mcm.options));
    }
    for loss in &module.losses {
        psc_text.push_str(&format!("; {} {}\n", fnv_script_native::lower::UNCONVERTED_COMMENT, loss.replace(['\r', '\n'], " ")));
    }
    if exact_source_identity(source_form_key, 0x11FC64)
        && eid.eq_ignore_ascii_case("VTechatticupQuestScript")
    {
        psc_text.push_str(
            "\nFunction AddFreedHostage()\n    NumHostages += 1\nEndFunction\n\nFunction MarkHostageDead()\n    HostagesDead = 1\nEndFunction\n",
        );
    }
    if exact_source_identity(source_form_key, 0x123191)
        && eid.eq_ignore_ascii_case("TecMineHostage")
    {
        psc_text.push_str(
            "\nEvent OnPackageEnd(Package akOldPackage)\n    If akOldPackage == TecMineHostageEscape\n        Self.Disable()\n    EndIf\nEndEvent\n",
        );
    }
    for contract in &package_data_aliases {
        insert_psc_property(
            &mut psc_text,
            &format!(
                "ReferenceAlias Property {} Auto Const",
                contract.property_name
            ),
        );
    }
    properties.retain(|property| !resolve_topic_on_read(&mut psc_text, property));
    udf_forms_as_locals(&mut psc_text, &mut properties);
    Ok(TranslatedScript {
        source_editor_id: eid,
        source_form_key: source_form_key.to_string(),
        script_class_name: class_name,
        papyrus_type,
        psc_text,
        properties,
        package_data_aliases,
        dedicated_topics,
        deferred_creature_quest,
        compile_status: ScriptCompileStatus::SourceGeneratedPendingCompile,
        terminal_status: ScriptTerminalStatus::SourceGeneratedPendingCompile,
    })
}

/// Payload key a reader sets to `{lowercase global editor id: initial value}` for the globals an MCM script binds.
pub const MCM_DEFAULTS_KEY: &str = "__mcm_defaults";

fn mcm_defaults(record: &Value) -> HashMap<String, f64> {
    record.get(MCM_DEFAULTS_KEY).and_then(Value::as_object).into_iter().flatten().filter_map(|(name, value)| Some((name.to_ascii_lowercase(), value.as_f64()?))).collect()
}

/// The FO4 MCM mod name of an FNV MCM script: `SynthMcmScript` -> `<prefix>_Synth`.
fn mcm_mod_name(mod_prefix: &str, eid: &str) -> String {
    let lower = eid.to_ascii_lowercase();
    let stem = lower.strip_suffix("script").unwrap_or(&lower);
    let stem = stem.strip_suffix("mcm").unwrap_or(stem);
    let stem = if stem.is_empty() { eid } else { &eid[..stem.len()] };
    format!("{mod_prefix}_{stem}")
}

#[derive(Debug, Clone, Default)]
pub struct TranslatedFragmentBody {
    /// Papyrus statements, one per line, unindented relative to the function body.
    pub body: String,
    pub properties: Vec<TranslatedProperty>,
    /// Statements or the whole body that could not be lowered (kept as `B21 unconverted` comments).
    pub losses: usize,
}

/// Source the reader substitutes for a result script the GECK never compiled (CompiledSize 0, no SCDA); the game ran none of it.
pub const UNCOMPILED_RESULT_SCRIPT: &str = "B21UncompiledResultScript";

/// SCPT payload key: the GECK never compiled the script. The class keeps its variables, the UDF `Call` and the
/// `SayToDone` functions other scripts call, with no statements or events.
pub const NEVER_COMPILED_KEY: &str = "__never_compiled";

/// Never refuses: whatever does not lower becomes a comment. `context` is the owner record payload;
/// `extends` types the implicit reference (`Quest` for stage fragments, `Actor` for INFO speakers).
pub fn translate_fragment_body(
    source: &str,
    context: &Value,
    mod_prefix: &str,
    owner_form_key: &str,
    extends: PapyrusType,
) -> TranslatedFragmentBody {
    if source == UNCOMPILED_RESULT_SCRIPT {
        return TranslatedFragmentBody { body: "; The GECK never compiled this result script, so the game runs none of it".into(), ..Default::default() };
    }
    let commented = |reason: &str| TranslatedFragmentBody {
        body: std::iter::once(format!("; {} {reason}", fnv_script_native::lower::UNCONVERTED_COMMENT))
            .chain(source.lines().filter(|line| !line.trim().is_empty()).map(|line| format!("; {}", line.trim())))
            .collect::<Vec<_>>()
            .join("\n"),
        properties: Vec::new(),
        losses: 1,
    };
    let eid = extract_eid(context);
    let wrapped = format!("scn B21Fragment\nbegin OnInit\n{source}\nend\n");
    let mut script = match parse_script(&wrapped) {
        Ok(script) => script,
        Err(error) => return commented(&format!("parse: {error}")),
    };
    let function_map = match load_native_function_map_for_corpus_record(&eid, owner_form_key, mod_prefix).map_err(|error| error.to_string()) {
        Ok(map) => map,
        Err(error) => return commented(&format!("function map: {error}")),
    };
    quoted_form_arguments_as_names(&mut script, &function_map);
    let mut target = TargetMetadata::for_extends(extends.extends_class());
    target.lenient_statements = true;
    target.result_script = true;
    target.source_plugin = owner_form_key.split_once([':', '@']).map(|(_, plugin)| plugin.to_string());
    register_package_watchers(&mut target, context, None, mod_prefix);
    let mapped = mapped_form_keys_from_payload(context);
    let properties = match populate_external_symbols(&script, context, &eid, owner_form_key, mod_prefix, extends, &mapped, &function_map, &mut target, true) {
        Ok(properties) => properties,
        Err(error) => return commented(&error.to_string()),
    };
    let actor_value_map = match load_native_actor_value_map() {
        Ok(map) => map,
        Err(error) => return commented(&format!("actor values: {error}")),
    };
    let ctx = NativeScriptContext {
        function_map,
        actor_value_map,
        mod_prefix: mod_prefix.to_string(),
        strict: false,
        script_class_name: "B21Fragment".into(),
        papyrus_extends: extends.extends_class().to_string(),
        target,
    };
    let module = match lower(&script, &ctx) {
        Ok(module) => module,
        Err(error) => return commented(&error.to_string()),
    };
    if !module.losses.is_empty() {
        return commented(&module.losses.join("; "));
    }
    // The result script's own variables and generated state (the message box button) are locals of its fragment function.
    let locals = module
        .properties
        .iter()
        .filter(|property| property.kind == fnv_script_native::context::PropertyKind::MutableState)
        .map(|property| match &property.initial {
            Some(initial) => format!("{} {} = {initial}", property.ty, property.name),
            None => format!("{} {}", property.ty, property.name),
        })
        .chain(module.vars.iter().map(|var| match &var.initial {
            Some(initial) => format!("{} {} = {initial}", var.ty, var.name),
            None => format!("{} {}", var.ty, var.name),
        }))
        .collect::<Vec<_>>();
    let psc = emit_psc(&fnv_script_native::lower::Module { vars: Vec::new(), properties: Vec::new(), losses: Vec::new(), ..module });
    let body = locals
        .iter()
        .map(String::as_str)
        .chain(super::quest::extract_first_event_body(&psc).lines().map(|line| line.strip_prefix("    ").unwrap_or(line)))
        .collect::<Vec<_>>()
        .join("\n");
    TranslatedFragmentBody {
        losses: body.matches(fnv_script_native::lower::UNCONVERTED_COMMENT).count(),
        body,
        properties,
    }
}

/// A UDF script of an xNVSE mod (a .txt under nvse/plugins/scripts) as the Papyrus script `class_name` (`FNVUDF:<name>`)
/// with a Global `Call`. A bare statement list becomes a function without parameters.
pub fn translate_udf_text(source: &str, context: &Value, mod_prefix: &str, owner_form_key: &str, class_name: &str) -> Result<TranslatedFragmentBody, String> {
    let has_function = source.lines().any(|line| {
        let mut words = line.split_whitespace();
        words.next().is_some_and(|word| word.eq_ignore_ascii_case("begin")) && words.next().is_some_and(|word| word.to_ascii_lowercase().starts_with("function"))
    });
    let body: Vec<&str> = source
        .lines()
        .skip_while(|line| line.trim().is_empty())
        .enumerate()
        .filter(|(index, line)| {
            let first = line.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
            *index != 0 || !matches!(first.as_str(), "scn" | "scriptname")
        })
        .map(|(_, line)| line)
        .collect();
    let wrapped = if has_function { format!("scn B21Udf
{}
", body.join("
")) } else { format!("scn B21Udf
Begin Function {{}}
{}
End
", body.join("
")) };
    let mut script = parse_script(&wrapped).map_err(|error| format!("parse: {error}"))?;
    let eid = extract_eid(context);
    let function_map = load_native_function_map_for_corpus_record(&eid, owner_form_key, mod_prefix)
        .map_err(|error| format!("function map: {error}"))?;
    quoted_form_arguments_as_names(&mut script, &function_map);
    let extends = PapyrusType::ObjectReference;
    let mut target = TargetMetadata::for_extends(extends.extends_class());
    target.lenient_statements = true;
    let mapped = mapped_form_keys_from_payload(context);
    let properties = populate_external_symbols(&script, context, &eid, owner_form_key, mod_prefix, extends, &mapped, &function_map, &mut target, true).map_err(|error| error.to_string())?;
    let ctx = NativeScriptContext {
        function_map,
        actor_value_map: load_native_actor_value_map().map_err(|error| format!("actor values: {error}"))?,
        mod_prefix: mod_prefix.to_string(),
        strict: false,
        script_class_name: class_name.into(),
        papyrus_extends: extends.extends_class().to_string(),
        target,
    };
    let module = lower(&script, &ctx).map_err(|error| error.to_string())?;
    let raw = emit_psc(&module);
    let psc = forms_as_locals(&raw, &properties);
    Ok(TranslatedFragmentBody { losses: psc.matches(fnv_script_native::lower::UNCONVERTED_COMMENT).count() + module.losses.len(), body: psc, properties: Vec::new() })
}

/// A Global function has no instance, so a property it reads is None: each bound form becomes a local of every Global
/// function that names it.
fn forms_as_locals(psc: &str, properties: &[TranslatedProperty]) -> String {
    let is_property_line = |line: &str, property: &TranslatedProperty| {
        let mut words = line.split_whitespace();
        words.next().is_some_and(|ty| ty.eq_ignore_ascii_case(&property.papyrus_type))
            && words.next().is_some_and(|word| word.eq_ignore_ascii_case("Property"))
            && words.next().is_some_and(|name| name.eq_ignore_ascii_case(&property.papyrus_name))
    };
    let kept: Vec<&str> = psc.lines().filter(|line| !properties.iter().any(|property| is_property_line(line, property))).collect();
    let names_word = |text: &str, name: &str| {
        let lower = text.to_ascii_lowercase();
        let name = name.to_ascii_lowercase();
        lower.match_indices(&name).any(|(at, _)| {
            let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            !word(lower[..at].chars().next_back()) && !word(lower[at + name.len()..].chars().next())
        })
    };
    let mut out = Vec::new();
    let mut index = 0;
    while index < kept.len() {
        let line = kept[index];
        out.push(line.to_owned());
        index += 1;
        let header = line.trim_start();
        if !(header.split_whitespace().take(2).any(|word| word.eq_ignore_ascii_case("Function")) && header.trim_end().to_ascii_lowercase().ends_with(" global")) {
            continue;
        }
        let end = kept[index..].iter().position(|line| line.trim().eq_ignore_ascii_case("EndFunction")).map_or(kept.len(), |at| index + at);
        let body = kept[index..end].join("\n");
        for property in properties.iter().filter(|property| names_word(&body, &property.papyrus_name)) {
            let value = match property.target_form_key.as_deref().and_then(|key| key.split_once(':')) {
                Some((local, plugin)) => format!("Game.GetFormFromFile(0x{local}, \"{plugin}\") as {}", property.papyrus_type),
                None => "None".into(),
            };
            out.push(format!("    {} {} = {value}", property.papyrus_type, property.papyrus_name));
        }
    }
    out.join("\n") + "\n"
}

fn udf_forms_as_locals(psc: &mut String, properties: &mut Vec<TranslatedProperty>) {
    let instance_code = psc.lines().any(|line| {
        let mut words = line.split_whitespace().take(2);
        let event = line.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case("Event"));
        event || (words.any(|word| word.eq_ignore_ascii_case("Function")) && !line.trim_end().to_ascii_lowercase().ends_with(" global"))
    });
    if !instance_code && psc.contains("Function Call(") {
        *psc = forms_as_locals(psc, properties);
        properties.clear();
    }
}

fn validate_exact_slice_source(
    editor_id: &str,
    source_form_key: &str,
    source: &str,
) -> Result<(), ConversionError> {
    let local = source_form_key
        .split([':', '@'])
        .next()
        .and_then(|value| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok());
    let normalized = source
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let required = match (local, editor_id.to_ascii_lowercase().as_str()) {
        (Some(0x134491), "nvtechatticuprenoldsdialoguescript") => {
            ["nvtecncrrenoldsref.addscriptpackage techaticupncrrenoldsdialoguepackage"].as_slice()
        }
        (Some(0x123191), "tecminehostage") => [
            "addreputation repnvncr 0 3",
            "addscriptpackage tecminehostageescape",
        ]
        .as_slice(),
        _ => return Ok(()),
    };
    for expected in required {
        if !normalized.contains(expected) {
            return Err(ConversionError::Missing(format!(
                "SCPT '{editor_id}' exact-slice semantic audit mismatch: missing `{expected}`"
            )));
        }
    }
    Ok(())
}

const HOSTAGE_SEMANTIC_SCRO: [ExactConsumedScroDependency; 2] = [
    ExactConsumedScroDependency {
        source_symbol: "Player",
        source_local: 0x000014,
        semantic: "Player is resolved by the Game.GetPlayer intrinsic",
    },
    ExactConsumedScroDependency {
        source_symbol: "GREETING",
        source_local: 0x0000C8,
        semantic: "global GREETING is projected to the audited three-INFO hostage Topic",
    },
];

const RENOLDS_TRIGGER_SEMANTIC_SCRO: [ExactConsumedScroDependency; 1] =
    [ExactConsumedScroDependency {
        source_symbol: "Player",
        source_local: 0x000014,
        semantic: "Player is resolved by the Game.GetPlayer intrinsic",
    }];

pub fn exact_consumed_scro_dependencies(
    editor_id: &str,
    source_form_key: &str,
) -> &'static [ExactConsumedScroDependency] {
    if exact_source_identity(source_form_key, 0x123191)
        && editor_id.eq_ignore_ascii_case("TecMineHostage")
    {
        &HOSTAGE_SEMANTIC_SCRO
    } else if exact_source_identity(source_form_key, 0x134491)
        && editor_id.eq_ignore_ascii_case("NVTechatticupRenoldsDialogueScript")
    {
        &RENOLDS_TRIGGER_SEMANTIC_SCRO
    } else {
        &[]
    }
}

/// `mod_prefix`: the output's prefix, which names the generated KYWD (`<prefix>_TecMineHostageFreedGreeting`).
pub fn exact_dedicated_topic_contracts(
    editor_id: &str,
    source_form_key: &str,
    mod_prefix: &str,
) -> Vec<DedicatedTopicContract> {
    if !exact_source_identity(source_form_key, 0x123191)
        || !editor_id.eq_ignore_ascii_case("TecMineHostage")
    {
        return Vec::new();
    }
    vec![DedicatedTopicContract {
        source_script_form_key: source_form_key.into(),
        keyword_property_name: "TecMineHostageFreedGreeting".into(),
        generated_keyword_editor_id: generated_editor_id(mod_prefix, HOSTAGE_FREED_GREETING_KEYWORD),
        source_dialogue_form_key: "0000C8:FalloutNV.esm".into(),
        owner_quest_form_key: "11F935:FalloutNV.esm".into(),
        condition_function_id: 72,
        condition_actor_form_key: "123193:FalloutNV.esm".into(),
        source_voice_type_form_key: "02AB62:FalloutNV.esm".into(),
        target_info_count: 3,
        route_to_scene: false,
        invocation: "Self.SayCustom(TecMineHostageFreedGreeting, None, false, Game.GetPlayer())"
            .into(),
        responses: vec![
            DedicatedTopicResponseContract {
                source_info_form_key: "15734B:FalloutNV.esm".into(),
                response_text: "I'm getting out of here.".into(),
                goodbye: true,
                random: true,
                random_end: false,
                emotion: "Fear".into(),
                emotion_value: 20,
            },
            DedicatedTopicResponseContract {
                source_info_form_key: "15734C:FalloutNV.esm".into(),
                response_text: "Fuck this place.".into(),
                goodbye: true,
                random: true,
                random_end: false,
                emotion: "Anger".into(),
                emotion_value: 20,
            },
            DedicatedTopicResponseContract {
                source_info_form_key: "15734D:FalloutNV.esm".into(),
                response_text: "The Legion will pay for this.".into(),
                goodbye: true,
                random: true,
                random_end: true,
                emotion: "Anger".into(),
                emotion_value: 20,
            },
        ],
    }]
}

pub fn is_exact_compat_consumed_scro(
    editor_id: &str,
    source_form_key: &str,
    source_scro_form_key: &str,
) -> bool {
    let Some((local, plugin)) = form_key_identity(source_scro_form_key) else {
        return false;
    };
    plugin.eq_ignore_ascii_case("FalloutNV.esm")
        && exact_consumed_scro_dependencies(editor_id, source_form_key)
            .iter()
            .any(|dependency| dependency.source_local == local)
}

fn form_key_identity(form_key: &str) -> Option<(u32, &str)> {
    let (local, plugin) = form_key.split_once([':', '@'])?;
    let local = u32::from_str_radix(local.trim_start_matches("0x"), 16).ok()?;
    Some((local, plugin))
}

fn exact_source_identity(form_key: &str, expected_local: u32) -> bool {
    matches!(
        form_key_identity(form_key),
        Some((local, plugin))
            if local == expected_local && plugin.eq_ignore_ascii_case("FalloutNV.esm")
    )
}

fn exact_package_data_aliases(
    editor_id: &str,
    source_form_key: &str,
    properties: &[TranslatedProperty],
) -> Result<Vec<PackageDataAliasContract>, ConversionError> {
    let audited = if exact_source_identity(source_form_key, 0x123191)
        && editor_id.eq_ignore_ascii_case("TecMineHostage")
    {
        Some((
            "Self",
            "TecMineHostageEscapeData",
            "TecMineHostageEscape",
            0x1231B6,
        ))
    } else if exact_source_identity(source_form_key, 0x134491)
        && editor_id.eq_ignore_ascii_case("NVTechatticupRenoldsDialogueScript")
    {
        Some((
            "NVTecNCRRenoldsREF",
            "TechaticupNCRRenoldsDialoguePackageData",
            "TechaticupNCRRenoldsDialoguePackage",
            0x13289E,
        ))
    } else {
        None
    };
    let Some((actor_expression, property_name, package_property, package_local)) = audited else {
        return Ok(Vec::new());
    };
    let quest = properties
        .iter()
        .find(|property| property.source_name.eq_ignore_ascii_case("VTechatticup"))
        .ok_or_else(|| ConversionError::InvalidData(format!("SCPT '{editor_id}' package alias requires VTechatticup QUST")))?;
    let target_quest_form_key = quest.target_form_key.clone().ok_or_else(|| {
        ConversionError::InvalidData(format!("SCPT '{editor_id}' package alias requires mapped VTechatticup QUST"))
    })?;
    let package = properties
        .iter()
        .find(|property| {
            property.source_name.eq_ignore_ascii_case(package_property)
                && form_key_has_local(&property.source_form_key, package_local)
        })
        .ok_or_else(|| {
            ConversionError::InvalidData(format!("SCPT '{editor_id}' package alias requires audited PACK {package_local:06X}"))
        })?;
    let target_package_form_key = package.target_form_key.clone().ok_or_else(|| {
        ConversionError::InvalidData(format!("SCPT '{editor_id}' package alias requires mapped PACK {package_local:06X}"))
    })?;
    Ok(vec![PackageDataAliasContract {
        source_script_form_key: source_form_key.to_string(),
        owner_quest_property: "VTechatticup".into(),
        source_quest_form_key: quest.source_form_key.clone(),
        target_quest_form_key,
        actor_expression: actor_expression.into(),
        property_name: property_name.into(),
        requested_package_property: package_property.into(),
        source_package_form_key: package.source_form_key.clone(),
        target_package_form_key,
        alias_package_subrecord: "ALPC".into(),
        operation: format!(
            "{property_name}.ApplyToRef({actor_expression}); {actor_expression}.EvaluatePackage(true)"
        ),
    }])
}

fn normalize_exact_slice_ast(
    script: &mut Script,
    editor_id: &str,
    source_form_key: &str,
) -> Result<(), ConversionError> {
    if !exact_source_identity(source_form_key, 0x123191)
        || !editor_id.eq_ignore_ascii_case("TecMineHostage")
    {
        return Ok(());
    }
    merge_exact_hostage_death_blocks(script)?;
    let mut normalized_reputation = 0;
    let mut normalized_greeting = 0;
    for block in &mut script.blocks {
        normalize_hostage_statements(
            &mut block.statements,
            &mut normalized_reputation,
            &mut normalized_greeting,
        )?;
    }
    if normalized_reputation != 1 {
        return Err(ConversionError::InvalidData(format!(
            "SCPT '{editor_id}' expected one exact RepNVNCR reputation call, observed {normalized_reputation}"
        )));
    }
    if normalized_greeting != 1 {
        return Err(ConversionError::InvalidData(format!(
            "SCPT '{editor_id}' expected one exact SayTo player GREETING call, observed {normalized_greeting}"
        )));
    }
    let mut freed_updates = 0;
    let mut death_updates = 0;
    for block in &mut script.blocks {
        normalize_hostage_state_statements(
            &mut block.statements,
            &mut freed_updates,
            &mut death_updates,
        );
    }
    if freed_updates != 1 || death_updates != 1 {
        return Err(ConversionError::InvalidData(format!(
            "SCPT '{editor_id}' hostage quest-state audit changed: freed={freed_updates} dead={death_updates}"
        )));
    }
    Ok(())
}

fn merge_exact_hostage_death_blocks(script: &mut Script) -> Result<(), ConversionError> {
    let death_indices = script
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| block.event.eq_ignore_ascii_case("OnDeath"))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if death_indices.len() != 2 {
        return Err(ConversionError::InvalidData(format!(
            "TecMineHostage death event audit changed: expected=2 observed={}",
            death_indices.len()
        )));
    }
    let unfiltered = death_indices
        .iter()
        .copied()
        .find(|index| script.blocks[*index].args.is_empty())
        .ok_or_else(|| ConversionError::InvalidData("TecMineHostage lacks unfiltered OnDeath block".to_string()))?;
    let player_filtered = death_indices
        .iter()
        .copied()
        .find(|index| {
            matches!(script.blocks[*index].args.as_slice(), [Expr::Ident(name)] if name.eq_ignore_ascii_case("Player"))
        })
        .ok_or_else(|| ConversionError::InvalidData("TecMineHostage lacks player-filtered OnDeath block".to_string()))?;
    let filtered = script.blocks.remove(player_filtered);
    let unfiltered = if player_filtered < unfiltered {
        unfiltered - 1
    } else {
        unfiltered
    };
    script.blocks[unfiltered].statements.push(Stmt::If {
        cond: Expr::BinOp {
            op: BinOp::Eq,
            lhs: Box::new(Expr::Ident("akKiller".into())),
            rhs: Box::new(Expr::Ident("Player".into())),
        },
        then_branch: filtered.statements,
        elif_branches: Vec::new(),
        else_branch: Vec::new(),
    });
    Ok(())
}

fn normalize_hostage_state_statements(
    statements: &mut [Stmt],
    freed_updates: &mut usize,
    death_updates: &mut usize,
) {
    for statement in statements {
        let replacement = match statement {
            Stmt::Set {
                target: LValue::Member { receiver, name },
                value,
            } if expr_ident_eq(receiver, "VTechatticup")
                && name.eq_ignore_ascii_case("HostagesDead")
                && matches!(value, Expr::Int(1)) =>
            {
                *death_updates += 1;
                Some("MarkHostageDead")
            }
            Stmt::Set {
                target: LValue::Member { receiver, name },
                value:
                    Expr::BinOp {
                        op: BinOp::Add,
                        lhs,
                        rhs,
                    },
            } if expr_ident_eq(receiver, "VTechatticup")
                && name.eq_ignore_ascii_case("NumHostages")
                && matches!(lhs.as_ref(), Expr::Member { receiver, name } if expr_ident_eq(receiver.as_ref(), "VTechatticup") && name.eq_ignore_ascii_case("NumHostages"))
                && matches!(rhs.as_ref(), Expr::Int(1)) =>
            {
                *freed_updates += 1;
                Some("AddFreedHostage")
            }
            _ => None,
        };
        if let Some(name) = replacement {
            *statement = Stmt::Call(FunctionCall {
                name: name.into(),
                receiver: Some(Box::new(Expr::Ident("VTechatticup".into()))),
                args: Vec::new(),
            });
            continue;
        }
        if let Stmt::If {
            then_branch,
            elif_branches,
            else_branch,
            ..
        } = statement
        {
            normalize_hostage_state_statements(then_branch, freed_updates, death_updates);
            for (_, branch) in elif_branches {
                normalize_hostage_state_statements(branch, freed_updates, death_updates);
            }
            normalize_hostage_state_statements(else_branch, freed_updates, death_updates);
        }
    }
}

fn expr_ident_eq(expression: &Expr, expected: &str) -> bool {
    matches!(expression, Expr::Ident(name) if name.eq_ignore_ascii_case(expected))
}

fn normalize_hostage_statements(
    statements: &mut [Stmt],
    normalized_reputation: &mut usize,
    normalized_greeting: &mut usize,
) -> Result<(), ConversionError> {
    for statement in statements {
        match statement {
            Stmt::Set { value, .. } => {
                normalize_hostage_expr(value, normalized_reputation, normalized_greeting)?
            }
            Stmt::If {
                cond,
                then_branch,
                elif_branches,
                else_branch,
            } => {
                normalize_hostage_expr(cond, normalized_reputation, normalized_greeting)?;
                normalize_hostage_statements(
                    then_branch,
                    normalized_reputation,
                    normalized_greeting,
                )?;
                for (condition, branch) in elif_branches {
                    normalize_hostage_expr(condition, normalized_reputation, normalized_greeting)?;
                    normalize_hostage_statements(
                        branch,
                        normalized_reputation,
                        normalized_greeting,
                    )?;
                }
                normalize_hostage_statements(
                    else_branch,
                    normalized_reputation,
                    normalized_greeting,
                )?;
            }
            Stmt::Call(call) => {
                normalize_hostage_call(call, normalized_reputation, normalized_greeting)?
            }
            _ => {}
        }
    }
    Ok(())
}

fn normalize_hostage_expr(
    expr: &mut Expr,
    normalized_reputation: &mut usize,
    normalized_greeting: &mut usize,
) -> Result<(), ConversionError> {
    match expr {
        Expr::Member { receiver, .. }
        | Expr::UnaryOp {
            operand: receiver, ..
        } => {
            normalize_hostage_expr(receiver, normalized_reputation, normalized_greeting)?;
        }
        Expr::BinOp { lhs, rhs, .. } => {
            normalize_hostage_expr(lhs, normalized_reputation, normalized_greeting)?;
            normalize_hostage_expr(rhs, normalized_reputation, normalized_greeting)?;
        }
        Expr::Call(call) => {
            normalize_hostage_call(call, normalized_reputation, normalized_greeting)?
        }
        _ => {}
    }
    Ok(())
}

fn normalize_hostage_call(
    call: &mut FunctionCall,
    normalized_reputation: &mut usize,
    normalized_greeting: &mut usize,
) -> Result<(), ConversionError> {
    if let Some(receiver) = call.receiver.as_mut() {
        normalize_hostage_expr(receiver, normalized_reputation, normalized_greeting)?;
    }
    for argument in &mut call.args {
        normalize_hostage_expr(argument, normalized_reputation, normalized_greeting)?;
    }
    if call.name.eq_ignore_ascii_case("AddReputation") {
        if call.receiver.is_some()
            || call.args.len() != 3
            || !matches!(&call.args[0], Expr::Ident(name) if name.eq_ignore_ascii_case("RepNVNCR"))
        {
            return Err(
                ConversionError::InvalidData("TecMineHostage AddReputation must be exact global RepNVNCR <mode> <tier> shape"
                    .to_string()),
            );
        }
        *normalized_reputation += 1;
    } else if call.name.eq_ignore_ascii_case("SayTo") {
        if call.receiver.is_some()
            || call.args.len() != 2
            || !matches!(&call.args[0], Expr::Ident(name) if name.eq_ignore_ascii_case("Player"))
            || !matches!(&call.args[1], Expr::Ident(name) if name.eq_ignore_ascii_case("GREETING"))
        {
            return Err(
                ConversionError::InvalidData("TecMineHostage SayTo must be exact global player GREETING shape".to_string()),
            );
        }
        call.name = "SayTecMineHostageFreedGreeting".to_string();
        call.args.pop();
        *normalized_greeting += 1;
    }
    Ok(())
}

fn add_exact_slice_bindings(
    editor_id: &str,
    source_form_key: &str,
    mod_prefix: &str,
    target: &mut TargetMetadata,
    properties: &mut Vec<TranslatedProperty>,
) -> Result<(), ConversionError> {
    if !exact_source_identity(source_form_key, 0x123191) || !editor_id.eq_ignore_ascii_case("TecMineHostage") {
        return Ok(());
    }
    target.insert_symbol(
        "TecMineHostageFreedGreeting",
        SymbolMetadata::new("TecMineHostageFreedGreeting", "Keyword"),
    );
    properties.push(TranslatedProperty {
        source_name: "TecMineHostageFreedGreeting".into(),
        papyrus_name: "TecMineHostageFreedGreeting".into(),
        papyrus_type: "Keyword".into(),
        source_form_key: format!("generated:{}", generated_editor_id(mod_prefix, HOSTAGE_FREED_GREETING_KEYWORD)),
        target_form_key: None,
    });
    Ok(())
}

enum SourcePayload {
    Decoded(String),
    ScdaOnly,
    Missing,
    Invalid(String),
}

fn extract_script_source(record: &Value) -> SourcePayload {
    if let Some(value) = field_value_any(record, &["SCTX", "ScriptSource"]) {
        match decode_sctx(value) {
            Ok(source) if !source.trim().is_empty() => return SourcePayload::Decoded(source),
            Ok(_) => {}
            Err(error) => return SourcePayload::Invalid(error.to_string()),
        }
    }
    if field_value_any(record, &["SCDA", "CompiledScript"])
        .and_then(extract_raw_bytes)
        .is_some()
    {
        SourcePayload::ScdaOnly
    } else {
        SourcePayload::Missing
    }
}

fn decode_sctx(value: &Value) -> Result<String, ConversionError> {
    if let Some(source) = value.as_str() {
        return Ok(source.trim_end_matches('\0').to_string());
    }
    let bytes = extract_raw_bytes(value)
        .ok_or_else(|| ConversionError::InvalidData("SCTX is not a raw-bytes-hex payload".to_string()))?;
    let (decoded, _, _) = conv_core::legacy_text::code_page().decode(&bytes);
    Ok(decoded.trim_end_matches('\0').to_string())
}

fn extract_raw_bytes(value: &Value) -> Option<Vec<u8>> {
    if let Some(object) = value.as_object() {
        if object.get("encoding").and_then(Value::as_str) == Some("raw-bytes-hex") {
            return object
                .get("hex")
                .and_then(Value::as_str)
                .and_then(|hex| hex::decode(hex).ok());
        }
        if let Some(hex) = object.get("raw_hex").and_then(Value::as_str) {
            return hex::decode(hex).ok();
        }
        if let Some(value) = object.get("compiled_script") {
            return extract_raw_bytes(value);
        }
    }
    value.as_array().map(|values| {
        values
            .iter()
            .filter_map(|value| value.as_u64().map(|value| value as u8))
            .collect()
    })
}

fn extract_eid(record: &Value) -> String {
    record
        .get("eid")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            field_value_any(record, &["EDID", "EditorID"])
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or("Unnamed")
        .to_string()
}

fn papyrus_type_for_record(
    record: &Value,
    script: &Script,
    eid: &str,
    source_form_key: &str,
    attachments: &[ScptAttachmentEvidence],
) -> Result<PapyrusType, ConversionError> {
    let claims_vtechatticup_quest_script = form_key_has_local(source_form_key, 0x11FC64)
        || eid.eq_ignore_ascii_case("VTechatticupQuestScript");
    let exact_vtechatticup_quest_script = exact_source_identity(source_form_key, 0x11FC64)
        && eid.eq_ignore_ascii_case("VTechatticupQuestScript");
    if claims_vtechatticup_quest_script && !exact_vtechatticup_quest_script {
        return Err(ConversionError::InvalidData(format!(
            "SCPT 'VTechatticupQuestScript' Quest typing requires exact source 11FC64:FalloutNV.esm and EDID, observed '{eid}' at '{source_form_key}'"
        )));
    }
    if exact_vtechatticup_quest_script {
        let exact_attachment = attachments.iter().any(|attachment| {
            attachment.target_signature.eq_ignore_ascii_case("QUST")
                && exact_source_identity(&attachment.source_target_form_key, 0x11F935)
        });
        if !exact_attachment {
            return Err(
                ConversionError::InvalidData("SCPT 'VTechatticupQuestScript' requires audited QUST 11F935 attachment evidence"
                    .to_string()),
            );
        }
        if attachments.len() != 1 {
            return Err(ConversionError::InvalidData(format!(
                "SCPT 'VTechatticupQuestScript' attachment set changed: expected=1 observed={}",
                attachments.len()
            )));
        }
        return Ok(PapyrusType::Quest);
    }
    if exact_source_identity(source_form_key, 0x123191)
        && eid.eq_ignore_ascii_case("TecMineHostage")
    {
        return Ok(PapyrusType::Actor);
    }
    if exact_source_identity(source_form_key, 0x166305)
        && eid.eq_ignore_ascii_case("NVTechNCRRenoldsSCRIPT")
    {
        let exact_attachment = attachments.iter().any(|attachment| {
            attachment.target_signature.eq_ignore_ascii_case("NPC_")
                && exact_source_identity(&attachment.source_target_form_key, 0x1300F0)
        });
        if !exact_attachment {
            return Err(
                ConversionError::InvalidData("SCPT 'NVTechNCRRenoldsSCRIPT' requires audited NPC_ 1300F0 attachment evidence"
                    .to_string()),
            );
        }
        if attachments.len() != 1 {
            return Err(ConversionError::InvalidData(format!(
                "SCPT 'NVTechNCRRenoldsSCRIPT' attachment set changed: expected=1 observed={}",
                attachments.len()
            )));
        }
        return Ok(PapyrusType::Actor);
    }
    if !attachments.is_empty() && attachments.iter().all(|attachment| matches!(attachment.target_signature.as_str(), "CREA" | "NPC_")) {
        return Ok(PapyrusType::Actor);
    }
    if !attachments.is_empty() && attachments.iter().all(|attachment| attachment.target_signature == "QUST") {
        return Ok(PapyrusType::Quest);
    }
    let papyrus_type = PapyrusType::from_schr_type(record_schr_type(record));
    // An unattached object script with death, combat or package blocks can only have run on an actor.
    let actor_blocks = script.blocks.iter().any(|block| {
        ["OnDeath", "OnStartCombat", "OnCombatEnd", "OnMurder", "OnPackageStart", "OnPackageDone", "OnPackageChange", "OnPackageEnd"]
            .iter()
            .any(|event| block.event.eq_ignore_ascii_case(event))
    });
    if papyrus_type == PapyrusType::ObjectReference && attachments.is_empty() && actor_blocks {
        return Ok(PapyrusType::Actor);
    }
    // An unattached script with only ScriptEffect blocks runs on a magic effect.
    let effect_only = !script.blocks.is_empty() && script.blocks.iter().all(|block| block.event.to_ascii_lowercase().starts_with("scripteffect"));
    if papyrus_type == PapyrusType::ObjectReference && attachments.is_empty() && effect_only {
        return Ok(PapyrusType::ActiveMagicEffect);
    }
    Ok(papyrus_type)
}

fn record_schr_type(record: &Value) -> i64 {
    let value = field_value_any(record, &["SCHR", "BasicScriptData"]);
    value
        .and_then(|value| value.get("type").or_else(|| value.get("Type")))
        .and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
                .or_else(|| value.get("value").and_then(Value::as_i64))
        })
        .or_else(|| value.and_then(schr_raw_type))
        .unwrap_or(0)
}

/// INFO payload key: `[{"script": <class>, "function": <name>}]`, the `SayToDone` handlers its end fragment calls on the speaker.
pub const SAY_TO_DONE_KEY: &str = "__say_to_done";

/// Topic names as written in the source. Quest and effect scripts have no speaker to be called on.
pub fn say_to_done_topics(record: &Value) -> Vec<String> {
    let SourcePayload::Decoded(source) = extract_script_source(record) else { return Vec::new() };
    if record_schr_type(record) != 0 || !source.to_ascii_lowercase().contains("saytodone") {
        return Vec::new();
    }
    let Ok(script) = parse_script(&source) else { return Vec::new() };
    let mut topics = Vec::<String>::new();
    for block in script.blocks.iter().filter(|block| block.event.eq_ignore_ascii_case("SayToDone")) {
        if let [Expr::Ident(topic)] = block.args.as_slice()
            && !topics.iter().any(|known| known.eq_ignore_ascii_case(topic))
        {
            topics.push(topic.clone());
        }
    }
    topics
}

/// The script type of an undecoded FNV/FO3 SCHR (`unused, refCount, compiledSize, variableCount: u32; type: u16; flags: u16`).
fn schr_raw_type(value: &Value) -> Option<i64> {
    let hex = value.get("hex").and_then(Value::as_str)?;
    let byte = |index: usize| u8::from_str_radix(hex.get(index * 2..index * 2 + 2)?, 16).ok();
    Some(i64::from(u16::from_le_bytes([byte(16)?, byte(17)?])))
}

/// The lexer prefixes a digit-led name with `v` (`2eSynthSuite` is `v2eSynthSuite`); the EditorID keeps the digit.
/// A record the CK renamed `<name>DUPLICATE000` after the script compiled is still the one the script names.
fn named_form<'a>(named_forms: &'a serde_json::Map<String, Value>, normalized: &str) -> Option<&'a Value> {
    named_forms.get(normalized).or_else(|| {
        normalized.strip_prefix('v').filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit())).and_then(|rest| named_forms.get(rest))
    }).or_else(|| named_forms.get(&format!("{normalized}duplicate000")))
        .or_else(|| form_id_named_form(named_forms, normalized))
}

/// `player.AddItem 0008ecf5 100`: the GECK compiled a FormID typed as text to its SCRO entry. Match the one SCRO form
/// by object ID, since the load-order byte is the script plugin's master index.
fn form_id_named_form<'a>(named_forms: &'a serde_json::Map<String, Value>, normalized: &str) -> Option<&'a Value> {
    let digits = normalized.strip_prefix('v').unwrap_or(normalized);
    if digits.len() != 8 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let local = u32::from_str_radix(digits, 16).ok()? & 0x00FF_FFFF;
    let mut matches = named_forms.values().filter(|metadata| {
        metadata.get("form_key").and_then(Value::as_str).and_then(|key| key.split([':', '@']).next())
            .and_then(|text| u32::from_str_radix(text.trim_start_matches("0x"), 16).ok())
            .is_some_and(|candidate| candidate & 0x00FF_FFFF == local)
    });
    let first = matches.next()?;
    // Several EditorIDs name one SCRO form (a retargeted FO3 alias); another form with the same ID is ambiguous.
    matches.all(|other| other.get("form_key") == first.get("form_key")).then_some(first)
}

/// The GECK binds names through the SCRO list, so a record renamed after compiling keeps its entry under another
/// EditorID (`ProbePackage` is SCRO `GroupProbePackage`). Names no SCRO EditorID claims pair in order with entries no
/// name claims, when the counts agree. PlayIdle and navmesh names compile as text, never an SCRO entry.
fn renamed_scro_symbols<'a>(
    record: &Value,
    named_forms: &'a serde_json::Map<String, Value>,
    names: &[String],
    named_idles: Option<&serde_json::Map<String, Value>>,
    string_arguments: &HashSet<String>,
) -> HashMap<String, &'a Value> {
    let lowered = names.iter().map(|name| name.to_ascii_lowercase()).collect::<Vec<_>>();
    let unresolved = lowered.iter()
        .filter(|name| !matches!(name.as_str(), "player" | "playerref") && named_form(named_forms, name).is_none())
        .filter(|name| named_idles.is_none_or(|idles| !idles.contains_key(name.as_str())) && !string_arguments.contains(name.as_str()))
        .collect::<Vec<_>>();
    if unresolved.is_empty() {
        return HashMap::new();
    }
    // The record's SCRO list serves every result script, so a name another stage uses claims its entry too.
    let words = record.get("fields").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|field| field.get("SCTX"))
        .filter_map(|source| super::dialogue::decode_script_source(source).ok())
        .flat_map(|source| source.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_')).map(str::to_ascii_lowercase).collect::<Vec<_>>())
        .collect::<HashSet<_>>();
    let claimed = lowered.iter().filter_map(|name| named_form(named_forms, name))
        .chain(named_forms.iter().filter(|(name, _)| words.contains(name.as_str())).map(|(_, value)| value))
        .collect::<Vec<_>>();
    let mut unclaimed = Vec::new();
    for form_key in external_form_keys(record).iter().map(|key| normalize_form_key(key)) {
        let entry = named_forms.values().find(|value| value.get("form_key").and_then(Value::as_str).is_some_and(|key| normalize_form_key(key) == form_key));
        if let Some(entry) = entry && !claimed.contains(&entry) && !unclaimed.contains(&entry) {
            unclaimed.push(entry);
        }
    }
    if unclaimed.len() != unresolved.len() {
        return HashMap::new();
    }
    unresolved.into_iter().cloned().zip(unclaimed).collect()
}

/// A non-FNV source (Oblivion) carries its dialect on the SCPT payload: `__function_map_overlay` (YAML entries added to
/// the native function map) and `__actor_value_bindings` (`name: [FO4 property, FO4 FormKey]`).
fn source_function_map_overlay(record: &Value) -> Option<&str> {
    record.get("__function_map_overlay").and_then(Value::as_str)
}

fn source_actor_value_binding(record: &Value, name: &str) -> Option<(String, String)> {
    let binding = record.get("__actor_value_bindings")?.as_object()?.iter().find(|(key, _)| key.eq_ignore_ascii_case(name))?.1;
    Some((binding.get(0)?.as_str()?.to_string(), binding.get(1)?.as_str()?.to_string()))
}

fn populate_external_symbols(
    script: &Script,
    record: &Value,
    eid: &str,
    source_form_key: &str,
    mod_prefix: &str,
    papyrus_type: PapyrusType,
    mapped_form_keys: &HashMap<String, String>,
    function_map: &fnv_script_native::function_map::FunctionMap,
    target: &mut TargetMetadata,
    lenient: bool,
) -> Result<Vec<TranslatedProperty>, ConversionError> {
    let mut names = external_symbol_names(script);
    let template_forms: Vec<String> = record.get(TEMPLATE_FORMS_KEY).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
        .filter(|name| !names.iter().any(|known| known.eq_ignore_ascii_case(name))).map(str::to_string).collect();
    names.extend(template_forms);
    let actor_values = source_actor_value_symbols(script, function_map);
    let anim_groups = source_anim_group_symbols(script, function_map);
    names.retain(|name| !anim_groups.contains(&name.to_ascii_lowercase()));
    let mut properties = Vec::new();
    // Natives get no property: Karma and the skills (fnv_to_fo4_actor_values.yaml), and Oblivion's payload bindings, which win.
    let empty = HashMap::new();
    let native = super::function_map::native_actor_values().unwrap_or(&empty);
    let expression = |name: &str| source_actor_value_binding(record, name).map(|(mapped, _)| mapped)
        .or_else(|| native.get(name).cloned()).is_some_and(|mapped| mapped.ends_with("()"));
    // The GECK compiled an actor-value argument to its code, so a same-named SCRO form is another use of the name
    // (`IsPlayerTagSkill Lockpick` and `AddItem Lockpick 12`); a native actor value leaves the name free.
    let scro_forms = record.get("__source_form_symbols").and_then(Value::as_object);
    names.retain(|name| {
        let name = name.to_ascii_lowercase();
        !actor_values.contains(&name) || (expression(&name) && scro_forms.is_some_and(|forms| named_form(forms, &name).is_some()))
    });
    // Fusion:Geck keeps the AI actor values FO4 lacks (`lower::FUSION_KEPT_ACTOR_VALUES`): no property.
    let kept = |name: &str| fnv_script_native::lower::FUSION_KEPT_ACTOR_VALUES.contains(&name) && !native.contains_key(name)
        && source_actor_value_binding(record, name).is_none();
    for name in actor_values.iter().filter(|name| !expression(name) && !kept(name)) {
        let Some((property, form_key)) = super::actor_value_bindings::native_actor_value_binding(name)
            .map(|(property, form_key)| (property.to_string(), form_key.to_string()))
            .or_else(|| source_actor_value_binding(record, name))
        else {
            // Lenient: the symbol stays unbound, so the statements using it lower to comments.
            if lenient { continue; }
            return Err(ConversionError::InvalidData(format!("SCPT '{eid}' actor value '{name}' has no verified target property binding")));
        };
        // A script variable of the same name (`Float Health` beside `GetAV Health`) keeps it; the actor value takes another.
        let property = if script.variables.iter().any(|var| var.name.eq_ignore_ascii_case(&property)) { format!("{property}AV") } else { property };
        target.insert_symbol(name, SymbolMetadata::new(property.clone(), "ActorValue"));
        properties.push(TranslatedProperty {
            source_name: name.clone(), papyrus_name: property, papyrus_type: "ActorValue".into(),
            source_form_key: form_key.clone(), target_form_key: Some(form_key),
        });
    }
    names.retain(|name| matches!(name.to_ascii_lowercase().as_str(), "player" | "playerref")
        || !function_map.get_for_arity(name, 0).is_some_and(|entry| entry.arg_kinds.is_empty()));
    let idle_symbols = source_idle_argument_symbols(script);
    if exact_source_identity(source_form_key, 0x123191)
        && eid.eq_ignore_ascii_case("TecMineHostage")
    {
        names.retain(|name| {
            !matches!(
                name.to_ascii_lowercase().as_str(),
                "getself" | "getdead" | "getbuttonpressed" | "getsitting"
            )
        });
    }
    let named_idles = record.get("__source_idle_symbols").and_then(Value::as_object);
    let named_navmeshes = record.get("__source_navmesh_symbols").and_then(Value::as_object);
    let unknown_names = record.get("__source_unknown_names").and_then(Value::as_object);
    if let Some(named_forms) = record.get("__source_form_symbols").and_then(Value::as_object)
        && ![0x11FC64, 0x134491, 0x123191, 0x166305].into_iter().any(|local| exact_source_identity(source_form_key, local))
    {
        let source_refs = external_form_keys(record).into_iter().map(|value| normalize_form_key(&value)).collect::<HashSet<_>>();
        let navmesh_arguments = string_argument_symbols(script, &["DisableNavMesh", "EnableNavMesh"]);
        let string_arguments = idle_symbols.union(&navmesh_arguments).cloned().collect::<HashSet<_>>();
        let renamed = renamed_scro_symbols(record, named_forms, &names, named_idles, &string_arguments);
        // Only a name the text uses accounts for an entry: the symbol table names a retargeted entry otherwise (a user
        // mod's `Ammo4570` is DLC03_Ammo4570).
        let named_keys = names.iter()
            .filter_map(|name| named_form(named_forms, &name.to_ascii_lowercase()).or_else(|| renamed.get(&name.to_ascii_lowercase()).copied()))
            .filter_map(|metadata| metadata.get("form_key").and_then(Value::as_str))
            .map(normalize_form_key).collect::<HashSet<_>>();
        // The player reference (000014 of the base master) is always `Player`, bound as an intrinsic.
        let every_scro_entry_named = source_refs.iter().all(|key| named_keys.contains(key) || key.starts_with("000014:"));
        // PlayIdle, navmesh and SetGlobalValue names compile as text, so SCRO proves nothing about them.
        let text_globals = source_global_name_symbols(script);
        let form_positions = form_position_symbols(script).into_iter()
            .filter(|name| !string_arguments.contains(name) && !text_globals.contains(name)).collect::<HashSet<_>>();
        for name in names {
            let normalized = name.to_ascii_lowercase();
            if matches!(normalized.as_str(), "player" | "playerref") {
                target.insert_symbol(&name, intrinsic("Actor", "Game.GetPlayer()").metadata);
                continue;
            }
            let udf_local = named_form(named_forms, &normalized)
                .filter(|metadata| metadata.get("signature").and_then(Value::as_str) == Some("SCPT"))
                .and_then(|metadata| metadata.get("form_key").and_then(Value::as_str))
                .and_then(|form_key| form_key.split([':', '@']).next())
                .and_then(|local| u32::from_str_radix(local.trim_start_matches("0x"), 16).ok());
            if let Some(local) = udf_local {
                target.insert_udf(&name, &standalone_script_name(mod_prefix, local & 0x00FF_FFFF));
                if let Some(int_params) = named_form(named_forms, &normalized).and_then(|metadata| metadata.get(UDF_INT_PARAMS_KEY)).and_then(Value::as_array) {
                    target.insert_udf_int_params(&name, int_params.iter().map(|param| param.as_bool() == Some(true)).collect());
                }
                continue;
            }
            // A FormList of script forms (SCRIPT_LIST_ENTRIES_KEY): the converted scripts' names.
            if let Some(entries) = named_form(named_forms, &normalized).and_then(|metadata| metadata.get(SCRIPT_LIST_ENTRIES_KEY)).and_then(Value::as_array) {
                let classes = entries
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|form_key| u32::from_str_radix(form_key.split([':', '@']).next()?.trim_start_matches("0x"), 16).ok())
                    .map(|local| standalone_script_name(mod_prefix, local & 0x00FF_FFFF))
                    .collect();
                target.insert_script_list(&name, classes);
            }
            let navmesh = named_navmeshes.and_then(|symbols| named_form(symbols, &normalized)).and_then(Value::as_str);
            // Text naming no record (an idle or navmesh the plugin never had) finds nothing in game either, so the call becomes a comment.
            if string_arguments.contains(&normalized)
                && unknown_names.is_some_and(|names| named_form(names, &normalized).is_some())
                && named_form(named_forms, &normalized).is_none()
            {
                continue;
            }
            let bound = (|| {
                let metadata = named_form(named_forms, &normalized).or_else(|| renamed.get(&normalized).copied());
                let idle = named_idles.and_then(|symbols| symbols.get(&normalized)).and_then(Value::as_str);
                let source_key = idle.or(navmesh).or_else(|| metadata.and_then(|value| value.get("form_key")).and_then(Value::as_str))
                    .ok_or_else(|| ConversionError::InvalidData(format!("SCPT '{eid}' symbol '{name}' has no exact source reference metadata")))?;
                let text_named = metadata.and_then(|value| value.get(TEXT_NAMED_KEY)).and_then(Value::as_bool) == Some(true);
                if idle.is_none() && navmesh.is_none() && !text_named && !source_refs.contains(&normalize_form_key(source_key)) {
                    return Err(ConversionError::InvalidData(format!("SCPT '{eid}' symbol '{name}' is not in the source SCRO references")));
                }
                if exact_source_identity(source_form_key, 0x102AB3) && name.eq_ignore_ascii_case("VFreeformNellis")
                    && !exact_source_identity(source_key, 0x0FED44)
                {
                    return Err(ConversionError::InvalidData(format!("SCPT '{eid}' VFreeformNellis callback requires exact source quest 0FED44:FalloutNV.esm")));
                }
                let binding = if idle.is_some() {
                    external(&name, "Idle", SymbolMetadata::new(&name, "Idle").with_static_record_kind("formkey"))
                } else if navmesh.is_some() {
                    external(&name, "Form", SymbolMetadata::new(&name, "Form").with_static_record_kind("formkey"))
                } else if let Ok(binding) = explicit_symbol_binding(eid, source_form_key, &name, mod_prefix, papyrus_type) {
                    binding
                } else if let Some(binding) = metadata.and_then(|value| quest_script_binding(&name, value, mod_prefix)) {
                    binding
                } else if let Some(binding) = metadata.and_then(|value| placed_script_binding(&name, value, mod_prefix)) {
                    binding
                } else if matches!(metadata.and_then(|value| value.get("signature")).and_then(Value::as_str), Some("REPU" | "AVIF")) {
                    // The converted REPU is its fame ActorValue; a user mod reaches a base REPU through the converted base,
                    // where it already is that AVIF.
                    external(&name, "ActorValue", SymbolMetadata::new(&name, "ActorValue").with_static_record_kind("reputation"))
                } else {
                    let signature = metadata.and_then(|value| value.get("signature")).and_then(Value::as_str).unwrap_or_default();
                    let ty = match signature {
                        "ALCH" if alch_becomes_misc(&name) => "MiscObject",
                        "SPEL" => "Spell", "EXPL" => "Explosion", "MGEF" => "MagicEffect",
                        "ACHR" | "ACRE" => "Actor", "REFR" => "ObjectReference", "NPC_" | "CREA" => "ActorBase",
                        "PGRE" | "PMIS" | "PBEA" | "PFLA" => "ObjectReference",
                        // Weapon mod items convert to MISC.
                        "ENCH" => "Enchantment", "IMOD" => "MiscObject",
                        "WEAP" => "Weapon", "ARMO" => "Armor", "AMMO" => "Ammo", "ALCH" => "Potion", "MISC" => "MiscObject",
                        "QUST" => "Quest", "GLOB" => "GlobalVariable", "FACT" => "Faction", "PACK" => "Package", "MESG" => "Message",
                        "EFSH" => "EffectShader", "SOUN" | "SNDR" => "Sound", "CSTY" => "CombatStyle", "IMAD" => "ImageSpaceModifier", "PERK" => "Perk", "IDLE" => "Idle", "DIAL" => "Topic", "FLST" => "FormList",
                        "BOOK" => "Book", "KEYM" => "Key", "LIGH" => "Light", "RACE" => "Race", "ACTI" => "Activator", "CONT" => "Container", "DOOR" => "Door",
                        "STAT" => "Static", "FLOR" => "Flora", "FURN" => "Furniture", "LVLI" => "LeveledItem", "LVLC" | "LVLN" => "LeveledActor", "WTHR" => "Weather",
                        "CELL" => "Cell", "WRLD" => "WorldSpace",
                        // A recipe category is converted to the keyword its recipes' COBJ BNAM / FNAM name.
                        "RCCT" | "KYWD" => "Keyword",
                        "NOTE" => "Holotape", "MUSC" => "MusicType", "VTYP" => "VoiceType",
                        // FO4 load screens and talking activators have no script type of their own; the JIP natives take a Form.
                        "LSCR" | "TACT" => "Form", "ECZN" => "EncounterZone", "TERM" => "Terminal",
                        // FO4 regions, image spaces, navmeshes and armor addons have no script of their own.
                        "REGN" | "IMGS" | "PROJ" | "IDLM" | "MSTT" | "NAVM" | "WATR" | "GRAS" | "ARMA" => "Form",
                        // FNV casino chips and currency are converted to MISC items.
                        "CHIP" | "CMNY" | "CCRD" => "MiscObject",
                        // Caravan decks and casinos are FormLists the B21_LotW_Minigames natives take.
                        "CDCK" | "CSNO" => "FormList",
                        // TES4 records whose FO4 counterpart has another type (CLOT is ARMO, SLGM/SGST are misc items, a scroll is a BOOK or an ALCH).
                        "INGR" | "CLOT" | "SLGM" | "SGST" | "APPA" | "SCRL" => "Form",
                        _ => return Err(ConversionError::Unsupported(format!("SCPT '{eid}' symbol '{name}' has unsupported source type '{signature}'"))),
                    };
                    external(&name, ty, SymbolMetadata::new(&name, ty))
                };
                let mapped = mapped_form_keys.get(&normalize_form_key(source_key)).cloned();
                if binding.property_type.is_some() && mapped.is_none() {
                    return Err(ConversionError::InvalidData(format!("SCPT '{eid}' symbol '{name}' has no emitted target record for {source_key}")));
                }
                Ok((binding, source_key.to_string(), mapped))
            })();
            let (binding, source_key, mapped) = match bound {
                Ok(bound) => bound,
                // A form-position name no SCRO entry can be (every entry has its own name) was never compiled: the GECK
                // puts each form it names in SCRO, so those statements never ran.
                Err(_) if lenient && every_scro_entry_named && form_positions.contains(&normalized)
                    && named_form(named_forms, &normalized).is_none() && !renamed.contains_key(&normalized)
                    && named_idles.is_none_or(|symbols| !symbols.contains_key(&normalized)) && navmesh.is_none()
                    && function_map.get(&name).is_none() =>
                {
                    target.insert_uncompiled_form(&name);
                    continue;
                }
                Err(error) if lenient => {
                    let text = error.to_string();
                    // A speaker IDLE is skipped (no FO4 behavior graph): nothing plays it, so `IsIdlePlayingEx` on it is false.
                    if text.contains("has no emitted target record")
                        && named_form(named_forms, &normalized).and_then(|metadata| metadata.get("signature")).and_then(Value::as_str) == Some("IDLE")
                    {
                        target.insert_unbound_form(&name, fnv_script_native::context::SKIPPED_IDLE.to_string());
                        continue;
                    }
                    let marker = format!("symbol '{name}' ");
                    target.insert_unbound_form(&name, text.split_once(&marker).map_or(text.clone(), |(_, reason)| reason.to_string()));
                    continue;
                }
                Err(error) => return Err(error),
            };
            target.insert_symbol(&name, binding.metadata);
            if let Some(papyrus_type) = binding.property_type {
                properties.push(TranslatedProperty {
                    source_name: name, papyrus_name: binding.papyrus_name, papyrus_type,
                    source_form_key: source_key, target_form_key: mapped,
                });
            }
        }
        return Ok(properties);
    }
    let scro_names = names.iter().filter(|name| named_idles.is_none_or(|symbols| !symbols.contains_key(&name.to_ascii_lowercase()))).cloned().collect::<Vec<_>>();
    let references =
        order_exact_slice_references(eid, source_form_key, &scro_names, external_form_keys(record))?;
    if scro_names.len() != references.len() {
        return Err(ConversionError::InvalidData(format!(
            "SCPT '{eid}' external symbol accounting mismatch: source_names={} SCRO={}",
            scro_names.len(),
            references.len()
        )));
    }

    let mut references = references.into_iter();
    for name in names {
        let source_reference_form_key = named_idles.and_then(|symbols| symbols.get(&name.to_ascii_lowercase())).and_then(Value::as_str).map(str::to_string)
            .or_else(|| references.next()).expect("external symbol references were counted");
        let binding = if idle_symbols.contains(&name.to_ascii_lowercase()) {
            if !mapped_form_keys.contains_key(&normalize_form_key(&source_reference_form_key)) {
                return Err(ConversionError::InvalidData(format!("SCPT '{eid}' PlayIdle '{name}' has no emitted target IDLE")));
            }
            external(&name, "Idle", SymbolMetadata::new(&name, "Idle").with_static_record_kind("formkey"))
        } else {
            explicit_symbol_binding(eid, source_form_key, &name, mod_prefix, papyrus_type)?
        };
        target.insert_symbol(&name, binding.metadata);
        if let Some(papyrus_type) = binding.property_type {
            properties.push(TranslatedProperty {
                source_name: name.clone(),
                papyrus_name: binding.papyrus_name,
                papyrus_type,
                target_form_key: if exact_source_identity(source_form_key, 0x123191)
                    && name.eq_ignore_ascii_case("GREETING")
                {
                    None
                } else {
                    mapped_form_keys
                        .get(&normalize_form_key(&source_reference_form_key))
                        .cloned()
                },
                source_form_key: source_reference_form_key,
            });
        }
    }
    Ok(properties)
}

// Ordered: the ActorValue properties, and so the VMAD bytes, follow this order.
fn source_actor_value_symbols(script: &Script, functions: &fnv_script_native::function_map::FunctionMap) -> std::collections::BTreeSet<String> {
    fn call(value: &FunctionCall, functions: &fnv_script_native::function_map::FunctionMap, output: &mut std::collections::BTreeSet<String>) {
        if value.name.eq_ignore_ascii_case("GetHealthPercentage") { output.insert("health".into()); }
        if let Some(entry) = functions.get(&value.name) {
            for (argument, kind) in value.args.iter().zip(&entry.arg_kinds) {
                if kind == "actor_value" && let Expr::Ident(name) | Expr::String(name) = argument {
                    output.insert(name.to_ascii_lowercase());
                }
            }
        }
        if let Some(receiver) = &value.receiver { expression(receiver, functions, output); }
        for argument in &value.args { expression(argument, functions, output); }
    }
    fn expression(value: &Expr, functions: &fnv_script_native::function_map::FunctionMap, output: &mut std::collections::BTreeSet<String>) {
        match value {
            Expr::Ident(name) if name.eq_ignore_ascii_case("GetHealthPercentage") => { output.insert("health".into()); }
            Expr::Call(value) => call(value, functions, output),
            Expr::Member { receiver, name } => {
                if name.eq_ignore_ascii_case("GetHealthPercentage") { output.insert("health".into()); }
                expression(receiver, functions, output)
            }
            Expr::BinOp { lhs, rhs, .. } => { expression(lhs, functions, output); expression(rhs, functions, output); }
            Expr::UnaryOp { operand, .. } => expression(operand, functions, output),
            _ => {}
        }
    }
    fn statements(values: &[Stmt], functions: &fnv_script_native::function_map::FunctionMap, output: &mut std::collections::BTreeSet<String>) {
        for value in values {
            match value {
                Stmt::Call(value) => call(value, functions, output),
                Stmt::Set { value, .. } => expression(value, functions, output),
                Stmt::If { cond, then_branch, elif_branches, else_branch } => {
                    expression(cond, functions, output);
                    statements(then_branch, functions, output);
                    for (condition, branch) in elif_branches { expression(condition, functions, output); statements(branch, functions, output); }
                    statements(else_branch, functions, output);
                }
                Stmt::While { cond, body } => { expression(cond, functions, output); statements(body, functions, output); }
                Stmt::ForEach { iterable, body, .. } => { expression(iterable, functions, output); statements(body, functions, output); }
                _ => {}
            }
        }
    }
    let mut output = std::collections::BTreeSet::new();
    for block in &script.blocks { statements(&block.statements, functions, &mut output); }
    output
}

/// Names passed as an `anim_group` or `axis` argument (`PlayGroup Forward 1`, `GetPos Z`): literals, not forms.
fn source_anim_group_symbols(script: &Script, functions: &fnv_script_native::function_map::FunctionMap) -> HashSet<String> {
    fn call(value: &FunctionCall, functions: &fnv_script_native::function_map::FunctionMap, output: &mut HashSet<String>) {
        if let Some(entry) = functions.get_for_arity(&value.name, value.args.len()) {
            for (argument, kind) in value.args.iter().zip(&entry.arg_kinds) {
                if matches!(kind.as_str(), "anim_group" | "axis" | "name" | "sex" | "crit_stage") && let Expr::Ident(name) = argument {
                    output.insert(name.to_ascii_lowercase());
                }
            }
        }
        for argument in &value.args { expression(argument, functions, output); }
    }
    fn expression(value: &Expr, functions: &fnv_script_native::function_map::FunctionMap, output: &mut HashSet<String>) {
        match value {
            Expr::Call(value) => call(value, functions, output),
            Expr::BinOp { lhs, rhs, .. } => { expression(lhs, functions, output); expression(rhs, functions, output); }
            Expr::UnaryOp { operand, .. } => expression(operand, functions, output),
            _ => {}
        }
    }
    fn statements(values: &[Stmt], functions: &fnv_script_native::function_map::FunctionMap, output: &mut HashSet<String>) {
        for value in values {
            match value {
                Stmt::Call(value) => call(value, functions, output),
                Stmt::Set { value, .. } => expression(value, functions, output),
                Stmt::If { cond, then_branch, elif_branches, else_branch } => {
                    expression(cond, functions, output);
                    statements(then_branch, functions, output);
                    for (condition, branch) in elif_branches { expression(condition, functions, output); statements(branch, functions, output); }
                    statements(else_branch, functions, output);
                }
                _ => {}
            }
        }
    }
    let mut output = HashSet::new();
    for block in &script.blocks { statements(&block.statements, functions, &mut output); }
    output
}

fn order_exact_slice_references(
    editor_id: &str,
    source_form_key: &str,
    names: &[String],
    mut references: Vec<String>,
) -> Result<Vec<String>, ConversionError> {
    let consumed = exact_consumed_scro_dependencies(editor_id, source_form_key);
    references.retain(|reference| {
        !consumed.iter().any(|dependency| {
            form_key_has_local(reference, dependency.source_local)
                && !names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(dependency.source_symbol))
        })
    });
    let expected: &[(&str, u32)] = if exact_source_identity(source_form_key, 0x11FC64)
        && editor_id.eq_ignore_ascii_case("VTechatticupQuestScript")
    {
        &[("NVTecNCRRenoldsREF", 0x134B9C), ("VTechatticup", 0x11F935)]
    } else if exact_source_identity(source_form_key, 0x134491)
        && editor_id.eq_ignore_ascii_case("NVTechatticupRenoldsDialogueScript")
    {
        &[
            ("Player", 0x000014),
            ("VTechatticup", 0x11F935),
            ("NVTecNCRRenoldsREF", 0x134B9C),
            ("TechaticupNCRRenoldsDialoguePackage", 0x13289E),
        ]
    } else if exact_source_identity(source_form_key, 0x123191)
        && editor_id.eq_ignore_ascii_case("TecMineHostage")
    {
        &[
            ("Player", 0x000014),
            ("TecMineHostageMSG", 0x1231B8),
            ("FFSupermutantCaptiveNoActivateMessage", 0x097183),
            ("VTechatticup", 0x11F935),
            ("RepNVNCR", 0x0F43DE),
            ("NCRFactionNV", 0x0A46E7),
            ("TecMineHostageEscape", 0x1231B6),
            ("CaesarsLegionTechMineFaction", 0x1400F9),
        ]
    } else {
        return Ok(references);
    };
    if names.len() != expected.len() {
        return Err(ConversionError::InvalidData(format!(
            "SCPT '{editor_id}' audited symbol count changed: expected={} observed={} names={names:?}",
            expected.len(),
            names.len()
        )));
    }
    let mut ordered = Vec::with_capacity(names.len());
    for name in names {
        let local = expected
            .iter()
            .find(|(expected_name, _)| name.eq_ignore_ascii_case(expected_name))
            .map(|(_, local)| *local)
            .ok_or_else(|| ConversionError::InvalidData(format!("SCPT '{editor_id}' unaudited external symbol '{name}'")))?;
        let reference = references
            .iter()
            .find(|reference| exact_source_identity(reference, local))
            .cloned()
            .ok_or_else(|| {
                ConversionError::Missing(format!("SCPT '{editor_id}' missing audited SCRO local {local:06X} for '{name}'"))
            })?;
        ordered.push(reference);
    }
    Ok(ordered)
}

fn form_key_has_local(form_key: &str, expected: u32) -> bool {
    form_key
        .split([':', '@'])
        .next()
        .and_then(|local| u32::from_str_radix(local.trim_start_matches("0x"), 16).ok())
        == Some(expected)
}

struct ExplicitSymbolBinding {
    papyrus_name: String,
    property_type: Option<String>,
    metadata: SymbolMetadata,
}

fn explicit_symbol_binding(
    script_eid: &str,
    source_form_key: &str,
    source_name: &str,
    mod_prefix: &str,
    papyrus_type: PapyrusType,
) -> Result<ExplicitSymbolBinding, ConversionError> {
    if source_name.eq_ignore_ascii_case("Player") || source_name.eq_ignore_ascii_case("PlayerRef") {
        return Ok(intrinsic("Actor", "Game.GetPlayer()"));
    }
    if exact_source_identity(source_form_key, 0x102AB3)
        && script_eid.eq_ignore_ascii_case("NellisExplodingAntScript")
        && source_name.eq_ignore_ascii_case("VFreeformNellis")
    {
        let class = standalone_script_name(mod_prefix, 0x0FED40);
        return Ok(external(source_name, &class, SymbolMetadata::new(source_name, &class)
            .with_static_record_kind("quest")
            .with_member("iAntCount", "iAntCount")
            .with_member("iInfestation", "iInfestation")));
    }
    if source_name.eq_ignore_ascii_case("VTechatticup") {
        let quest_class = standalone_script_name(mod_prefix, 0x11FC64);
        let exact_owner_script = exact_source_identity(source_form_key, 0x11FC64)
            && script_eid.eq_ignore_ascii_case("VTechatticupQuestScript");
        let metadata = SymbolMetadata::new(
            if exact_owner_script {
                "Self"
            } else {
                "VTechatticup"
            },
            if exact_owner_script {
                "Quest"
            } else {
                &quest_class
            },
        )
        .with_static_record_kind("quest")
        .with_member("HostagesDead", "HostagesDead")
        .with_member("NumHostages", "NumHostages")
        .with_member("HostagesFreed", "HostagesFreed")
        .with_member("HostageStorVar", "HostageStorVar")
        // The greeting INFOs (129255, 1292BE, 152A84) set it.
        .with_member("GreetingDone", "GreetingDone")
        .with_member("DoOnce", "DoOnce")
        .with_member("AddFreedHostage", "AddFreedHostage")
        .with_member("MarkHostageDead", "MarkHostageDead");
        if exact_owner_script && papyrus_type == PapyrusType::Quest {
            let metadata = metadata.intrinsic();
            return Ok(ExplicitSymbolBinding {
                papyrus_name: "Self".into(),
                property_type: None,
                metadata,
            });
        }
        return Ok(external(source_name, &quest_class, metadata));
    }
    if source_name.eq_ignore_ascii_case("RepNVNCR") {
        return Ok(external(source_name, "ActorValue", SymbolMetadata::new(source_name, "ActorValue").with_static_record_kind("reputation")));
    }
    let property_type = match source_name.to_ascii_lowercase().as_str() {
        "nvtecncrrenoldsref" | "nvtechncrrenoldsref" => "Actor",
        "tecminehostagemsg" | "ffsupermutantcaptivenoactivatemessage" => "Message",
        "ncrfactionnv" | "caesarslegiontechminefaction" => "Faction",
        "tecminehostageescape" | "techaticupncrrenoldsdialoguepackage" => "Package",
        "greeting" => "Topic",
        other => {
            return Err(ConversionError::InvalidData(format!(
                "SCPT '{script_eid}' external symbol '{source_name}' has no verified FO4 type ({other})"
            )));
        }
    };
    Ok(external(
        source_name,
        property_type,
        SymbolMetadata::new(source_name, property_type),
    ))
}

/// QUST symbol metadata when its quest has a parseable quest script: `{"script_form_key": "<SCPT source key>", "members": ["<variable>", ...]}`.
pub const QUEST_SCRIPT_FORM_KEY: &str = "script_form_key";
/// The owner script's Papyrus class when its source id does not name it: another conversion did (a user mod's base
/// quest: `FNV_S_1209D1`), or the script took a new id (Oblivion).
pub const QUEST_SCRIPT_CLASS_KEY: &str = "script_class";
/// Source keys of the SCPT entries of a FLST symbol (`ListGetFormIndex` on GetScript results).
pub const SCRIPT_LIST_ENTRIES_KEY: &str = "script_entries";
/// On an SCPT symbol naming a UDF: whether each `Call` parameter is Int (`[true, false]`).
pub const UDF_INT_PARAMS_KEY: &str = "udf_int_params";
/// On a `__source_form_symbols` entry: the script names the form as text (JIP `SetGlobalValue Global v`), so it is in no SCRO.
pub const TEXT_NAMED_KEY: &str = "text_named";
/// On a payload: text-named forms ([`TEXT_NAMED_KEY`]) that its function-map templates name (`{global}.Mod({arg0})`)
/// but the script text does not.
pub const TEMPLATE_FORMS_KEY: &str = "__template_forms";
pub const QUEST_SCRIPT_MEMBERS_KEY: &str = "members";
/// `{"<variable>": "Int" | "Float" | "ObjectReference"}` for the declared variables whose type is known.
pub const QUEST_SCRIPT_MEMBER_TYPES_KEY: &str = "member_types";
/// On an SCPT payload whose variables another script reads or writes: unlowerable statements become comments, as in a
/// quest script.
pub const MEMBER_TARGET_KEY: &str = "__member_target";

/// `{"<SCPT source key>|<variable>": ["<Papyrus statement>", ...]}`: what runs after a `set` of a variable that package conditions read.
pub const PACKAGE_WATCHERS_KEY: &str = "__package_watchers";
/// `["<symbol>", ...]`: actors whose `SetPlayerTeammate` stays plain because the quest it names gives them an Escort package.
pub const QUEST_TEAMMATES_KEY: &str = "__quest_teammates";

/// `own_script` is the SCPT being translated; its variables are bare names.
fn register_package_watchers(target: &mut TargetMetadata, payload: &Value, own_script: Option<&str>, mod_prefix: &str) {
    target.quest_teammates = payload.get(QUEST_TEAMMATES_KEY).and_then(Value::as_array).into_iter().flatten()
        .filter_map(Value::as_str).map(str::to_ascii_lowercase).collect();
    let owner_of = |script: &str| payload.get("__source_form_symbols").and_then(Value::as_object).into_iter().flat_map(|symbols| symbols.values())
        .find(|metadata| metadata.get(QUEST_SCRIPT_FORM_KEY).and_then(Value::as_str).is_some_and(|key| key.eq_ignore_ascii_case(script)));
    for (key, statements) in payload.get(PACKAGE_WATCHERS_KEY).and_then(Value::as_object).into_iter().flatten() {
        let Some((script, variable)) = key.split_once('|') else { continue };
        let class = if own_script.is_some_and(|own| own.eq_ignore_ascii_case(script)) {
            String::new()
        } else {
            match owner_of(script).and_then(|metadata| member_script_class(metadata, mod_prefix)) {
                Some(class) => class,
                None => continue,
            }
        };
        for statement in statements.as_array().into_iter().flatten().filter_map(Value::as_str) {
            target.insert_package_watcher(&class, variable, statement.to_string());
        }
    }
}

/// A quest typed as its translated quest script, so `Quest.variable` reaches the script's property.
fn quest_script_binding(name: &str, metadata: &Value, mod_prefix: &str) -> Option<ExplicitSymbolBinding> {
    if metadata.get("signature").and_then(Value::as_str) != Some("QUST") {
        return None;
    }
    let class = member_script_class(metadata, mod_prefix)?;
    let symbol = with_script_members(SymbolMetadata::new(name, &class).with_static_record_kind("quest"), metadata);
    Some(external(name, &class, symbol))
}

/// A placed reference keeps its FO4 type; `Ref.variable` casts it to the script on its base.
fn placed_script_binding(name: &str, metadata: &Value, mod_prefix: &str) -> Option<ExplicitSymbolBinding> {
    let ty = match metadata.get("signature").and_then(Value::as_str)? {
        "ACHR" | "ACRE" => "Actor",
        "REFR" => "ObjectReference",
        _ => return None,
    };
    // A reference whose base has no script: `FatherREF.HasBeenHired` reads 0 and writes nothing.
    if metadata.get(QUEST_SCRIPT_FORM_KEY).is_none() && metadata.get(QUEST_SCRIPT_MEMBERS_KEY).and_then(Value::as_array).is_some_and(Vec::is_empty) {
        return Some(external(name, ty, SymbolMetadata::new(name, ty).with_complete_members()));
    }
    let class = member_script_class(metadata, mod_prefix)?;
    Some(external(name, ty, with_script_members(SymbolMetadata::new(name, ty).with_member_cast(&class), metadata)))
}

fn member_script_class(metadata: &Value, mod_prefix: &str) -> Option<String> {
    if let Some(class) = metadata.get(QUEST_SCRIPT_CLASS_KEY).and_then(Value::as_str) {
        return Some(class.to_string());
    }
    let script = metadata.get(QUEST_SCRIPT_FORM_KEY).and_then(Value::as_str)?;
    let local = u32::from_str_radix(script.split([':', '@']).next()?, 16).ok().filter(|local| *local <= 0x00FF_FFFF)?;
    Some(standalone_script_name(mod_prefix, local))
}

fn with_script_members(mut symbol: SymbolMetadata, metadata: &Value) -> SymbolMetadata {
    let types = metadata.get(QUEST_SCRIPT_MEMBER_TYPES_KEY).and_then(Value::as_object);
    for member in metadata.get(QUEST_SCRIPT_MEMBERS_KEY).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let member_type = types.and_then(|types| types.iter().find(|(name, _)| name.eq_ignore_ascii_case(member))).and_then(|(_, ty)| ty.as_str());
        // The lexer spells a variable that starts with a digit (`2ndFloorAlarm`) `v2ndFloorAlarm`, in its own script too.
        let member = if member.starts_with(|c: char| c.is_ascii_digit()) { format!("v{member}") } else { member.to_string() };
        let property = fnv_script_native::lower::papyrus_variable_name(&member);
        symbol = match member_type {
            Some(ty) => symbol.with_typed_member(&member, &property, ty),
            None => symbol.with_member(&member, &property),
        };
    }
    // The list is the target script's parsed variables.
    if metadata.get(QUEST_SCRIPT_MEMBERS_KEY).is_some_and(Value::is_array) { symbol.with_complete_members() } else { symbol }
}

fn intrinsic(papyrus_type: &str, expression: &str) -> ExplicitSymbolBinding {
    ExplicitSymbolBinding {
        papyrus_name: expression.to_string(),
        property_type: None,
        metadata: SymbolMetadata::new(expression, papyrus_type).intrinsic(),
    }
}

fn external(
    papyrus_name: &str,
    property_type: &str,
    metadata: SymbolMetadata,
) -> ExplicitSymbolBinding {
    ExplicitSymbolBinding {
        papyrus_name: papyrus_name.to_string(),
        property_type: Some(property_type.to_string()),
        metadata,
    }
}

/// The GECK resolves a quoted EditorID for a form parameter (`AddNote "MegatonGenericBrassLanternPassword"`) as the bare
/// name, and the record is among the script's references. A bare word for a text parameter compiles as that text
/// (`showWarning DEBUG_Alldead`). A digits-only navmesh FormID (`EnableNavMesh 01009523`) lexes as a number and becomes
/// the name `v1009523` its navmesh symbol has.
fn quoted_form_arguments_as_names(script: &mut Script, functions: &fnv_script_native::function_map::FunctionMap) {
    type Map = fnv_script_native::function_map::FunctionMap;
    struct Cx<'a> { functions: &'a Map, variables: HashSet<String> }
    fn call(value: &mut FunctionCall, cx: &Cx) {
        if matches!(value.name.to_ascii_lowercase().as_str(), "enablenavmesh" | "disablenavmesh")
            && let [argument] = value.args.as_mut_slice()
            && let Expr::Int(number) = *argument
        {
            *argument = Expr::Ident(format!("v{number}"));
        }
        if let Some(entry) = cx.functions.get_for_arity(&value.name, value.args.len()) {
            for (argument, kind) in value.args.iter_mut().zip(&entry.arg_kinds) {
                let form = !matches!(kind.as_str(), "int" | "float" | "bool" | "string" | "format" | "var" | "ignored" | "array"
                    | "actor_value" | "anim_group" | "axis" | "misc_stat" | "name" | "sex" | "crit_stage");
                if let Expr::String(text) = argument
                    && form
                    && !text.is_empty()
                    && text.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                {
                    *argument = Expr::Ident(text.clone());
                } else if let Expr::Ident(text) = argument
                    && kind == "string"
                    && !cx.variables.contains(&text.to_ascii_lowercase())
                {
                    *argument = Expr::String(text.clone());
                }
            }
        }
        if let Some(receiver) = value.receiver.as_deref_mut() { expression(receiver, cx); }
        for argument in &mut value.args { expression(argument, cx); }
    }
    fn expression(value: &mut Expr, cx: &Cx) {
        match value {
            Expr::Call(value) => call(value, cx),
            Expr::Member { receiver, .. } => expression(receiver, cx),
            Expr::BinOp { lhs, rhs, .. } => { expression(lhs, cx); expression(rhs, cx); }
            Expr::UnaryOp { operand, .. } => expression(operand, cx),
            _ => {}
        }
    }
    fn statements(values: &mut [Stmt], cx: &Cx) {
        for value in values {
            match value {
                Stmt::Call(value) => call(value, cx),
                Stmt::Set { value, .. } => expression(value, cx),
                Stmt::If { cond, then_branch, elif_branches, else_branch } => {
                    expression(cond, cx);
                    statements(then_branch, cx);
                    for (condition, branch) in elif_branches { expression(condition, cx); statements(branch, cx); }
                    statements(else_branch, cx);
                }
                Stmt::While { cond, body } => { expression(cond, cx); statements(body, cx); }
                Stmt::ForEach { iterable, body, .. } => { expression(iterable, cx); statements(body, cx); }
                _ => {}
            }
        }
    }
    let cx = Cx { functions, variables: script.variables.iter().map(|variable| variable.name.to_ascii_lowercase()).collect() };
    for block in &mut script.blocks {
        statements(&mut block.statements, &cx);
    }
}

fn external_symbol_names(script: &Script) -> Vec<String> {
    let declared = script
        .variables
        .iter()
        .map(|variable| variable.name.to_ascii_lowercase())
        .collect::<HashSet<_>>();
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for block in &script.blocks {
        collect_block_symbols(block, &declared, &mut seen, &mut names);
    }
    names
}

pub fn source_idle_argument_symbols(script: &Script) -> HashSet<String> {
    string_argument_symbols(script, &["PlayIdle"])
}

/// The globals JIP `SetGlobalValue` names: the first of its two arguments, compiled as EditorID text.
pub fn source_global_name_symbols(script: &Script) -> HashSet<String> {
    string_argument_symbols(script, &["SetGlobalValue"])
}

/// The names passed as the first argument of `functions` (of one or two), which the GECK compiles as text, never an SCRO entry.
fn string_argument_symbols(script: &Script, functions: &[&str]) -> HashSet<String> {
    fn call(call: &FunctionCall, functions: &[&str], output: &mut HashSet<String>) {
        if functions.iter().any(|function| call.name.eq_ignore_ascii_case(function))
            && let [Expr::Ident(name)] | [Expr::Ident(name), _] = call.args.as_slice()
        { output.insert(name.to_ascii_lowercase()); }
        if let Some(receiver) = &call.receiver { expression(receiver, functions, output); }
        for argument in &call.args { expression(argument, functions, output); }
    }
    fn expression(value: &Expr, functions: &[&str], output: &mut HashSet<String>) {
        match value {
            Expr::Call(value) => call(value, functions, output),
            Expr::Member { receiver, .. } => expression(receiver, functions, output),
            Expr::BinOp { lhs, rhs, .. } => { expression(lhs, functions, output); expression(rhs, functions, output); }
            Expr::UnaryOp { operand, .. } => expression(operand, functions, output),
            _ => {}
        }
    }
    fn statements(values: &[Stmt], functions: &[&str], output: &mut HashSet<String>) {
        for value in values {
            match value {
                Stmt::Call(value) => call(value, functions, output),
                Stmt::Set { value, .. } => expression(value, functions, output),
                Stmt::If { cond, then_branch, elif_branches, else_branch } => {
                    expression(cond, functions, output);
                    statements(then_branch, functions, output);
                    for (condition, branch) in elif_branches { expression(condition, functions, output); statements(branch, functions, output); }
                    statements(else_branch, functions, output);
                }
                _ => {}
            }
        }
    }
    let mut output = HashSet::new();
    for block in &script.blocks { statements(&block.statements, functions, &mut output); }
    output
}

/// The names a script uses where the GECK compiles a form (a call's receiver or argument, a member's owner), not a
/// bare word a command of its own could be (`If HasFlames`).
fn form_position_symbols(script: &Script) -> HashSet<String> {
    fn ident(value: &Expr, output: &mut HashSet<String>) {
        if let Expr::Ident(name) = value { output.insert(name.to_ascii_lowercase()); }
    }
    fn expression(value: &Expr, output: &mut HashSet<String>) {
        match value {
            Expr::Call(call) => {
                for argument in call.receiver.iter().map(|receiver| &**receiver).chain(&call.args) {
                    ident(argument, output);
                    expression(argument, output);
                }
            }
            Expr::Member { receiver, .. } => { ident(receiver, output); expression(receiver, output); }
            Expr::BinOp { lhs, rhs, .. } => { expression(lhs, output); expression(rhs, output); }
            Expr::UnaryOp { operand, .. } => expression(operand, output),
            _ => {}
        }
    }
    fn statements(values: &[Stmt], output: &mut HashSet<String>) {
        for value in values {
            match value {
                Stmt::Call(call) => expression(&Expr::Call(call.clone()), output),
                Stmt::Set { target, value } => {
                    if let LValue::Member { receiver, .. } = target { ident(receiver, output); }
                    expression(value, output);
                }
                Stmt::If { cond, then_branch, elif_branches, else_branch } => {
                    expression(cond, output);
                    statements(then_branch, output);
                    for (condition, branch) in elif_branches { expression(condition, output); statements(branch, output); }
                    statements(else_branch, output);
                }
                Stmt::While { cond, body } => { expression(cond, output); statements(body, output); }
                Stmt::ForEach { iterable, body, .. } => { expression(iterable, output); statements(body, output); }
                _ => {}
            }
        }
    }
    let mut output = HashSet::new();
    for block in &script.blocks { statements(&block.statements, &mut output); }
    output
}

fn collect_block_symbols(
    block: &Block,
    declared: &HashSet<String>,
    seen: &mut HashSet<String>,
    names: &mut Vec<String>,
) {
    // The GECK compiles only a block's first parameter (lower::lower_block).
    for argument in block.args.iter().take(1) {
        collect_expr_symbols(argument, declared, seen, names);
    }
    collect_stmt_symbols(&block.statements, declared, seen, names);
}

fn collect_stmt_symbols(
    statements: &[Stmt],
    declared: &HashSet<String>,
    seen: &mut HashSet<String>,
    names: &mut Vec<String>,
) {
    for statement in statements {
        match statement {
            Stmt::Set { target, value } => {
                match target {
                    // An undeclared `set` target is an external GLOB; SCRO lists it before the value's refs.
                    LValue::Var(name) => collect_expr_symbols(&Expr::Ident(name.clone()), declared, seen, names),
                    LValue::Member { receiver, .. } => collect_expr_symbols(receiver, declared, seen, names),
                    LValue::Index { base, key } => {
                        collect_expr_symbols(base, declared, seen, names);
                        collect_expr_symbols(key, declared, seen, names);
                    }
                }
                collect_expr_symbols(value, declared, seen, names);
            }
            Stmt::While { cond: value, body } | Stmt::ForEach { iterable: value, body, .. } => {
                collect_expr_symbols(value, declared, seen, names);
                collect_stmt_symbols(body, declared, seen, names);
            }
            Stmt::Break | Stmt::Continue => {}
            Stmt::If {
                cond,
                then_branch,
                elif_branches,
                else_branch,
            } => {
                collect_expr_symbols(cond, declared, seen, names);
                collect_stmt_symbols(then_branch, declared, seen, names);
                for (condition, branch) in elif_branches {
                    collect_expr_symbols(condition, declared, seen, names);
                    collect_stmt_symbols(branch, declared, seen, names);
                }
                collect_stmt_symbols(else_branch, declared, seen, names);
            }
            Stmt::Call(call) => collect_call_symbols(call, declared, seen, names),
            _ => {}
        }
    }
}

fn collect_call_symbols(
    call: &FunctionCall,
    declared: &HashSet<String>,
    seen: &mut HashSet<String>,
    names: &mut Vec<String>,
) {
    if let Some(receiver) = &call.receiver {
        collect_expr_symbols(receiver, declared, seen, names);
    }
    for argument in &call.args {
        collect_expr_symbols(argument, declared, seen, names);
    }
}

fn collect_expr_symbols(
    expression: &Expr,
    declared: &HashSet<String>,
    seen: &mut HashSet<String>,
    names: &mut Vec<String>,
) {
    match expression {
        Expr::Ident(name) => {
            let normalized = name.to_ascii_lowercase();
            if normalized != "self"
                && normalized != "akkiller"
                && !declared.contains(&normalized)
                && seen.insert(normalized)
            {
                names.push(name.clone());
            }
        }
        Expr::Member { receiver, .. } => collect_expr_symbols(receiver, declared, seen, names),
        Expr::BinOp { lhs, rhs, .. } => {
            collect_expr_symbols(lhs, declared, seen, names);
            collect_expr_symbols(rhs, declared, seen, names);
        }
        Expr::UnaryOp { operand, .. } => collect_expr_symbols(operand, declared, seen, names),
        Expr::Call(call) => collect_call_symbols(call, declared, seen, names),
        Expr::Index { base: lhs, key: rhs } | Expr::Slice { low: lhs, high: rhs } | Expr::Pair { key: lhs, value: rhs } => {
            collect_expr_symbols(lhs, declared, seen, names);
            collect_expr_symbols(rhs, declared, seen, names);
        }
        Expr::ArrayLit(items) | Expr::MapLit(items) => {
            items.iter().for_each(|item| collect_expr_symbols(item, declared, seen, names));
        }
        Expr::Lambda(block) => collect_stmt_symbols(&block.statements, declared, seen, names),
        Expr::ArrowLambda { body, .. } => collect_expr_symbols(body, declared, seen, names),
        Expr::Assign { target, value } => collect_stmt_symbols(&[Stmt::Set { target: (**target).clone(), value: (**value).clone() }], declared, seen, names),
        Expr::Int(_) | Expr::Float(_) | Expr::String(_) => {}
    }
}

fn external_form_keys(record: &Value) -> Vec<String> {
    let mut output = Vec::new();
    let Some(fields) = record.get("fields").and_then(Value::as_array) else {
        return output;
    };
    for field in fields {
        let Some(object) = field.as_object() else {
            continue;
        };
        for signature in ["SCRO", "GlobalReference"] {
            if let Some(value) = object.get(signature)
                && let Some(form_key) = value_as_form_key(value)
            {
                output.push(form_key);
            }
        }
    }
    output
}

fn value_as_form_key(value: &Value) -> Option<String> {
    if let Some(value) = value.as_str() {
        return Some(value.to_string());
    }
    let reference = value.get("reference").unwrap_or(value);
    let plugin = reference.get("plugin")?.as_str()?;
    let object_id = reference.get("object_id")?.as_str()?;
    Some(format!("{object_id}:{plugin}"))
}

fn mapped_form_keys_from_payload(record: &Value) -> HashMap<String, String> {
    record
        .get("__mapped_form_keys")
        .and_then(Value::as_object)
        .map(|values| {
            values
                .iter()
                .filter_map(|(source, target)| {
                    target
                        .as_str()
                        .map(|target| (normalize_form_key(source), target.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn normalize_form_key(value: &str) -> String {
    value.trim().to_ascii_uppercase()
}

/// FO4 constructs a quest's DIAL forms only when the quest starts (`TESQuest::LoadAllChildData`), so a VMAD-bound topic
/// of a quest that is not running binds `<nullptr form>` for good. The property looks the topic up on each read instead.
fn resolve_topic_on_read(psc_text: &mut String, property: &TranslatedProperty) -> bool {
    let Some((object_id, plugin)) = property
        .target_form_key
        .as_deref()
        .filter(|_| property.papyrus_type == "Topic")
        .and_then(|target| target.split_once(':'))
    else {
        return false;
    };
    let name = &property.papyrus_name;
    let declaration = format!("Topic Property {name} Auto Const\n");
    let Some(at) = psc_text.find(&declaration) else {
        return false;
    };
    psc_text.replace_range(
        at..at + declaration.len(),
        &format!("Topic Property {name}\n    Topic Function Get()\n        Return Game.GetFormFromFile(0x{object_id}, \"{plugin}\") as Topic\n    EndFunction\nEndProperty\n"),
    );
    true
}

fn insert_psc_property(psc_text: &mut String, declaration: &str) {
    let insert_at = psc_text
        .find('\n')
        .map_or(psc_text.len(), |index| index + 1);
    psc_text.insert_str(insert_at, &format!("\n{declaration}\n"));
}

fn field_value_any<'a>(record: &'a Value, signatures: &[&str]) -> Option<&'a Value> {
    let fields = record.get("fields")?.as_array()?;
    fields.iter().find_map(|entry| {
        let object = entry.as_object()?;
        signatures
            .iter()
            .find_map(|signature| object.get(*signature))
    })
}

#[cfg(test)]
#[path = "script_synthesizer/creature_scripts_tests.rs"]
mod creature_scripts_tests;

#[cfg(test)]
#[path = "script_synthesizer/object_script_fallback_tests.rs"]
mod object_script_fallback_tests;
#[cfg(test)]
#[path = "script_synthesizer/mcm_tests.rs"]
mod mcm_tests;
#[cfg(test)]
mod frontier_scripts_tests;
#[cfg(test)]
mod titans_scripts_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A FalloutNV.esm object script as the run hands it over: `forms` are (local, EditorID, signature), each mapped to
    /// itself; `owners` type quest and placed-ref owners as their script.
    pub(super) fn fnv_object_script(eid: &str, source: &str, forms: &[(&str, &str, &str)], owners: &[(&str, &str, &[&str])]) -> Value {
        let mut record = json!({"eid": eid, "fields": [{"SCTX": source}], "__source_form_symbols": {}, "__mapped_form_keys": {}});
        for (local, name, signature) in forms {
            let key = format!("{local}:FalloutNV.esm");
            record["fields"].as_array_mut().unwrap().push(json!({"SCRO": key}));
            record["__source_form_symbols"][name.to_ascii_lowercase()] = json!({"form_key": key, "signature": signature});
            record["__mapped_form_keys"][&key] = json!(key);
        }
        for (name, script, members) in owners {
            let symbol = &mut record["__source_form_symbols"][name.to_ascii_lowercase()];
            symbol[QUEST_SCRIPT_FORM_KEY] = json!(format!("{script}:FalloutNV.esm"));
            symbol[QUEST_SCRIPT_MEMBERS_KEY] = json!(members);
        }
        record
    }

    #[test]
    fn digit_led_editor_ids_bind_their_source_form() {
        let source = include_str!("script_synthesizer/fixtures/SynthLiftDoorScript.geck");
        let record = fnv_object_script("SynthLiftDoorScript", source, &[
            ("101CA0", "SynthGuestREF", "ACHR"), ("10E19B", "2ESynthSuite", "CELL"), ("11345D", "SynthLiftQuest", "QUST"),
            ("11750D", "SynthAmbushREF", "REFR"), ("1630C2", "SynthLiftLockedMsg", "MESG"),
        ], &[("SynthLiftQuest", "115F03", &["bLiftLocked", "bIntercomTaunt"]), ("SynthAmbushREF", "06919D", &["bRunTimer", "fTimer"])]);
        let attachment = [ScptAttachmentEvidence { source_target_form_key: "13F5B6:FalloutNV.esm".into(), target_signature: "DOOR".into() }];
        let psc = translate_scpt_record_with_attachments(&record, "FNV_FO3", "13F5B4:FalloutNV.esm", &attachment).unwrap().psc_text;
        assert!(psc.contains("Cell Property v2eSynthSuite Auto Const"), "{psc}");
        assert!(psc.contains("Fusion:Geck.GetInCell(Game.GetPlayer(), v2eSynthSuite)"), "{psc}");
        compiles_on_fo4(&psc, &[
            ("FNV_FO3_S_115F03", "ScriptName FNV_FO3_S_115F03 extends Quest\nInt Property bLiftLocked Auto\nInt Property bIntercomTaunt Auto\n"),
            ("FNV_FO3_S_06919D", "ScriptName FNV_FO3_S_06919D extends ObjectReference\nInt Property bRunTimer Auto\nFloat Property fTimer Auto\n"),
        ]);
    }

    #[test]
    fn load_screens_voice_types_talking_activators_and_base_reputations_bind() {
        let source = "scn T\nBegin OnActivate\nSetLoadScreenTexture GeneralLoadScreen01 \"x.dds\"\nSetActorVoiceType MaleAdult01\n\
            SetActivatorRadioStation RadioStation\nAddReputation RepNVNCR 1 1\nEnd\n";
        let record = fnv_object_script("T", source, &[
            ("000801", "GeneralLoadScreen01", "LSCR"), ("000802", "MaleAdult01", "VTYP"), ("000803", "RadioStation", "TACT"), ("000804", "RepNVNCR", "AVIF"),
        ], &[]);
        let psc = translate_scpt_record(&record, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        for expected in ["Form Property GeneralLoadScreen01", "VoiceType Property MaleAdult01", "Form Property RadioStation", "ActorValue Property RepNVNCR"] {
            assert!(psc.contains(expected), "{expected} missing:\n{psc}");
        }
        compiles_on_fo4(&psc, &[("FusionFramework/FameInfamy", "ScriptName FusionFramework:FameInfamy\nFunction Add(ActorValue akRep, Int aiType, Int aiAmount) Global\nEndFunction\n")]);
    }

    /// `VNPCFollowers.bHumanoidInParty`: the quest is typed as the class the base conversion named (`FNV_S_1209D1`).
    #[test]
    fn base_quest_members_use_the_base_conversion_class() {
        let source = "scn T\nBegin OnActivate\nif VNPCFollowers.bHumanoidInParty == 0\nset VNPCFollowers.nCurrentFollowers to VNPCFollowers.nCurrentFollowers + 1\nendif\nEnd\n";
        let mut record = fnv_object_script("T", source, &[("0E1234", "VNPCFollowers", "QUST")],
            &[("VNPCFollowers", "1209D1", &["bHumanoidInParty", "nCurrentFollowers"])]);
        record["__source_form_symbols"]["vnpcfollowers"][QUEST_SCRIPT_CLASS_KEY] = json!("FNV_S_1209D1");
        record[PACKAGE_WATCHERS_KEY] = json!({"1209D1:FALLOUTNV.ESM|ncurrentfollowers": ["Game.GetPlayer().EvaluatePackage()"]});
        let psc = translate_scpt_record(&record, "Mod", "000800:Mod.esp").unwrap().psc_text;
        assert!(psc.contains("Game.GetPlayer().EvaluatePackage()"), "{psc}");
        assert!(psc.contains("FNV_S_1209D1 Property VNPCFollowers Auto Const"), "{psc}");
        assert!(!psc.contains("Mod_S_1209D1") && !psc.contains("B21 unconverted"), "{psc}");
        compiles_on_fo4(&psc, &[("FNV_S_1209D1", "ScriptName FNV_S_1209D1 extends Quest\nInt Property bHumanoidInParty Auto\nInt Property nCurrentFollowers Auto\n")]);
    }

    #[test]
    fn set_global_value_binds_its_text_named_global() {
        let source = "scn T\nBegin OnActivate\nSetGlobalValue ALMetMorton 1\nEnd\n";
        let mut record = fnv_object_script("T", source, &[("002BCA", "ALMetMorton", "GLOB")], &[]);
        record["fields"].as_array_mut().unwrap().retain(|field| field.get("SCRO").is_none());
        let unbound = translate_scpt_record(&record, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(unbound.contains("B21 unconverted"), "{unbound}");
        record["__source_form_symbols"]["almetmorton"][TEXT_NAMED_KEY] = json!(true);
        let psc = translate_scpt_record(&record, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("GlobalVariable Property ALMetMorton") && psc.contains("(ALMetMorton as GlobalVariable).SetValue(1)"), "{psc}");
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        compiles_on_fo4(&psc, &[]);
    }

    /// TFunrestraintriggerscript names `IsaacREF`, which its SCRO lacks: the GECK compiles a script whole, so the statement
    /// never ran. It is omitted only then: an SCRO entry binds the line, an unnamed SCRO entry could be it, and a bare
    /// word keeps its receipt.
    #[test]
    fn statements_naming_a_form_the_compiled_script_never_referenced_are_omitted() {
        let source = "scn T\nshort n\nBegin OnTriggerEnter\nIsaacREF.SetRestrained 0\nVoltarREF.SetRestrained 0\nSetQuestDelay NoSuchQuest 5\nset NoSuchQuest.iEquipped to 0\nEnd\n";
        let mut record = fnv_object_script("T", source, &[("000801", "VoltarREF", "ACHR")], &[]);
        // The player reference is SCRO 000014 with no symbol of its own: still every entry is named.
        record["fields"].as_array_mut().unwrap().push(json!({"SCRO": "000014:FalloutNV.esm"}));
        let psc = translate_scpt_record(&record, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("(VoltarREF as Actor).SetRestrained(0 != 0)"), "{psc}");
        assert!(!psc.contains("IsaacREF") && !psc.contains("NoSuchQuest") && !psc.contains("B21 unconverted"), "{psc}");
        compiles_on_fo4(&psc, &[]);

        let bare = fnv_object_script("T", "scn T\nshort n\nBegin OnTriggerEnter\nif HasNoSuchCommand\nVoltarREF.SetRestrained 0\nendif\nEnd\n", &[("000801", "VoltarREF", "ACHR")], &[]);
        let psc = translate_scpt_record(&bare, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("B21 unconverted") && psc.contains("HasNoSuchCommand"), "{psc}");

        let mut unnamed = record.clone();
        unnamed["fields"].as_array_mut().unwrap().push(json!({"SCRO": "000802:FalloutNV.esm"}));
        let psc = translate_scpt_record(&unnamed, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("B21 unconverted") && psc.contains("IsaacREF"), "{psc}");

        // An entry named only otherwise (a base record retargeted to an FO4 one) could be it too.
        let mut retargeted = record.clone();
        retargeted["fields"].as_array_mut().unwrap().push(json!({"SCRO": "000802:FalloutNV.esm"}));
        retargeted["__source_form_symbols"]["dlc03_isaacref"] = json!({"form_key": "000802:FalloutNV.esm", "signature": "ACHR"});
        retargeted["__mapped_form_keys"]["000802:FalloutNV.esm"] = json!("000802:FalloutNV.esm");
        let psc = translate_scpt_record(&retargeted, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("IsaacREF"), "{psc}");

        record["fields"].as_array_mut().unwrap().push(json!({"SCRO": "000802:FalloutNV.esm"}));
        record["__source_form_symbols"]["isaacref"] = json!({"form_key": "000802:FalloutNV.esm", "signature": "ACHR"});
        record["__mapped_form_keys"]["000802:FalloutNV.esm"] = json!("000802:FalloutNV.esm");
        let psc = translate_scpt_record(&record, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("(IsaacREF as Actor).SetRestrained(0 != 0)"), "{psc}");
    }

    #[test]
    fn never_compiled_scripts_keep_their_class_and_variables_and_run_nothing() {
        let source = "scn T\nshort Waiting\nref rTarget\nBegin OnActivate\nVoltarREF.Disable\nset Waiting to 1\nEnd\nBegin SayToDone SomeTopic\nset Waiting to 2\nEnd\n";
        let mut record = fnv_object_script("T", source, &[("000801", "VoltarREF", "ACHR")], &[]);
        record[NEVER_COMPILED_KEY] = json!(true);
        let psc = translate_scpt_record(&record, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("Int Property Waiting") && psc.contains("SomeTopic"), "{psc}");
        assert!(!psc.contains("OnActivate") && !psc.contains("VoltarREF") && !psc.contains("Waiting = "), "{psc}");
        compiles_on_fo4(&psc, &[]);
    }

    #[test]
    fn short_names_negative_literals_printc_and_form_id_text_lower() {
        let source = "scn T\nref r\nBegin OnTriggerEnter\nset r to GetAR\nif GetCurrentPackage == SomePackage\nprintc testmix\nendif\nplayer.additem 0008ecf5 100\nEnd\n";
        let record = fnv_object_script("T", source, &[("000801", "SomePackage", "PACK"), ("08ECF5", "Ammo12Ga", "AMMO")], &[]);
        let psc = translate_scpt_record(&record, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert!(psc.contains("GetCurrentPackage() == SomePackage") && psc.contains("PrintToConsole(\"testmix\")"), "{psc}");        assert!(psc.contains("Ammo Property v0008ecf5") && psc.contains("AddItem(v0008ecf5"), "{psc}");
        compiles_on_fo4(&psc, &[]);

        {
            let source = "scn 188probebehavior Script\nshort ballcount\nref target\nBegin OnActivate\n\tset ballcount to ballcount -1\n\tset target to GetActionRef\n\ttarget.MovetoFade ProbeMarker -64 64\n\ttarget.MoveToMarker ProbeMarker\n\ttarget.setcs DefaultCombatstyle\nEnd\n";
            let record = fnv_object_script("188probebehavior", source, &[("0D67BA", "ProbeMarker", "REFR"), ("000036", "DefaultCombatstyle", "CSTY")], &[]);
            let psc = translate_scpt_record(&record, "B21", "0E8948:FalloutNV.esm").unwrap().psc_text;
            assert!(psc.contains("ballcount = ((ballcount + -1)) as Int"), "{psc}");
            assert!(psc.contains("target.MoveTo(ProbeMarker, -64, 64)") && psc.contains("(target as Actor).SetCombatStyle(DefaultCombatstyle)"), "{psc}");
            assert!(!psc.contains("unconverted"), "{psc}");
            compiles_on_fo4(&psc, &[]);
        }
    }

    #[test]
    fn container_open_and_close_blocks_become_fo4_events() {
        let source = include_str!("script_synthesizer/fixtures/SynthStrongboxScript.geck");
        let record = fnv_object_script("SynthStrongboxScript", source, &[
            ("11A30A", "SynthTerminalAREF", "REFR"), ("16AC92", "SynthTerminalBREF", "REFR"),
            ("116738", "SynthStrongboxNote", "NOTE"), ("104C66", "SynthStoryline", "QUST"),
        ], &[("SynthStoryline", "104C65", &["OpenedBox"])]);
        let psc = translate_scpt_record(&record, "FNV_FO3", "116739:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("Event OnOpen(ObjectReference akActionRef)"), "{psc}");
        assert!(psc.contains("SynthStoryline.OpenedBox = 1"), "{psc}");
        compiles_on_fo4(&psc, &[("FNV_FO3_S_104C65", "ScriptName FNV_FO3_S_104C65 extends Quest\nInt Property OpenedBox Auto\n")]);
        let events = json!({"eid": "EventProbe", "fields": [{"SCTX": "scn EventProbe\nshort n\nBegin OnClose\nif IsActionRef Player\nset n to 1\nendif\nEnd\nBegin OnGrab\nset n to 2\nEnd\nBegin OnDestructionStageChange\nset n to 3\nEnd"}], "__source_form_symbols": {}});
        let psc = translate_scpt_record(&events, "FNV_FO3", "000800:FalloutNV.esm").unwrap().psc_text;
        for event in ["Event OnClose(ObjectReference akActionRef)", "Event OnGrab()", "Event OnDestructionStageChanged(Int aiOldStage, Int aiCurrentStage)"] {
            assert!(psc.contains(event), "{event} missing from:\n{psc}");
        }
        compiles_on_fo4(&psc, &[]);
    }

    /// `classes` are (name, source) pairs compiled alongside `psc`.
    pub(super) fn compiles_on_fo4(psc: &str, classes: &[(&str, &str)]) {
        let dir = tempfile::tempdir().unwrap();
        for (name, source) in classes {
            let path = dir.path().join(format!("{name}.psc"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, source).unwrap();
        }
        let headers = std::env::var("B21_FO4_PAPYRUS_HEADERS").unwrap_or_else(|_| papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap().to_string_lossy().into_owned());
        let fusion = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives").to_string();
        let compiled = papyrus_core::compiler::compile_source(psc, &[dir.path().to_string_lossy().into_owned(), fusion, headers], papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);
    }

    #[test]
    fn names_of_records_renamed_after_compiling_bind_their_scro_entry() {
        let source = "SCN PackageTriggerProbeScript\n\nBEGIN OnTriggerEnter\n\tif (IsActionREF Player)\n\t\tProbeNpcREF.AddScriptPackage ProbeGreetPACKAGE\n\t\tDisable\n\tendif\n\nEND\n";
        let record = fnv_object_script("PackageTriggerProbeScript", source, &[
            ("0093BE", "ProbeNpcRef", "ACHR"), ("17C4F6", "ProbeGreetPACKAGEDUPLICATE000", "PACK"),
        ], &[]);
        let psc = translate_scpt_record(&record, "B21", "17BB72:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("Package Property ProbeGreetPACKAGE Auto Const"), "{psc}");
        assert!(!psc.contains("unconverted"), "{psc}");
        compiles_on_fo4(&psc, &[]);

        // An unclaimed SCRO entry of another stage keeps the counts from pairing the renames (QUST 513AA5 `StageChairRef`).
        {
            let source = "scn ChairProbe\nbegin GameMode\n\tplayer.moveto StageChairRef\nend\n";
            let record = fnv_object_script("ChairProbe", source, &[
                ("50F220", "StageChairRefDUPLICATE000", "REFR"), ("50F221", "OtherStageRef", "REFR"), ("50F222", "ThirdStageRef", "REFR"),
            ], &[]);
            let psc = translate_scpt_record(&record, "B21", "513AA6:FalloutNV.esm").unwrap().psc_text;
            assert!(psc.contains("ObjectReference Property StageChairRef Auto Const") && !psc.contains("unconverted"), "{psc}");
            compiles_on_fo4(&psc, &[]);
        }
    }

    #[test]
    fn other_stages_names_claim_their_scro_entries() {
        let stage_100 = "Player.AddPerk PowerArmorTraining\r\nShowMessage PowerArmorTrainingPerkMsg\r\n";
        let record = json!({"eid": "FreeformPowerArmor", "fields": [
            {"SCTX": stage_100}, {"SCTX": "StopQuest FreeformPowerArmor\r\n"}, {"SCRO": "070A14:Fallout3.esm"}, {"SCRO": "06136D:Fallout3.esm"},
        ], "__source_form_symbols": {
            "powerarmortrainingperkmsg": {"form_key": "070A14:Fallout3.esm", "signature": "MESG"},
            "freeformpowerarmor": {"form_key": "06136D:Fallout3.esm", "signature": "QUST"},
        }, "__mapped_form_keys": {"070A14:Fallout3.esm": "070A14:Fallout3.esm", "06136D:Fallout3.esm": "06136D:Fallout3.esm"}});
        let body = translate_fragment_body(stage_100, &record, "B21", "06136D:Fallout3.esm", PapyrusType::Quest);
        assert!(!body.properties.iter().any(|property| property.papyrus_name == "PowerArmorTraining"), "{body:?}");
    }

    /// Navmesh and idle arguments are text the game looks up when the line runs. Release builds keep no navmesh EditorIDs
    /// and VMS21 `PlayIdle LazySalute` has no such IDLE, so both find nothing.
    #[test]
    fn navmesh_and_idle_text_arguments() {
        let source = "scn NavProbe\nbegin OnLoad\n\tDisableNavMesh 010094CD\n\tEnableNavMesh 01009523\n\tenableNavmesh RCBridgeOpen01\n\tPlayIdle LazySalute\n\tshowWarning DEBUG_Alldead\nend\n";
        let mut record = fnv_object_script("NavProbe", source, &[], &[]);
        record["__source_navmesh_symbols"] = json!({"010094cd": "7094CD:FalloutNV.esm", "1009523": "709523:FalloutNV.esm"});
        for key in ["7094CD:FalloutNV.esm", "709523:FalloutNV.esm"] {
            record["__mapped_form_keys"][key] = json!(key);
        }
        record["__source_unknown_names"] = json!({"rcbridgeopen01": true, "lazysalute": true});
        let psc = translate_scpt_record(&record, "B21", "7094C9:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("Fusion:Geck.DisableNavMesh(v010094CD)") && psc.contains("Fusion:Geck.EnableNavMesh(v1009523)"), "{psc}");
        assert!(psc.contains("; enableNavmesh RCBridgeOpen01: no record has that name or FormID, so the GECK call does nothing"), "{psc}");
        assert!(psc.contains("; PlayIdle LazySalute: no record has that name or FormID, so the GECK call does nothing"), "{psc}");
        assert!(psc.contains("Debug.Trace(\"DEBUG_Alldead\", 1)") && !psc.contains("unconverted"), "{psc}");
        compiles_on_fo4(&psc, &[]);
    }

    /// FNV's CharGen menu (`MenuMode 1048`) is FO4's SPECIAL menu, `ScriptEffectStart` compiled no parameter, and FO3
    /// `onDestructionStageChange 3` runs on stage 3.
    #[test]
    fn geck_block_parameters_as_compiled() {
        let quest = json!({"eid": "MenuProbe", "fields": [{"SCHR": {"type": 1}}, {"SCTX": "scn MenuProbe\nshort n\nBegin MenuMode 1048\nset n to 1\nEnd"}], "__source_form_symbols": {}});
        let psc = translate_scpt_record(&quest, "B21", "000801:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("RegisterForMenuOpenCloseEvent(\"SPECIALMenu\")") && psc.contains("(asMenuName == \"SPECIALMenu\")"), "{psc}");
        compiles_on_fo4(&psc, &[]);
        let effect = fnv_object_script("EnchProbeScript", "scn EnchProbeScript\nshort n\nbegin ScriptEffectStart EnchProbeEffect\nset n to 1\nend", &[], &[]);
        let psc = translate_scpt_record(&effect, "B21", "11F676:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("Event OnEffectStart(Actor akTarget, Actor akCaster)") && !psc.contains("unconverted"), "{psc}");
        compiles_on_fo4(&psc, &[]);
        let bus = json!({"eid": "DestructionProbeScript", "fields": [{"SCTX": "scn DestructionProbeScript\nshort active\nbegin onDestructionStageChange 3\nset active to 1\nend"}], "__source_form_symbols": {}});
        let psc = translate_scpt_record(&bus, "B21", "096CC8:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("(aiCurrentStage == 3)") && !psc.contains("unconverted"), "{psc}");
        compiles_on_fo4(&psc, &[]);
    }

    /// FO4 judges a `SayTo` line against the runner, so it goes through Fusion:Geck.SayToActor, as does SayTo the player.
    #[test]
    fn say_to_sets_the_dialogue_target() {
        let source = "scn SayToProbeScript\n\nbegin OnTriggerEnter\n\n\tif getactionref ==  SayToRunnerREF\n\t\tSayToSpeakerREF.SayTo SayToRunnerREF SayToProbeTopic\n\telse\n\t\tSayToSpeakerREF.SayTo Player SayToProbeTopic\n\tendif\nend\n";
        let record = fnv_object_script("SayToProbeScript", source, &[
            ("0FE1CE", "SayToSpeakerREF", "ACHR"), ("0FE1CD", "SayToRunnerREF", "ACHR"), ("0FE1C4", "SayToProbeTopic", "DIAL"),
        ], &[]);
        let psc = translate_scpt_record(&record, "B21", "0EFB78:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("Fusion:Geck.SayToActor(SayToSpeakerREF, SayToProbeTopic, SayToRunnerREF)"), "{psc}");
        assert!(psc.contains("Fusion:Geck.SayToActor(SayToSpeakerREF, SayToProbeTopic, Game.GetPlayer())"), "{psc}");
        compiles_on_fo4(&psc, &[]);
    }

    #[test]
    fn object_scripts_keep_actor_and_effect_blocks() {
        let source = "scn RemoteDeathProbeScript\n\nshort empty\n\nbegin OnLoad\n\tif getDead == 1\n\t\tset empty to 1\n\tendif\nend\n\nbegin OnDeath\n\tset RemoteProbeQuest.creatureDead to 1\nend\n";
        let record = fnv_object_script("RemoteDeathProbeScript", source, &[("02D03B", "RemoteProbeQuest", "QUST")], &[("RemoteProbeQuest", "02D03C", &["creatureDead"])]);
        let attachments = [("51BB5C", "CONT"), ("51C5E5", "CREA")].map(|(local, signature)| ScptAttachmentEvidence {
            source_target_form_key: format!("{local}:FalloutNV.esm"), target_signature: signature.into(),
        });
        let psc = translate_scpt_record_with_attachments(&record, "B21", "05D5F8:FalloutNV.esm", &attachments).unwrap().psc_text;
        assert!(psc.contains("Event Actor.OnDeath(Actor akSender, Actor akKiller)"), "{psc}");
        assert!(psc.contains("RegisterForRemoteEvent(Self as Actor, \"OnDeath\")"), "{psc}");
        assert!(!psc.contains("unconverted"), "{psc}");
        compiles_on_fo4(&psc, &[("B21_S_02D03C", "ScriptName B21_S_02D03C extends Quest\nInt Property creatureDead Auto\n")]);

        let effect = fnv_object_script("AddCapProbeScript", "scn AddCapProbeScript\n\nbegin ScriptEffectStart\n\tadditem caps001 1\nend", &[("00000F", "Caps001", "MISC")], &[]);
        let psc = translate_scpt_record(&effect, "B21", "0F04AC:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("extends ActiveMagicEffect") && !psc.contains("unconverted"), "{psc}");
        compiles_on_fo4(&psc, &[]);
    }

    #[test]
    fn quest_implicit_reference_and_form_typed_quest_variables() {
        let source = "scn QuestPlayProbeScript\nshort Fixed\nref quest\nBegin GameMode\n\tif Fixed == 0\n\t\tset Fixed to 1\n\t\tPlaysound3D AmbientProbeSound\n\t\tset quest to ProbeSignalQuest\n\t\tif getStage quest == 0\n\t\t\tstartQuest quest\n\t\tendif\n\tendif\nEnd\n";
        let mut record = fnv_object_script("QuestPlayProbeScript", source, &[("0A3D18", "AmbientProbeSound", "SOUN"), ("05239A", "ProbeSignalQuest", "QUST")], &[]);
        record["fields"].as_array_mut().unwrap().insert(0, json!({"SCHR": {"type": 1}}));
        let psc = translate_scpt_record(&record, "B21", "028108:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("Game.GetPlayer()") && psc.contains("as Quest"), "{psc}");
        assert!(!psc.contains("unconverted"), "{psc}");
        compiles_on_fo4(&psc, &[]);
    }

    #[test]
    fn quest_game_mode_timer_keeps_the_source_quest_delay() {
        let quest = |data: Value| json!({"fields": [{"DATA": data}]});
        let delay_of = |data: Value| crate::quest_ir::quest_script_delay(&quest(data)).unwrap();
        assert_eq!(delay_of(json!({"Priority": 50, "QuestDelay": 300.0})), 300.0);
        assert_eq!(delay_of(json!({"Priority": 50})), 5.0, "a quest storing no delay runs at the GECK default");

        let script = |delay: Option<f64>| {
            let mut record = json!({
                "eid": "DelayProbeScript",
                "fields": [{"SCTX": "scn DelayProbeScript\nshort x\nbegin GameMode\nset x to 1\nend"}]
            });
            if let Some(delay) = delay {
                record[QUEST_DELAY_KEY] = json!(delay);
            }
            let attachment = [ScptAttachmentEvidence {
                source_target_form_key: "174095:FalloutNV.esm".into(),
                target_signature: "QUST".into(),
            }];
            translate_scpt_record_with_attachments(&record, "B21", "174091:FalloutNV.esm", &attachment)
                .unwrap()
                .psc_text
        };
        assert!(script(Some(300.0)).contains("GetQuestDelay(Self, 300.0)"));
        assert!(script(Some(0.1)).contains("GetQuestDelay(Self, 1.0)"), "sub-second delays keep the floor");
        assert!(script(None).contains("GetQuestDelay(Self, 1.0)"));
    }

    #[test]
    fn refusals_and_unbound_idles_are_receipts_not_failures() {
        let record = json!({
            "eid": "PlayIdleProbeScript",
            "fields": [
                { "SCHR": { "encoding": "raw-bytes-hex", "hex": "0000000002000000D10000000C00000001000100" } },
                { "SCTX": "scn PlayIdleProbeScript\nshort Done\nbegin GameMode\nset Done to 1\nend\n" }
            ],
            REFUSAL_KEY: "PlayIdle looseidle has no admitted creature behavior"
        });
        let outcome = translate_scpt_record_outcome(&record, "B21", "025E1B:Fallout3.esm", &HashMap::new());
        assert!(outcome.translated.is_some(), "{:?}", outcome.diagnostic);

        {
            let record = json!({
                "eid": "GuitarProbeScript",
                "fields": [{"SCTX": "scn GuitarProbeScript\nbegin GameMode\nPlayIdle ProbeGuitarIdle\nend\n"}],
                REFUSAL_KEY: "invalid data: source SCDA command is truncated"
            });
            let outcome = translate_scpt_record_outcome(&record, "B21", "1234AB:FalloutNV.esm", &HashMap::new());
            assert_eq!(outcome.status, ScriptTerminalStatus::Unsupported);
            assert!(outcome.translated.is_none());
            assert_eq!(outcome.diagnostic.as_deref(), Some("SCPT 'GuitarProbeScript': invalid data: source SCDA command is truncated"));
        }

        // The reader leaves an idle it cannot bind (no admitted creature behavior) out of `__source_idle_symbols`.
        {
            let record = json!({
                "eid": "GuitarProbeScript",
                "fields": [{"SCTX": "scn GuitarProbeScript\nshort s\nbegin GameMode\nPlayIdle ProbeGuitarIdle\nset s to 1\nend\n"}],
                "__source_form_symbols": {}
            });
            let outcome = translate_scpt_record_outcome(&record, "B21", "1234AB:FalloutNV.esm", &HashMap::new());
            let psc = outcome.translated.unwrap_or_else(|| panic!("{:?}", outcome.diagnostic)).psc_text;
            assert!(psc.contains("; B21 unconverted:"), "{psc}");
            assert!(psc.contains("s = 1"), "{psc}");
        }
    }

    fn raw_source(source: &str) -> Value {
        json!({ "encoding": "raw-bytes-hex", "hex": hex::encode_upper(source.as_bytes()) })
    }

    #[test]
    fn raw_script_bytes_decode_or_report_terminal_status() {
        {
            let record = json!({
                "fields": [{ "SCTX": { "encoding": "raw-bytes-hex", "hex": "73636E20546573748000" } }]
            });
            let SourcePayload::Decoded(source) = extract_script_source(&record) else {
                panic!("expected decoded source");
            };
            assert_eq!(source, "scn Test€");
        }
        {
            let record = json!({
                "eid": "CompiledOnly",
                "fields": [{ "SCDA": { "encoding": "raw-bytes-hex", "hex": "010203" } }]
            });
            let outcome =
                translate_scpt_record_outcome(&record, "B21", "001234:FNV.esm", &HashMap::new());
            assert_eq!(outcome.status, ScriptTerminalStatus::ScdaOnlyUnsupported);
            assert!(outcome.translated.is_none());
        }
    }

    #[test]
    fn production_vtech_quest_uses_shared_lowerer_and_typed_binding() {
        let live_sctx_hex = concat!(
            "73636E2056546563686174746963757051756573745363726970740D0A0D0A3B5175657374205661726961626C65730D0A0D0A53686F7274204E756D",
            "486F7374616765730909093B4E756D626572206F6620486F7374616765732046726565640D0A53686F727420486F7374616765734672656564090909",
            "3B313D506C6179657220667265656420616C6C20686F7374616765730D0A53686F727420486F737461676573446561640909093B313D486F73746167",
            "657320446561640D0A53686F727420486F737461676553746F725661720909093B313D52656E6F6C647320746F6C642074686520706C617965722061",
            "626F75742074686520686F7374616765732E20323D20506C61796572206163636570746564207468652071756573742E20333D20517565737420636F",
            "6D706C6574650D0A53686F7274204772656574696E67446F6E650909093B313D52656E6F6C647320477265657465642074686520706C617965720D0A",
            "53686F727420446F4F6E636509090909093B50726576656E7420746865207363726970742066726F6D20726570656174696E6720616674657220636F",
            "6D706C6574696E6720746865206F626A6563746976652E0D0A0D0A424547494E2047616D654D6F64650D0A09496620446F4F6E6365203D3D31090909",
            "093B50726576656E7473207363726970742066726F6D20726570656174696E670D0A090952657475726E0D0A09456C7365696620284E565465634E43",
            "5252656E6F6C64735245462E47657444656164203D3D2031290D0A0909736574537461676520565465636861747469637570203131300D0A09456C73",
            "6569662028486F73746167657344656164203D3D2031290D0A090973657420446F4F6E636520746F20310D0A09456C7365696620284E756D486F7374",
            "61676573203D3D2032292026262028486F737461676573467265656420213D31290D0A090973657420486F737461676573467265656420746F203109",
            "0D0A09456C736549662028486F7374616765734672656564203D3D2031292026262028676574537461676520565465636861747469637570203D3D20",
            "3130290D0A09097365745374616765205654656368617474696375702032300D0A090973657420446F4F6E636520746F20310D0A09456E6449660D0A",
            "456E64",
        );
        let record = json!({
            "eid": "VTechatticupQuestScript",
            "fields": [
                { "SCHR": { "encoding": "raw-bytes-hex", "hex": "0000000002000000D10000000C00000001000100" } },
                { "SCTX": { "raw_hex": live_sctx_hex } },
                { "SCRO": "134B9C:FalloutNV.esm" },
                { "SCRO": "11F935:FalloutNV.esm" }
            ],
            "__mapped_form_keys": {
                "134B9C:FalloutNV.esm": "234B9C:FalloutNV.esm",
                "11F935:FalloutNV.esm": "21F935:FalloutNV.esm"
            }
        });
        let attachment = [ScptAttachmentEvidence {
            source_target_form_key: "11F935:FalloutNV.esm".into(),
            target_signature: "QUST".into(),
        }];
        let translated = translate_scpt_record_with_attachments(
            &record,
            "B21",
            "11FC64:FalloutNV.esm",
            &attachment,
        )
        .unwrap();
        assert_eq!(translated.papyrus_type, PapyrusType::Quest);
        assert_eq!(translated.script_class_name, "B21_S_11FC64");
        assert!(
            translated
                .psc_text
                .starts_with("ScriptName B21_S_11FC64 extends Quest")
        );
        assert!(translated.psc_text.contains("extends Quest"));
        assert!(
            translated
                .psc_text
                .contains("Int Property NumHostages Auto")
        );
        assert!(
            translated
                .psc_text
                .contains("Int Property HostagesDead Auto")
        );
        assert!(
            translated
                .psc_text
                .contains("Actor Property NVTecNCRRenoldsREF Auto Const")
        );
        assert!(translated.psc_text.contains("Self.SetStage(110)"));
        // A quest GameMode timer follows SetQuestDelay at runtime.
        assert!(translated.psc_text.contains("StartTimer(Fusion:Geck.GetQuestDelay(Self, 1.0), 0)"), "{}", translated.psc_text);
        assert!(translated.psc_text.contains("Self.GetStage()"));
        assert!(!translated.psc_text.contains("Quest Property VTechatticup"));
        assert_eq!(translated.properties.len(), 1);
        assert_eq!(translated.properties[0].papyrus_type, "Actor");
        assert_eq!(
            translated.properties[0].target_form_key.as_deref(),
            Some("234B9C:FalloutNV.esm")
        );
        assert_eq!(
            translated.compile_status,
            ScriptCompileStatus::SourceGeneratedPendingCompile
        );

        let missing =
            translate_scpt_record_with_attachments(&record, "B21", "11FC64:FalloutNV.esm", &[])
                .unwrap_err();
        assert!(missing.to_string().contains("requires audited QUST 11F935"));

        let wrong_attachment = [ScptAttachmentEvidence {
            source_target_form_key: "1300F0:FalloutNV.esm".into(),
            target_signature: "NPC_".into(),
        }];
        let wrong = translate_scpt_record_with_attachments(
            &record,
            "B21",
            "11FC64:FalloutNV.esm",
            &wrong_attachment,
        )
        .unwrap_err();
        assert!(wrong.to_string().contains("requires audited QUST 11F935"));

        let extra_attachment = [
            attachment[0].clone(),
            ScptAttachmentEvidence {
                source_target_form_key: "1300F0:FalloutNV.esm".into(),
                target_signature: "NPC_".into(),
            },
        ];
        let extra = translate_scpt_record_with_attachments(
            &record,
            "B21",
            "11FC64:FalloutNV.esm",
            &extra_attachment,
        )
        .unwrap_err();
        assert!(extra.to_string().contains("expected=1 observed=2"));

        let wrong_plugin = translate_scpt_record_with_attachments(
            &record,
            "B21",
            "11FC64:FNV_FO3_Merged.esm",
            &attachment,
        )
        .unwrap_err();
        assert!(wrong_plugin.to_string().contains("requires exact source"));

        let mut wrong_eid = record.clone();
        wrong_eid["eid"] = json!("WrongQuestScript");
        let wrong_eid = translate_scpt_record_with_attachments(
            &wrong_eid,
            "B21",
            "11FC64:FalloutNV.esm",
            &attachment,
        )
        .unwrap_err();
        assert!(wrong_eid.to_string().contains("requires exact source"));
    }

    #[test]
    fn external_symbols_fail_closed_but_production_aliases_are_accepted() {
        {
            let source = "scn UnknownScript\nBegin OnLoad\n  UnknownREF.Disable\nEnd";
            let record = json!({
                "eid": "UnknownScript",
                "fields": [
                    { "SCTX": raw_source(source) },
                    { "SCRO": "123456:FNV.esm" }
                ]
            });
            let outcome =
                translate_scpt_record_outcome(&record, "B21", "100000:FNV.esm", &HashMap::new());
            assert_eq!(outcome.status, ScriptTerminalStatus::Unsupported);
            assert!(outcome.diagnostic.unwrap().contains("no verified FO4 type"));
        }
        {
            let record = json!({
                "eid": "AliasShape",
                "fields": [
                    { "BasicScriptData": { "Type": { "value": 1 } } },
                    { "ScriptSource": { "raw_hex": hex::encode_upper(b"scn AliasShape\nshort x\nBegin GameMode\nset x to 1\nEnd") } }
                ]
            });
            let translated = translate_scpt_record(&record, "B21", "001234:FNV.esm").unwrap();
            assert_eq!(translated.papyrus_type, PapyrusType::Quest);
            assert!(translated.psc_text.contains("extends Quest"));
        }
    }

    #[test]
    fn record_134491_uses_evaluate_package_only_for_the_audited_call() {
        let source = "scn NVTechatticupRenoldsDialogueScript\r\n\r\nBegin OnTriggerEnter Player\r\n\t\r\n\tIf GetStage VTechatticup < 10\r\n\t\tNVTecNCRRenoldsREF.AddScriptPackage TechaticupNCRRenoldsDialoguePackage\r\n\tEndif\r\nEnd";
        assert_eq!(
            hex::encode_upper(source.as_bytes()),
            "73636E204E56546563686174746963757052656E6F6C64734469616C6F6775655363726970740D0A0D0A426567696E204F6E54726967676572456E74657220506C617965720D0A090D0A09496620476574537461676520565465636861747469637570203C2031300D0A09094E565465634E435252656E6F6C64735245462E4164645363726970745061636B61676520546563686174696375704E435252656E6F6C64734469616C6F6775655061636B6167650D0A09456E6469660D0A456E64"
        );
        let record = json!({
            "eid": "NVTechatticupRenoldsDialogueScript",
            "fields": [
                { "SCTX": raw_source(source) },
                { "SCRO": "134B9C:FalloutNV.esm" },
                { "SCRO": "000014:FalloutNV.esm" },
                { "SCRO": "11F935:FalloutNV.esm" },
                { "SCRO": "13289E:FalloutNV.esm" }
            ],
            "__mapped_form_keys": {
                "134B9C:FalloutNV.esm": "234B9C:FalloutNV.esm",
                "11F935:FalloutNV.esm": "21F935:FalloutNV.esm",
                "13289E:FalloutNV.esm": "23289E:FalloutNV.esm"
            }
        });
        let translated = translate_scpt_record(&record, "B21", "134491:FalloutNV.esm").unwrap();
        assert_eq!(translated.script_class_name, "B21_S_134491");
        assert!(
            translated
                .psc_text
                .contains("B21_S_11FC64 Property VTechatticup Auto Const")
        );
        assert!(
            translated
                .psc_text
                .contains("NVTecNCRRenoldsREF.EvaluatePackage(true)")
        );
        assert!(
            translated
                .psc_text
                .contains("TechaticupNCRRenoldsDialoguePackageData.ApplyToRef(NVTecNCRRenoldsREF)")
        );
        assert!(!translated.psc_text.contains("AddScriptPackage"));
        assert!(
            translated
                .psc_text
                .contains("Package Property TechaticupNCRRenoldsDialoguePackage Auto Const")
        );
        assert_eq!(translated.package_data_aliases.len(), 1);
        assert_eq!(
            translated.package_data_aliases[0].property_name,
            "TechaticupNCRRenoldsDialoguePackageData"
        );
        assert_eq!(
            translated.package_data_aliases[0].requested_package_property,
            "TechaticupNCRRenoldsDialoguePackage"
        );
        assert_eq!(
            translated.package_data_aliases[0].source_package_form_key,
            "13289E:FalloutNV.esm"
        );
        assert_eq!(
            translated.package_data_aliases[0].target_package_form_key,
            "23289E:FalloutNV.esm"
        );

        let mut stale_spelling = record.clone();
        stale_spelling["fields"][0]["SCTX"] = raw_source(&source.replace(
            "TechaticupNCRRenoldsDialoguePackage",
            "TechatticupNCRRenoldsDialoguePackage",
        ));
        let error =
            translate_scpt_record(&stale_spelling, "B21", "134491:FalloutNV.esm").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("exact-slice semantic audit mismatch")
        );

        // Outside the audited record, AddScriptPackage goes through the Legends native, not the package-data alias.
        let wrong_id = translate_scpt_record(&record, "B21", "134492:FalloutNV.esm").unwrap();
        assert!(wrong_id.psc_text.contains("Fusion:Geck.AddScriptPackage(NVTecNCRRenoldsREF"));
        assert!(wrong_id.package_data_aliases.is_empty());

        let wrong_plugin = translate_scpt_record(&record, "B21", "134491:FNV_FO3_Merged.esm").unwrap();
        assert!(wrong_plugin.psc_text.contains("Fusion:Geck.AddScriptPackage(NVTecNCRRenoldsREF"));
    }

    #[test]
    fn live_hostage_contract_preserves_ui_reputation_alarm_package_and_dialogue() {
        let source = r#"scn TecMineHostage
short Freed
short Button
short DoOnce
ref hostage
Begin OnLoad
  IgnoreCrime 1
  SetRestrained 1
  set hostage to GetSelf
End
Begin OnActivate
  if GetDead == 0
    ShowMessage TecMineHostageMSG
    ShowMessage FFSupermutantCaptiveNoActivateMessage
  else
    Activate
  endif
End
Begin OnDeath
  SetStage VTechatticup 110
  set VTechatticup.HostagesDead to 1
End
Begin OnDeath Player
  if Freed == 0
    AddReputation RepNVNCR 0 3
  endif
End
Begin GameMode
  set Button to GetButtonPressed
  if Button == 1
    SayTo Player GREETING
    IgnoreCrime 0
    AddToFaction NCRFactionNV 0
    AddScriptPackage TecMineHostageEscape
    set VTechatticup.NumHostages to VTechatticup.NumHostages + 1
    SendAssaultAlarm Player CaesarsLegionTechMineFaction
  endif
End"#;
        let record = json!({
            "eid": "TecMineHostage",
            "fields": [
                { "SCTX": raw_source(source) },
                { "SCRO": "000014:FalloutNV.esm" },
                { "SCRO": "1231B8:FalloutNV.esm" },
                { "SCRO": "097183:FalloutNV.esm" },
                { "SCRO": "11F935:FalloutNV.esm" },
                { "SCRO": "0F43DE:FalloutNV.esm" },
                { "SCRO": "0000C8:FalloutNV.esm" },
                { "SCRO": "0A46E7:FalloutNV.esm" },
                { "SCRO": "1231B6:FalloutNV.esm" },
                { "SCRO": "1400F9:FalloutNV.esm" }
            ],
            "__mapped_form_keys": {
                "1231B8:FalloutNV.esm": "2231B8:Target.esp",
                "0F43DE:FalloutNV.esm": "1F43DE:Target.esp",
                "097183:FalloutNV.esm": "197183:Target.esp",
                "11F935:FalloutNV.esm": "21F935:Target.esp",
                "0A46E7:FalloutNV.esm": "1A46E7:Target.esp",
                "1231B6:FalloutNV.esm": "2231B6:Target.esp",
                "1400F9:FalloutNV.esm": "2400F9:Target.esp"
            }
        });
        let translated = translate_scpt_record(&record, "FNV_FO3", "123191:FalloutNV.esm").unwrap();
        let psc = &translated.psc_text;
        assert_eq!(translated.script_class_name, "FNV_FO3_S_123191");
        assert!(psc.starts_with("ScriptName FNV_FO3_S_123191 extends Actor"));
        assert!(psc.contains("FNV_FO3_S_11FC64 Property VTechatticup Auto Const"));
        assert!(psc.contains("Button = TecMineHostageMSG.Show()"));
        assert!(psc.contains("Self.Activate(akActionRef, true)"));
        assert!(psc.contains("Self.SetCrimeFaction(None)"));
        assert!(psc.contains("Self.SetCrimeFaction(NCRFactionNV)"));
        assert!(psc.contains("CaesarsLegionTechMineFaction.SendAssaultAlarm()"));
        assert!(psc.contains("FusionFramework:FameInfamy.Add(RepNVNCR, 0 as Int, 3 as Int)"), "{psc}");
        assert!(!psc.contains("FNVSliceCompat"));
        assert!(psc.contains("VTechatticup.MarkHostageDead()"));
        assert!(psc.contains("VTechatticup.AddFreedHostage()"));
        assert!(psc.contains("TecMineHostageEscapeData.ApplyToRef(Self)"));
        assert!(psc.contains("Self.EvaluatePackage(true)"));
        assert!(psc.contains(
            "Self.SayCustom(TecMineHostageFreedGreeting, None, false, Game.GetPlayer())"
        ));
        assert_eq!(
            psc.matches("Keyword Property TecMineHostageFreedGreeting Auto Const")
                .count(),
            1
        );
        assert_eq!(psc.matches("Event OnDeath(Actor akKiller)").count(), 1);
        assert!(psc.contains("Event OnPackageEnd(Package akOldPackage)"));
        assert!(
            translated
                .properties
                .iter()
                .any(|property| property.source_name.eq_ignore_ascii_case("RepNVNCR"))
        );
        assert_eq!(translated.package_data_aliases.len(), 1);
        assert_eq!(translated.dedicated_topics.len(), 1);
        let greeting_binding = translated
            .properties
            .iter()
            .filter(|property| property.source_name == "TecMineHostageFreedGreeting")
            .collect::<Vec<_>>();
        assert_eq!(greeting_binding.len(), 1);
        assert_eq!(greeting_binding[0].papyrus_type, "Keyword");
        assert_eq!(
            greeting_binding[0].source_form_key,
            "generated:FNV_FO3_TecMineHostageFreedGreeting"
        );
        assert!(greeting_binding[0].target_form_key.is_none());
    }

    #[test]
    fn renolds_death_script_requires_exact_actor_attachment_evidence() {
        let source = "scn NVTechNCRRenoldsSCRIPT\nBegin OnDeath NVTechNCRRenoldsREF\nSetStage VTechatticup 110\nEnd";
        let record = json!({
            "eid": "NVTechNCRRenoldsSCRIPT",
            "fields": [
                { "SCTX": raw_source(source) },
                { "SCRO": "134B9C:FalloutNV.esm" },
                { "SCRO": "11F935:FalloutNV.esm" }
            ],
            "__mapped_form_keys": {
                "134B9C:FalloutNV.esm": "234B9C:Target.esp",
                "11F935:FalloutNV.esm": "21F935:Target.esp"
            }
        });
        let attachment = [ScptAttachmentEvidence {
            source_target_form_key: "1300F0:FalloutNV.esm".into(),
            target_signature: "NPC_".into(),
        }];
        let translated = translate_scpt_record_with_attachments(
            &record,
            "FNV_FO3",
            "166305:FalloutNV.esm",
            &attachment,
        )
        .unwrap();
        assert_eq!(translated.papyrus_type, PapyrusType::Actor);
        assert!(
            translated
                .psc_text
                .contains("Event OnDeath(Actor akKiller)")
        );

        for bad in [
            ScptAttachmentEvidence {
                source_target_form_key: "1300F0:Wrong.esm".into(),
                target_signature: "NPC_".into(),
            },
            ScptAttachmentEvidence {
                source_target_form_key: "1300F0:FalloutNV.esm".into(),
                target_signature: "REFR".into(),
            },
        ] {
            let error = translate_scpt_record_with_attachments(
                &record,
                "FNV_FO3",
                "166305:FalloutNV.esm",
                &[bad],
            )
            .unwrap_err();
            assert!(error.to_string().contains("attachment evidence"));
        }
    }

    #[test]
    fn playidle_binds_typed_source_idles() {
        let mut record = json!({
            "eid": "IdleProbeScript",
            "fields": [
                { "SCTX": raw_source("scn IdleProbeScript\nBegin OnActivate\nPlayIdle ProbeFlyAway\nEnd") }
            ],
            "__source_idle_symbols": { "probeflyaway": "1424D2:FalloutNV.esm" },
            "__mapped_form_keys": { "1424D2:FalloutNV.esm": "2424D2:Target.esp" }
        });
        let translated = translate_scpt_record(&record, "B21", "000800:FalloutNV.esm").unwrap();
        assert!(translated.psc_text.contains("Idle Property ProbeFlyAway Auto Const"));
        assert!(translated.psc_text.contains("(Self as Actor).PlayIdle(ProbeFlyAway as Idle)"));
        assert_eq!(translated.properties[0].target_form_key.as_deref(), Some("2424D2:Target.esp"));
        record["__mapped_form_keys"] = json!({});
        assert!(translate_scpt_record(&record, "B21", "000800:FalloutNV.esm").unwrap_err().to_string().contains("no emitted target IDLE"));

        {
            let record = json!({
                "eid": "DogIdleProbeScript",
                "fields": [{ "SCTX": raw_source("ScriptName DogIdleProbeScript\nShort bFindsFood\nRef rCreature\nBegin GameMode\nSet rCreature to GetSelf;\nIf (bFindsFood == 1)\nrCreature.PlayIdle ProbeGroundGrab;\nEndif\nEnd") }],
                "__source_idle_symbols": { "probegroundgrab": "010AE0:FalloutNV.esm" },
                "__mapped_form_keys": { "010AE0:FalloutNV.esm": "010AE0:FalloutNV.esm" }
            });
            let psc = translate_scpt_record(&record, "B21", "00CDBB:FalloutNV.esm").unwrap().psc_text;
            assert!(!psc.contains("B21 unconverted"), "{psc}");
            assert!(psc.contains("(rCreature as Actor).PlayIdle(ProbeGroundGrab as Idle)"), "{psc}");
            compiles_on_fo4(&psc, &[]);
        }

        {
            let record = json!({
                "eid": "NVDLC01TheaterCodeHolderScript",
                "fields": [{ "SCTX": raw_source("Scn NVDLC01TheaterCodeHolderScript\nShort bShowGoesOn\nBegin GameMode\nIf (bShowGoesOn == 1)\nHologramTheaterFriendBREF.PlayIdle LooseCheeringClapping;\nEndif\nEnd") }, { "SCRO": "00F001:FalloutNV.esm" }],
                "__source_form_symbols": { "hologramtheaterfriendbref": { "form_key": "00F001:FalloutNV.esm", "signature": "ACHR" } },
                "__source_idle_symbols": { "loosecheeringclapping": "033CDD:FalloutNV.esm" },
                "__mapped_form_keys": { "00F001:FalloutNV.esm": "00F001:FalloutNV.esm", "033CDD:FalloutNV.esm": "033CDD:FalloutNV.esm" }
            });
            let psc = translate_scpt_record(&record, "B21", "00E89D:FalloutNV.esm").unwrap().psc_text;
            assert!(!psc.contains("B21 unconverted"), "{psc}");
            assert!(psc.contains("Idle Property LooseCheeringClapping Auto Const"), "{psc}");
            assert!(psc.contains("PlayIdle(LooseCheeringClapping as Idle)"), "{psc}");
            compiles_on_fo4(&psc, &[]);
        }
    }

    #[test]
    fn topic_properties_resolve_on_read_and_leave_vmad() {
        let record = json!({
            "eid": "SpeechProbeScript",
            "fields": [{ "SCTX": raw_source("scn SpeechProbeScript\nBegin OnActivate\nSay ProbeSpeech\nEnd") }, { "SCRO": "01F574:Fallout3.esm" }],
            "__source_form_symbols": { "probespeech": { "form_key": "01F574:Fallout3.esm", "signature": "DIAL" } },
            "__mapped_form_keys": { "01F574:Fallout3.esm": "01F574:FO3.esm" }
        });
        let translated = translate_scpt_record(&record, "FO3", "0304DA:Fallout3.esm").unwrap();
        let psc = &translated.psc_text;
        assert!(!psc.contains("Topic Property ProbeSpeech Auto"), "{psc}");
        assert!(psc.contains("Return Game.GetFormFromFile(0x01F574, \"FO3.esm\") as Topic"), "{psc}");
        assert!(!translated.properties.iter().any(|property| property.papyrus_type == "Topic"), "{:?}", translated.properties);
        compiles_on_fo4(psc, &[]);
    }

    #[test]
    fn object_scripts_use_the_corpus_map_and_raw_schr_types_the_script() {
        let switch = json!({
            "eid": "SwitchScript",
            "fields": [{ "SCTX": raw_source("scn SwitchScript\nref r\nBegin OnActivate\nset r to GetLinkedRef\nif r.GetDisabled\nr.Enable 0\nendif\nActivate\nEnd") }],
            "__source_form_symbols": {}
        });
        let psc = translate_scpt_record(&switch, "B21", "000800:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("extends ObjectReference"), "{psc}");
        for expected in ["r = Self.GetLinkedRef()", "(r.IsDisabled() as Int)", "r.Enable(0 != 0)", "Self.Activate(akActionRef, true)"] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        // SCHR: unused, refCount, compiledSize, variableCount, type 0x100 (effect), flags.
        let effect = json!({
            "eid": "EffectScript",
            "fields": [
                { "SCHR": { "encoding": "raw-bytes-hex", "hex": "0000000000000000000000000000000000010100" } },
                { "SCTX": raw_source("scn EffectScript\nBegin ScriptEffectStart\nPlaySound UIPopUp\nEnd") }
            ],
            "__source_form_symbols": { "uipopup": { "form_key": "000900:FalloutNV.esm", "signature": "SOUN" } },
            "__mapped_form_keys": { "000900:FalloutNV.esm": "000900:FalloutNV.esm" }
        });
        let mut effect = effect;
        effect["fields"].as_array_mut().unwrap().push(json!({ "SCRO": "000900:FalloutNV.esm" }));
        let psc = translate_scpt_record(&effect, "B21", "000801:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("extends ActiveMagicEffect"), "{psc}");
        assert!(psc.contains("(UIPopUp as Sound).Play(Game.GetPlayer())"), "{psc}");
        // An unattached object script with an OnDeath block runs on an actor.
        let death = json!({ "eid": "DeathScript", "fields": [{ "SCTX": raw_source("scn DeathScript\nshort dead\nBegin OnDeath\nset dead to 1\nEnd") }] });
        assert!(translate_scpt_record(&death, "B21", "000802:FalloutNV.esm").unwrap().psc_text.contains("extends Actor"));
    }

    #[test]
    fn semantic_scro_plan_is_exact_source_and_plugin_gated() {
        let plan = exact_consumed_scro_dependencies("TecMineHostage", "123191:FalloutNV.esm");
        assert_eq!(plan.len(), 2);
        assert!(is_exact_compat_consumed_scro(
            "TecMineHostage",
            "123191:FalloutNV.esm",
            "000014:FalloutNV.esm"
        ));
        // RepNVNCR is a real ActorValue property for FusionFramework:FameInfamy.Add.
        assert!(!is_exact_compat_consumed_scro(
            "TecMineHostage",
            "123191:FalloutNV.esm",
            "0F43DE:FalloutNV.esm"
        ));
        assert!(is_exact_compat_consumed_scro(
            "TecMineHostage",
            "123191:FalloutNV.esm",
            "0000C8:FalloutNV.esm"
        ));
        assert!(!is_exact_compat_consumed_scro(
            "TecMineHostage",
            "123191:FalloutNV.esm",
            "0F43DE:FNV_FO3_Merged.esm"
        ));
        assert!(
            exact_consumed_scro_dependencies("TecMineHostage", "123191:FNV_FO3_Merged.esm")
                .is_empty()
        );
        // The generated KYWD is named by the output's prefix; a FO3 run's same-local record is not the audited hostage.
        let [contract] = exact_dedicated_topic_contracts("TecMineHostage", "123191:FalloutNV.esm", "FNV").try_into().unwrap();
        assert_eq!(contract.generated_keyword_editor_id, "FNV_TecMineHostageFreedGreeting");
        assert!(exact_dedicated_topic_contracts("TecMineHostage", "123191:Fallout3.esm", "FO3").is_empty());
        assert!(exact_consumed_scro_dependencies("TecMineHostage", "123191:Fallout3.esm").is_empty());

        let renolds_plan = exact_consumed_scro_dependencies(
            "NVTechatticupRenoldsDialogueScript",
            "134491:FalloutNV.esm",
        );
        assert_eq!(renolds_plan, &RENOLDS_TRIGGER_SEMANTIC_SCRO);
        assert!(is_exact_compat_consumed_scro(
            "NVTechatticupRenoldsDialogueScript",
            "134491:FalloutNV.esm",
            "000014:FalloutNV.esm"
        ));
        assert!(!is_exact_compat_consumed_scro(
            "NVTechatticupRenoldsDialogueScript",
            "134491:FalloutNV.esm",
            "000014:FNV_FO3_Merged.esm"
        ));
        assert!(!is_exact_compat_consumed_scro(
            "NVTechatticupRenoldsDialogueScript",
            "123191:FalloutNV.esm",
            "000014:FalloutNV.esm"
        ));
    }
    #[test]
    fn result_scripts_lower_locals_message_boxes_and_fo4_equivalents() {
        let context = serde_json::json!({"eid": "TestQuest", "fields": []});
        let source = "short n\nfloat f\nset f to 2.5\nset n to f * 2\nRewardXP 100\nset n to GetRandomPercent\nAutosave";
        let translated = translate_fragment_body(source, &context, "B21", "000901:FalloutNV.esm", PapyrusType::Quest);
        assert_eq!(translated.losses, 0, "{}", translated.body);
        for expected in ["Int n", "Float f", "n = ((f * 2)) as Int", "Game.RewardPlayerXP(100 as Int)", "n = Utility.RandomInt(0, 99)", "Game.RequestAutoSave()"] {
            assert!(translated.body.contains(expected), "{expected}: {}", translated.body);
        }

        {
            let context = serde_json::json!({"eid": "TestQuest", "fields": [],
                "__source_form_symbols": { "testmsg": { "form_key": "000900:FalloutNV.esm", "signature": "MESG" } },
                "__mapped_form_keys": { "000900:FalloutNV.esm": "000900:FalloutNV.esm" }});
            let mut context = context;
            context["fields"].as_array_mut().unwrap().push(serde_json::json!({ "SCRO": "000900:FalloutNV.esm" }));
            let translated = translate_fragment_body("ShowMessage TestMsg", &context, "B21", "000901:FalloutNV.esm", PapyrusType::Quest);
            assert_eq!(translated.losses, 0, "{}", translated.body);
            assert!(translated.body.starts_with("Int B21ButtonPressed = -1\n") && translated.body.contains("B21ButtonPressed = TestMsg.Show()"), "{}", translated.body);
        }
    }

    #[test]
    fn actor_values_inside_loops_are_collected() {
        let script = fnv_script_native::parser::parse_script("scn T\narray_var a\narray_var e\nref r\nint i\nBegin GameMode\n\
            foreach e <- a\n  let r := *e\n  if r.GetAV Aggression >= 2\n    set i to 1\n  endif\nloop\n\
            while i < 3\n  r.setav Variable08 1\n  let i += 1\nloop\nEnd\n").unwrap();
        let functions = load_native_function_map_for_corpus_record("T", "001000:FalloutNV.esm", "B21").unwrap();
        let found = source_actor_value_symbols(&script, &functions);
        assert!(found.contains("aggression") && found.contains("variable08"), "{found:?}");
    }

    #[test]
    fn a_placed_references_script_variable_is_reached_by_a_cast_that_compiles() {
        let context = serde_json::json!({"eid": "TestInfo", "fields": [{ "SCRO": "000A00:FalloutNV.esm" }, { "SCRO": "000B00:FalloutNV.esm" }],
            "__source_form_symbols": {
                "legateref": { "form_key": "000A00:FalloutNV.esm", "signature": "ACHR", "script_form_key": "000C00:FalloutNV.esm", "members": ["GuardAid", "state"], "member_types": {"GuardAid": "Int", "state": "Int"} },
                "chestref": { "form_key": "000B00:FalloutNV.esm", "signature": "REFR" }
            },
            "__mapped_form_keys": { "000A00:FalloutNV.esm": "000A00:FalloutNV.esm", "000B00:FalloutNV.esm": "000B00:FalloutNV.esm" }});
        let translated = translate_fragment_body("set LegateREF.GuardAid to 1\nset LegateREF.state to LegateREF.GuardAid + 1\nset ChestREF.Unknown to 1", &context, "B21", "000901:FalloutNV.esm", PapyrusType::Actor);
        assert_eq!(translated.losses, 0, "{}", translated.body);
        assert!(translated.body.contains("((LegateREF as ObjectReference) as B21_S_000C00).GuardAid = 1"), "{}", translated.body);
        assert!(translated.body.contains(").stateVar ="), "{}", translated.body);
        // A reference whose script class is unknown: by name, through xNVSE SetVariable.
        assert!(translated.body.contains("Fusion:NVSE.SetVariable(ChestREF, \"Unknown\", 1)"), "{}", translated.body);
        assert_eq!(translated.properties[0].papyrus_type, "Actor");

        let body = translated.body.lines().map(|line| format!("    {line}\n")).collect::<String>();
        let imports = tempfile::tempdir().unwrap();
        // Actor-attached and ObjectReference-attached variants of the class both have to compile.
        for parent in ["Actor", "ObjectReference"] {
            std::fs::write(imports.path().join("B21_S_000C00.psc"), format!("ScriptName B21_S_000C00 extends {parent}\nInt Property GuardAid Auto\nInt Property stateVar Auto\n")).unwrap();
            let psc = format!("ScriptName T extends Quest\nActor Property LegateREF Auto Const\nObjectReference Property ChestREF Auto Const\nFunction F()\n{body}EndFunction\n");
            let corpus = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
            let fusion = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives").to_string();
            let compiled = papyrus_core::compiler::compile_source(&psc, &[imports.path().to_string_lossy().into_owned(), fusion, corpus.to_string_lossy().into_owned()], papyrus_core::profile::Game::Fo4, None);
            assert!(compiled.ok, "{parent}: {:?}\n{psc}", compiled.diagnostics);
        }
    }

    #[test]
    fn a_member_target_object_script_keeps_its_class_when_a_statement_cannot_lower() {
        let mut record = serde_json::json!({"eid": "Target", "fields": [{"SCHR": {"type": 0}}, {"SCTX": "scn Target\nshort Waiting\nbegin OnActivate\nNoSuchCommand 1\nset Waiting to 1\nend"}]});
        // Any object script keeps the statements that lower; a member target keeps it as well.
        for member_target in [false, true] {
            record[MEMBER_TARGET_KEY] = serde_json::json!(member_target);
            let translated = translate_scpt_record(&record, "B21", "000C00:FalloutNV.esm").unwrap();
            assert!(translated.psc_text.contains("Int Property Waiting") && translated.psc_text.contains("B21 unconverted"), "{}", translated.psc_text);
            assert!(translated.psc_text.contains("Waiting = 1"), "{}", translated.psc_text);
        }
    }

    #[test]
    fn merged_oblivion_scripts_use_allocated_identity_for_unique_class_names() {
        let mut record = serde_json::json!({"eid":"Test", "__script_form_key":"010800:ImperialCity.esm",
            "fields":[{"SCHR":{"type":0}},{"SCTX":"scn Test\nshort Count\nbegin OnActivate\nset Count to 1\nend"}]});
        let first = translate_scpt_record(&record, "B21_IC", "000800:Oblivion.esm").unwrap();
        record["__script_form_key"] = serde_json::json!("020800:ImperialCity.esm");
        let second = translate_scpt_record(&record, "B21_IC", "000800:DLC.esp").unwrap();
        assert_ne!(first.script_class_name, second.script_class_name);
        assert_eq!(first.source_form_key, "000800:Oblivion.esm");
        assert!(first.psc_text.contains("OnActivate"));
    }
}
