//! Oblivion result scripts (quest stage and INFO `SCTX`) to Papyrus fragment function bodies. A result script is a
//! statement list with no block, lowered as the body of one block by the shared GECK parser/lowerer with the native
//! function map. Its symbols are the source's `SCRO` references, each an `Auto Const` property bound to its converted
//! record; a quest whose converted script is known is typed as that script, so TES4 `Quest.variable` reads and writes lower.

use std::collections::{BTreeMap, HashMap};

use fnv_script_native::context::{FnvScriptContext, PropertyKind, SymbolMetadata, TargetMetadata};

#[derive(Debug, Clone)]
pub(super) struct Reference {
    pub editor_id: String,
    pub signature: String,
    pub target_form_key: Option<String>,
    pub quest_script: Option<(String, Vec<(String, &'static str)>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Property {
    pub name: String,
    pub papyrus_type: String,
    pub target_form_key: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct Fragment {
    pub body: Vec<String>,
    pub properties: Vec<Property>,
}

/// FO4 Papyrus type of a referenced TES4 form; types the VMAD writer cannot bind fall back to `Form`.
fn papyrus_type(signature: &str) -> &'static str {
    match signature {
        "ACHR" | "ACRE" => "Actor",
        "REFR" => "ObjectReference",
        "NPC_" | "CREA" => "ActorBase",
        "QUST" => "Quest",
        "GLOB" => "GlobalVariable",
        "FACT" => "Faction",
        "PACK" => "Package",
        "SPEL" => "Spell",
        "DIAL" => "Topic",
        "MISC" => "MiscObject",
        "WEAP" => "Weapon",
        "ARMO" | "CLOT" => "Armor",
        "ALCH" => "Potion",
        "SOUN" => "Sound",
        "EFSH" => "EffectShader",
        "IDLE" => "Idle",
        "MGEF" => "MagicEffect",
        "MESG" => "Message",
        "CELL" => "Cell",
        _ => "Form",
    }
}

/// The complete GECK function map (FO4 Papyrus and Fusion:Geck) with the TES4 entries of `oblivion_functions.yaml` over it.
pub(crate) fn oblivion_function_map() -> Result<fnv_script_native::function_map::FunctionMap, String> {
    let fragments = global_function_entries(|editor_id| editor_id.to_string());
    conv_fnv_scripting::function_map::load_native_function_map_with_overlay(&format!("{OBLIVION_FUNCTIONS}
{fragments}")).map_err(|error| error.to_string())
}

/// TES4 engine state FO4 lacks, kept in the synthesized GLOBs: (function, Papyrus with `{global}`, its EditorID, arg kinds, return kind).
/// shortcut: GetPlayerInSEWorld reads the flag the Shivering Isles gate scripts set, not the worldspace (the condition
/// lowering checks both); add the worldspace test if an SI script reads it outside the gate's flag.
pub(crate) const GLOBAL_FUNCTIONS: &[(&str, &str, &str, &str, &str)] = &[
    ("SetPlayerInSEWorld", "{global}.SetValue({arg0})", "B21_OB_PlayerInSEWorld", "[int]", "void"),
    ("GetPlayerInSEWorld", "({global}.GetValue() != 0)", "B21_OB_PlayerInSEWorld", "[]", "bool"),
    ("ModPCFame", "{global}.Mod({arg0})", "B21_OB_PCFame", "[float]", "void"),
    ("SetPCFame", "{global}.SetValue({arg0})", "B21_OB_PCFame", "[float]", "void"),
    ("GetPCFame", "({global}.GetValue() as Int)", "B21_OB_PCFame", "[]", "int"),
    ("ModPCInfamy", "{global}.Mod({arg0})", "B21_OB_PCInfamy", "[float]", "void"),
    ("SetPCInfamy", "{global}.SetValue({arg0})", "B21_OB_PCInfamy", "[float]", "void"),
    ("GetPCInfamy", "({global}.GetValue() as Int)", "B21_OB_PCInfamy", "[]", "int"),
];

pub(crate) fn global_function_entries(global: impl Fn(&str) -> String) -> String {
    GLOBAL_FUNCTIONS.iter().map(|(name, papyrus, editor_id, args, returns)| {
        format!("{name}:
  papyrus: '{}'
  arg_kinds: {args}
  return_kind: {returns}
", papyrus.replace("{global}", &global(editor_id)))
    }).collect()
}

pub(crate) const OBLIVION_FUNCTIONS: &str = include_str!("oblivion_functions.yaml");

pub(crate) fn oblivion_actor_value_bindings_json() -> serde_json::Value {
    oblivion_actor_value_bindings().map(|bindings| serde_json::json!(bindings)).unwrap_or_default()
}

/// TES4 actor value name (lower case) to its FO4 ActorValue property name; the FNV map plus `oblivion_actor_values.yaml`.
pub(crate) fn oblivion_actor_value_map() -> Result<HashMap<String, String>, String> {
    let mut map = conv_fnv_scripting::function_map::load_native_actor_value_map().map_err(|error| error.to_string())?;
    for (name, binding) in oblivion_actor_value_bindings()? { map.insert(name, binding.0); }
    Ok(map)
}

/// `name: [FO4 property, FO4 AVIF FormKey]`, verified against Fallout4.esm.
fn oblivion_actor_value_bindings() -> Result<HashMap<String, (String, String)>, String> {
    let raw: HashMap<String, (String, String)> = serde_saphyr::from_str(include_str!("oblivion_actor_values.yaml")).map_err(|error| error.to_string())?;
    Ok(raw.into_iter().map(|(name, binding)| (name.to_ascii_lowercase(), binding)).collect())
}

pub(crate) fn actor_value_binding(name: &str) -> Option<(String, String)> {
    if let Some((property, form_key)) = conv_fnv_scripting::actor_value_bindings::native_actor_value_binding(name) {
        return Some((property.into(), form_key.into()));
    }
    oblivion_actor_value_bindings().ok()?.remove(&name.to_ascii_lowercase())
}

fn identifiers(source: &str) -> std::collections::HashSet<String> {
    source.lines().map(|line| line.split(';').next().unwrap_or("")).flat_map(|line| {
        line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|word| !word.is_empty()).map(str::to_ascii_lowercase).collect::<Vec<_>>()
    }).collect()
}

/// A record the remaster renamed, under the name the script still uses (`NDLL0WeaponSword` is `NDLL0WeaponSwordLvl100`):
/// `SCRO` lists the record either way, so it is the one record no word names, for the one name no record has.
pub(super) fn renamed_reference(source: &str, references: &BTreeMap<String, Reference>) -> Option<Reference> {
    const KEYWORDS: [&str; 9] = ["set", "to", "if", "elseif", "else", "endif", "return", "player", "playerref"];
    let used = identifiers(source);
    let mut unnamed = references.iter().filter(|(name, _)| !used.contains(*name));
    let (_, record) = unnamed.next()?;
    if unnamed.next().is_some() { return None; }
    let (functions, actor_values) = (oblivion_function_map().ok()?, oblivion_actor_value_map().ok()?);
    let mut unlisted = source.lines()
        .flat_map(|line| line.split(';').next().unwrap_or("").split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')))
        .filter_map(|word| word.split('.').next())
        .filter(|word| {
            let name = word.to_ascii_lowercase();
            name.starts_with(|c: char| c.is_ascii_alphabetic()) && !KEYWORDS.contains(&name.as_str()) && !references.contains_key(&name)
                && functions.get(word).is_none() && !actor_values.contains_key(&name)
        });
    let name = unlisted.next()?;
    unlisted.all(|other| other.eq_ignore_ascii_case(name)).then(|| Reference { editor_id: name.to_string(), ..record.clone() })
}

/// `extends` is `Quest` or `TopicInfo`; a TopicInfo body's implicit subject is the speaker (`akSpeaker`, declared from the `akSpeakerRef` parameter).
pub(super) fn translate(source: &str, extends: &str, references: &BTreeMap<String, Reference>, mod_prefix: &str) -> Result<Fragment, String> {
    let wrapped = format!("scn OblivionResultScript\nbegin OnInit\n{}\nend\n", source.replace("\r\n", "\n").trim());
    let script = fnv_script_native::parser::parse_script(&wrapped).map_err(|error| format!("parse: {error}"))?;
    let function_map = oblivion_function_map()?;
    let actor_value_map = oblivion_actor_value_map()?;
    let mut target = TargetMetadata::for_extends(extends);
    for player in ["player", "playerref"] {
        target.insert_symbol(player, SymbolMetadata::new("Game.GetPlayer()", "Actor").intrinsic());
    }
    let used = identifiers(source);
    let mut bound = HashMap::new();
    for (editor_id, reference) in references {
        if !used.contains(editor_id) || matches!(editor_id.as_str(), "player" | "playerref") { continue; }
        let (ty, members) = match &reference.quest_script {
            Some((class, variables)) => (class.clone(), variables.as_slice()),
            None => (papyrus_type(&reference.signature).to_string(), &[][..]),
        };
        let mut metadata = SymbolMetadata::new(reference.editor_id.clone(), ty);
        if reference.quest_script.is_some() { metadata = metadata.with_static_record_kind("quest"); }
        for (variable, ty) in members { metadata = metadata.with_typed_member(variable, variable, ty); }
        target.insert_symbol(editor_id, metadata);
        bound.insert(editor_id.clone(), reference);
    }
    // Actor values lower to bare ActorValue property names; bind the verified ones like the SCPT synthesizer does.
    let mut actor_values = Vec::new();
    // A native expression (`B21_IC_AV.Blade()`) needs no property.
    for word in used.iter().filter(|word| !bound.contains_key(*word) && actor_value_map.get(*word).is_some_and(|mapped| !mapped.ends_with("()"))) {
        let (name, form_key) = actor_value_binding(word)
            .ok_or_else(|| format!("actor value {word} has no verified FO4 binding"))?;
        target.insert_symbol(word, SymbolMetadata::new(name.clone(), "ActorValue"));
        actor_values.push(Property { name, papyrus_type: "ActorValue".into(), target_form_key: Some(form_key) });
    }
    let ctx = FnvScriptContext {
        function_map,
        actor_value_map,
        mod_prefix: mod_prefix.to_string(),
        strict: true,
        script_class_name: "OblivionResultScript".into(),
        papyrus_extends: extends.into(),
        target,
    };
    let module = fnv_script_native::lower::lower(&script, &ctx).map_err(|error| format!("lower: {error}"))?;
    if !module.vars.is_empty() { return Err("result script needs script-level state".into()); }
    let text = fnv_script_native::emit::emit_psc(&module);
    let start = text.find("Event OnInit()").ok_or("lowered result script has no body")?;
    let end = text[start..].find("EndEvent").ok_or("lowered result script body is unterminated")? + start;
    let speaker = extends == "TopicInfo";
    let body: Vec<String> = text[start..end].lines().skip(1).map(|line| {
        let line = line.strip_prefix("    ").unwrap_or(line).to_string();
        if speaker { replace_word(&line, "Self", "akSpeaker") } else { line }
    }).filter(|line| !line.trim().is_empty()).collect();
    let mut properties = Vec::new();
    for property in module.properties.iter().filter(|property| property.kind == PropertyKind::ExternalBinding) {
        if let Some(actor_value) = actor_values.iter().find(|actor_value| actor_value.name == property.name) {
            properties.push(actor_value.clone());
            continue;
        }
        let reference = bound.get(&property.name.to_ascii_lowercase()).ok_or_else(|| format!("property {} has no source reference", property.name))?;
        properties.push(Property { name: property.name.clone(), papyrus_type: property.ty.clone(), target_form_key: reference.target_form_key.clone() });
    }
    let body_words = identifiers(&body.join("\n"));
    for (editor_id, reference) in references.iter().filter(|(editor_id, _)| body_words.contains(*editor_id) && !used.contains(*editor_id)) {
        if properties.iter().all(|property: &Property| !property.name.eq_ignore_ascii_case(editor_id)) {
            properties.push(Property { name: reference.editor_id.clone(), papyrus_type: papyrus_type(&reference.signature).into(), target_form_key: reference.target_form_key.clone() });
        }
    }
    for actor_value in actor_values {
        if body_words.contains(&actor_value.name.to_ascii_lowercase()) && !properties.contains(&actor_value) { properties.push(actor_value); }
    }
    Ok(Fragment { body, properties })
}

fn replace_word(line: &str, word: &str, with: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find(word) {
        let before = rest[..at].chars().last();
        let after = rest[at + word.len()..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        out.push_str(&rest[..at]);
        out.push_str(if boundary(before) && boundary(after) { with } else { word });
        rest = &rest[at + word.len()..];
    }
    out.push_str(rest);
    out
}

pub(super) fn merge_properties(into: &mut Vec<Property>, properties: &[Property]) -> Result<(), String> {
    for property in properties {
        match into.iter().find(|existing| existing.name.eq_ignore_ascii_case(&property.name)) {
            Some(existing) if existing != property => return Err(format!("property {} is bound two ways", property.name)),
            Some(_) => {}
            None => into.push(property.clone()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quest(editor_id: &str, target: &str, script: Option<(&str, &[&str])>) -> Reference {
        Reference { editor_id: editor_id.into(), signature: "QUST".into(), target_form_key: Some(target.into()),
            quest_script: script.map(|(class, vars)| (class.into(), vars.iter().map(|v| match v.split_once(':') {
                Some((name, "Int")) => (name.to_string(), "Int"),
                _ => (v.to_string(), "Float"),
            }).collect())) }
    }

    #[test]
    fn info_result_script_runs_on_the_speaker_and_unknown_symbols_fail() {
        let references = BTreeMap::from([("dark05".to_string(), quest("Dark05", "0253BA:Oblivion.esm", None))]);
        let fragment = translate("SetStage Dark05 20\nStartCombat player", "TopicInfo", &references, "B21_OB").unwrap();
        assert!(fragment.body.iter().any(|line| line.contains("akSpeaker")), "{:?}", fragment.body);
        assert!(translate("SetStage Missing 20", "Quest", &references, "B21_OB").is_err());
    }

    #[test]
    fn a_renamed_record_answers_to_the_name_the_script_uses() {
        let record = |editor_id: &str, signature: &str| (editor_id.to_ascii_lowercase(), Reference { editor_id: editor_id.into(), signature: signature.into(),
            target_form_key: Some("000FCA:Oblivion.esm".into()), quest_script: None });
        let mut references = BTreeMap::from([record("NDArmorStandSwordREF", "REFR"), record("NDLL0WeaponSwordLvl100", "LVLI"),
            ("nd00".to_string(), quest("ND00", "FFE445:Oblivion.esm", Some(("B21_OB_S_FFA1E0", &["SwordCarried:Int"]))))]);
        let source = "; player picks up Sword from stand\nset ND00.SwordCarried to 1\nNDArmorStandSwordREF.disable\nplayer.additem NDLL0WeaponSword 1";
        let sword = renamed_reference(source, &references).unwrap();
        assert_eq!((sword.editor_id.as_str(), sword.signature.as_str()), ("NDLL0WeaponSword", "LVLI"));
        assert!(renamed_reference(&format!("{source}\nplayer.additem NDOther 1"), &references).is_none(), "two names could be the record");
        references.insert("ndll0weaponsword".into(), sword);
        let fragment = translate(source, "Quest", &references, "B21_OB").unwrap();
        assert!(fragment.body.contains(&"Game.GetPlayer().AddItem(NDLL0WeaponSword, 1)".to_string()), "{:?}", fragment.body);
        assert!(fragment.properties.iter().any(|p| p.name == "NDLL0WeaponSword" && p.target_form_key.as_deref() == Some("000FCA:Oblivion.esm")), "{:?}", fragment.properties);
    }

    #[test]
    fn scripted_quests_globals_tes4_functions_and_optional_arguments_lower() {
        let mut references = BTreeMap::from([("mq01".to_string(), quest("MQ01", "01E723:Oblivion.esm", Some(("B21_OB_S_0297AD", &["timer", "stage:Int"]))))]);
        assert_eq!(translate("SetStage MQ01 10", "Quest", &references, "B21_OB").unwrap().body, ["MQ01.SetStage(10)"]);
        assert_eq!(translate("set MQ01.stage to 0.5", "Quest", &references, "B21_OB").unwrap().body, ["MQ01.stage = (0.5) as Int"]);
        references.insert("gamedaysPassed".to_ascii_lowercase(), Reference { editor_id: "GameDaysPassed".into(), signature: "GLOB".into(), target_form_key: None, quest_script: None });
        assert_eq!(translate("set MQ01.timer to GameDaysPassed", "Quest", &references, "B21_OB").unwrap().body, ["MQ01.timer = GameDaysPassed.GetValue()"]);
        assert_eq!(translate("PlayGroup Forward 1\nUnlock\nLock", "TopicInfo", &references, "B21_OB").unwrap().body,
            ["akSpeaker.PlayGamebryoAnimation(\"Forward\", 1 != 0)", "akSpeaker.Lock(false)", "If 0 > 0", "akSpeaker.SetLockLevel(0)", "EndIf", "akSpeaker.Lock(true)"]);
        references.insert("b21_ob_pcfame".into(), Reference { editor_id: "B21_OB_PCFame".into(), signature: "GLOB".into(), target_form_key: Some("000801:Oblivion.esm".into()), quest_script: None });
        let fame = translate("ModPCFame 1", "TopicInfo", &references, "B21_OB").unwrap();
        assert_eq!(fame.body, ["B21_OB_PCFame.Mod(1)"]);
        assert_eq!(fame.properties, [Property { name: "B21_OB_PCFame".into(), papyrus_type: "GlobalVariable".into(), target_form_key: Some("000801:Oblivion.esm".into()) }]);
        // Quest variables carry their type: a Float count is cast, an Int one passes (the guild contract rewards).
        references.insert("gold001".into(), Reference { editor_id: "Gold001".into(), signature: "MISC".into(), target_form_key: Some("00000F:Fallout4.esm".into()), quest_script: None });
        assert_eq!(translate("Player.AddItem Gold001 MQ01.stage", "Quest", &references, "B21_OB").unwrap().body, ["Game.GetPlayer().AddItem(Gold001, MQ01.stage)"]);
        references.insert("tgexpelled".into(), quest("TGExpelled", "01E868:Oblivion.esm", Some(("B21_OB_S_01E860", &["PayFine"]))));
        assert_eq!(translate("Player.RemoveItem Gold001 TGExpelled.PayFine\nset TGExpelled.PayFine to TGExpelled.PayFine + 5", "TopicInfo", &references, "B21_OB").unwrap().body,
            ["Game.GetPlayer().RemoveItem(Gold001, (TGExpelled.PayFine as Int))", "TGExpelled.PayFine = (TGExpelled.PayFine + 5)"]);
        for source in ["Player.RemoveAllItems", "StartConversation Player", "ModPCMiscStat 19 1", "EnableFastTravel 1", "Message \"Bounty: %.0f\" MQ01.stage"] {
            let body = translate(source, "TopicInfo", &references, "B21_OB").unwrap().body;
            assert_eq!(body.len(), 1, "{source}: {body:?}");
        }
        let aggression = translate("SetAV Aggression 0", "TopicInfo", &references, "B21_OB").unwrap();
        assert_eq!(aggression.properties, [Property { name: "Aggression".into(), papyrus_type: "ActorValue".into(), target_form_key: Some("0002BC:Fallout4.esm".into()) }], "{:?}", aggression.body);
    }
}
