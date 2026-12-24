//! Builds JSON maps that serialize into an authoring-dir YAML field; the ESP writer does the binary VMAD encoding.

use conv_codecs::vmad::{PROPERTY_EDITED, SCRIPT_LOCAL};
use serde_json::{Map, Value, json};

use super::dialogue::InfoFragmentPhase;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmentKind {
    Object,
    QuestStage,
    TopicInfo,
    SceneAction,
}

#[derive(Debug)]
pub struct VmadSynthError(pub String);

impl std::fmt::Display for VmadSynthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "vmad synthesis error: {}", self.0)
    }
}

impl std::error::Error for VmadSynthError {}

#[derive(Debug, Clone)]
pub struct ScriptProperty {
    pub name: String,
    pub prop_type: String,
    pub value: Option<Value>,
}

fn canonical_vmad_form_id(
    value: Option<&Value>,
    property_name: &str,
) -> Result<Value, VmadSynthError> {
    let Some(value) = value else {
        return Ok(Value::Null);
    };
    if value.is_null() || value.get("reference").is_some() || value.get("raw").is_some() {
        return Ok(value.clone());
    }
    let text = value.as_str().ok_or_else(|| {
        VmadSynthError(format!(
            "object property '{property_name}' has an invalid FormKey payload"
        ))
    })?;
    let (left, right) = text.split_once([':', '@']).ok_or_else(|| {
        VmadSynthError(format!(
            "object property '{property_name}' has invalid FormKey {text:?}"
        ))
    })?;
    let parse_object_id = |candidate: &str| {
        u32::from_str_radix(candidate.trim_start_matches("0x"), 16)
            .ok()
            .filter(|value| *value <= 0x00FF_FFFF)
    };
    let (plugin, object_id) = if text.contains('@') {
        (right, parse_object_id(left))
    } else {
        match (parse_object_id(left), parse_object_id(right)) {
            (Some(object_id), None) => (right, Some(object_id)),
            (None, Some(object_id)) => (left, Some(object_id)),
            _ => ("", None),
        }
    };
    let object_id = object_id
        .filter(|_| !plugin.trim().is_empty())
        .ok_or_else(|| {
            VmadSynthError(format!(
                "object property '{property_name}' has ambiguous FormKey {text:?}"
            ))
        })?;
    Ok(json!({
        "reference": {
            "plugin": plugin,
            "object_id": format!("{object_id:06X}")
        }
    }))
}

pub fn property_payload(prop: &ScriptProperty) -> Result<Value, VmadSynthError> {
    let prop_type = prop.prop_type.trim().to_lowercase();
    match prop_type.as_str() {
        "referencealias" => {
            let value = prop.value.as_ref().ok_or_else(|| {
                VmadSynthError(format!(
                    "ReferenceAlias property '{}' has no alias binding",
                    prop.name
                ))
            })?;
            let target_quest_form_key = value
                .get("target_quest_form_key")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    VmadSynthError(format!(
                        "ReferenceAlias property '{}' has no target QUST FormKey",
                        prop.name
                    ))
                })?;
            let alias_id = value
                .get("alias_id")
                .and_then(Value::as_i64)
                .filter(|value| *value >= 0)
                .ok_or_else(|| {
                    VmadSynthError(format!(
                        "ReferenceAlias property '{}' has an invalid alias id",
                        prop.name
                    ))
                })?;
            Ok(json!({
                "propertyName": prop.name,
                "Type": "Object",
                "Flags": PROPERTY_EDITED,
                "Value": {
                    "Alias": alias_id,
                    "FormID": canonical_vmad_form_id(Some(&Value::String(target_quest_form_key.to_string())), &prop.name)?,
                }
            }))
        }
        "objectreference" | "object" | "form" | "actor" | "quest" | "message" | "faction"
        | "package" | "topic" | "topicinfo" | "keyword" | "spell" | "perk" | "actorvalue" | "globalvariable"
        | "musictype" | "explosion" | "sound" | "combatstyle" | "magiceffect" | "actorbase" | "weapon" | "armor"
        | "ammo" | "potion" | "miscobject" | "effectshader" | "imagespacemodifier" | "idle"
        | "formlist" | "cell" | "worldspace" | "location" | "locationreftype" | "book" | "key"
        | "light" | "activator" | "container" | "door" | "furniture" | "flora" | "ingredient"
        | "race" | "static" | "movablestatic" | "class" | "scene" | "leveleditem" | "leveledactor"
        | "leveledspell" | "enchantment" | "hazard" | "projectile" | "terminal" | "holotape"
        | "weather" | "voicetype" | "encounterzone" | "outfit" | "constructibleobject"
        | "component" | "talkingactivator" | "impactdataset" | "soundcategory" | "objectmod"
        | "headpart" | "textureset" | "associationtype" | "lightingtemplate" | "camerashot"
        | "visualeffect" | "shaderparticlegeometry" | "imagespace" => Ok(json!({
            "propertyName": prop.name,
            "Type": "Object",
            "Flags": PROPERTY_EDITED,
            "Value": {
                "Alias": -1,
                "FormID": canonical_vmad_form_id(prop.value.as_ref(), &prop.name)?,
            }
        })),
        "string" => Ok(json!({
            "propertyName": prop.name,
            "Type": "String",
            "Flags": PROPERTY_EDITED,
            "Value": prop.value.as_ref().and_then(|v| v.as_str()).unwrap_or(""),
        })),
        "int" | "integer" => Ok(json!({
            "propertyName": prop.name,
            "Type": "Int32",
            "Flags": PROPERTY_EDITED,
            "Value": prop.value.as_ref().and_then(|v| v.as_i64()).unwrap_or(0),
        })),
        "float" => Ok(json!({
            "propertyName": prop.name,
            "Type": "Float",
            "Flags": PROPERTY_EDITED,
            "Value": prop.value.as_ref().and_then(|v| v.as_f64()).unwrap_or(0.0),
        })),
        "bool" | "boolean" => {
            let truthy = prop
                .value
                .as_ref()
                .map(|v| match v {
                    Value::Bool(b) => *b,
                    Value::String(s) => {
                        matches!(s.trim().to_lowercase().as_str(), "1" | "true" | "yes")
                    }
                    Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                    _ => false,
                })
                .unwrap_or(false);
            Ok(json!({
                "propertyName": prop.name,
                "Type": "Bool",
                "Flags": PROPERTY_EDITED,
                "Value": truthy
            }))
        }
        other if is_compact_standalone_script_type(other) || other.ends_with("_fnvslicecompat") => {
            Ok(json!({
                "propertyName": prop.name,
                "Type": "Object",
                "Flags": PROPERTY_EDITED,
                "Value": {
                    "Alias": -1,
                    "FormID": canonical_vmad_form_id(prop.value.as_ref(), &prop.name)?,
                }
            }))
        }
        other => Err(VmadSynthError(format!(
            "unsupported property type '{other}' for '{}'",
            prop.name
        ))),
    }
}

/// Drops each property `property_payload` cannot encode and returns why, so one bad property costs only itself.
pub fn drop_unbuildable_properties(properties: &mut Vec<ScriptProperty>) -> Vec<String> {
    let mut dropped = Vec::new();
    properties.retain(|property| property_payload(property).map_err(|error| dropped.push(error.0)).is_ok());
    dropped
}

fn is_compact_standalone_script_type(prop_type: &str) -> bool {
    prop_type.rsplit_once("_s_").is_some_and(|(prefix, local)| {
        !prefix.is_empty() && local.len() == 6 && local.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

pub fn reference_alias_script_property(
    name: &str,
    target_quest_form_key: &str,
    alias_id: i32,
) -> Result<ScriptProperty, VmadSynthError> {
    if name.trim().is_empty() || target_quest_form_key.trim().is_empty() || alias_id < 0 {
        return Err(VmadSynthError(
            "ReferenceAlias binding requires a property name, mapped QUST FormKey, and nonnegative alias id"
                .into(),
        ));
    }
    Ok(ScriptProperty {
        name: name.into(),
        prop_type: "ReferenceAlias".into(),
        value: Some(json!({
            "target_quest_form_key": target_quest_form_key,
            "alias_id": alias_id,
        })),
    })
}

fn vmad_base(scripts: Vec<Value>, extra: Option<Map<String, Value>>) -> Value {
    let mut payload = Map::new();
    payload.insert("Version".into(), json!(5));
    payload.insert("Object Format".into(), json!(2));
    payload.insert("Scripts".into(), Value::Array(scripts));
    if let Some(extra_fields) = extra {
        for (k, v) in extra_fields {
            payload.insert(k, v);
        }
    }
    Value::Object(payload)
}

#[derive(Debug, Clone)]
pub struct ScriptBindingIntent {
    pub target_form_key: String,
    pub script_class_name: String,
    pub properties: Vec<ScriptProperty>,
    pub fragment_kind: FragmentKind,
    pub compiled_evidence: CompiledScriptEvidence,
}

pub struct VmadTarget {
    /// FormKey of the target record, in the shape of `TranslatedScript.source_form_key` (e.g. `001234:FNV.esm`).
    pub target_form_key: String,
    /// FormKey of the source SCPT to bind, matched case-insensitively against `TranslatedScript.source_form_key`.
    pub source_scpt_form_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledScriptEvidence {
    pub class_name: String,
    pub relative_pex_path: String,
    pub compiled_success: bool,
}

/// Targets whose source SCPT FormKey matches no translated script are silently skipped.
pub fn build_scpt_vmad_intents(
    vmad_targets: &[VmadTarget],
    translated_scripts: &[super::script_synthesizer::TranslatedScript],
) -> Vec<ScriptBindingIntent> {
    build_scpt_vmad_intents_with_compiled_evidence(vmad_targets, translated_scripts, &[])
        .unwrap_or_default()
}

/// Only scripts with explicit successful compiler evidence get an intent; source generation alone never attaches a VMAD.
pub fn build_scpt_vmad_intents_with_compiled_evidence(
    vmad_targets: &[VmadTarget],
    translated_scripts: &[super::script_synthesizer::TranslatedScript],
    compiled: &[CompiledScriptEvidence],
) -> Result<Vec<ScriptBindingIntent>, VmadSynthError> {
    let mut by_key: std::collections::HashMap<
        String,
        &super::script_synthesizer::TranslatedScript,
    > = std::collections::HashMap::new();
    for script in translated_scripts {
        if script.source_form_key.is_empty() {
            continue;
        }
        by_key.insert(normalize_form_key(&script.source_form_key), script);
    }

    let compiled_classes = compiled
        .iter()
        .filter(|evidence| evidence.compiled_success && !evidence.relative_pex_path.is_empty())
        .map(|evidence| evidence.class_name.to_ascii_lowercase())
        .collect::<std::collections::HashSet<_>>();
    let mut out: Vec<ScriptBindingIntent> = Vec::with_capacity(vmad_targets.len());
    for target in vmad_targets {
        let key = normalize_form_key(&target.source_scpt_form_key);
        let translated = match by_key.get(&key) {
            Some(s) => *s,
            None => continue,
        };
        if !compiled_classes.contains(&translated.script_class_name.to_ascii_lowercase()) {
            continue;
        }
        // A property whose source record was not emitted (skipped with a receipt) stays unfilled: Papyrus reads None,
        // the VMAD form of a nulled reference.
        let properties = translated
            .properties
            .iter()
            .filter_map(|property| {
                Some(ScriptProperty {
                    name: property.papyrus_name.clone(),
                    prop_type: property.papyrus_type.clone(),
                    value: Some(Value::String(property.target_form_key.clone()?)),
                })
            })
            .collect::<Vec<_>>();
        out.push(ScriptBindingIntent {
            target_form_key: target.target_form_key.clone(),
            script_class_name: translated.script_class_name.clone(),
            properties,
            fragment_kind: FragmentKind::Object,
            compiled_evidence: compiled
                .iter()
                .find(|evidence| {
                    evidence
                        .class_name
                        .eq_ignore_ascii_case(&translated.script_class_name)
                        && evidence.compiled_success
                })
                .expect("compiled class set and evidence list must agree")
                .clone(),
        });
    }
    Ok(out)
}

/// Merges into an existing `VirtualMachineAdapter` (or `VMAD`, which is renamed) field, else inserts at index 0 of
/// `fields`. Fails without mutating the record when the intent's script class name is empty.
pub fn attach_vmad_to_record(
    record: &mut Value,
    intent: &ScriptBindingIntent,
) -> Result<(), VmadSynthError> {
    let vmad_payload = synthesize_vmad(intent)?;
    attach_vmad_payload_to_record(record, vmad_payload)
}

/// Merges one VMAD payload into a record without discarding another script or fragment owner attached earlier.
pub fn attach_vmad_payload_to_record(
    record: &mut Value,
    vmad_payload: Value,
) -> Result<(), VmadSynthError> {
    let new_field = json!({ "VirtualMachineAdapter": vmad_payload.clone() });

    let obj = record
        .as_object_mut()
        .ok_or_else(|| VmadSynthError("attach_vmad_to_record: record is not an object".into()))?;
    let fields_entry = obj.entry("fields").or_insert(Value::Array(Vec::new()));
    let fields = fields_entry
        .as_array_mut()
        .ok_or_else(|| VmadSynthError("attach_vmad_to_record: fields is not an array".into()))?;

    // Preserve existing standalone scripts and fragment/alias metadata.
    for slot in fields.iter_mut() {
        let Some(slot_obj) = slot.as_object_mut() else {
            continue;
        };
        if let Some(existing) = slot_obj.get_mut("VirtualMachineAdapter") {
            merge_vmad_payload(existing, vmad_payload)?;
            return Ok(());
        }
        if let Some(mut existing) = slot_obj.remove("VMAD") {
            merge_vmad_payload(&mut existing, vmad_payload)?;
            slot_obj.insert("VirtualMachineAdapter".to_string(), existing);
            return Ok(());
        }
    }
    fields.insert(0, new_field);
    Ok(())
}

fn merge_vmad_payload(existing: &mut Value, incoming: Value) -> Result<(), VmadSynthError> {
    let existing = existing
        .as_object_mut()
        .ok_or_else(|| VmadSynthError("existing VMAD payload is not an object".into()))?;
    let incoming = incoming
        .as_object()
        .ok_or_else(|| VmadSynthError("incoming VMAD payload is not an object".into()))?;
    for (key, value) in incoming {
        if key == "Scripts" {
            let target = existing
                .entry(key.clone())
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .ok_or_else(|| VmadSynthError("existing VMAD Scripts is not an array".into()))?;
            let scripts = value
                .as_array()
                .ok_or_else(|| VmadSynthError("incoming VMAD Scripts is not an array".into()))?;
            for script in scripts {
                let name = script
                    .get("ScriptName")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !target.iter().any(|current| {
                    current
                        .get("ScriptName")
                        .and_then(Value::as_str)
                        .is_some_and(|current| current.eq_ignore_ascii_case(name))
                }) {
                    target.push(script.clone());
                }
            }
        } else {
            existing.insert(key.clone(), value.clone());
        }
    }
    Ok(())
}

fn normalize_form_key(value: &str) -> String {
    value.trim().to_uppercase()
}

pub fn synthesize_vmad(intent: &ScriptBindingIntent) -> Result<Value, VmadSynthError> {
    if intent.script_class_name.is_empty() {
        return Err(VmadSynthError(format!(
            "empty script class name for {}",
            intent.target_form_key
        )));
    }
    validate_compiled_evidence(&intent.script_class_name, &intent.compiled_evidence)?;
    let mut props: Vec<Value> = Vec::new();
    for prop in &intent.properties {
        props.push(property_payload(prop)?);
    }
    let script = json!({
        "ScriptName": intent.script_class_name,
        "Flags": SCRIPT_LOCAL,
        "Properties": props,
    });
    Ok(vmad_base(vec![script], None))
}

pub fn synthesize_topic_info_vmad(
    script_class_name: &str,
    phases: &[InfoFragmentPhase],
    compiled_evidence: &CompiledScriptEvidence,
) -> Result<Value, VmadSynthError> {
    synthesize_topic_info_vmad_with_properties(script_class_name, phases, &[], compiled_evidence)
}

pub fn synthesize_topic_info_vmad_with_properties(
    script_class_name: &str,
    phases: &[InfoFragmentPhase],
    fragment_properties: &[ScriptProperty],
    compiled_evidence: &CompiledScriptEvidence,
) -> Result<Value, VmadSynthError> {
    let phases: Vec<_> = phases.iter().map(|phase| (phase.vmad_flag(), phase.psc_function_name())).collect();
    flagged_fragments_vmad("INFO", script_class_name, &phases, fragment_properties, compiled_evidence)
}

/// FO4 package fragments (vanilla `InstM01RogerEscort` 0A121D): the INFO block layout, flags OnBegin 1 / OnEnd 2 / OnChange 4.
pub fn synthesize_package_vmad(
    script_class_name: &str,
    events: &[super::package::PackageEvent],
    fragment_properties: &[ScriptProperty],
    compiled_evidence: &CompiledScriptEvidence,
) -> Result<Value, VmadSynthError> {
    let events: Vec<_> = events.iter().map(|event| (event.vmad_flag(), event.psc_function_name())).collect();
    flagged_fragments_vmad("PACK", script_class_name, &events, fragment_properties, compiled_evidence)
}

/// The INFO/PACK fragment block: one row per `(flag, function)`, in flag order.
fn flagged_fragments_vmad(
    signature: &str,
    script_class_name: &str,
    phases: &[(u8, &str)],
    fragment_properties: &[ScriptProperty],
    compiled_evidence: &CompiledScriptEvidence,
) -> Result<Value, VmadSynthError> {
    validate_compiled_evidence(script_class_name, compiled_evidence)?;
    if phases.is_empty() {
        return Err(VmadSynthError(format!(
            "{signature} fragment '{script_class_name}' has no source result-script phase"
        )));
    }
    let mut flags = 0_u8;
    let mut fragments = Vec::new();
    for (phase_flag, function_name) in phases {
        if flags & phase_flag != 0 {
            return Err(VmadSynthError(format!(
                "{signature} fragment '{script_class_name}' repeats {function_name}"
            )));
        }
        flags |= phase_flag;
        fragments.push(json!({
            "Unknown": 1,
            "ScriptName": script_class_name,
            "FragmentName": function_name,
        }));
    }
    let mut extra = Map::new();
    extra.insert(
        "Script Fragments".into(),
        json!({
            "Version": 3,
            "Flags": flags,
            "Script": {
                "ScriptName": script_class_name,
                "Flags": SCRIPT_LOCAL,
                "Properties": Value::Array(
            fragment_properties
                .iter()
                .map(property_payload)
                .collect::<Result<Vec<_>, _>>()?,
                ),
            },
            "Fragments": fragments,
        }),
    );
    let mut payload = vmad_base(vec![], Some(extra));
    payload["Version"] = json!(6);
    payload["semantic_type"] = json!(signature);
    Ok(payload)
}

/// FO4 terminal fragments: `Unknown` is 1 on every vanilla row, as on INFO fragments.
pub fn synthesize_terminal_vmad(
    script_class_name: &str,
    fragments: &[super::terminal::TerminalFragment],
    fragment_properties: &[ScriptProperty],
    compiled_evidence: &CompiledScriptEvidence,
) -> Result<Value, VmadSynthError> {
    validate_compiled_evidence(script_class_name, compiled_evidence)?;
    let mut extra = Map::new();
    extra.insert(
        "Script Fragments".into(),
        json!({
            "Version": 3,
            "Script": {
                "ScriptName": script_class_name,
                "Flags": SCRIPT_LOCAL,
                "Properties": fragment_properties.iter().map(property_payload).collect::<Result<Vec<_>, _>>()?,
            },
            "Fragments": fragments.iter().map(|fragment| json!({
                "Fragment Index": fragment.item_id,
                "Unused": 0,
                "Unknown": 1,
                "ScriptName": script_class_name,
                "FragmentName": fragment.function_name,
            })).collect::<Vec<_>>(),
        }),
    );
    let mut payload = vmad_base(vec![], Some(extra));
    payload["Version"] = json!(6);
    payload["semantic_type"] = json!("TERM");
    Ok(payload)
}

#[derive(Debug, Clone)]
pub struct QuestStageFragment {
    pub stage_index: i32,
    pub stage_item_index: u16,
    pub psc_function_name: String,
}

#[derive(Debug, Clone)]
pub struct QuestAliasScriptBinding {
    pub script_class_name: String,
    pub properties: Vec<ScriptProperty>,
}

#[derive(Debug, Clone)]
pub struct QuestAliasBinding {
    pub alias_id: i32,
    pub target_quest_form_key: String,
    pub target_form_key: String,
    pub scripts: Vec<QuestAliasScriptBinding>,
}

#[derive(Debug, Clone)]
pub struct PendingQuestFragmentBinding {
    pub target_form_key: String,
    pub script_class_name: String,
    pub fragments: Vec<QuestStageFragment>,
    pub fragment_properties: Vec<ScriptProperty>,
    pub aliases: Vec<QuestAliasBinding>,
}

#[derive(Debug, Clone)]
pub struct PendingObjectScriptBinding {
    pub target_form_key: String,
    pub script_class_name: String,
    pub properties: Vec<ScriptProperty>,
}

#[derive(Debug, Clone)]
pub struct PendingInfoFragmentBinding {
    pub target_form_key: String,
    pub script_class_name: String,
    pub phases: Vec<InfoFragmentPhase>,
    pub fragment_properties: Vec<ScriptProperty>,
    /// Attach FO4's `VendorInfoScript` ([`attach_vendor_info_script`]).
    pub barter: bool,
}

#[derive(Debug, Clone)]
pub struct PendingTerminalFragmentBinding {
    pub target_form_key: String,
    pub script_class_name: String,
    pub fragments: Vec<super::terminal::TerminalFragment>,
    pub fragment_properties: Vec<ScriptProperty>,
}

#[derive(Debug, Clone)]
pub struct PendingPackageFragmentBinding {
    pub target_form_key: String,
    pub script_class_name: String,
    pub events: Vec<super::package::PackageEvent>,
    pub fragment_properties: Vec<ScriptProperty>,
}

#[derive(Debug, Clone)]
pub struct PendingSceneFragmentBinding {
    pub target_form_key: String,
    pub script_class_name: String,
    pub action_count: usize,
}

pub fn synthesize_quest_vmad(
    script_class_name: &str,
    fragments: &[QuestStageFragment],
    aliases: &[QuestAliasBinding],
    compiled_evidence: &CompiledScriptEvidence,
) -> Result<Value, VmadSynthError> {
    synthesize_quest_vmad_with_properties(
        script_class_name,
        fragments,
        &[],
        aliases,
        compiled_evidence,
    )
}

pub fn synthesize_quest_vmad_with_properties(
    script_class_name: &str,
    fragments: &[QuestStageFragment],
    fragment_properties: &[ScriptProperty],
    aliases: &[QuestAliasBinding],
    compiled_evidence: &CompiledScriptEvidence,
) -> Result<Value, VmadSynthError> {
    validate_compiled_evidence(script_class_name, compiled_evidence)?;
    let fragment_properties = fragment_properties
        .iter()
        .map(property_payload)
        .collect::<Result<Vec<_>, _>>()?;
    let fragment_list: Vec<Value> = fragments
        .iter()
        .map(|f| {
            json!({
                "Quest Stage": f.stage_index,
                "Unknown": 0,
                "Quest Stage Index": f.stage_item_index,
                "Unknown1": 0,
                "ScriptName": script_class_name,
                "FragmentName": f.psc_function_name,
            })
        })
        .collect();

    let alias_list: Vec<Value> = aliases
        .iter()
        .map(|alias| {
            if alias.alias_id < 0 {
                return Err(VmadSynthError(format!(
                    "quest alias {} has a negative alias id",
                    alias.target_form_key
                )));
            }
            if alias.target_quest_form_key.is_empty() || alias.target_form_key.is_empty() {
                return Err(VmadSynthError(format!(
                    "quest alias {} is missing mapped quest/target FormKeys",
                    alias.alias_id
                )));
            }
            let scripts = alias
                .scripts
                .iter()
                .map(|script| {
                    let properties = script
                        .properties
                        .iter()
                        .map(property_payload)
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(json!({
                        "ScriptName": script.script_class_name,
                        "Flags": SCRIPT_LOCAL,
                        "Properties": properties,
                    }))
                })
                .collect::<Result<Vec<_>, VmadSynthError>>()?;
            let form_id = canonical_vmad_form_id(
                Some(&Value::String(alias.target_quest_form_key.clone())),
                "quest alias",
            )?;
            Ok(json!({
                "Object": {
                    "Unused": 0,
                    "Alias": alias.alias_id,
                    "FormID": form_id,
                },
                "Version": 0,
                "Object Format": 2,
                "Alias Scripts": scripts,
            }))
        })
        .collect::<Result<Vec<_>, VmadSynthError>>()?;

    // FO4 only reads the inline script entry below at version 3 and up; older blocks are discarded.
    let mut extra = Map::new();
    extra.insert(
        "Script Fragments".into(),
        json!({
            "Version": 3,
            "Script": {
                "ScriptName": script_class_name,
                "Flags": SCRIPT_LOCAL,
                "Properties": fragment_properties,
            },
            "Fragments": fragment_list,
            "Aliases": alias_list,
        }),
    );
    let mut payload = vmad_base(vec![], Some(extra));
    payload["semantic_type"] = json!("QUST");
    Ok(payload)
}

/// A fragment property bound to its own quest (`FNVSliceCompat`) casts the quest to the property's script, so the
/// quest must carry that script too or the property is None in game.
pub fn attach_self_bound_scripts(payload: &mut Value, quest_form_key: &str, properties: &[ScriptProperty], compiled: impl Fn(&str) -> bool) {
    let Some(scripts) = payload.get_mut("Scripts").and_then(Value::as_array_mut) else { return };
    for property in properties {
        let self_bound = property.value.as_ref().and_then(Value::as_str).is_some_and(|value| value.eq_ignore_ascii_case(quest_form_key));
        let attached = scripts.iter().any(|script| script["ScriptName"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(&property.prop_type)));
        if self_bound && !attached && compiled(&property.prop_type) {
            scripts.push(json!({ "ScriptName": property.prop_type, "Flags": SCRIPT_LOCAL, "Properties": [] }));
        }
    }
}

/// FO4's barter topics run the vanilla `VendorInfoScript` (Fallout4.esm), which shows the speaker's barter menu once the
/// line ends; XDI shows its barter icon for exactly that script.
pub fn attach_vendor_info_script(payload: &mut Value) {
    if let Some(scripts) = payload.get_mut("Scripts").and_then(Value::as_array_mut) {
        scripts.push(json!({ "ScriptName": "VendorInfoScript", "Flags": SCRIPT_LOCAL, "Properties": [] }));
    }
}

/// The scene script with no Begin/End fragments, for the caller to add phase fragments to.
///
/// FO4 has no per-action scene fragments: the SCEN fragment block is OnBegin/OnEnd (popcount of `Flags`) plus Phase
/// Fragments (xEdit `wbVMADFragmentedSCEN`). The caller maps action scripts onto phases, as the Skyrim runtime does, so
/// `action_count > 0` is refused.
pub fn synthesize_scene_vmad(
    script_class_name: &str,
    action_count: usize,
    compiled_evidence: &CompiledScriptEvidence,
) -> Result<Value, VmadSynthError> {
    validate_compiled_evidence(script_class_name, compiled_evidence)?;
    if action_count > 0 {
        return Err(VmadSynthError(format!(
            "SCEN '{script_class_name}' has {action_count} action fragments; FO4 scenes take only Begin/End and phase fragments"
        )));
    }

    let mut extra = Map::new();
    extra.insert(
        "Script Fragments".into(),
        json!({
            "Version": 3,
            "Flags": 0,
            "Script": {
                "ScriptName": script_class_name,
                "Flags": SCRIPT_LOCAL,
                "Properties": [],
            },
            "Fragments": [],
            "Phase Fragments": [],
        }),
    );
    let mut payload = vmad_base(vec![], Some(extra));
    payload["semantic_type"] = json!("SCEN");
    Ok(payload)
}

fn validate_compiled_evidence(
    script_class_name: &str,
    evidence: &CompiledScriptEvidence,
) -> Result<(), VmadSynthError> {
    if !evidence.compiled_success
        || evidence.relative_pex_path.trim().is_empty()
        || !evidence.class_name.eq_ignore_ascii_case(script_class_name)
    {
        return Err(VmadSynthError(format!(
            "script '{script_class_name}' has no matching compiled-success evidence"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Field by field what vanilla `InstM01RogerEscort` (Fallout4.esm 0A121D) carries.
    #[test]
    fn terminal_and_package_vmad_match_the_vanilla_fragment_layout() {
        use super::super::package::PackageEvent;
        let property = ScriptProperty { name: "LucasSimmsRef".into(), prop_type: "Actor".into(), value: Some(json!("1A1B23:FalloutNV.esm")) };
        let all = [PackageEvent::Begin, PackageEvent::End, PackageEvent::Change];
        let vmad = synthesize_package_vmad("PF__04DDDA", &all, std::slice::from_ref(&property), &compiled("PF__04DDDA")).unwrap();
        assert_eq!((vmad["Version"].as_u64(), vmad["Object Format"].as_u64(), vmad["semantic_type"].as_str()), (Some(6), Some(2), Some("PACK")));
        assert_eq!(vmad["Scripts"], json!([]));
        let block = &vmad["Script Fragments"];
        assert_eq!((block["Version"].as_u64(), block["Flags"].as_u64()), (Some(3), Some(7)));
        assert_eq!(block["Script"]["ScriptName"], "PF__04DDDA");
        assert_eq!(block["Script"]["Properties"][0]["propertyName"], "LucasSimmsRef");
        assert_eq!(block["Script"]["Properties"][0]["Type"], "Object");
        let rows: Vec<_> = block["Fragments"].as_array().unwrap().iter().map(|row| (row["Unknown"].as_u64(), row["ScriptName"].as_str(), row["FragmentName"].as_str())).collect();
        assert_eq!(rows, [
            (Some(1), Some("PF__04DDDA"), Some("Fragment_Begin")),
            (Some(1), Some("PF__04DDDA"), Some("Fragment_End")),
            (Some(1), Some("PF__04DDDA"), Some("Fragment_Change")),
        ]);
        let lucas = synthesize_package_vmad("PF__04DDDA", &[PackageEvent::Begin], &[], &compiled("PF__04DDDA")).unwrap();
        assert_eq!(lucas["Script Fragments"]["Flags"], 1);

        {
            let fragments = [crate::terminal::TerminalFragment { item_id: 3, function_name: "Fragment_Terminal_03".into() }];
            let vmad = synthesize_terminal_vmad("TERM__000901", &fragments, &[], &compiled("TERM__000901")).unwrap();
            assert_eq!(vmad["Version"], 6);
            assert_eq!(vmad["semantic_type"], "TERM");
            assert_eq!(vmad["Script Fragments"]["Version"], 3);
            let row = &vmad["Script Fragments"]["Fragments"][0];
            assert_eq!((row["Fragment Index"].as_u64(), row["Unknown"].as_i64(), row["FragmentName"].as_str()), (Some(3), Some(1), Some("Fragment_Terminal_03")));
        }
    }

    fn compiled(class_name: &str) -> CompiledScriptEvidence {
        CompiledScriptEvidence {
            class_name: class_name.into(),
            relative_pex_path: format!("data/Scripts/{class_name}.pex"),
            compiled_success: true,
        }
    }

    #[test]
    fn topic_info_vmad_matches_fo4_fragment_contract_phases_and_properties() {
        {
            let vmad = synthesize_topic_info_vmad(
                "TIF__001234",
                &[InfoFragmentPhase::Begin],
                &compiled("TIF__001234"),
            )
            .unwrap();
            assert_eq!(vmad["Version"], 6);
            assert_eq!(vmad["Object Format"], 2);
            assert_eq!(vmad["Script Fragments"]["Version"], 3);
            assert_eq!(vmad["Script Fragments"]["Flags"], 1);
            assert_eq!(
                vmad["Script Fragments"]["Script"]["ScriptName"],
                "TIF__001234"
            );
            let frags = vmad["Script Fragments"]["Fragments"].as_array().unwrap();
            assert_eq!(frags.len(), 1);
            assert_eq!(frags[0]["Unknown"], 1);
            assert_eq!(frags[0]["FragmentName"], "Fragment_Begin");
        }
        {
            let end = synthesize_topic_info_vmad(
                "TIF__134B9B",
                &[InfoFragmentPhase::End],
                &compiled("TIF__134B9B"),
            )
            .unwrap();
            assert_eq!(end["Script Fragments"]["Flags"], 2);
            assert_eq!(
                end["Script Fragments"]["Fragments"][0]["FragmentName"],
                "Fragment_End"
            );

            let both = synthesize_topic_info_vmad(
                "TIF__001234",
                &[InfoFragmentPhase::Begin, InfoFragmentPhase::End],
                &compiled("TIF__001234"),
            )
            .unwrap();
            assert_eq!(both["Script Fragments"]["Flags"], 3);
            assert_eq!(
                both["Script Fragments"]["Fragments"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
        }
        {
            let vmad = synthesize_topic_info_vmad_with_properties(
                "TIF__130161",
                &[InfoFragmentPhase::Begin],
                &[ScriptProperty {
                    name: "VTechatticup".into(),
                    prop_type: "FNV_FO3_S_11FC64".into(),
                    value: Some(json!("21F935:FalloutNV.esm")),
                }],
                &compiled("TIF__130161"),
            )
            .unwrap();
            let properties = vmad["Script Fragments"]["Script"]["Properties"]
                .as_array()
                .unwrap();
            assert_eq!(properties.len(), 1);
            assert_eq!(properties[0]["propertyName"], "VTechatticup");
            assert_eq!(properties[0]["Type"], "Object");
            assert_eq!(
                properties[0]["Value"]["FormID"]["reference"],
                json!({
                    "plugin": "FalloutNV.esm",
                    "object_id": "21F935"
                })
            );
        }

        {
            let mut vmad = synthesize_topic_info_vmad("TIF__001234", &[InfoFragmentPhase::End], &compiled("TIF__001234")).unwrap();
            attach_vendor_info_script(&mut vmad);
            assert_eq!(vmad["Scripts"][0]["ScriptName"], "VendorInfoScript");
            assert_eq!(vmad["Script Fragments"]["Script"]["ScriptName"], "TIF__001234");
        }
    }

    #[test]
    fn quest_vmad_preserves_fragments_aliases_and_package_properties() {
        {
            let frags = vec![
                QuestStageFragment {
                    stage_index: 10,
                    stage_item_index: 0,
                    psc_function_name: "Fragment_10".into(),
                },
                QuestStageFragment {
                    stage_index: 20,
                    stage_item_index: 2,
                    psc_function_name: "Fragment_20".into(),
                },
            ];
            let aliases = vec![QuestAliasBinding {
                alias_id: 7,
                target_quest_form_key: "201234:Output.esm".into(),
                target_form_key: "202345:Output.esm".into(),
                scripts: Vec::new(),
            }];
            let vmad = synthesize_quest_vmad(
                "QF_B21_001234",
                &frags,
                &aliases,
                &compiled("QF_B21_001234"),
            )
            .unwrap();
            assert_eq!(vmad["Version"], 5);
            let frag_list = vmad["Script Fragments"]["Fragments"].as_array().unwrap();
            assert_eq!(frag_list.len(), 2);
            assert_eq!(frag_list[0]["Quest Stage"], 10);
            assert_eq!(frag_list[1]["FragmentName"], "Fragment_20");
            let aliases = vmad["Script Fragments"]["Aliases"].as_array().unwrap();
            assert_eq!(frag_list[1]["Quest Stage Index"], 2);
            assert_eq!(aliases.len(), 1);
            assert_eq!(aliases[0]["Object"]["Alias"], 7);
            assert_eq!(
                aliases[0]["Object"]["FormID"]["reference"],
                json!({ "plugin": "Output.esm", "object_id": "201234" })
            );
            let alias_json = serde_json::to_string(aliases).unwrap();
            assert!(!alias_json.contains(":-1"));
            assert!(!alias_json.contains("null"));
        }
        {
            let aliases = vec![QuestAliasBinding {
                alias_id: 2,
                target_quest_form_key: "201234:Output.esm".into(),
                target_form_key: "202345:Output.esm".into(),
                scripts: vec![QuestAliasScriptBinding {
                    script_class_name: "B21_TecMineHostageEscapeAlias".into(),
                    properties: vec![ScriptProperty {
                        name: "TecMineHostageEscape".into(),
                        prop_type: "Package".into(),
                        value: Some(json!("209ABC:Output.esm")),
                    }],
                }],
            }];
            let vmad = synthesize_quest_vmad_with_properties(
                "QF_B21_06136D",
                &[],
                &[ScriptProperty {
                    name: "PowerArmorTraining".into(),
                    prop_type: "Perk".into(),
                    value: Some(json!("208FDF:Output.esm")),
                }],
                &aliases,
                &compiled("QF_B21_06136D"),
            )
            .unwrap();
            assert_eq!(
                vmad["Script Fragments"]["Script"]["Properties"][0]["propertyName"],
                "PowerArmorTraining"
            );
            assert_eq!(
                vmad["Script Fragments"]["Aliases"][0]["Alias Scripts"][0]["ScriptName"],
                "B21_TecMineHostageEscapeAlias"
            );
            assert_eq!(
                vmad["Script Fragments"]["Aliases"][0]["Alias Scripts"][0]["Properties"][0]["propertyName"],
                "TecMineHostageEscape"
            );
        }

        {
            let property = |name: &str, prop_type: &str, value: &str| ScriptProperty { name: name.into(), prop_type: prop_type.into(), value: Some(json!(value)) };
            let properties = [
                property("FNVSliceCompat", "FNV_FO3_FnvSliceCompat", "06136D:FalloutNV.esm"),
                property("FreeformPowerArmor", "Quest", "06136D:FalloutNV.esm"),
                property("PowerArmorTraining", "Perk", "058FDF:FalloutNV.esm"),
            ];
            let mut vmad = synthesize_quest_vmad_with_properties("QF_FNV_FO3_06136D", &[], &properties, &[], &compiled("QF_FNV_FO3_06136D")).unwrap();
            let is_script = |class: &str| class.eq_ignore_ascii_case("FNV_FO3_FnvSliceCompat");
            attach_self_bound_scripts(&mut vmad, "06136d:FalloutNV.esm", &properties, is_script);
            attach_self_bound_scripts(&mut vmad, "06136D:FalloutNV.esm", &properties, is_script);
            assert_eq!(vmad["Scripts"], json!([{ "ScriptName": "FNV_FO3_FnvSliceCompat", "Flags": 0, "Properties": [] }]));
        }
    }

    #[test]
    fn synthesize_vmad_encodes_scene_fragments_properties_and_rejects_bad_input() {
        {
            // FO4 SCEN has no action-fragment slot.
            let error = synthesize_scene_vmad("SF_MyScene_001234", 3, &compiled("SF_MyScene_001234")).unwrap_err();
            assert!(error.0.contains("3 action fragments"), "{error}");
        }
        {
            let intent = ScriptBindingIntent {
                target_form_key: "001234:Test.esm".into(),
                script_class_name: "MyScript".into(),
                properties: vec![
                    ScriptProperty {
                        name: "myInt".into(),
                        prop_type: "int".into(),
                        value: Some(json!(42)),
                    },
                    ScriptProperty {
                        name: "myStr".into(),
                        prop_type: "string".into(),
                        value: Some(json!("hello")),
                    },
                ],
                fragment_kind: FragmentKind::Object,
                compiled_evidence: compiled("MyScript"),
            };
            let vmad = synthesize_vmad(&intent).unwrap();
            let scripts = vmad["Scripts"].as_array().unwrap();
            assert_eq!(scripts.len(), 1);
            let props = scripts[0]["Properties"].as_array().unwrap();
            assert_eq!(props.len(), 2);
            assert_eq!(props[0]["Type"], "Int32");
            assert_eq!(props[1]["Type"], "String");
        }
        {
            let intent = ScriptBindingIntent {
                target_form_key: "001234:Test.esm".into(),
                script_class_name: String::new(),
                properties: vec![],
                fragment_kind: FragmentKind::Object,
                compiled_evidence: compiled(""),
            };
            assert!(synthesize_vmad(&intent).is_err());
        }
        {
            let prop = ScriptProperty {
                name: "bad".into(),
                prop_type: "unknown_type".into(),
                value: None,
            };
            assert!(property_payload(&prop).is_err());
        }

        {
            for class in ["Idle", "FormList", "MagicEffect", "ActorBase", "Weapon", "Armor", "Ammo", "Potion", "MiscObject", "EffectShader", "ImageSpaceModifier", "Cell", "WorldSpace", "Location", "Book", "Key", "Door", "Container"] {
                let payload = property_payload(&ScriptProperty { name: "SourceDependency".into(), prop_type: class.into(), value: Some(json!("001234:Output.esm")) }).unwrap();
                assert_eq!(payload["Type"], "Object");
                assert_eq!(payload["Value"]["FormID"]["reference"]["plugin"], "Output.esm");
                assert_eq!(payload["Value"]["FormID"]["reference"]["object_id"], "001234");
            }
        }
    }

    #[test]
    fn written_vmad_reads_back_through_the_fo4_codec_with_edited_properties() {
        use conv_codecs::vmad::Vmad;
        use conv_codecs::{Blob, Game};
        let prop = |name: &str, prop_type: &str, value: Value| ScriptProperty { name: name.into(), prop_type: prop_type.into(), value: Some(value) };
        let intent = ScriptBindingIntent {
            target_form_key: "000800:Out.esm".into(),
            script_class_name: "MyScript".into(),
            properties: vec![
                prop("myInt", "int", json!(42)),
                prop("myFloat", "float", json!(1.5)),
                prop("myBool", "bool", json!(true)),
                prop("myStr", "string", json!("hello")),
                prop("myRef", "objectreference", json!("000801:Fallout4.esm")),
                prop("myAlias", "referencealias", json!({ "target_quest_form_key": "000802:Out.esm", "alias_id": 3 })),
            ],
            fragment_kind: FragmentKind::Object,
            compiled_evidence: compiled("MyScript"),
        };
        let payload = synthesize_vmad(&intent).unwrap();
        let bytes = esp_authoring_core::plugin_runtime::build_vmad_bytes_from_payload(&payload, &["Fallout4.esm".to_string()], "Out.esm").unwrap();
        let Blob::Typed(vmad) = Blob::<Vmad>::decode(&bytes, (Game::Fo4, *b"ACTI")) else { panic!("FO4 codec rejects the written VMAD") };
        let properties = &vmad.scripts[0].properties;
        assert_eq!(properties.len(), 6);
        assert!(properties.iter().all(|p| p.flags == PROPERTY_EDITED), "{properties:?}");
    }

    #[test]
    fn vmad_binding_requires_compile_evidence_and_leaves_unmapped_properties_unfilled() {
        {
            let mut intent = intent("MyScript");
            intent.compiled_evidence.compiled_success = false;
            assert!(synthesize_vmad(&intent).is_err());
            intent.compiled_evidence.compiled_success = true;
            intent.compiled_evidence.class_name = "OtherScript".into();
            assert!(synthesize_vmad(&intent).is_err());
        }
        {
            let scripts = vec![make_translated("Foo", "001ABC:FNV.esm")];
            let targets = vec![VmadTarget {
                target_form_key: "T1:Output.esp".into(),
                source_scpt_form_key: "001ABC:FNV.esm".into(),
            }];
            assert!(build_scpt_vmad_intents(&targets, &scripts).is_empty());
        }
        {
            let mut script = make_translated("Foo", "001ABC:FNV.esm");
            script
                .properties
                .push(super::super::script_synthesizer::TranslatedProperty {
                    source_name: "SomeActor".into(),
                    papyrus_name: "SomeActor".into(),
                    papyrus_type: "Actor".into(),
                    source_form_key: "111111:FNV.esm".into(),
                    target_form_key: None,
                });
            let targets = vec![VmadTarget {
                target_form_key: "T1:Output.esp".into(),
                source_scpt_form_key: "001ABC:FNV.esm".into(),
            }];
            let evidence = vec![CompiledScriptEvidence {
                class_name: "Foo".into(),
                relative_pex_path: "data/Scripts/Foo.pex".into(),
                compiled_success: true,
            }];
            let intents = build_scpt_vmad_intents_with_compiled_evidence(&targets, &[script], &evidence).unwrap();
            assert_eq!(intents.len(), 1);
            assert!(intents[0].properties.is_empty(), "an unmapped property stays unfilled");
        }
    }

    /// Pinned to the ESP writer's output so the shared `conv_codecs::vmad` encoder stays byte-identical.
    #[test]
    fn synthesized_vmads_encode_to_the_pinned_bytes() {
        let prop = |name: &str, prop_type: &str, value: Value| ScriptProperty { name: name.into(), prop_type: prop_type.into(), value: Some(value) };
        let properties = vec![
            prop("myInt", "int", json!(-42)),
            prop("myFloat", "float", json!(1.5)),
            prop("myBool", "bool", json!("yes")),
            prop("myStr", "string", json!("héllo")),
            prop("myRef", "objectreference", json!("000801:Fallout4.esm")),
            prop("myOwn", "quest", json!("000803@Out.esm")),
            prop("myAlias", "referencealias", json!({ "target_quest_form_key": "000802:Out.esm", "alias_id": 3 })),
            ScriptProperty { name: "myNone".into(), prop_type: "actor".into(), value: None },
        ];
        let object = synthesize_vmad(&ScriptBindingIntent {
            target_form_key: "000800:Out.esm".into(),
            script_class_name: "MyScript".into(),
            properties: properties.clone(),
            fragment_kind: FragmentKind::Object,
            compiled_evidence: compiled("MyScript"),
        })
        .unwrap();
        let info = synthesize_topic_info_vmad_with_properties(
            "TIF__001234",
            &[InfoFragmentPhase::End, InfoFragmentPhase::Begin],
            &properties[..2],
            &compiled("TIF__001234"),
        )
        .unwrap();
        let mut quest = synthesize_quest_vmad_with_properties(
            "QF_Q_000900",
            &[
                QuestStageFragment { stage_index: 10, stage_item_index: 0, psc_function_name: "Fragment_Stage_0010_Item_00".into() },
                QuestStageFragment { stage_index: 20, stage_item_index: 1, psc_function_name: "Fragment_Stage_0020_Item_01".into() },
            ],
            &properties[4..6],
            &[QuestAliasBinding {
                alias_id: 2,
                target_quest_form_key: "000900:Out.esm".into(),
                target_form_key: "000901:Out.esm".into(),
                scripts: vec![QuestAliasScriptBinding { script_class_name: "MyAliasScript".into(), properties: properties[..3].to_vec() }],
            }],
            &compiled("QF_Q_000900"),
        )
        .unwrap();
        attach_self_bound_scripts(&mut quest, "000803:Out.esm", &[prop("SelfQuest", "QuestScript", json!("000803:Out.esm"))], |_| true);
        let scene = synthesize_scene_vmad("SF_Scene_000A00", 0, &compiled("SF_Scene_000A00")).unwrap();
        let encode = |payload: &Value| {
            esp_authoring_core::plugin_runtime::build_vmad_bytes_from_payload(payload, &["Fallout4.esm".to_string()], "Out.esm")
                .map(|bytes| hex::encode_upper(bytes))
        };
        assert_eq!(encode(&object).as_deref(), Some("05000200010008004D7953637269707400080005006D79496E740301D6FFFFFF07006D79466C6F617404010000C03F06006D79426F6F6C05010105006D795374720201050068E96C6C6F05006D7952656601010000FFFF0108000005006D794F776E01010000FFFF0308000107006D79416C6961730101000003000208000106006D794E6F6E6501010000FFFF00000000"));
        assert_eq!(encode(&info).as_deref(), Some("06000200000003030B005449465F5F30303132333400020005006D79496E740301D6FFFFFF07006D79466C6F617404010000C03F010B005449465F5F3030313233340C00467261676D656E745F456E64010B005449465F5F3030313233340E00467261676D656E745F426567696E"));
        assert_eq!(encode(&quest).as_deref(), Some("0500020001000B0051756573745363726970740000000302000B0051465F515F30303039303000020005006D7952656601010000FFFF0108000005006D794F776E01010000FFFF030800010A00000000000000000B0051465F515F3030303930301B00467261676D656E745F53746167655F303031305F4974656D5F30301400000001000000000B0051465F515F3030303930301B00467261676D656E745F53746167655F303032305F4974656D5F3031010000000200000900010000020001000D004D79416C69617353637269707400030005006D79496E740301D6FFFFFF07006D79466C6F617404010000C03F06006D79426F6F6C050101"));
        assert_eq!(encode(&scene).as_deref(), Some("05000200000003000F0053465F5363656E655F3030304130300000000000"));
        // A caller's phase fragment, shaped like vanilla Fallout4.esm 01A4DC (`Fragment_Phase_04_End`).
        let mut scene_with_phase = scene.clone();
        scene_with_phase["Script Fragments"]["Phase Fragments"] = json!([{
            "Phase Flag": 2, "Phase Index": 3, "Unknown": 0, "Unknown1": 0, "Unknown2": 1,
            "ScriptName": "SF_Scene_000A00", "FragmentName": "Fragment_Phase_04_End",
        }]);
        let bytes = hex::decode(encode(&scene_with_phase).expect("scene with a phase fragment encodes")).unwrap();
        let Some(conv_codecs::vmad::Vmad { tail: conv_codecs::vmad::Tail::Fragments(conv_codecs::vmad::Fragments::Scen { phases, .. }), .. }) =
            <conv_codecs::vmad::Vmad as conv_codecs::Codec>::parse(&bytes, (conv_codecs::Game::Fo4, *b"SCEN"))
        else {
            panic!("FO4 codec rejects the scene VMAD")
        };
        assert_eq!((phases.len(), phases[0].phase_index, phases[0].fragment_name.as_slice()), (1, 3, b"Fragment_Phase_04_End".as_slice()));
    }

    #[test]
    fn unbuildable_property_is_dropped_alone_with_its_reason() {
        let property = |name: &str, prop_type: &str| ScriptProperty {
            name: name.into(), prop_type: prop_type.into(), value: Some(json!("000D2A:Out.esm")),
        };
        let mut properties = vec![property("Door", "ObjectReference"), property("OVWestSewers03", "NotAType")];
        let dropped = drop_unbuildable_properties(&mut properties);
        assert_eq!(properties.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Door"]);
        assert_eq!(dropped, ["unsupported property type 'notatype' for 'OVWestSewers03'"]);
    }

    #[test]
    fn reference_alias_property_encodes_quest_and_alias_identity() {
        let property =
            reference_alias_script_property("TecMineHostageEscapeData", "21F935:Target.esp", 7)
                .unwrap();
        let payload = property_payload(&property).unwrap();
        let object = &payload["Value"];
        assert_eq!(
            object["FormID"]["reference"],
            json!({ "plugin": "Target.esp", "object_id": "21F935" })
        );
        assert_eq!(object["Alias"], 7);
        assert!(reference_alias_script_property("", "21F935:Target.esp", 7).is_err());
        assert!(reference_alias_script_property("Alias", "21F935:Target.esp", -1).is_err());
    }

    use super::super::script_synthesizer::{PapyrusType, TranslatedScript};

    fn make_translated(class_name: &str, source_form_key: &str) -> TranslatedScript {
        TranslatedScript {
            source_editor_id: "TestScript".into(),
            source_form_key: source_form_key.into(),
            script_class_name: class_name.into(),
            papyrus_type: PapyrusType::ObjectReference,
            psc_text: String::new(),
            properties: Vec::new(),
            package_data_aliases: Vec::new(),
            dedicated_topics: Vec::new(),
            deferred_creature_quest: None,
            compile_status: super::super::script_synthesizer::ScriptCompileStatus::SourceGeneratedPendingCompile,
            terminal_status: super::super::script_synthesizer::ScriptTerminalStatus::SourceGeneratedPendingCompile,
        }
    }

    #[test]
    fn build_intents_pairs_targets_with_scripts_case_insensitively() {
        {
            let scripts = vec![
                make_translated("B21_nv_FooScript", "001234:FNV.esm"),
                make_translated("B21_nv_BarScript", "00ABCD:FNV.esm"),
            ];
            let targets = vec![
                VmadTarget {
                    target_form_key: "BB0001:Output.esp".into(),
                    source_scpt_form_key: "001234:FNV.esm".into(),
                },
                VmadTarget {
                    target_form_key: "BB0002:Output.esp".into(),
                    source_scpt_form_key: "00ABCD:FNV.esm".into(),
                },
            ];
            let evidence = scripts
                .iter()
                .map(|script| CompiledScriptEvidence {
                    class_name: script.script_class_name.clone(),
                    relative_pex_path: format!("data/Scripts/{}.pex", script.script_class_name),
                    compiled_success: true,
                })
                .collect::<Vec<_>>();
            let intents =
                build_scpt_vmad_intents_with_compiled_evidence(&targets, &scripts, &evidence)
                    .unwrap();
            assert_eq!(intents.len(), 2);
            assert_eq!(intents[0].target_form_key, "BB0001:Output.esp");
            assert_eq!(intents[0].script_class_name, "B21_nv_FooScript");
            assert_eq!(intents[1].script_class_name, "B21_nv_BarScript");
            assert!(intents[0].properties.is_empty());
            assert_eq!(intents[0].fragment_kind, FragmentKind::Object);
        }
        {
            let scripts = vec![make_translated("Known", "001234:FNV.esm")];
            let targets = vec![
                VmadTarget {
                    target_form_key: "T1:Output.esp".into(),
                    source_scpt_form_key: "001234:FNV.esm".into(),
                },
                VmadTarget {
                    target_form_key: "T2:Output.esp".into(),
                    source_scpt_form_key: "deadbeef:FNV.esm".into(),
                },
            ];
            let evidence = vec![CompiledScriptEvidence {
                class_name: "Known".into(),
                relative_pex_path: "data/Scripts/Known.pex".into(),
                compiled_success: true,
            }];
            let intents =
                build_scpt_vmad_intents_with_compiled_evidence(&targets, &scripts, &evidence)
                    .unwrap();
            assert_eq!(intents.len(), 1);
            assert_eq!(intents[0].target_form_key, "T1:Output.esp");
        }
        {
            let scripts = vec![make_translated("Foo", "001ABC:FNV.esm")];
            let targets = vec![VmadTarget {
                target_form_key: "T1:Output.esp".into(),
                source_scpt_form_key: "001abc:fnv.esm".into(),
            }];
            let evidence = vec![CompiledScriptEvidence {
                class_name: "Foo".into(),
                relative_pex_path: "data/Scripts/Foo.pex".into(),
                compiled_success: true,
            }];
            let intents =
                build_scpt_vmad_intents_with_compiled_evidence(&targets, &scripts, &evidence)
                    .unwrap();
            assert_eq!(intents.len(), 1);
        }
        {
            let mut script = make_translated("Orphan", "");
            // An empty source_form_key must not index into the matching map.
            script.source_form_key = String::new();
            let scripts = vec![script];
            let targets = vec![VmadTarget {
                target_form_key: "T1:Output.esp".into(),
                source_scpt_form_key: "001234:FNV.esm".into(),
            }];
            let evidence = vec![CompiledScriptEvidence {
                class_name: "Orphan".into(),
                relative_pex_path: "data/Scripts/Orphan.pex".into(),
                compiled_success: true,
            }];
            let intents =
                build_scpt_vmad_intents_with_compiled_evidence(&targets, &scripts, &evidence)
                    .unwrap();
            assert!(intents.is_empty());
        }
    }

    fn intent(class_name: &str) -> ScriptBindingIntent {
        ScriptBindingIntent {
            target_form_key: "T1:Output.esp".into(),
            script_class_name: class_name.into(),
            properties: vec![],
            fragment_kind: FragmentKind::Object,
            compiled_evidence: compiled(class_name),
        }
    }

    #[test]
    fn attach_vmad_inserts_merges_replaces_and_rejects_empty_class() {
        {
            let mut record = json!({
                "fields": [
                    { "EDID": "MyRecord" },
                    { "FULL": "Display Name" },
                ]
            });
            attach_vmad_to_record(&mut record, &intent("Foo")).unwrap();
            let fields = record["fields"].as_array().unwrap();
            assert_eq!(fields.len(), 3);
            assert!(
                fields[0]
                    .as_object()
                    .unwrap()
                    .contains_key("VirtualMachineAdapter")
            );
            assert_eq!(
                fields[1].as_object().unwrap().keys().next().unwrap(),
                "EDID"
            );
        }
        {
            let mut record = json!({
                "fields": [
                    { "EDID": "MyRecord" },
                    { "VirtualMachineAdapter": { "stale": true } },
                    { "FULL": "Display Name" },
                ]
            });
            attach_vmad_to_record(&mut record, &intent("Foo")).unwrap();
            let fields = record["fields"].as_array().unwrap();
            assert_eq!(fields.len(), 3);
            // Same position as the stale entry.
            let new_vmad = &fields[1]["VirtualMachineAdapter"];
            assert_eq!(new_vmad["Version"], 5);
            assert_eq!(new_vmad["stale"], true);
            assert_eq!(new_vmad["Scripts"][0]["ScriptName"], "Foo");
        }
        {
            let mut record = json!({
                "fields": [
                    { "VMAD": { "stale": true } },
                ]
            });
            attach_vmad_to_record(&mut record, &intent("Foo")).unwrap();
            let fields = record["fields"].as_array().unwrap();
            assert!(
                fields[0]
                    .as_object()
                    .unwrap()
                    .contains_key("VirtualMachineAdapter")
            );
            assert!(!fields[0].as_object().unwrap().contains_key("VMAD"));
        }
        {
            let mut record = json!({ "fields": [{ "EDID": "X" }] });
            let original = record.clone();
            let bad_intent = intent("");
            assert!(attach_vmad_to_record(&mut record, &bad_intent).is_err());
            assert_eq!(record, original);
        }
        {
            let mut record = json!({ "form_id": "001234" });
            attach_vmad_to_record(&mut record, &intent("Foo")).unwrap();
            let fields = record["fields"].as_array().unwrap();
            assert_eq!(fields.len(), 1);
            assert!(
                fields[0]
                    .as_object()
                    .unwrap()
                    .contains_key("VirtualMachineAdapter")
            );
        }
    }
}
