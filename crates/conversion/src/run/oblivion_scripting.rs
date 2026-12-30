use super::*;
use crate::fnv_legacy_scripting::quest::lower_qust_record;
use crate::fnv_legacy_scripting::vmad::{PendingQuestFragmentBinding, QuestStageFragment};
use conv_fnv_scripting::acre::PlacedActorAliasResolver;
use conv_fnv_scripting::fnv_conditions::LegacyConditionFamily;
use super::fnv_condition_state::keyed_source;
use conv_core::converter_ids::ConverterKey;
use conv_fnv_scripting::script_synthesizer::{TEMPLATE_FORMS_KEY, TEXT_NAMED_KEY};
use serde_json::{Value, json};

pub(super) mod conditions;
mod fragments;
mod message_boxes;
mod runtime;
mod source_rewrites;
pub(crate) use runtime::RUNTIME_SCRIPT;

/// TES4 QUST `DATA` flag 0x01: the quest runs from game start.
const START_GAME_ENABLED: u8 = 0x01;
const PAPYRUS_KEYWORDS: &[&str] = &["as", "auto", "autoreadonly", "bool", "const", "else", "elseif", "endevent", "endfunction", "endif",
    "endproperty", "endstate", "endwhile", "event", "extends", "false", "float", "function", "global", "if", "import", "int", "is",
    "length", "native", "new", "none", "parent", "property", "return", "scriptname", "self", "state", "string", "true", "var", "while",
    "struct", "endstruct", "group", "endgroup", "hidden", "conditional", "betaonly", "debugonly", "customevent"];
/// The [`PAPYRUS_KEYWORDS`] TES4 uses as its own keywords; every other one is a TES4 identifier.
const TES4_KEYWORDS: &[&str] = &["scriptname", "if", "elseif", "else", "endif", "return", "float", "int"];

/// A TES4 name that is a Papyrus keyword gets a `Var` suffix everywhere it appears (script text, variable lists).
fn papyrus_safe_name(name: &str) -> std::borrow::Cow<'_, str> {
    let lower = name.to_ascii_lowercase();
    if PAPYRUS_KEYWORDS.contains(&lower.as_str()) && !TES4_KEYWORDS.contains(&lower.as_str()) { format!("{name}Var").into() } else { name.into() }
}

fn papyrus_safe_source(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let (mut in_string, mut in_comment, mut word) = (false, false, String::new());
    for c in source.chars().chain(std::iter::once('\n')) {
        if !in_string && !in_comment && (c.is_ascii_alphanumeric() || c == '_') { word.push(c); continue; }
        out.push_str(&papyrus_safe_name(&word));
        word.clear();
        match c {
            '\n' => { in_comment = false; in_string = false; }
            '"' if !in_comment => in_string = !in_string,
            ';' if !in_string => in_comment = true,
            _ => {}
        }
        out.push(c);
    }
    out.pop();
    out
}

/// The quest a TES4 topic is placed under (a FO4 topic has one): the first start-game-enabled quest in its `QSTI` list,
/// else the last. INFOs of another quest are gated on it running. A topic no quest lists is skipped with a receipt.
pub(crate) fn dial_owner(run: &crate::legacy_pair::LegacyRun<'_>, record: &conv_legacy_model::record::Record) -> Result<Option<FormKey>, FnvScriptingError> {
    let quests: Vec<FormKey> = record.fields.iter().filter(|field| field.sig.as_str() == "QSTI").filter_map(|field| match field.value {
        conv_legacy_model::record::FieldValue::FormKey(key) => Some(key),
        _ => None,
    }).collect();
    for quest in &quests {
        let source = crate::source_read::read_record_relayout_by_form_key(run.source_handle_id, quest, &run.schema_source, &run.interner, None);
        let Ok(source) = source else { continue };
        if quest_flags(&source).is_some_and(|flags| flags & START_GAME_ENABLED != 0) { return Ok(Some(*quest)); }
    }
    Ok(quests.last().copied())
}

fn quest_flags(record: &conv_legacy_model::record::Record) -> Option<u8> {
    use conv_legacy_model::record::FieldValue;
    record.fields.iter().find(|field| field.sig.as_str() == "DATA").and_then(|field| match &field.value {
        FieldValue::Bytes(bytes) => bytes.first().copied(),
        FieldValue::Struct(fields) => fields.first().and_then(|(_, value)| match value {
            FieldValue::Uint(value) => u8::try_from(*value).ok(),
            FieldValue::Int(value) => u8::try_from(*value).ok(),
            _ => None,
        }),
        _ => None,
    })
}

fn field_name(field: &Value) -> Option<&str> {
    field.as_object().filter(|object| object.len() == 1).and_then(|object| object.keys().next()).map(String::as_str)
}

fn raw(field: &Value) -> Option<Vec<u8>> {
    field.as_object()?.values().next().and_then(conv_fnv_scripting::quest_ir::raw_bytes)
}

/// The SCPT synthesizer reads the script type (0 object, 1 quest, 0x100 effect) from a `type` key, but TES4 `SCHR` is raw bytes: expose the u32 at byte 16.
pub(crate) fn with_schr_type(record: &Value) -> Value {
    let mut record = record.clone();
    for field in record["fields"].as_array_mut().into_iter().flatten() {
        match (field_name(field), text(field)) {
            (Some("SCTX"), Some(source)) => *field = json!({ "SCTX": papyrus_safe_source(&source_rewrites::fo4_arguments(source)) }),
            (Some("SCVR"), Some(name)) => *field = json!({ "SCVR": papyrus_safe_name(name) }),
            _ => {}
        }
        let Some(bytes) = (field_name(field) == Some("SCHR")).then(|| raw(field)).flatten() else { continue };
        let Some(script_type) = bytes.get(16..20).map(|b| u32::from_le_bytes(b.try_into().unwrap())) else { continue };
        if let Some(schr) = field.get_mut("SCHR").and_then(Value::as_object_mut) { schr.insert("type".into(), script_type.into()); }
    }
    // Some scrolls convert to an ALCH, which a property of type Book would not bind.
    for symbol in record.get_mut("__source_form_symbols").and_then(Value::as_object_mut).into_iter().flat_map(|symbols| symbols.values_mut()) {
        if symbol["signature"] == "BOOK" { symbol["signature"] = "SCRL".into(); }
    }
    record["__function_map_overlay"] = fragments::OBLIVION_FUNCTIONS.into();
    record["__actor_value_bindings"] = fragments::oblivion_actor_value_bindings_json();
    record
}

/// `Begin MenuMode [menu]` blocks as `Begin B21MenuMode`, which the lowerer runs on FO4 menu open/close events.
/// shortcut: the TES4 menu code is dropped, so a filtered block runs for every registered menu.
fn menu_mode_blocks(source: &str) -> String {
    let lines: Vec<&str> = source.lines().map(|line| {
        let mut words = line.split_whitespace().map(str::to_ascii_lowercase);
        if words.next().as_deref() == Some("begin") && words.next().as_deref() == Some("menumode") { "begin B21MenuMode" } else { line }
    }).collect();
    lines.join("\n")
}

pub(crate) fn known_topic_global(tag: &str, topic: &str) -> String {
    format!("B21_{tag}_Known_{topic}")
}

fn set_known_topic(topic: &str) -> String {
    format!("set {} to 1", known_topic_global(OBLIVION_KNOWN_TOPIC_TAG, topic))
}

/// The key of a GLOB written by [`ConversionRun::synthesize_global`]: its EditorID, lowercased (scripts spell topics in any case).
fn script_global_key(editor_id: &str) -> ConverterKey {
    ConverterKey::new("GLOB.script_global", editor_id.to_ascii_lowercase())
}

/// Binds a generated record as a text-named form of `payload` named `editor_id`: the script gets a property the VMAD remap fills from the key's synthetic source.
fn bind_generated(payload: &mut Value, interner: &StringInterner, key: &ConverterKey, editor_id: &str, signature: &str, target: &str) {
    let Some(source) = form_key_to_legacy_str(keyed_source(key, interner), interner) else { return };
    payload["__source_form_symbols"][editor_id.to_ascii_lowercase()] = json!({"form_key": source, "signature": signature, TEXT_NAMED_KEY: true});
    payload["__mapped_form_keys"][source] = Value::String(target.to_string());
}

const OBLIVION_KNOWN_TOPIC_TAG: &str = "OB";

impl ConversionRun {
    /// The name tag of this run's known-topic GLOBs: `OB` for Oblivion, else [`super::fnv_condition_state::legacy_name_tag`].
    pub(crate) fn known_topic_tag(&self) -> String {
        if self.source == Game::Oblivion { OBLIVION_KNOWN_TOPIC_TAG.to_string() } else { self.legacy_name_tag() }
    }
}

/// `AddTopic X` statements as `statement(X)`, `extra` topics first; the text and topics named, None when there are none.
fn known_topic_source(source: &str, extra: &[String], statement: impl Fn(&str) -> String) -> Option<(String, Vec<String>)> {
    let mut topics = extra.to_vec();
    let mut lines: Vec<String> = extra.iter().map(|topic| statement(topic)).collect();
    for line in source.lines() {
        let mut words = line.split(';').next().unwrap_or_default().split_whitespace();
        match (words.next(), words.next(), words.next()) {
            (Some(call), Some(topic), None) if call.rsplit('.').next().is_some_and(|name| name.eq_ignore_ascii_case("AddTopic")) => {
                lines.push(statement(topic));
                topics.push(topic.to_string());
            }
            _ => lines.push(line.to_string()),
        }
    }
    (!topics.is_empty()).then(|| (lines.join("\n"), topics))
}

fn text(field: &Value) -> Option<&str> {
    field.as_object()?.values().next()?.as_str()
}

fn local_of(form_key: &str) -> Option<u32> {
    u32::from_str_radix(form_key.split(':').next()?.trim(), 16).ok()
}

/// A TES4 script's variables by `SLSD` index (the index `GetQuestVariable` and `SCDA` use), each with its FO4 type:
/// `SLSD` byte 16 bit 0 is an integer, an index listed in `SCRV` a reference, else a float.
fn script_variables(script: &Value) -> Vec<(u32, String, &'static str)> {
    let fields = script["fields"].as_array().map(Vec::as_slice).unwrap_or_default();
    let references: Vec<u64> = fields.iter().filter_map(|field| field.get("SCRV").and_then(Value::as_u64)).collect();
    let mut variables = Vec::new();
    for pair in fields.windows(2) {
        let (Some(slsd), Some(name)) = (pair[0].get("SLSD").and_then(conv_fnv_scripting::quest_ir::raw_bytes), pair[1].get("SCVR").and_then(Value::as_str)) else { continue };
        if slsd.len() < 17 { continue; }
        let index = u32::from_le_bytes(slsd[..4].try_into().unwrap());
        let ty = if references.contains(&u64::from(index)) { "ObjectReference" } else if slsd[16] & 1 != 0 { "Int" } else { "Float" };
        variables.push((index, papyrus_safe_name(name).into_owned(), ty));
    }
    variables
}

pub(super) type ScriptProperties = HashMap<String, (String, HashMap<u32, String>)>;

pub(super) fn script_properties(scripts: &[(Value, String)], translated: &[conv_fnv_scripting::TranslatedScript], quest: bool) -> ScriptProperties {
    let mut out = ScriptProperties::new();
    for (script, script_key) in scripts {
        let Some(translated) = translated.iter().find(|translated| translated.source_form_key.eq_ignore_ascii_case(script_key)
            && (translated.papyrus_type == conv_fnv_scripting::PapyrusType::Quest) == quest) else { continue };
        let mut variables = script_variables(script);
        retain_auto_properties(&mut variables, translated);
        out.insert(script_key.to_ascii_uppercase(), (translated.script_class_name.clone(), variables.into_iter().map(|(index, name, _)| (index, name)).collect()));
    }
    out
}

/// A converted base master's script variables by index, named as [`script_properties`] names them in the base's run. A
/// base script that fell back to a stub lacks them, so `GetVMQuestVariable` reads false (fails closed).
pub(super) fn base_script_variables(script: &Value) -> HashMap<u32, String> {
    script_variables(script).into_iter().map(|(index, name, _)| (index, auto_property_spelling(name))).collect()
}

/// The lexer prefixes a GECK name that starts with a digit with `v`, and the property carries that spelling.
fn auto_property_spelling(name: String) -> String {
    if name.starts_with(|c: char| c.is_ascii_digit()) { format!("v{name}") } else { name }
}

struct QuestScript {
    class: String,
    variables: Vec<(String, &'static str)>,
}

pub(super) struct OblivionCorpus {
    forms: HashMap<FormKey, (String, String)>,
    quest_scripts: HashMap<u32, QuestScript>,
    variables: conditions::QuestVariables,
    object_scripts: ScriptProperties,
    /// The synthesized engine-state globals ([`conditions::SYNTHESIZED_GLOBALS`]) by EditorID: FormID as written…
    globals: HashMap<&'static str, u32>,
    /// …and target FormKey text.
    global_keys: HashMap<&'static str, String>,
    /// TES4 actor value index → its generated `B21_OB_*` AVIF (FormID as written), for GetActorValue conditions.
    actor_values: HashMap<u32, u32>,
    race_voices: HashMap<u32, Vec<u32>>,
}

/// Only auto properties are readable from fragments and conditions (`::name_var`); a translated script keeps others
/// local. Each kept variable takes the type its auto property declares.
fn retain_auto_properties(variables: &mut Vec<(u32, String, &'static str)>, translated: &conv_fnv_scripting::TranslatedScript) {
    variables.retain_mut(|(_, name, ty)| {
        let spelled = auto_property_spelling(name.clone());
        let kept = translated.psc_text.lines().any(|line| {
            let words: Vec<String> = line.split_whitespace().map(str::to_ascii_lowercase).collect();
            let declared = words.get(1).is_some_and(|word| word == "property") && words.get(2).is_some_and(|word| word.eq_ignore_ascii_case(&spelled))
                && words.iter().any(|word| word == "auto");
            if declared {
                *ty = match words[0].as_str() { "int" => "Int", "float" => "Float", "bool" => "Bool", "string" => "String", "objectreference" => "ObjectReference", _ => "Form" };
            }
            declared
        });
        if kept {
            *name = spelled;
        }
        kept
    });
}

#[derive(Default)]
struct Coverage {
    fragments: usize,
    fragments_failed: usize,
    state_only_scripts: usize,
}

impl ConversionRun {
    pub(super) fn oblivion_target_text(&self, source: FormKey) -> Option<String> {
        let state = self.mapper_state.as_ref()?;
        let target = state.source_to_target.get(&source).copied().or_else(|| {
            let plugin = self.interner.resolve(source.plugin)?;
            // The winning snapshot keeps Oblivion.esm as a master namespace named like the output.
            (state.options.preserve_source_ids && plugin.eq_ignore_ascii_case(&state.options.output_plugin_name)).then_some(source)
        }).filter(|target| target.local != 0)?;
        form_key_to_legacy_str(target, &self.interner)
    }

    fn oblivion_raw_formid(&self, form_key: &str) -> Option<u32> {
        let (local, plugin) = form_key.split_once(':')?;
        let options = &self.mapper_state.as_ref()?.options;
        let index = if plugin.eq_ignore_ascii_case(&options.source_plugin_name) { options.source_master_names.len() }
            else { options.source_master_names.iter().position(|name| name.eq_ignore_ascii_case(plugin))? };
        Some(((index as u32) << 24) | u32::from_str_radix(local, 16).ok()?)
    }

    fn oblivion_fragment_source(&mut self, corpus: &OblivionCorpus, source: String, extra: &[String], scro: &[String])
        -> (String, std::collections::BTreeMap<String, fragments::Reference>) {
        self.oblivion_runtime_packages.extend(runtime::runtime_package_names(&source));
        let source = source_rewrites::fo4_arguments(&source);
        let (source, flags) = self.oblivion_known_topics(&source, extra, set_known_topic).unwrap_or((source, Vec::new()));
        let (source, names) = self.oblivion_name_messages(&source).unwrap_or((source, Vec::new()));
        let mut references = self.oblivion_references(corpus, &source, scro);
        for (editor_id, _, key) in names {
            references.insert(editor_id.to_ascii_lowercase(), fragments::Reference {
                editor_id, signature: "MESG".into(), target_form_key: Some(key), quest_script: None,
            });
        }
        for (editor_id, key) in flags {
            references.insert(editor_id.to_ascii_lowercase(), fragments::Reference {
                editor_id, signature: "GLOB".into(), target_form_key: Some(key), quest_script: None,
            });
        }
        (source, references)
    }

    fn oblivion_references(&self, corpus: &OblivionCorpus, source: &str, scro: &[String]) -> std::collections::BTreeMap<String, fragments::Reference> {
        let mut references = std::collections::BTreeMap::new();
        for key in scro {
            let Ok(form) = parse_legacy_form_key_text(key, &self.interner) else { continue };
            let Some((editor_id, signature)) = corpus.forms.get(&form) else { continue };
            let quest_script = (signature == "QUST").then(|| corpus.quest_scripts.get(&form.local)).flatten()
                .map(|script| (script.class.clone(), script.variables.clone()));
            references.insert(editor_id.to_ascii_lowercase(), fragments::Reference {
                editor_id: editor_id.clone(), signature: signature.clone(), target_form_key: self.oblivion_target_text(form), quest_script,
            });
        }
        if let Some(renamed) = fragments::renamed_reference(source, &references) {
            references.insert(renamed.editor_id.to_ascii_lowercase(), renamed);
        }
        // Reached only through the SetPlayerInSEWorld template, never named by a source script.
        for (editor_id, key) in &corpus.global_keys {
            references.insert(editor_id.to_ascii_lowercase(), fragments::Reference {
                editor_id: editor_id.to_string(), signature: "GLOB".into(), target_form_key: Some(key.clone()), quest_script: None,
            });
        }
        references
    }

    /// Indexes the corpus and gives every scripted quest a converted script, or a state-only stub when translation failed.
    fn oblivion_corpus(&mut self, ctx: &mut FnvLegacyScriptingContext, quests: &[(Value, String)], scripts: &[(Value, String)],
        identities: &[LegacyRecordIdentity], coverage: &mut Coverage) -> Result<OblivionCorpus, FnvScriptingError> {
        let index = crate::source_read::collect_eid_index(self.source_handle_id, &self.schema_source, &self.interner)
            .map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
        let races: Vec<FormKey> = index.iter().filter(|(_, _, sig)| sig.as_str() == "RACE").map(|(_, key, _)| *key).collect();
        let race_voices = self.oblivion_race_voices(&races).map_err(FnvScriptingError::Setup)?;
        let forms = index.into_iter().filter_map(|(eid, key, sig)| Some((key, (self.interner.resolve(eid)?.to_string(), sig.as_str().to_string())))).collect();
        let (mut globals, mut global_keys) = (HashMap::new(), HashMap::new());
        for editor_id in conditions::SYNTHESIZED_GLOBALS {
            let (raw, key) = self.synthesize_global(editor_id).map_err(FnvScriptingError::Setup)?;
            globals.insert(editor_id, raw);
            global_keys.insert(editor_id, key);
        }
        let actor_values = self.oblivion_actor_values().map_err(FnvScriptingError::Setup)?;
        let mut corpus = OblivionCorpus { forms, quest_scripts: HashMap::new(), variables: Default::default(), object_scripts: HashMap::new(),
            globals, global_keys, actor_values, race_voices };
        for (quest, quest_key) in quests {
            let Some(script_key) = quest["fields"].as_array().into_iter().flatten().find_map(|field| field.get("SCRI").and_then(Value::as_str)) else { continue };
            let Some((script, _)) = scripts.iter().find(|(_, key)| key.eq_ignore_ascii_case(script_key)) else { continue };
            let Some(quest_local) = local_of(quest_key) else { continue };
            let mut variables = script_variables(script);
            let translated = ctx.translated_scripts.iter().find(|translated| translated.source_form_key.eq_ignore_ascii_case(script_key));
            if translated.is_some_and(|translated| translated.papyrus_type != conv_fnv_scripting::PapyrusType::Quest) {
                ctx.warnings.push(format!("oblivion_quest_script_not_quest: {script_key} on {quest_key} translated as a non-Quest script; its variables stay unbound"));
                continue;
            }
            if let Some(translated) = translated { retain_auto_properties(&mut variables, translated); }
            corpus.variables.insert(quest_local, variables.iter().map(|(index, name, _)| (*index, name.clone())).collect());
            let class = match translated {
                Some(translated) => translated.script_class_name.clone(),
                None => {
                    let identity = identities.iter().find(|identity| identity.source_form_key_text.eq_ignore_ascii_case(script_key))
                        .ok_or_else(|| FnvScriptingError::Setup(format!("quest script {script_key} has no deferred identity")))?;
                    let class = conv_fnv_scripting::naming::standalone_script_name(&ctx.mod_prefix, identity.target_form_key.local);
                    let mut psc = format!("ScriptName {class} extends Quest Conditional\n\n");
                    for (_, name, ty) in &variables { psc.push_str(&format!("{ty} Property {name} Auto Conditional\n")); }
                    ctx.warnings.push(format!("oblivion_quest_script_state_only: {} keeps the variables of {script_key}; its behaviour did not translate",
                        quest["eid"].as_str().unwrap_or(quest_key)));
                    coverage.state_only_scripts += 1;
                    ctx.translated_scripts.push(conv_fnv_scripting::TranslatedScript {
                        source_editor_id: script["eid"].as_str().unwrap_or_default().to_string(), source_form_key: script_key.to_string(),
                        script_class_name: class.clone(), papyrus_type: conv_fnv_scripting::PapyrusType::Quest, psc_text: psc,
                        properties: Vec::new(), package_data_aliases: Vec::new(), dedicated_topics: Vec::new(), deferred_creature_quest: None,
                        compile_status: conv_fnv_scripting::script_synthesizer::ScriptCompileStatus::SourceGeneratedPendingCompile,
                        terminal_status: conv_fnv_scripting::script_synthesizer::ScriptTerminalStatus::SourceGeneratedPendingCompile,
                    });
                    class
                }
            };
            corpus.quest_scripts.insert(quest_local, QuestScript { class, variables: variables.into_iter().map(|(_, name, ty)| (name, ty)).collect() });
        }
        corpus.object_scripts = script_properties(scripts, &ctx.translated_scripts, false);
        Ok(corpus)
    }

    /// Each race's local id with the voice types its converted NPCs speak with (FormIDs as written).
    fn oblivion_race_voices(&mut self, races: &[FormKey]) -> Result<HashMap<u32, Vec<u32>>, String> {
        use conv_legacy_model::record::FieldValue;
        let plugin = self.interner.intern(&self.config.output_plugin_name);
        let mut voices = HashMap::new();
        for race in races {
            let record = crate::source_read::read_record_relayout_by_form_key(self.source_handle_id, race, &self.schema_source, &self.interner, None).map_err(|error| error.to_string())?;
            let Some(name) = record.fields.iter().find_map(|field| match &field.value {
                FieldValue::String(name) if field.sig.as_str() == "FULL" => self.interner.resolve(*name),
                _ => None,
            }) else { continue };
            let mut of_race = Vec::new();
            for female in [false, true] {
                let editor_id = conv_rules_legacy::translate::oblivion::voices::voice_type_editor_id(name, female);
                let Some(local) = esp_authoring_core::plugin_runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(self.target_handle_id, "VTYP", &editor_id)? else { continue };
                of_race.push(crate::target_write::encode_form_key_for_handle(self.target_handle_id, FormKey { local, plugin }, &self.interner).map_err(|error| error.to_string())?);
            }
            if !of_race.is_empty() { voices.insert(race.local & 0x00FF_FFFF, of_race); }
        }
        Ok(voices)
    }

    pub(super) fn oblivion_actor_values(&mut self) -> Result<HashMap<u32, u32>, String> {
        use conv_rules_legacy::translate::oblivion::progression::{ACTOR_VALUES, EDITOR_ID_PREFIX};
        let plugin = self.interner.intern(&self.config.output_plugin_name);
        let mut values = HashMap::new();
        for (index, name, _) in ACTOR_VALUES {
            let editor_id = format!("{EDITOR_ID_PREFIX}{name}");
            let Some(local) = esp_authoring_core::plugin_runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(self.target_handle_id, "AVIF", &editor_id)? else { continue };
            let raw = crate::target_write::encode_form_key_for_handle(self.target_handle_id, FormKey { local, plugin }, &self.interner).map_err(|error| error.to_string())?;
            values.insert(*index, raw);
        }
        Ok(values)
    }

    /// Oblivion's scripts are classes named by their new id, as the add-ons' source ids overlap; `Owner.variable` must name
    /// the same class, and see [`source_rewrites::NUMBER_REF`] as the number it is.
    pub(super) fn name_tes4_owner_classes(&self, mod_prefix: &str, payload: &mut Value) {
        use conv_fnv_scripting::script_synthesizer::{QUEST_SCRIPT_CLASS_KEY, QUEST_SCRIPT_FORM_KEY, QUEST_SCRIPT_MEMBER_TYPES_KEY};
        let Some(state) = self.mapper_state.as_ref() else { return };
        for metadata in payload.get_mut("__source_form_symbols").and_then(Value::as_object_mut).into_iter().flat_map(|symbols| symbols.values_mut()) {
            let script = metadata.get(QUEST_SCRIPT_FORM_KEY).and_then(Value::as_str).and_then(|text| parse_legacy_form_key_text(text, &self.interner).ok());
            if let Some(target) = script.and_then(|script| state.source_to_target.get(&script)) {
                metadata[QUEST_SCRIPT_CLASS_KEY] = conv_fnv_scripting::naming::standalone_script_name(mod_prefix, target.local).into();
            }
            if let Some(ty) = metadata.get_mut(QUEST_SCRIPT_MEMBER_TYPES_KEY).and_then(|types| types.get_mut(source_rewrites::NUMBER_REF)) {
                *ty = "Int".into();
            }
        }
    }

    /// A short GLOB, 0 at start, standing in for TES4 engine state FO4 lacks, written once per EditorID; returns its FormID as written and FormKey text.
    pub(super) fn synthesize_global(&mut self, editor_id: &str) -> Result<(u32, String), String> {
        use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
        use conv_legacy_model::ids::SubrecordSig;
        if let Some(text) = self.oblivion_known_topics.get(&editor_id.to_ascii_lowercase()).cloned() {
            let key = parse_legacy_form_key_text(&text, &self.interner).map_err(|error| error.to_string())?;
            let raw = crate::target_write::encode_form_key_for_handle(self.target_handle_id, key, &self.interner).map_err(|error| error.to_string())?;
            return Ok((raw, text));
        }
        let key = self.allocate_keyed(&script_global_key(editor_id))?;
        let mut record = Record::new(SigCode(*b"GLOB"), key);
        let eid = self.interner.intern(editor_id);
        record.eid = Some(eid);
        record.fields.push(FieldEntry { sig: SubrecordSig(*b"EDID"), value: FieldValue::String(eid) });
        record.fields.push(FieldEntry { sig: SubrecordSig(*b"FNAM"), value: FieldValue::Bytes([b's'].into_iter().collect()) });
        record.fields.push(FieldEntry { sig: SubrecordSig(*b"FLTV"), value: FieldValue::Float(0.0) });
        crate::target_write::add_record_native(self.target_handle_id, record, &self.schema_target, &self.interner).map_err(|error| error.to_string())?;
        let raw = crate::target_write::encode_form_key_for_handle(self.target_handle_id, key, &self.interner).map_err(|error| error.to_string())?;
        let text = form_key_to_legacy_str(key, &self.interner).ok_or("synthesized global has no FormKey text")?;
        self.oblivion_known_topics.insert(editor_id.to_ascii_lowercase(), text.clone());
        Ok((raw, text))
    }

    /// [`known_topic_source`] with each flag's GLOB written on first use; returns the text and the (EditorID, FormKey text) of the flags it sets.
    fn oblivion_known_topics(&mut self, source: &str, extra: &[String], statement: impl Fn(&str) -> String) -> Option<(String, Vec<(String, String)>)> {
        let (text, topics) = known_topic_source(source, extra, statement)?;
        let mut flags = Vec::new();
        for topic in topics {
            let editor_id = known_topic_global(&self.known_topic_tag(), &topic);
            let key = match self.oblivion_known_topics.get(&editor_id.to_ascii_lowercase()) {
                Some(key) => key.clone(),
                None => {
                    let (_, key) = self.synthesize_global(&editor_id).ok()?;
                    self.oblivion_known_topics.insert(editor_id.to_ascii_lowercase(), key.clone());
                    key
                }
            };
            flags.push((editor_id, key));
        }
        Some((text, flags))
    }

    pub(super) fn bind_known_topics(&mut self, payload: &mut Value, source: &str, extra: &[String]) -> Option<String> {
        let tag = self.known_topic_tag();
        let (text, flags) = self.oblivion_known_topics(source, extra, |topic| format!("set {} to 1", known_topic_global(&tag, topic)))?;
        for (editor_id, target) in flags {
            bind_generated(payload, &self.interner, &script_global_key(&editor_id), &editor_id, "GLOB", &target);
        }
        Some(text)
    }

    /// A TES4 SCPT as the SCPT synthesizer takes it ([`with_schr_type`]), with `AddTopic`s setting known-topic flags and
    /// button message boxes written as MESG records ([`message_boxes`]), each bound as a text-named form (generated records are in no `SCRO`).
    pub(crate) fn oblivion_scpt_payload(&mut self, record: &Value) -> Value {
        let mut record = with_schr_type(record);
        let eid: String = record["eid"].as_str().unwrap_or("Script").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        let script = record["form_id"].as_str().and_then(|text| parse_legacy_form_key_text(text, &self.interner).ok()).map(|key| self.source_form(key));
        let Some(at) = record["fields"].as_array().and_then(|fields| fields.iter().position(|field| field_name(field) == Some("SCTX"))) else { return record };
        let mut source = text(&record["fields"][at]).unwrap_or_default().to_string();
        self.oblivion_runtime_packages.extend(runtime::runtime_package_names(&source));
        if let Some(rewritten) = self.bind_known_topics(&mut record, &source, &[]) {
            source = rewritten;
        }
        if let Some((rewritten, names)) = self.oblivion_name_messages(&source) {
            source = rewritten;
            for (editor_id, key, target) in names { bind_generated(&mut record, &self.interner, &key, &editor_id, "MESG", &target); }
        }
        let name = |index: usize| format!("B21_OB_Msg_{eid}_{index}");
        if let (Some(script), Some((rewritten, boxes))) = (&script, message_boxes::rewrite(&source, true, name)) {
            let messages: Option<Vec<_>> = boxes.iter().enumerate().map(|(index, message)| {
                let key = ConverterKey::new("MESG.ob_msg", format_args!("{script}|{index}"));
                let target = self.synthesize_message(&key, &name(index), message).ok()?;
                Some((key, target))
            }).collect();
            if let Some(messages) = messages {
                source = rewritten;
                for (index, (key, target)) in messages.iter().enumerate() {
                    bind_generated(&mut record, &self.interner, key, &name(index), "MESG", target);
                }
            }
        }
        let words: std::collections::HashSet<String> = source.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').map(str::to_ascii_lowercase).collect();
        if fragments::GLOBAL_FUNCTIONS.iter().any(|(name, ..)| words.contains(&name.to_ascii_lowercase())) {
            let targets: Option<Vec<(&str, String)>> = conditions::SYNTHESIZED_GLOBALS.iter()
                .map(|editor_id| Some((*editor_id, self.synthesize_global(editor_id).ok()?.1))).collect();
            if let Some(targets) = targets {
                for (editor_id, target) in &targets {
                    bind_generated(&mut record, &self.interner, &script_global_key(editor_id), editor_id, "GLOB", target);
                }
                record[TEMPLATE_FORMS_KEY] = json!(targets.iter().map(|(editor_id, _)| editor_id).collect::<Vec<_>>());
                let overlay = format!("{}
{}", record["__function_map_overlay"].as_str().unwrap_or_default(), fragments::global_function_entries(|editor_id| editor_id.to_string()));
                record["__function_map_overlay"] = overlay.into();
            }
        }
        record["fields"][at] = json!({ "SCTX": menu_mode_blocks(&source) });
        record
    }

    /// [`source_rewrites::name_messages`] with each name's MESG written: the source, and (EditorID, key, FormKey text) per name.
    fn oblivion_name_messages(&mut self, source: &str) -> Option<(String, Vec<(String, ConverterKey, String)>)> {
        let (source, names) = source_rewrites::name_messages(source)?;
        let names = names.into_iter().map(|(editor_id, text)| {
            let key = ConverterKey::new("MESG.ob_name", &editor_id);
            let target = self.synthesize_message(&key, &editor_id, &message_boxes::MessageBox { text, buttons: Vec::new() }).ok()?;
            Some((editor_id, key, target))
        }).collect::<Option<_>>()?;
        Some((source, names))
    }

    /// A FO4 message box (MESG `DNAM` flag 1) with one `ITXT` per button, written once per key; without buttons its text
    /// is also its title, which `SetCellFullName` and `SetActorFullName` read. Returns its FormKey text.
    fn synthesize_message(&mut self, key: &ConverterKey, editor_id: &str, message: &message_boxes::MessageBox) -> Result<String, String> {
        use conv_legacy_model::ids::SubrecordSig;
        use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
        let written = self.mapper_state.as_ref().is_some_and(|state| state.converter_ids.get(key).is_some());
        let target = self.allocate_keyed(key)?;
        if !written {
            let mut record = Record::new(SigCode(*b"MESG"), target);
            let eid = self.interner.intern(editor_id);
            record.eid = Some(eid);
            let mut push = |sig: &[u8; 4], value| record.fields.push(FieldEntry { sig: SubrecordSig(*sig), value });
            push(b"EDID", FieldValue::String(eid));
            push(b"DESC", FieldValue::String(self.interner.intern(&message.text)));
            if message.buttons.is_empty() { push(b"FULL", FieldValue::String(self.interner.intern(&message.text))); }
            push(b"INAM", FieldValue::Bytes([0u8; 4].into_iter().collect()));
            push(b"DNAM", FieldValue::Uint(1));
            for button in &message.buttons {
                push(b"ITXT", FieldValue::String(self.interner.intern(button)));
            }
            crate::target_write::add_record_native(self.target_handle_id, record, &self.schema_target, &self.interner).map_err(|error| error.to_string())?;
        }
        form_key_to_legacy_str(target, &self.interner).ok_or_else(|| "generated message has no FormKey text".into())
    }

    fn oblivion_object_variables(&self, corpus: &OblivionCorpus, rows: &[Vec<u8>]) -> conditions::ObjectVariables {
        self.object_variables(&corpus.object_scripts, rows.iter().filter_map(|row| conditions::script_variable_reference(row)))
    }

    /// The scripts behind each `GetScriptVariable` reference (a source raw FormID): reference → base object → its
    /// translated SCPT. A reference whose script did not translate is left out, so its condition fails closed.
    pub(super) fn object_variables(&self, object_scripts: &ScriptProperties, references: impl Iterator<Item = u32>) -> conditions::ObjectVariables {
        use conv_legacy_model::record::FieldValue;
        let read = |key: &FormKey| crate::source_read::read_record_relayout_by_form_key(self.source_handle_id, key, &self.schema_source, &self.interner, None).ok();
        let form_key_field = |record: &conv_legacy_model::record::Record, sig: &str| record.fields.iter().find(|field| field.sig.as_str() == sig)
            .and_then(|field| match field.value { FieldValue::FormKey(key) => Some(key), _ => None });
        let mut out = conditions::ObjectVariables::new();
        let Some(options) = self.mapper_state.as_ref().map(|state| &state.options) else { return out };
        for raw in references {
            if out.contains_key(&raw) { continue; }
            let resolved = (|| {
                let reference = options.source_form_key_for_raw_formid(raw, &self.interner)?;
                let base = form_key_field(&read(&reference)?, "NAME")?;
                let script = form_key_field(&read(&base)?, "SCRI")?;
                object_scripts.get(&form_key_to_legacy_str(script, &self.interner)?.to_ascii_uppercase()).cloned()
            })();
            if let Some(resolved) = resolved { out.insert(raw, resolved); }
        }
        out
    }

    fn lower_oblivion_condition_runs(&mut self, fields: &mut Vec<Value>, corpus: &OblivionCorpus) -> Result<(), String> {
        let rows: Vec<Vec<u8>> = fields.iter().filter(|field| matches!(field_name(field), Some("CTDA" | "CTDT"))).filter_map(raw).collect();
        let objects = self.oblivion_object_variables(corpus, &rows);
        let variables = conditions::Variables { quests: &corpus.variables, objects: &objects, globals: &corpus.globals, actor_values: &corpus.actor_values, race_voices: &corpus.race_voices };
        let variables = &variables;
        let state = self.mapper_state.as_mut().ok_or("condition lowering requires mapper state")?;
        let mut mapper = FormKeyMapper::from_state(state, &self.interner);
        let mut out = Vec::with_capacity(fields.len());
        let mut pending: Vec<Vec<u8>> = Vec::new();
        for field in fields.drain(..) {
            if matches!(field_name(&field), Some("CTDA" | "CTDT")) {
                pending.push(raw(&field).ok_or("condition row is not raw bytes")?);
                continue;
            }
            if !pending.is_empty() { out.extend(conditions::lower(&std::mem::take(&mut pending), variables, &mut mapper)?); }
            out.push(field);
        }
        if !pending.is_empty() { out.extend(conditions::lower(&pending, variables, &mut mapper)?); }
        *fields = out;
        Ok(())
    }

    /// TES4 QUST into the FNV quest IR's input shape with FO4 conditions (no `ICON`, targets under objective 0); returns the record and its target references.
    fn normalize_oblivion_quest(&mut self, source: &Value, corpus: &OblivionCorpus) -> Result<(Value, Vec<FormKey>), String> {
        let mut record = source.clone();
        let name = record["fields"].as_array().into_iter().flatten().find_map(|field| field.get("FULL").cloned());
        let mut fields = std::mem::take(record["fields"].as_array_mut().ok_or("QUST has no fields")?);
        fields.retain(|field| field_name(field) != Some("ICON"));
        let mut targets = Vec::new();
        let mut normalized = Vec::with_capacity(fields.len() + 3);
        for mut field in fields {
            match field_name(&field) {
                Some("DATA") => {
                    let [flags, priority] = raw(&field).ok_or("QUST DATA is not raw bytes")?[..] else { return Err("QUST DATA requires two bytes".into()) };
                    field = json!({"DATA": {"Flags": flags, "Priority": priority, "QuestDelay": 0.0}});
                }
                Some(sig @ ("INDX" | "QSDT")) if raw(&field).is_some() => {
                    let sig = sig.to_string();
                    let bytes = raw(&field).unwrap();
                    let value = match bytes.len() { 1 => i64::from(bytes[0]), 2 => i64::from(i16::from_le_bytes([bytes[0], bytes[1]])), n => return Err(format!("{sig} has {n} bytes")) };
                    field = Value::Object(serde_json::Map::from_iter([(sig, Value::from(value))]));
                }
                Some("QSTA") => {
                    let bytes = raw(&field).ok_or("QSTA is not raw bytes")?;
                    if bytes.len() != 8 { return Err(format!("QSTA has {} bytes, expected 8", bytes.len())); }
                    if targets.is_empty() {
                        normalized.push(json!({"QOBJ": 0}));
                        normalized.push(json!({"FNAM": 0}));
                        if let Some(name) = &name { normalized.push(json!({"NNAM": name})); }
                    }
                    let raw = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                    let options = &self.mapper_state.as_ref().ok_or("quest targets require mapper state")?.options;
                    targets.push(options.source_form_key_for_raw_formid(raw, &self.interner).ok_or_else(|| format!("quest target {raw:08X} has no source plugin"))?);
                }
                _ => {}
            }
            normalized.push(field);
        }
        self.lower_oblivion_condition_runs(&mut normalized, corpus)?;
        record["fields"] = Value::Array(normalized);
        Ok((record, targets))
    }

    fn oblivion_stage_fragments(&mut self, record: &Value, corpus: &OblivionCorpus, mod_prefix: &str, coverage: &mut Coverage, warnings: &mut Vec<String>)
        -> Result<(Vec<(i32, u16, Vec<String>)>, Vec<fragments::Property>), String> {
        let eid = record["eid"].as_str().unwrap_or_default();
        let fields = record["fields"].as_array().map(Vec::as_slice).unwrap_or_default();
        let mut out = Vec::new();
        let mut properties = Vec::new();
        let (mut stage, mut item) = (None, -1i32);
        let mut index = 0;
        while index < fields.len() {
            let field = &fields[index];
            match field_name(field) {
                Some("INDX") => { stage = field["INDX"].as_i64(); item = -1; }
                Some("QSDT") => item += 1,
                Some("SCTX") if stage.is_some() && item >= 0 => {
                    let source = papyrus_safe_source(text(field).unwrap_or_default());
                    let scro: Vec<String> = fields[index + 1..].iter().take_while(|next| field_name(next) == Some("SCRO"))
                        .filter_map(|next| text(next).map(str::to_string)).collect();
                    let code = source.lines().map(|line| line.split(';').next().unwrap_or("").trim()).any(|line| !line.is_empty());
                    if code {
                        coverage.fragments += 1;
                        let stage_index = stage.unwrap() as i32;
                        let (source, references) = self.oblivion_fragment_source(corpus, source, &[], &scro);
                        match fragments::translate(&source, "Quest", &references, mod_prefix)
                            .and_then(|fragment| fragments::merge_properties(&mut properties, &fragment.properties).map(|()| fragment)) {
                            Ok(fragment) => out.push((stage_index, item as u16, fragment.body)),
                            Err(reason) => {
                                coverage.fragments_failed += 1;
                                warnings.push(format!("oblivion_stage_script_untranslated: {eid} stage {stage_index} entry {item}: {reason}"));
                            }
                        }
                    }
                }
                _ => {}
            }
            index += 1;
        }
        Ok((out, properties))
    }

    /// Oblivion QUST to FO4 QUST plus its stage-fragment script (`QF_<prefix>_<id>`); stage scripts that do not translate are reported and left out.
    pub(super) fn translate_oblivion_quests(&mut self, ctx: &mut FnvLegacyScriptingContext, quests: &[(Value, String)],
        scripts: &[(Value, String)], identities: &[LegacyRecordIdentity]) -> Result<OblivionCorpus, FnvScriptingError> {
        let mut coverage = Coverage::default();
        let corpus = self.oblivion_corpus(ctx, quests, scripts, identities, &mut coverage)?;
        self.legacy.fnv_pending_quest_fragments.clear();
        for (source, source_key) in quests {
            let eid = source["eid"].as_str().unwrap_or(source_key).to_string();
            let identity = identities.iter().find(|i| i.source_form_key_text == *source_key)
                .ok_or_else(|| FnvScriptingError::Setup(format!("Missing quest identity {source_key}")))?;
            let mut warnings = Vec::new();
            let lowered = self.normalize_oblivion_quest(source, &corpus).and_then(|(record, targets)| {
                let (mut stage_fragments, properties) = self.oblivion_stage_fragments(&record, &corpus, &ctx.mod_prefix, &mut coverage, &mut warnings)?;
                let mut aliases = PlacedActorAliasResolver::default();
                for &source_placed in &targets {
                    let target_text = self.oblivion_target_text(source_placed).ok_or_else(|| format!("quest target {:06X} has no converted reference", source_placed.local))?;
                    let target_placed = parse_legacy_form_key_text(&target_text, &self.interner).map_err(|e| e.to_string())?;
                    aliases.register(conv_fnv_scripting::acre::PlacedActorAliasTarget { source_placed, target_placed, source_base: source_placed, target_base: target_placed })
                        .map_err(|e| e.to_string())?;
                }
                if !targets.is_empty() {
                    // TES4 shows a quest's targets while it runs; FO4 shows a target only on a displayed objective.
                    let first_logged = first_logged_stage(&record).ok_or("quest targets with no logged stage")?;
                    match stage_fragments.iter_mut().find(|(stage, item, _)| (*stage, *item) == first_logged) {
                        Some((_, _, body)) => body.insert(0, "SetObjectiveDisplayed(0)".into()),
                        None => stage_fragments.push((first_logged.0, first_logged.1, vec!["SetObjectiveDisplayed(0)".into()])),
                    }
                }
                let state = self.mapper_state.as_mut().ok_or("quest lowering requires mapper state")?;
                let options = state.options.clone();
                let mut mapper = FormKeyMapper::from_state(state, &self.interner);
                let interner = &self.interner;
                let raw_formids = move |raw: u32| options.source_form_key_for_raw_formid(raw, interner);
                let lowered = lower_qust_record(&record, &ctx.mod_prefix, source_key, &identity.target_form_key_text,
                    LegacyConditionFamily::Fnv, &mut mapper, &raw_formids, &aliases).map_err(|e| e.to_string())?;
                if lowered.losses.terminal_count() != 0 {
                    return Err(format!("unsupported QUST fields: {:?}", lowered.losses.entries.iter().filter(|loss| loss.disposition == conv_fnv_scripting::quest_ir::QuestLossDisposition::Terminal).collect::<Vec<_>>()));
                }
                Ok((lowered, stage_fragments, properties))
            });
            let (lowered, mut stage_fragments, properties) = match lowered {
                Ok(lowered) => lowered,
                Err(reason) => {
                    ctx.skipped_records.push(("QUST".into(), eid, reason));
                    continue;
                }
            };
            stage_fragments.sort_by_key(|(stage, item, _)| (*stage, *item));
            let class = conv_fnv_scripting::naming::quest_fragment_name(&ctx.mod_prefix, identity.target_form_key.local);
            let mut psc = format!("ScriptName {class} extends Quest Hidden Const\n\n");
            for property in &properties { psc.push_str(&format!("{} Property {} Auto Const\n", property.papyrus_type, property.name)); }
            let stage_fragments: Vec<_> = stage_fragments.into_iter().map(|(stage, item, body)| conv_fnv_scripting::quest::StageFragment {
                stage_index: stage, stage_item_index: item, psc_function_name: format!("Fragment_Stage_{stage:04}_Item_{item:02}"), body: body.join("\n"),
            }).collect();
            for fragment in &stage_fragments {
                psc.push_str(&format!("\nFunction {}()\n", fragment.psc_function_name));
                for line in fragment.body.lines() { psc.push_str(&format!("    {line}\n")); }
                psc.push_str("EndFunction\n");
            }
            if !stage_fragments.is_empty() {
                self.legacy.fnv_pending_quest_fragments.push(PendingQuestFragmentBinding {
                    target_form_key: identity.target_form_key_text.clone(),
                    script_class_name: class.clone(),
                    fragments: stage_fragments.iter().map(|f| QuestStageFragment {
                        stage_index: f.stage_index, stage_item_index: f.stage_item_index, psc_function_name: f.psc_function_name.clone(),
                    }).collect(),
                    fragment_properties: properties.iter().map(script_property).collect(),
                    aliases: vec![],
                });
            }
            ctx.translated_record_payloads.push(conv_fnv_scripting::TranslatedRecordPayload {
                source_form_key: source_key.clone(), signature: "QUST".into(), translated_record: lowered.authoring_record_payload.clone(), warnings: warnings.clone(),
            });
            ctx.translated_quests.push(conv_fnv_scripting::TranslatedQuest {
                source_editor_id: eid, source_form_key: source_key.clone(), fragment_class_name: class,
                fragment_psc_text: if stage_fragments.is_empty() { String::new() } else { psc },
                aliases: Vec::new(), stage_fragments,
                fragment_properties: properties.iter().map(|p| conv_fnv_scripting::quest::QuestFragmentProperty {
                    name: p.name.clone(), papyrus_type: p.papyrus_type.clone(), source_form_key: p.target_form_key.clone().unwrap_or_default(),
                }).collect(),
                fragment_adaptations: Vec::new(), unresolved_reference_names: Vec::new(),
                authoring_record_payload: Some(lowered.authoring_record_payload), warnings,
            });
        }
        ctx.warnings.push(format!("oblivion_quests: {} stage scripts, {} untranslated; {} quest scripts state-only",
            coverage.fragments, coverage.fragments_failed, coverage.state_only_scripts));
        Ok(corpus)
    }

    /// TES4 DIAL/INFO into the FNV dialogue input shape. DIAL gains its flags byte and lists the owner [`dial_owner`]
    /// chose last; a topic no quest owns is skipped with its INFOs. INFO widens `DATA`/`TRDT` to the FNV layouts, lowers
    /// conditions (gated on the INFO's own quest running under another quest's topic) and translates the result script here.
    pub(super) fn prepare_oblivion_dialogue(&mut self, ctx: &mut FnvLegacyScriptingContext, corpus: &OblivionCorpus,
        infos: &[(Value, String)], dials: &[(Value, String)], identities: &[LegacyRecordIdentity]) -> Result<OblivionDialogue, FnvScriptingError> {
        let owner_of = |source: &str| identities.iter().find(|identity| identity.source_form_key_text == source).and_then(|identity| match identity.topology {
            LegacyRecordTopology::QuestChild { source_parent, .. } | LegacyRecordTopology::TopicChild { source_parent, .. } => Some(source_parent),
            LegacyRecordTopology::TopLevel => None,
        });
        let mut dialogue = OblivionDialogue::default();
        for (dial, key) in dials {
            let Some(owner) = owner_of(key) else {
                ctx.skipped_records.push(("DIAL".into(), key.clone(), "topic is listed by no quest".into()));
                continue;
            };
            let owner_text = form_key_to_legacy_str(owner, &self.interner).unwrap_or_default();
            let mut dial = dial.clone();
            let fields = dial["fields"].as_array_mut().ok_or_else(|| FnvScriptingError::Setup(format!("DIAL {key} has no fields")))?;
            fields.retain(|field| text(field).is_none_or(|quest| field_name(field) != Some("QSTI") || !quest.eq_ignore_ascii_case(&owner_text)));
            let data = fields.iter().position(|field| field_name(field) == Some("DATA")).unwrap_or(fields.len());
            fields.insert(data, json!({"QSTI": owner_text}));
            for field in fields.iter_mut().filter(|field| field_name(field) == Some("DATA")) {
                let kind = field["DATA"].as_u64().and_then(|v| u8::try_from(v).ok()).or_else(|| raw(field).and_then(|b| b.first().copied()));
                let Some(kind) = kind else { return Err(FnvScriptingError::Setup(format!("DIAL {key} DATA is not a topic type"))) };
                *field = json!({"DATA": {"encoding": "raw-bytes-hex", "hex": hex::encode_upper([kind, 0])}});
            }
            dialogue.dials.push((dial, key.clone()));
        }
        let mut coverage = Coverage::default();
        for (info, key) in infos {
            match self.normalize_oblivion_info(ctx, corpus, info, key, owner_of(key), &owner_of, &mut coverage) {
                Ok((info, fragment)) => {
                    dialogue.infos.push((info, key.clone()));
                    if let Some(fragment) = fragment { dialogue.fragments.insert(key.clone(), fragment); }
                }
                Err(reason) => ctx.skipped_records.push(("INFO".into(), key.clone(), reason)),
            }
        }
        ctx.warnings.push(format!("oblivion_dialogue: {} result scripts, {} untranslated", coverage.fragments, coverage.fragments_failed));
        Ok(dialogue)
    }

    #[allow(clippy::too_many_arguments)]
    fn normalize_oblivion_info(&mut self, ctx: &mut FnvLegacyScriptingContext, corpus: &OblivionCorpus, info: &Value, key: &str, topic: Option<FormKey>,
        owner_of: &dyn Fn(&str) -> Option<FormKey>, coverage: &mut Coverage) -> Result<(Value, Option<(String, Vec<fragments::Property>)>), String> {
        let topic = topic.ok_or("INFO has no parent topic")?;
        let topic_text = form_key_to_legacy_str(topic, &self.interner).ok_or("INFO topic identity is unavailable")?;
        let owner = owner_of(&topic_text);
        let mut info = info.clone();
        let fields = std::mem::take(info["fields"].as_array_mut().ok_or("INFO has no fields")?);
        let mut rows = Vec::new();
        if let Some(quest) = fields.iter().find_map(|field| (field_name(field) == Some("QSTI")).then(|| text(field)).flatten()) {
            let quest_key = parse_legacy_form_key_text(quest, &self.interner).map_err(|e| e.to_string())?;
            if Some(quest_key) != owner {
                let raw = self.oblivion_raw_formid(quest).ok_or_else(|| format!("INFO quest {quest} has no source FormID"))?;
                rows.push([vec![0, 0, 0, 0], 1f32.to_le_bytes().to_vec(), 56u32.to_le_bytes().to_vec(), raw.to_le_bytes().to_vec(), vec![0; 8]].concat());
            }
        }
        let mut script = None;
        let mut add_topics = Vec::new();
        let mut out = Vec::with_capacity(fields.len() + 2);
        let mut conditions_at = None;
        let mut index = 0;
        while index < fields.len() {
            let field = &fields[index];
            match field_name(field) {
                Some("DATA") => {
                    let mut bytes = raw(field).ok_or("INFO DATA is not raw bytes")?;
                    if !(2..=4).contains(&bytes.len()) { return Err(format!("INFO DATA has {} bytes", bytes.len())); }
                    bytes.resize(4, 0);
                    out.push(json!({"DATA": {"encoding": "raw-bytes-hex", "hex": hex::encode_upper(bytes)}}));
                }
                Some("TRDT") => {
                    let mut bytes = raw(field).ok_or("INFO TRDT is not raw bytes")?;
                    if bytes.len() != 16 { return Err(format!("INFO TRDT has {} bytes, expected 16", bytes.len())); }
                    bytes[13..16].fill(0);
                    bytes.resize(24, 0);
                    out.push(json!({"TRDT": {"encoding": "raw-bytes-hex", "hex": hex::encode_upper(bytes)}}));
                }
                Some("CTDA" | "CTDT") => {
                    conditions_at.get_or_insert(out.len());
                    rows.push(raw(field).ok_or("INFO condition is not raw bytes")?);
                }
                Some("SCTX") => {
                    let scro: Vec<String> = fields[index + 1..].iter().take_while(|next| field_name(next) == Some("SCRO"))
                        .filter_map(|next| text(next).map(str::to_string)).collect();
                    script = Some((papyrus_safe_source(text(field).unwrap_or_default()), scro));
                }
                Some("NAME") => {
                    let topic = text(field).and_then(|key| parse_legacy_form_key_text(key, &self.interner).ok()).and_then(|key| corpus.forms.get(&key));
                    if let Some((editor_id, _)) = topic { add_topics.push(editor_id.clone()); }
                }
                Some("SCHR" | "SCDA" | "SCRO" | "SCHD") => {}
                _ => out.push(field.clone()),
            }
            index += 1;
        }
        let objects = self.oblivion_object_variables(corpus, &rows);
        let state = self.mapper_state.as_mut().ok_or("condition lowering requires mapper state")?;
        let mut mapper = FormKeyMapper::from_state(state, &self.interner);
        let lowered = conditions::lower(&rows, &conditions::Variables { quests: &corpus.variables, objects: &objects, globals: &corpus.globals, actor_values: &corpus.actor_values, race_voices: &corpus.race_voices }, &mut mapper)?;
        let at = conditions_at.unwrap_or_else(|| out.iter().rposition(|field| matches!(field_name(field), Some("NAM1" | "NAM2"))).map_or(out.len(), |at| at + 1));
        out.splice(at..at, lowered);
        info["fields"] = Value::Array(out);
        let (source, scro) = script.unwrap_or_default();
        let (source, references) = self.oblivion_fragment_source(corpus, source, &add_topics, &scro);
        let fragment = match source {
            source if source.lines().map(|line| line.split(';').next().unwrap_or("").trim()).any(|line| !line.is_empty()) => {
                coverage.fragments += 1;
                match fragments::translate(&source, "TopicInfo", &references, &ctx.mod_prefix) {
                    Ok(fragment) => Some((fragment.body.join("\n"), fragment.properties)),
                    Err(reason) => {
                        coverage.fragments_failed += 1;
                        ctx.warnings.push(format!("oblivion_result_script_untranslated: INFO {key}: {reason}"));
                        None
                    }
                }
            }
            _ => None,
        };
        Ok((info, fragment))
    }

    pub(super) fn attach_oblivion_info_fragments(&mut self, ctx: &mut FnvLegacyScriptingContext, dialogue: &OblivionDialogue, identities: &[LegacyRecordIdentity]) {
        self.legacy.fnv_pending_info_fragments.clear();
        for info in &mut ctx.translated_infos {
            let Some((body, properties)) = dialogue.fragments.get(&info.source_form_key) else { continue };
            let Some(identity) = identities.iter().find(|identity| identity.source_form_key_text == info.source_form_key) else { continue };
            let class = format!("TIF_{}_{:06X}", conv_fnv_scripting::naming::class_prefix(&ctx.mod_prefix), identity.target_form_key.local);
            let mut psc = format!("ScriptName {class} extends TopicInfo Hidden Const\n\n");
            for property in properties { psc.push_str(&format!("{} Property {} Auto Const\n", property.papyrus_type, property.name)); }
            psc.push_str("\nFunction Fragment_End(ObjectReference akSpeakerRef)\n    Actor akSpeaker = akSpeakerRef as Actor\n");
            for line in body.lines() { psc.push_str(&format!("    {line}\n")); }
            psc.push_str("EndFunction\n");
            info.fragment_class_name = Some(class.clone());
            info.fragment_psc_text = Some(psc);
            info.fragment_phases = vec![conv_fnv_scripting::dialogue::InfoFragmentPhase::End];
            info.fragment_properties = properties.iter().map(|p| conv_fnv_scripting::dialogue::InfoFragmentProperty {
                name: p.name.clone(), papyrus_type: p.papyrus_type.clone(), source_form_key: p.target_form_key.clone().unwrap_or_default(),
            }).collect();
            self.legacy.fnv_pending_info_fragments.push(conv_fnv_scripting::vmad::PendingInfoFragmentBinding {
                target_form_key: identity.target_form_key_text.clone(),
                script_class_name: class,
                phases: vec![conv_fnv_scripting::dialogue::InfoFragmentPhase::End],
                fragment_properties: properties.iter().map(script_property).collect(),
                barter: false,
            });
        }
    }
}

#[derive(Default)]
pub(super) struct OblivionDialogue {
    pub(super) dials: Vec<(Value, String)>,
    pub(super) infos: Vec<(Value, String)>,
    fragments: HashMap<String, (String, Vec<fragments::Property>)>,
}

fn script_property(property: &fragments::Property) -> conv_fnv_scripting::vmad::ScriptProperty {
    conv_fnv_scripting::vmad::ScriptProperty {
        name: property.name.clone(),
        prop_type: property.papyrus_type.clone(),
        value: property.target_form_key.clone().map(Value::String),
    }
}

fn first_logged_stage(record: &Value) -> Option<(i32, u16)> {
    let (mut stage, mut item) = (None, -1i32);
    for field in record["fields"].as_array()? {
        match field_name(field) {
            Some("INDX") => { stage = field["INDX"].as_i64(); item = -1; }
            Some("QSDT") => item += 1,
            Some("CNAM") if item >= 0 => return Some((stage? as i32, item as u16)),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oblivion_snapshot_scripts_and_quest_stages_reach_the_legacy_pipeline() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let script = b"scn Test\nshort Count\nbegin OnActivate\nset Count to 1\nend\0".to_vec();
        let plugin = Plugin::from_records("AltarESPMain.esp", &["Oblivion.esm"], &[
            record(*b"SCPT", 0x800, vec![(*b"EDID", b"Test\0".to_vec()), (*b"SCTX", script.clone())]),
            record(*b"ACTI", 0x801, vec![(*b"EDID", b"ScriptedObject\0".to_vec()), (*b"SCRI", 0x800u32.to_le_bytes().to_vec())]),
            record(*b"QUST", 0x802, vec![(*b"EDID", b"TestQuest\0".to_vec()), (*b"DATA", vec![1, 50]),
                (*b"INDX", 10i16.to_le_bytes().to_vec()), (*b"QSDT", vec![1]), (*b"CNAM", b"Done\0".to_vec()), (*b"SCTX", b"return\0".to_vec())]),
            record(*b"SCPT", 0x803, vec![(*b"EDID", b"BadDependency\0".to_vec()), (*b"SCTX", script), (*b"SCRO", vec![0; 4])]),
        ]).unwrap();
        let path = temp.path().join("AltarESPMain.esp");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&path, "oblivion", None).unwrap();
        let target = OwnedPluginHandle::new("ImperialCity.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        let owned = create_run(RunParams { source: Game::Oblivion, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id()], config: RunConfig {
                output_plugin_name: "ImperialCity.esm".into(), target_master_names: vec!["Fallout4.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21_IC", "AltarESPMain.esp", temp.path().to_str().unwrap()).unwrap();
            assert_eq!(result.translated_scripts.len(), 1, "{:?}", result.skipped_records);
            assert_eq!(result.translated_quests.len(), 1, "{:?}", result.skipped_records);
            assert!(result.skipped_records.iter().any(|(sig, _, _)| sig == "SCPT"));
            assert_eq!(run.legacy.fnv_pending_vmad_targets.len(), 1);
            assert_eq!(run.legacy.fnv_pending_quest_fragments.len(), 1);
            let fields = result.translated_quests[0].authoring_record_payload.as_ref().unwrap()["fields"].as_array().unwrap();
            assert!(fields.iter().any(|f| f["INDX"]["StageIndex"] == 10));
            assert!(!result.vmad_attached_in_rust);
            let (_, attached, fragments, expected) = run.reconcile_fnv_compiled_scripts(&[]).unwrap();
            assert!(!attached);
            assert_eq!((fragments, expected), (0, 1));
            let evidence = [&result.translated_scripts[0].script_class_name, &result.translated_quests[0].fragment_class_name]
                .into_iter().map(|name| crate::fnv_legacy_scripting::vmad::CompiledScriptEvidence {
                    class_name: name.clone(), relative_pex_path: format!("Scripts/{name}.pex"), compiled_success: true,
                }).collect::<Vec<_>>();
            let (intents, attached, fragments, expected) = run.reconcile_fnv_compiled_scripts(&evidence).unwrap();
            assert!(attached);
            assert_eq!(intents.len(), 1);
            assert_eq!((fragments, expected), (1, 1));
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn quest_item_key_joins_the_runtime_alias_and_its_onadd_script_attaches() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, flags, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let object_script = |id, eid: &str, source: &str, scro: &[u32]| {
            let mut fields = vec![(*b"EDID", format!("{eid}\0").into_bytes()), (*b"SCHR", [vec![0; 4], 2u32.to_le_bytes().to_vec(), 0x40u32.to_le_bytes().to_vec(), vec![0; 8]].concat()),
                (*b"SCTX", format!("{source}\0").into_bytes())];
            fields.extend(scro.iter().map(|raw| (*b"SCRO", raw.to_le_bytes().to_vec())));
            record(*b"SCPT", id, 0, fields)
        };
        let tes4_row = |function: u32, value: f32, param1: u32, param2: u32|
            [vec![0; 4], value.to_le_bytes().to_vec(), function.to_le_bytes().to_vec(), param1.to_le_bytes().to_vec(), param2.to_le_bytes().to_vec(), vec![0; 4]].concat();
        let script = b"Scriptname MS06ManaclesKeyScript\r\n\r\nbegin OnAdd player\r\n\r\n;this triggers journal on key pickup\r\n\r\nif ( GetStage MS06 >= 60 ) && ( GetStage MS06 < 80 )\r\n\tsetstage MS06 80\r\nendif\r\n\r\nend\0".to_vec();
        let plugin = Plugin::from_records("AltarESPMain.esp", &["Oblivion.esm"], &[
            record(*b"QUST", 0x33e93, 0, vec![(*b"EDID", b"MS06\0".to_vec()), (*b"DATA", vec![0, 50]), (*b"INDX", 80i16.to_le_bytes().to_vec()), (*b"QSDT", vec![0])]),
            record(*b"SCPT", 0xe9cac, 0, vec![(*b"EDID", b"MS06ManaclesKeyScript\0".to_vec()), (*b"SCHR", [vec![0; 4], 2u32.to_le_bytes().to_vec(), 0x55u32.to_le_bytes().to_vec(), vec![0; 8]].concat()),
                (*b"SCTX", script), (*b"SCRO", 0x14u32.to_le_bytes().to_vec()), (*b"SCRO", 0x33e93u32.to_le_bytes().to_vec())]),
            record(*b"KEYM", 0x366bc, 0x400, vec![(*b"EDID", b"MS06ManaclesKey\0".to_vec()), (*b"FULL", b"Small Key\0".to_vec()), (*b"SCRI", 0xe9cacu32.to_le_bytes().to_vec()), (*b"DATA", vec![0; 8])]),
            object_script(0x366b9, "MS06Logbook", "Scriptname MS06Logbook\r\n\r\nbegin OnActivate\r\n\tif IsActionRef player == 1 && getstage ms06 < 70\r\n\t\tactivate\r\n\t\tsetstage MS06 70\r\n\telse\r\n\t\tactivate\r\n\tendif\r\nend", &[0x14, 0x33e93]),
            object_script(0xca0fd, "HouseFurnReceiptScript", "Scriptname HouseFurnReceiptScript\r\n\r\nshort Doonce\r\n\r\nbegin OnAdd\r\n\r\nif ( Doonce == 0 )\r\n\tSetItemValue 0\r\n\tset Doonce to 1\r\nendif\r\n\r\nend", &[]),
            record(*b"QUST", 0x2f86b, 0, vec![(*b"EDID", b"MS47\0".to_vec()), (*b"SCRI", 0x30139u32.to_le_bytes().to_vec()), (*b"DATA", vec![1, 0x3e])]),
            record(*b"SCPT", 0x30139, 0, vec![(*b"EDID", b"MS47Script\0".to_vec()), (*b"SCHR", [vec![0; 8], 4u32.to_le_bytes().to_vec(), 2u32.to_le_bytes().to_vec(), 1u32.to_le_bytes().to_vec()].concat()),
                (*b"SCTX", b"scn MS47Script\r\n\r\nshort castCount\r\nshort ringEquipped\r\n\0".to_vec()),
                (*b"SLSD", [1u32.to_le_bytes().to_vec(), vec![0; 12], vec![1, 0, 0, 0, 0, 0, 0, 0]].concat()), (*b"SCVR", b"castCount\0".to_vec()),
                (*b"SLSD", [2u32.to_le_bytes().to_vec(), vec![0; 12], vec![1, 0, 0, 0, 0, 0, 0, 0]].concat()), (*b"SCVR", b"ringEquipped\0".to_vec())]),
            object_script(0x301eb, "MS47AncotarsRingScript", "scn MS47AncotarsRingScript\r\n\r\nbegin OnEquip player\r\n\tset MS47.ringEquipped to 1\r\nend\r\n\r\nbegin OnUnequip player\r\n\tset MS47.ringEquipped to 0\r\nend", &[0x14, 0x2f86b]),
            object_script(0x301ec, "B21TestBoxScript", "scn B21TestBoxScript\r\n\r\nbegin OnActivate\r\n\tAddTopic MS06Rumors\r\n\tModPCFame 1\r\nend", &[]),
            record(*b"BOOK", 0x3001b, 0, vec![(*b"EDID", b"MS47ReverseInvisibilityScroll\0".to_vec()), (*b"FULL", b"Scroll\0".to_vec()), (*b"DESC", b"\0".to_vec()), (*b"DATA", [vec![1, 255], vec![0; 8]].concat())]),
            record(*b"PACK", 0x30020, 0, vec![(*b"EDID", b"MS47GuardPatrol\0".to_vec()), (*b"PKDT", vec![0, 0, 0, 0, 5, 0, 0, 0]), (*b"PSDT", vec![255, 255, 0, 255, 0, 0, 0, 0]),
                (*b"CTDA", tes4_row(79, 3.0, 0x2f86b, 1)), (*b"CTDA", tes4_row(171, 0.0, 0, 0)), (*b"CTDA", tes4_row(58, 10.0, 0x2f86b, 0))]),
            // An add-on's quest script on the same object id as MS47Script.
            record(*b"QUST", 0x0102f86c, 0, vec![(*b"EDID", b"ND01\0".to_vec()), (*b"SCRI", 0x01030139u32.to_le_bytes().to_vec()), (*b"DATA", vec![1, 0x3e])]),
            record(*b"SCPT", 0x01030139, 0, vec![(*b"EDID", b"ND01Script\0".to_vec()), (*b"SCHR", [vec![0; 8], 4u32.to_le_bytes().to_vec(), 1u32.to_le_bytes().to_vec(), 1u32.to_le_bytes().to_vec()].concat()),
                (*b"SCTX", b"scn ND01Script\r\n\r\nshort prayed\r\n\0".to_vec()),
                (*b"SLSD", [1u32.to_le_bytes().to_vec(), vec![0; 12], vec![1, 0, 0, 0, 0, 0, 0, 0]].concat()), (*b"SCVR", b"prayed\0".to_vec())]),
            object_script(0x0102f86d, "ND01ShrineScript", "scn ND01ShrineScript\r\n\r\nbegin OnActivate\r\n\tset ND01.prayed to 1\r\nend", &[0x0102f86c]),
            object_script(0x30018, "AncotarScript", "scn AncotarScript\r\n\r\nbegin OnActivate\r\n\tplayer.additem MS47ReverseInvisibilityScroll 1\r\nend", &[0x14, 0x3001b]),
        ]).unwrap();
        let path = temp.path().join("AltarESPMain.esp");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&path, "oblivion", None).unwrap();
        let target = OwnedPluginHandle::new("ImperialCity.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        let owned = create_run(RunParams { source: Game::Oblivion, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id()], config: RunConfig {
                output_plugin_name: "ImperialCity.esm".into(), target_master_names: vec!["Fallout4.esm".into()], ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21_OB", "AltarESPMain.esp", temp.path().to_str().unwrap()).unwrap();
            let key_script = result.translated_scripts.iter().find(|s| s.source_editor_id == "MS06ManaclesKeyScript").unwrap_or_else(|| panic!("{:?}", result.skipped_records));
            assert!(key_script.psc_text.contains("Event OnContainerChanged(ObjectReference akNewContainer, ObjectReference akOldContainer)"), "{}", key_script.psc_text);
            let natives = temp.path().join("natives");
            std::fs::create_dir_all(&natives).unwrap();
            std::fs::write(natives.join("B21_IC_Items.psc"), "Scriptname B21_IC_Items Native Hidden\nFunction SetGoldValue(Form akForm, Int aiValue) Global Native\nBool Function IsSpellTarget(Actor akActor, Spell akSpell) Global Native\n").unwrap();
            let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
            let imports = [temp.path().join("Scripts/Source/User"), natives, headers].map(|dir| dir.to_string_lossy().into_owned());
            for (eid, expected) in [("MS06ManaclesKeyScript", "If (akNewContainer == Game.GetPlayer())"), ("MS06Logbook", "Self.Activate(akActionRef, true)"),
                ("HouseFurnReceiptScript", "B21_IC_Items.SetGoldValue(Self.GetBaseObject(), 0)"), ("MS47AncotarsRingScript", ".ringEquipped = 1"),
                ("B21TestBoxScript", "B21_OB_Known_MS06Rumors.SetValue(1"), ("AncotarScript", "Form Property MS47ReverseInvisibilityScroll"),
                ("ND01ShrineScript", ".prayed = 1")] {
                let script = result.translated_scripts.iter().find(|s| s.source_editor_id == eid).unwrap_or_else(|| panic!("{eid}: {:?}", result.skipped_records));
                assert!(script.psc_text.contains(expected), "{eid}:\n{}", script.psc_text);
                let compiled = papyrus_core::compiler::compile_source(&script.psc_text, &imports, papyrus_core::profile::Game::Fo4, None);
                assert!(compiled.ok, "{eid}: {:?}\n{}", compiled.diagnostics, script.psc_text);
            }
            let patrol = esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(target.id(), 0x0103_0020).unwrap().unwrap();
            let rows = patrol.iter().filter(|(sig, ..)| matches!(sig.as_str(), "CTDA" | "CIS2"))
                .map(|(sig, data, _)| if sig == "CTDA" { format!("{} {}", data[0] >> 5, u16::from_le_bytes([data[8], data[9]])) } else { String::from_utf8_lossy(data).into_owned() }).collect::<Vec<_>>();
            assert_eq!(rows, ["0 629", "::castCount_var\0", "3 77", "0 58"], "the package reads the quest's script; no player is ever in jail: {:?}", result.warnings);
            let boxes = result.translated_scripts.iter().find(|s| s.source_editor_id == "B21TestBoxScript").unwrap();
            assert!(!boxes.psc_text.contains("GetFormFromFile") && boxes.psc_text.contains("B21_OB_Known_MS06Rumors") && boxes.psc_text.contains("B21_OB_PCFame.Mod(1"), "{}", boxes.psc_text);
            let ids = &run.mapper_state.as_ref().unwrap().converter_ids;
            let keyed = |kind: &str, identity: &str| ids.get(&conv_core::converter_ids::ConverterKey::new(kind, identity)).map(|entry| format!("{:06X}:ImperialCity.esm", entry.object_id));
            for (name, kind, identity) in [("B21_OB_Known_MS06Rumors", "GLOB.script_global", "b21_ob_known_ms06rumors"), ("B21_OB_PCFame", "GLOB.script_global", "b21_ob_pcfame")] {
                let property = boxes.properties.iter().find(|p| p.papyrus_name == name).unwrap_or_else(|| panic!("{name}: {:?}", boxes.properties));
                assert_eq!(property.target_form_key, keyed(kind, identity), "{name}");
            }
            let boxed = json!({"eid": "B21TestBoxScript", "form_id": "0301EC:Oblivion.esm", "fields": [{"SCTX": "scn B21TestBoxScript\nshort button\nbegin OnActivate\nMessageBox \"Take it?\" \"Yes\" \"No\"\nend\nbegin GameMode\nset button to GetButtonPressed\nend"}]});
            let (first, second) = (run.oblivion_scpt_payload(&boxed), run.oblivion_scpt_payload(&boxed));
            assert_eq!(first, second);
            let message = run.mapper_state.as_ref().unwrap().converter_ids.get(&conv_core::converter_ids::ConverterKey::new("MESG.ob_msg", "oblivion.esm:0301EC|0")).unwrap().object_id;
            let symbol = &first["__source_form_symbols"]["b21_ob_msg_b21testboxscript_0"];
            assert_eq!((symbol["signature"].as_str(), symbol[TEXT_NAMED_KEY].as_bool()), (Some("MESG"), Some(true)));
            assert_eq!(first["__mapped_form_keys"][symbol["form_key"].as_str().unwrap()], json!(format!("{message:06X}:ImperialCity.esm")));
            assert!(first["fields"][0]["SCTX"].as_str().unwrap().contains("B21ShowMessage B21_OB_Msg_B21TestBoxScript_0"), "{first}");
            let messages = esp_authoring_core::plugin_runtime::plugin_handle_record_form_ids_native(target.id(), Some(vec!["MESG".into()])).unwrap();
            assert_eq!(messages.len(), 1, "one MESG per box");
            let key = run.oblivion_target_text(FormKey { plugin: run.interner.intern("Oblivion.esm"), local: 0x366bc }).expect("the quest item key converts");
            assert!(run.legacy.fnv_pending_vmad_targets.iter().any(|(target, script)| target.eq_ignore_ascii_case(&key) && script.starts_with("0E9CAC")),
                "{:?}", run.legacy.fnv_pending_vmad_targets);
            let warnings: Vec<_> = run.warnings.iter().filter_map(|symbol| run.interner.resolve(*symbol)).collect();
            assert!(warnings.iter().any(|w| w.contains("1 quest items held by the QuestItems Quest Object alias")), "{warnings:?}");
            let list_id = esp_authoring_core::plugin_runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(target.id(), "FLST", "B21_OB_QuestItems").unwrap().unwrap();
            let list = esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_value_json(target.id(), &format!("ImperialCity.esm:{list_id:06X}")).unwrap().unwrap();
            assert!(list.to_string().to_ascii_uppercase().contains(&key[..6].to_ascii_uppercase()), "{list}");
            use conv_codecs::Codec;
            let quest = esp_authoring_core::plugin_runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(target.id(), "QUST", runtime::RUNTIME_SCRIPT).unwrap().unwrap();
            let ids = &run.mapper_state.as_ref().unwrap().converter_ids;
            let keyed = |kind: &str, identity: &str| ids.get(&conv_core::converter_ids::ConverterKey::new(kind, identity)).map(|entry| entry.object_id);
            assert_eq!((keyed("QUST.singleton", "ob_runtime"), keyed("FLST.singleton", "B21_OB_QuestItems")), (Some(quest), Some(list_id)));
            let subs = esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(target.id(), 0x0100_0000 | quest).unwrap().unwrap();
            let vmad = subs.iter().find(|(sig, ..)| sig == "VMAD").and_then(|(_, data, _)| conv_codecs::vmad::Vmad::parse(data, (conv_codecs::Game::Fo4, *b"QUST"))).unwrap();
            let item_list = vmad.scripts[0].properties.iter().find(|p| p.name == b"QuestItemList").map(|p| p.value.clone());
            assert_eq!(item_list, Some(conv_codecs::vmad::Value::Object(super::fnv_condition_state::vmad_object(0x0100_0000 | list_id))));
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn info_under_a_master_topic_finds_its_parent_or_is_a_receipt() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let header = |out: &mut Vec<u8>, sig: &[u8; 4], size: usize, flags_or_type: u32, id_or_label: u32| {
            out.extend_from_slice(sig);
            out.extend_from_slice(&(size as u32).to_le_bytes());
            if sig == b"GRUP" {
                out.extend_from_slice(&id_or_label.to_le_bytes());
                out.extend_from_slice(&flags_or_type.to_le_bytes());
            } else {
                out.extend_from_slice(&flags_or_type.to_le_bytes());
                out.extend_from_slice(&id_or_label.to_le_bytes());
            }
            out.extend_from_slice(&[0; 8]);
        };
        let record = |sig: &[u8; 4], id: u32, subs: &[(&[u8; 4], &[u8])]| {
            let mut payload = Vec::new();
            for (sig, data) in subs {
                payload.extend_from_slice(*sig);
                payload.extend_from_slice(&(data.len() as u16).to_le_bytes());
                payload.extend_from_slice(data);
            }
            let mut out = Vec::new();
            header(&mut out, sig, payload.len(), 0, id);
            out.extend(payload);
            out
        };
        for topic_converts in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let quest = Rec { sig: *b"QUST", form_id: 0x0100_0800, flags: 0, version_control: 0, form_version: 0, version2: 0,
                subs: vec![Sub { sig: *b"EDID", data: b"AltarGreetings\0".to_vec() }, Sub { sig: *b"DATA", data: vec![1, 0] }] };
            let mut bytes = Plugin::from_records("AltarESPMain.esp", &["Oblivion.esm"], &[quest]).unwrap().bytes().to_vec();
            let mut topic = Vec::new();
            if topic_converts {
                topic.extend(record(b"DIAL", 0xd2, &[(b"EDID", b"HELLO\0"), (b"QSTI", &0x0100_0800u32.to_le_bytes()), (b"FULL", b"Hello\0"), (b"DATA", &[0])]));
            }
            let info = record(b"INFO", 0x0100_29bd, &[(b"DATA", &[0, 0, 0]), (b"QSTI", &0x0100_0800u32.to_le_bytes()), (b"NAM1", b"Welcome.\0")]);
            let mut children = Vec::new();
            header(&mut children, b"GRUP", info.len() + 24, 7, 0xd2);
            children.extend(info);
            topic.extend(children);
            let mut group = Vec::new();
            header(&mut group, b"GRUP", topic.len() + 24, 0, u32::from_le_bytes(*b"DIAL"));
            group.extend(topic);
            bytes.extend(group);
            let path = temp.path().join("AltarESPMain.esp");
            std::fs::write(&path, &bytes).unwrap();
            let source = OwnedPluginHandle::load(&path, "oblivion", None).unwrap();
            let target = OwnedPluginHandle::new("ImperialCity.esm", "fo4");
            let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
            esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
            let owned = create_run(RunParams { source: Game::Oblivion, target: Game::Fo4, source_handle_id: source.id(),
                target_handle_id: target.id(), master_handle_ids: vec![master.id()], config: RunConfig {
                    output_plugin_name: "ImperialCity.esm".into(), target_master_names: vec!["Fallout4.esm".into()], ..Default::default()
                } }).unwrap();
            owned.with(|run| {
                run.translate().unwrap();
                let deferred = run.deferred.iter().map(|(fk, _)| *fk).collect::<Vec<_>>();
                let inputs = crate::fnv_legacy_scripting::from_run::collect_deferred_inputs(&mut run.legacy_run(), &deferred).unwrap();
                let oblivion = run.interner.intern("Oblivion.esm");
                let info = inputs.identities.iter().find(|identity| identity.signature == "INFO").expect("the INFO is deferred");
                match (topic_converts, &info.topology) {
                    (true, LegacyRecordTopology::TopicChild { source_parent, .. }) => assert_eq!(*source_parent, FormKey { plugin: oblivion, local: 0xd2 }),
                    (false, LegacyRecordTopology::TopLevel) => assert!(inputs.skipped_records.iter().any(|(sig, _, reason)| sig == "INFO" && reason.contains("parent 0000D2")),
                        "{:?}", inputs.skipped_records),
                    (_, topology) => panic!("topic converts {topic_converts}: {topology:?} {:?}", inputs.skipped_records),
                }
                Ok::<_, RunError>(())
            }).unwrap();
        }
    }

    fn lower_oblivion(symbols: &[(&str, &str)], overlay: &str, source: &str) -> String {
        use fnv_script_native::context::{FnvScriptContext, SymbolMetadata, TargetMetadata};
        let mut target = TargetMetadata::for_extends("ObjectReference");
        for (name, ty) in symbols { target.insert_symbol(name, SymbolMetadata::new(*name, *ty)); }
        let ctx = FnvScriptContext {
            function_map: conv_fnv_scripting::function_map::load_native_function_map_with_overlay(&format!("{}\n{overlay}", fragments::OBLIVION_FUNCTIONS)).unwrap(),
            actor_value_map: fragments::oblivion_actor_value_map().unwrap(),
            mod_prefix: "B21_T".into(), strict: true, script_class_name: "B21_T_Oblivion".into(),
            papyrus_extends: "ObjectReference".into(), target,
        };
        let script = fnv_script_native::parser::parse_script(source).unwrap();
        fnv_script_native::emit::emit_psc(&fnv_script_native::lower::lower(&script, &ctx).unwrap())
    }

    /// The FusionPapyrus classes alone: an Oblivion conversion does not install B21_LegendsOfTheWasteland, whose classes
    /// share the fixture folder.
    fn fusion_imports() -> (tempfile::TempDir, Vec<String>) {
        let natives = tempfile::tempdir().unwrap();
        std::fs::create_dir(natives.path().join("Fusion")).unwrap();
        for class in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src/test_fixtures/legends_natives/Fusion")).unwrap() {
            let class = class.unwrap();
            std::fs::copy(class.path(), natives.path().join("Fusion").join(class.file_name())).unwrap();
        }
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let imports = vec![natives.path().to_string_lossy().into_owned(), headers.to_string_lossy().into_owned()];
        (natives, imports)
    }

    fn assert_compiles_against_fusion(psc: &str) {
        let (_natives, imports) = fusion_imports();
        let compiled = papyrus_core::compiler::compile_source(psc, &imports, papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);
    }

    /// `OBLIVION_DATA=<the remaster's ObvData/Data> cargo test -p conversion_native --lib installed_result_scripts -- --ignored --nocapture`.
    /// Every quest stage and dialogue result script of Oblivion.esm, lowered with the forms its `SCRO` rows name.
    #[test]
    #[ignore = "reads the installed Oblivion.esm"]
    fn installed_result_scripts_lower_and_compile() {
        use conv_core::plugin::{Plugin, Rec};
        use rayon::prelude::*;
        let path = std::path::PathBuf::from(std::env::var("OBLIVION_DATA").expect("OBLIVION_DATA must be set")).join("Oblivion.esm");
        let plugin = Plugin::open(&path).unwrap();
        let zstring = |data: &[u8]| String::from_utf8_lossy(data).trim_end_matches('\0').to_string();
        let eid = |record: &Rec| record.first(b"EDID").map(&zstring).unwrap_or_default();
        let raw_ref = |data: &[u8]| u32::from_le_bytes(data[..4].try_into().unwrap());
        let quest_script = |quest: &Rec| {
            let script = plugin.read(raw_ref(quest.first(b"SCRI")?))?;
            let fields: Vec<Value> = script.subs.iter().filter_map(|sub| match &sub.sig {
                b"SLSD" => Some(json!({"SLSD": {"encoding": "raw-bytes-hex", "hex": hex::encode_upper(&sub.data)}})),
                b"SCVR" => Some(json!({"SCVR": zstring(&sub.data)})),
                b"SCRV" => Some(json!({"SCRV": raw_ref(&sub.data)})),
                _ => None,
            }).collect();
            Some((format!("B21_OB_S_{:06X}", script.form_id), script_variables(&json!({"fields": fields})).into_iter().map(|(_, name, ty)| (name, ty)).collect::<Vec<_>>()))
        };
        let (_natives, mut imports) = fusion_imports();
        let classes = tempfile::tempdir().unwrap();
        for &quest in plugin.form_ids(b"QUST") {
            let Some((class, variables)) = quest_script(&plugin.read(quest).unwrap()) else { continue };
            let properties: String = variables.iter().map(|(name, ty)| format!("{ty} Property {name} Auto Conditional\n")).collect();
            std::fs::write(classes.path().join(format!("{class}.psc")), format!("ScriptName {class} extends Quest Conditional\n{properties}")).unwrap();
        }
        std::fs::write(classes.path().join("B21_OB_Runtime.psc"), "Scriptname B21_OB_Runtime extends Quest Hidden\nB21_OB_Runtime Function Get() Global\nReturn None\nEndFunction\n\
            Function DisablePlayerControls()\nEndFunction\nFunction EnablePlayerControls()\nEndFunction\nFunction AddScriptPackage(Actor a, Package p)\nEndFunction\n\
            Function RemoveScriptPackage(Actor a, Package p)\nEndFunction\nFunction SetQuestObject(Form f, Bool b)\nEndFunction\n").unwrap();
        let skills: String = include_str!("oblivion_scripting/oblivion_actor_values.yaml").split("\"B21_IC_AV.").skip(1)
            .map(|rest| format!("ActorValue Function {} Global Native\n", rest.split('"').next().unwrap())).collect();
        std::fs::write(classes.path().join("B21_IC_AV.psc"), format!("Scriptname B21_IC_AV Native Hidden\nFunction ModPCSkill(ActorValue av, Float amount) Global Native\n{skills}")).unwrap();
        imports.insert(0, classes.path().to_string_lossy().into_owned());

        let (mut scripts, mut failures) = (Vec::new(), std::collections::BTreeMap::<String, Vec<String>>::new());
        for (sig, extends) in [(b"QUST", "Quest"), (b"INFO", "TopicInfo")] {
            for &id in plugin.form_ids(sig) {
                let record = plugin.read(id).unwrap();
                let mut stage = 0;
                for (at, sub) in record.subs.iter().enumerate() {
                    if sub.sig == *b"INDX" { stage = i32::from(sub.data[0]); }
                    if sub.sig != *b"SCTX" { continue; }
                    let source = source_rewrites::fo4_arguments(&papyrus_safe_source(&String::from_utf8_lossy(&sub.data)));
                    if source.lines().all(|line| line.split(';').next().unwrap_or("").trim().is_empty()) { continue; }
                    let mut references = std::collections::BTreeMap::new();
                    let mut bind = |editor_id: String, signature: &str, quest_script| {
                        references.insert(editor_id.to_ascii_lowercase(), fragments::Reference { editor_id, signature: signature.into(),
                            target_form_key: Some("000800:Oblivion.esm".into()), quest_script });
                    };
                    for scro in record.subs[at + 1..].iter().take_while(|sub| sub.sig == *b"SCRO" || sub.sig == *b"SCRV").filter(|sub| sub.sig == *b"SCRO") {
                        let Some(form) = plugin.read(raw_ref(&scro.data)) else { continue };
                        bind(eid(&form), std::str::from_utf8(&form.sig).unwrap(), if form.sig == *b"QUST" { quest_script(&form) } else { None });
                    }
                    for global in conditions::SYNTHESIZED_GLOBALS { bind(global.to_string(), "GLOB", None); }
                    let (source, topics) = known_topic_source(&source, &[], set_known_topic).unwrap_or((source, Vec::new()));
                    for topic in topics { bind(known_topic_global(OBLIVION_KNOWN_TOPIC_TAG, &topic), "GLOB", None); }
                    let (source, names) = source_rewrites::name_messages(&source).unwrap_or((source, Vec::new()));
                    for (name, _) in names { bind(name, "MESG", None); }
                    let label = format!("{} {} {stage}", String::from_utf8_lossy(sig), if sig == b"QUST" { eid(&record) } else { format!("{id:06X}") });
                    scripts.push((label, extends, source, references));
                }
            }
        }
        let pool = rayon::ThreadPoolBuilder::new().num_threads(8).build().unwrap();
        let results: Vec<_> = pool.install(|| scripts.par_iter().map(|(label, extends, source, references)| (label, *extends, fragments::translate(source, extends, references, "B21_OB"))).collect());
        let mut lowered = Vec::new();
        for (label, extends, result) in results {
            match result {
                Ok(fragment) => lowered.push((label, extends, fragment)),
                Err(reason) => failures.entry(reason).or_default().push(label.clone()),
            }
        }
        let compile = |scripts: &[(&String, &str, fragments::Fragment)]| {
            let extends = scripts[0].1;
            let mut psc = format!("ScriptName B21_OB_T extends {extends} Hidden Const\n");
            let mut declared = std::collections::BTreeSet::new();
            for property in scripts.iter().flat_map(|(_, _, fragment)| &fragment.properties).filter(|property| declared.insert(property.name.to_ascii_lowercase())) {
                psc.push_str(&format!("{} Property {} Auto Const\n", property.papyrus_type, property.name));
            }
            for (at, (_, _, fragment)) in scripts.iter().enumerate() {
                psc.push_str(&match extends {
                    "TopicInfo" => format!("Function Fragment{at}(ObjectReference akSpeakerRef)\nActor akSpeaker = akSpeakerRef as Actor\n"),
                    _ => format!("Function Fragment{at}()\n"),
                });
                psc.push_str(&fragment.body.join("\n"));
                psc.push_str("\nEndFunction\n");
            }
            let compiled = papyrus_core::compiler::compile_source(&psc, &imports, papyrus_core::profile::Game::Fo4, None);
            if compiled.ok { None } else { Some(format!("compile: {}", compiled.diagnostics.first().map(|d| format!("{d:?}")).unwrap_or_default())) }
        };
        // 50 scripts share a class; one that fails to compile is looked for alone.
        let batches: Vec<_> = lowered.chunk_by(|a, b| a.1 == b.1).flat_map(|same| same.chunks(50)).collect();
        let failed: Vec<_> = pool.install(|| batches.par_iter().filter(|batch| compile(batch).is_some()).flat_map(|batch| batch.par_chunks(1))
            .filter_map(|one| compile(one).map(|reason| (reason, one[0].0.clone()))).collect());
        for (reason, label) in failed { failures.entry(reason).or_default().push(label); }
        let (total, lowered) = (scripts.len(), lowered.len());
        for (reason, labels) in &failures { println!("{:4} {reason} :: {}", labels.len(), labels[..labels.len().min(4)].join(", ")); }
        let failed: usize = failures.values().map(Vec::len).sum();
        println!("{total} result scripts, {lowered} lowered, {failed} failed");
        assert!(total > 7000 && failed <= FAILED_RESULT_SCRIPTS, "{failed} of {total} result scripts failed");
    }

    /// What [`installed_result_scripts_lower_and_compile`] still fails; lower it with every fix.
    const FAILED_RESULT_SCRIPTS: usize = 11;

    #[test]
    fn message_box_polls_lower_and_compile() {
        let source = "ScriptName B21TestBoxScript\nshort choosing\nshort button\nBegin OnActivate\n  MessageBox \"Take it?\" \"Yes\" \"No\"\n  set choosing to 1\nEnd\nBegin MenuMode\n  if choosing\n    set button to GetButtonPressed\n    if button == 0\n      Activate\n    endif\n  endif\nEnd\n";
        let (rewritten, boxes) = message_boxes::rewrite(source, true, |index| format!("B21_OB_Msg_{index}")).unwrap();
        assert_eq!(boxes.len(), 1);
        let psc = lower_oblivion(&[("B21_OB_Msg_0", "Message")], "", &rewritten);
        assert_eq!(psc.matches("Int B21ButtonPressed").count(), 1, "{psc}");
        assert!(psc.contains("Int B21ButtonPressed = -1"), "{psc}");
        assert!(psc.contains("B21ButtonPressed = B21_OB_Msg_0.Show()"), "{psc}");
        assert!(psc.contains("button = B21ButtonPressed\n") && psc.contains("B21ButtonPressed = -1\n"), "{psc}");
        assert_compiles_against_fusion(&psc);
    }

    #[test]
    fn vanilla_oblivion_calls_lower_and_compile() {
        let symbols = [("Npc", "Actor"), ("Victim", "Actor"), ("Spot", "ObjectReference"), ("Gate", "ObjectReference"),
            ("FacA", "Faction"), ("Greet", "Topic"), ("CellA", "Cell"), ("World", "WorldSpace"), ("Storm", "Weather"), ("Health", "ActorValue")];
        let source = "ScriptName T\nshort s\nfloat f\nref r\nBegin GameMode\n\
            set f to Npc.Say Greet 1\nset f to Npc.SayTo Player Greet\nNpc.Say Greet\nSayTo Player Greet 1\n\
            set s to IsPlayersLastRiddenHorse\nset s to Player.IsRidingHorse\nset s to Player.GetCrimeGold\n\
            Player.ModCrimeGold 100\nPlayer.SetCrimeGold 0\nPayFine\nPayFineThief\nGoToJail\nset s to IsPlayerInJail\n\
            set s to GetCrimeKnown 4 Player Victim\nset s to GetAmountSoldStolen\nset s to GetPCFactionSteal FacA\n\
            SetPCFactionSteal FacA 0\nset s to IsGuard\nSetNoRumors 1\nset s to Player.GetGold\nset s to IsActorUsingATorch\n\
            set s to Player.GetVampire\nset s to Player.HasVampireFed\nVampireFeed Victim\nYield\n\
            set r to Player.CreateFullActorCopy\nr.DeleteFullActorCopy\nSetDoorDefaultOpen 1\n\
            Npc.PositionCell 10 20 30 1.5 CellA\nNpc.PosWorld -1 2 3 0 World\nShowDialogSubtitles 1\n\
            CloseCurrentOblivionGate\nCloseCurrentOblivionGate 1\nGate.CloseOblivionGate\nGate.ForceCloseOblivionGate\n\
            fw Storm\nsw Storm 1\nset r to GetParentRef\nset s to IsAnimPlaying\nset s to GetDisabled\n\
            set s to GetRandomPercent\nSetOwnership\nset s to GetDayOfWeek\nset s to GetTalkedToPC\n\
            set s to IsPCSleeping\nRemoveScriptPackage\nSpot.Rotate Z 10\nset s to Player.GetPCFactionMurder FacA\n\
            Npc.ForceAV Health 15\nEnd\nBegin OnActivate\nset r to GetActionRef\nEnd\n";
        let psc = lower_oblivion(&symbols, "", source);
        for expected in [
            "f = Fusion:Geck.Say(Npc, Greet, 1 != 0, None)",
            "f = Fusion:Geck.SayTo(Npc, Game.GetPlayer(), Greet, false)",
            "Fusion:Geck.IsPlayersLastRiddenHorse(Self)",
            "Fusion:Geck.GetCrimeGold(Game.GetPlayer() as Actor)",
            "Fusion:Geck.ModCrimeGold(Game.GetPlayer() as Actor, 100)",
            "Fusion:Geck.PayFine(true)",
            "Fusion:Geck.GetCrimeKnown(Self as Actor, 4, Game.GetPlayer() as Actor, Victim as Actor)",
            "Fusion:Geck.GetPCFactionSteal(FacA)",
            "Fusion:Geck.VampireFeed(Self as Actor, Victim as Actor)",
            "Fusion:Geck.PositionWorld(Npc, -1",
            "Fusion:Geck.CloseCurrentOblivionGate(1 != 0)",
            "Fusion:Geck.ForceCloseOblivionGate(Gate)",
            "(Storm as Weather).ForceActive(0 != 0)",
            "Fusion:Geck.GetParentRef(Self)",
            "Npc.ModValue(",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert_compiles_against_fusion(&psc);

        let globals = fragments::global_function_entries(|editor_id| editor_id.to_string());
        let psc = lower_oblivion(&[], &globals, "ScriptName T\nshort s\nBegin GameMode\nset s to GetPlayerInSEWorld\n\
            SetPlayerInSEWorld 1\nModPCFame 1\nSetPCInfamy 0\nset s to GetPCFame\nEnd\n");
        assert!(psc.contains("B21_OB_PCFame.Mod(1") && psc.contains("B21_OB_PlayerInSEWorld.SetValue(1") && !psc.contains("GetFormFromFile"), "{psc}");
    }

    #[test]
    fn tes4_script_variables_keep_their_slsd_index_and_type() {
        let script = json!({"fields": [
            {"SLSD": {"encoding": "raw-bytes-hex", "hex": "0100000000000000000000000000000001CDCDCDCDCDCDCD"}}, {"SCVR": "init"},
            {"SLSD": {"encoding": "raw-bytes-hex", "hex": "0500000000000000000000000000000000CDCDCDCDCDCDCD"}}, {"SCVR": "timer"},
            {"SLSD": {"encoding": "raw-bytes-hex", "hex": "0600000000000000000000000000000000CDCDCDCDCDCDCD"}}, {"SCVR": "mySelf"},
            {"SCRV": 6}]});
        assert_eq!(script_variables(&script), [(1, "init".to_string(), "Int"), (5, "timer".into(), "Float"), (6, "mySelf".into(), "ObjectReference")]);
        let quest = json!({"fields": [{"INDX": 5}, {"QSDT": 0}, {"SCTX": "x"}, {"INDX": 10}, {"QSDT": 0}, {"QSDT": 0}, {"CNAM": "Log"}]});
        assert_eq!(first_logged_stage(&quest), Some((10, 1)));
        let quest_script = json!({"fields": [{"SCHR": {"encoding": "raw-bytes-hex", "hex": "00000000010000001D0000000000000001000000"}}]});
        assert_eq!(with_schr_type(&quest_script)["fields"][0]["SCHR"]["type"], 1);
    }

    #[test]
    fn a_digit_led_variable_is_kept_under_the_property_name_the_lexer_gave_it() {
        let script = conv_fnv_scripting::TranslatedScript {
            source_editor_id: String::new(), source_form_key: "0E77D8:FalloutNV.esm".into(), script_class_name: "FNV_S_0E77D8".into(),
            papyrus_type: conv_fnv_scripting::PapyrusType::Quest,
            psc_text: "ScriptName FNV_S_0E77D8 extends Quest Conditional\nInt Property v2ndFloorDetect Auto Conditional\nInt Local2nd\n".into(),
            properties: Vec::new(), package_data_aliases: Vec::new(), dedicated_topics: Vec::new(), deferred_creature_quest: None,
            compile_status: conv_fnv_scripting::script_synthesizer::ScriptCompileStatus::SourceGeneratedPendingCompile,
            terminal_status: conv_fnv_scripting::script_synthesizer::ScriptTerminalStatus::SourceGeneratedPendingCompile,
        };
        let mut variables = vec![(12, "2ndFloorDetect".to_string(), "Int"), (13, "2ndLocal".to_string(), "Int")];
        retain_auto_properties(&mut variables, &script);
        assert_eq!(variables, [(12, "v2ndFloorDetect".to_string(), "Int")]);
    }

    #[test]
    fn papyrus_keyword_names_are_renamed_and_add_topic_sets_the_known_flag() {
        let source = "ScriptName Q\nint n\nshort endstate\nif MS40.State == 1 ; state \"endstate\"\nset endstate to 2\nMessage \"State\"\nendif";
        assert_eq!(papyrus_safe_source(source),
            "ScriptName Q\nint n\nshort endstateVar\nif MS40.StateVar == 1 ; state \"endstate\"\nset endstateVar to 2\nMessage \"State\"\nendif");
        let (text, topics) = known_topic_source("player.AddTopic Rumors ; learn\nset x to 1", &["Gate".into()], set_known_topic).unwrap();
        assert_eq!(text, "set B21_OB_Known_Gate to 1\nset B21_OB_Known_Rumors to 1\nset x to 1");
        assert_eq!(topics, ["Gate", "Rumors"]);
        assert!(known_topic_source("set x to 1", &[], set_known_topic).is_none());
    }

}
