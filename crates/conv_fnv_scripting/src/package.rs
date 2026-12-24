//! FO3/FNV package event scripts (OnBegin/OnEnd/OnChange `POBA`/`POEA`/`POCA` blocks) as FO4 package fragments. Each
//! block's result script runs through the SCPT lowering with the package's actor as the implicit reference; the block's
//! idle (`INAM`) and topic (`TNAM`) become `PlayIdle`/`Say` on that actor.

use serde_json::Value;

use super::dialogue::{InfoFragmentProperty, decode_script_source};
use super::naming::package_fragment_name;
use super::quest::has_script_code;
use super::script_synthesizer::{PapyrusType, translate_fragment_body};
use super::TranslateError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageEvent {
    Begin,
    End,
    Change,
}

impl PackageEvent {
    fn of_marker(signature: &str) -> Option<Self> {
        match signature {
            "POBA" => Some(Self::Begin),
            "POEA" => Some(Self::End),
            "POCA" => Some(Self::Change),
            _ => None,
        }
    }

    pub fn psc_function_name(self) -> &'static str {
        match self {
            Self::Begin => "Fragment_Begin",
            Self::End => "Fragment_End",
            Self::Change => "Fragment_Change",
        }
    }

    pub fn vmad_flag(self) -> u8 {
        match self {
            Self::Begin => 1,
            Self::End => 2,
            Self::Change => 4,
        }
    }
}

/// The global script the package watchers call (`<prefix>_EvaluatePackage`).
pub fn evaluate_package_class(mod_prefix: &str) -> String {
    format!("{}_EvaluatePackage", crate::naming::class_prefix(mod_prefix))
}

/// What runs after a `set` of a variable a package of this placed actor (`<local hex>:<plugin>`) reads.
pub fn evaluate_package_statement(mod_prefix: &str, placed: &str) -> Option<String> {
    let (local, plugin) = placed.split_once(':')?;
    Some(format!("{}.Of(0x{local}, \"{plugin}\")", evaluate_package_class(mod_prefix)))
}

/// FO4 re-picks an actor's package only on EvaluatePackage. One asked for mid-conversation (a result script of the
/// line being said) waits until the talk is over: the legacy engine never took an actor out of a conversation. An
/// unloaded actor picks its package when it loads.
pub fn evaluate_package_script(mod_prefix: &str) -> String {
    let class = evaluate_package_class(mod_prefix);
    format!(
        "ScriptName {class} Hidden

Function Of(Int aiFormID, String asPlugin) Global
    Actor akActor = Game.GetFormFromFile(aiFormID, asPlugin) as Actor
    If akActor && akActor.Is3DLoaded()
        If akActor.IsInDialogueWithPlayer()
            Var[] args = new Var[1]
            args[0] = akActor
            Utility.CallGlobalFunctionNoWait(\"{class}\", \"AfterTalk\", args)
        Else
            Fusion:Geck.EvaluatePackage(akActor)
        EndIf
    EndIf
EndFunction

Function AfterTalk(Actor akActor) Global
    While akActor.IsInDialogueWithPlayer()
        Utility.Wait(1.0)
    EndWhile
    akActor.EvaluatePackage()
EndFunction
"
    )
}

/// Legacy `PKDT` package type of a Dialogue package (the FO4 force greet).
const LEGACY_DIALOGUE_TYPE: u8 = 15;

const START_CONVERSATION_WATCH: &str = "Var[] watchArgs = new Var[1]\nwatchArgs[0] = akActor\nCallFunctionNoWait(\"WatchConversationEnd\", watchArgs)";

/// A legacy Dialogue package ended with its conversation and ran OnEnd; an FO4 force greet whose conditions still hold
/// stays the actor's package after the talk, so OnEnd (which usually falsifies them) would never run. Once the talk is
/// over and the package is still current, its End runs here; a package FO4 ended itself ran its own End.
const WATCH_CONVERSATION_END: &str = "
Function WatchConversationEnd(Actor akActor)
    Bool talked = False
    While akActor.Is3DLoaded()
        If akActor.IsInDialogueWithPlayer()
            talked = True
        ElseIf talked
            If akActor.GetCurrentPackage() == Self as Package
                Fragment_End(akActor)
                akActor.EvaluatePackage()
            EndIf
            Return
        ElseIf akActor.GetCurrentPackage() != Self as Package
            Return
        EndIf
        Utility.Wait(0.5)
    EndWhile
EndFunction
";

/// The record key the run attaches to an NPC-target Dialogue package (see [`DialogueStart`]).
pub const DIALOGUE_START_KEY: &str = "__dialogue_start";

/// A Dialogue package whose target is a placed NPC or talking activator: the GECK actor walks to the target and starts
/// the package's topic with it. FO4's lowering is a Travel, so its End starts the conversation
/// (`Fusion:Geck.StartConversation`, or `SayToActor` for a talking activator, which is no Actor).
///
/// The guard is one GLOB per package (a Package script is `Const` and keeps no state). With `Once per day` (PKDT 0x400)
/// it holds the game day (+1) the conversation last started; otherwise it is per run (Begin clears it, End starts the
/// conversation only while it is clear). Without `Must complete` (0x04) the GECK could interrupt the package before the
/// actor arrived and FO4 runs End then too, so End starts the conversation only when the actor is within
/// `distance + ARRIVAL_SLACK` of the target.
#[derive(Debug, Clone, PartialEq)]
pub struct DialogueStart {
    pub target: String,
    pub target_is_activator: bool,
    pub topic: String,
    /// The guard GLOB's form key text: the fragment's [`GUARD_PROPERTY`] names it, filled through the VMAD remap.
    pub guard: String,
    pub once_per_day: bool,
    pub must_complete: bool,
    /// PTDT distance: how close the Travel brings the actor.
    pub distance: i32,
}

pub const GUARD_PROPERTY: &str = "DialogueGuard";

/// Units added to the PTDT distance when End also has to prove the actor arrived.
const ARRIVAL_SLACK: i32 = 256;

pub const PKDT_MUST_COMPLETE: u32 = 0x04;
pub const PKDT_ONCE_PER_DAY: u32 = 0x400;

impl DialogueStart {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "target": self.target, "target_is_activator": self.target_is_activator, "topic": self.topic, "guard": self.guard,
            "once_per_day": self.once_per_day, "must_complete": self.must_complete, "distance": self.distance,
        })
    }

    fn of_record(record: &Value) -> Option<Self> {
        let start = record.get(DIALOGUE_START_KEY)?;
        let text = |name: &str| start.get(name).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            target: text("target")?,
            target_is_activator: start.get("target_is_activator").and_then(Value::as_bool).unwrap_or(false),
            topic: text("topic")?,
            guard: text("guard")?,
            once_per_day: start.get("once_per_day").and_then(Value::as_bool).unwrap_or(false),
            must_complete: start.get("must_complete").and_then(Value::as_bool).unwrap_or(false),
            distance: start.get("distance").and_then(Value::as_i64).unwrap_or(0) as i32,
        })
    }

    fn short(key: &str) -> &str {
        key.split(':').next().unwrap_or(key)
    }

    pub fn target_property(&self) -> String {
        format!("DialogueTarget_{}", Self::short(&self.target))
    }

    pub fn topic_property(&self) -> String {
        format!("Topic_{}", Self::short(&self.topic))
    }

    /// Statements at the start of Begin: a new run of the package re-arms the guard (a once-per-day guard is not reset).
    fn begin_lines(&self) -> Option<String> {
        (!self.once_per_day).then(|| format!("{GUARD_PROPERTY}.SetValue(0.0)"))
    }

    fn end_lines(&self) -> String {
        let (target, topic) = (self.target_property(), self.topic_property());
        let arrived = if self.must_complete { String::new() } else { format!(" && akActor.GetDistance({target}) <= {}.0", self.distance.max(0) + ARRIVAL_SLACK) };
        let (stamp, armed) = if self.once_per_day {
            ("Float dialogueDay = ((Utility.GetCurrentGameTime() as Int) + 1) as Float\n".to_string(), format!("{GUARD_PROPERTY}.GetValue() != dialogueDay"))
        } else {
            (String::new(), format!("{GUARD_PROPERTY}.GetValue() == 0.0"))
        };
        let mark = if self.once_per_day { "dialogueDay" } else { "1.0" };
        let call = if self.target_is_activator { format!("SayToActor(akActor, {topic}, {target})") } else { format!("StartConversation(akActor, {target}, {topic})") };
        format!("{stamp}If {target} && {topic} && {armed}{arrived}\n    {GUARD_PROPERTY}.SetValue({mark})\n    Fusion:Geck.{call}\nEndIf")
    }
}

fn is_dialogue_package(record: &Value) -> bool {
    record.get("fields").and_then(Value::as_array).into_iter().flatten()
        .find_map(|field| field.get("PKDT"))
        .and_then(super::quest_ir::raw_bytes)
        .is_some_and(|pkdt| pkdt.get(4) == Some(&LEGACY_DIALOGUE_TYPE))
}

#[derive(Debug, Clone)]
pub struct TranslatedPackage {
    pub source_form_key: String,
    pub fragment_class_name: String,
    pub fragment_psc_text: String,
    pub events: Vec<PackageEvent>,
    pub fragment_properties: Vec<InfoFragmentProperty>,
    /// One `B21 unconverted` reason per statement the lowering kept as a comment.
    pub unconverted: Vec<String>,
    /// A Dialogue package whose End also runs once its conversation is over (`WatchConversationEnd`).
    pub watches_conversation: bool,
    /// An NPC-target Dialogue package whose End starts its conversation ([`DialogueStart`]).
    pub starts_conversation: bool,
}

/// The event scripts of one PACK as a package fragment script; `None` when no event has code, an idle or a topic.
pub fn translate_package_record(record: &Value, mod_prefix: &str, source_form_key: &str) -> Result<Option<TranslatedPackage>, TranslateError> {
    static SELF_REF: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\bSelf\b").unwrap());
    let (mut event, mut bodies, mut properties) = (None, Vec::<(PackageEvent, String)>::new(), Vec::<InfoFragmentProperty>::new());
    let mut append = |event: PackageEvent, line: String| match bodies.iter_mut().find(|(known, _)| *known == event) {
        Some((_, body)) => {
            body.push('\n');
            body.push_str(&line);
        }
        None => bodies.push((event, line)),
    };
    for field in record.get("fields").and_then(Value::as_array).into_iter().flatten() {
        let Some((signature, value)) = field.as_object().and_then(|object| object.iter().next()) else { continue };
        if let Some(marker) = PackageEvent::of_marker(signature) {
            event = Some(marker);
            continue;
        }
        let Some(event) = event else { continue };
        match signature.as_str() {
            "SCTX" => {
                let source = decode_script_source(value)?;
                if !has_script_code(&source) {
                    continue;
                }
                let translated = translate_fragment_body(&source, record, mod_prefix, source_form_key, PapyrusType::Actor);
                for property in translated.properties {
                    if !properties.iter().any(|known| known.name.eq_ignore_ascii_case(&property.papyrus_name)) {
                        properties.push(InfoFragmentProperty { name: property.papyrus_name, papyrus_type: property.papyrus_type, source_form_key: property.source_form_key });
                    }
                }
                append(event, SELF_REF.replace_all(&translated.body, "akActor").into_owned());
            }
            "INAM" | "TNAM" => {
                let Some(key) = value.as_str().filter(|key| !key.starts_with("000000:")) else { continue };
                let (prefix, papyrus_type, call) = if signature == "INAM" { ("Idle", "Idle", "PlayIdle") } else { ("Topic", "Topic", "Say") };
                let name = format!("{prefix}_{}", key.split(':').next().unwrap_or(key));
                if !properties.iter().any(|known| known.name.eq_ignore_ascii_case(&name)) {
                    properties.push(InfoFragmentProperty { name: name.clone(), papyrus_type: papyrus_type.to_string(), source_form_key: key.to_string() });
                }
                append(event, format!("akActor.{call}({name})"));
            }
            _ => {}
        }
    }
    let dialogue_start = DialogueStart::of_record(record);
    if let Some(start) = &dialogue_start {
        let target_type = if start.target_is_activator { "ObjectReference" } else { "Actor" };
        for (name, papyrus_type, key) in [(start.target_property(), target_type, &start.target), (start.topic_property(), "Topic", &start.topic), (GUARD_PROPERTY.to_string(), "GlobalVariable", &start.guard)] {
            if !properties.iter().any(|known| known.name.eq_ignore_ascii_case(&name)) {
                properties.push(InfoFragmentProperty { name, papyrus_type: papyrus_type.to_string(), source_form_key: key.clone() });
            }
        }
        // The conversation starts first: a block's own End statements may re-evaluate the package.
        let mut prefix = |event: PackageEvent, lines: String| match bodies.iter_mut().find(|(known, _)| *known == event) {
            Some((_, body)) => *body = format!("{lines}\n{body}"),
            None => bodies.push((event, lines)),
        };
        prefix(PackageEvent::End, start.end_lines());
        if let Some(lines) = start.begin_lines() {
            prefix(PackageEvent::Begin, lines);
        }
    }
    if bodies.is_empty() {
        return Ok(None);
    }
    let watches_conversation = dialogue_start.is_none() && is_dialogue_package(record) && bodies.iter().any(|(event, _)| *event == PackageEvent::End);
    if watches_conversation {
        match bodies.iter_mut().find(|(event, _)| *event == PackageEvent::Begin) {
            Some((_, body)) => body.push_str(&format!("\n{START_CONVERSATION_WATCH}")),
            None => bodies.push((PackageEvent::Begin, START_CONVERSATION_WATCH.to_string())),
        }
    }
    bodies.sort_by_key(|(event, _)| event.vmad_flag());
    let short_form_id = source_form_key.split(':').next().unwrap_or(source_form_key);
    let class_name = package_fragment_name(mod_prefix, short_form_id);
    let mut psc = format!("ScriptName {class_name} extends Package Hidden Const\n\n");
    for property in &properties {
        psc.push_str(&format!("{} Property {} Auto Const\n", property.papyrus_type, property.name));
    }
    let mut unconverted = Vec::new();
    for (event, body) in &bodies {
        psc.push_str(&format!("\nFunction {}(Actor akActor)\n", event.psc_function_name()));
        for line in body.lines().filter(|line| !line.trim().is_empty()) {
            if let Some(reason) = line.trim().strip_prefix("; ").and_then(|line| line.strip_prefix(fnv_script_native::lower::UNCONVERTED_COMMENT)) {
                unconverted.push(reason.trim().to_string());
            }
            psc.push_str(&format!("    {}\n", line.trim_start()));
        }
        psc.push_str("EndFunction\n");
    }
    if watches_conversation {
        psc.push_str(WATCH_CONVERSATION_END);
    }
    Ok(Some(TranslatedPackage {
        source_form_key: source_form_key.to_string(),
        fragment_class_name: class_name,
        fragment_psc_text: psc,
        events: bodies.iter().map(|(event, _)| *event).collect(),
        fragment_properties: properties,
        unconverted,
        watches_conversation,
        starts_conversation: dialogue_start.is_some(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(fields: Value, symbols: Value, mapped: Value) -> Value {
        json!({"eid": "MS11LucasSayHelloTravel", "signature": "PACK", "fields": fields, "__source_form_symbols": symbols, "__mapped_form_keys": mapped})
    }

    /// Lucas Simms' `MS11LucasSayHelloTravel` (FO3 Megaton, 04DDDA): its OnBegin sets the Greet his ForceGreet
    /// package conditions on (`FNV_FO3_S_18E8D9::Greet_var == 2`), through the same property the SCPT declares.
    fn lucas_say_hello_travel() -> Value {
        let mut pack = record(
            json!([
                {"EDID": "MS11LucasSayHelloTravel"},
                {"POBA": null}, {"INAM": null}, {"SCHR": null}, {"SCDA": null},
                {"SCTX": "set LucasSimmsRef.talking to 1\r\nset LucasSimmsRef.greet to 2\r\nsayTo player MS11LucasSimmsSayToPlayer "},
                {"SCRO": "1A1B23:FalloutNV.esm"}, {"SCRO": "000014:FalloutNV.esm"}, {"SCRO": "03DBCD:FalloutNV.esm"}, {"TNAM": null},
                {"POEA": null}, {"INAM": null}, {"SCHR": null}, {"TNAM": null},
                {"POCA": null}, {"INAM": null}, {"SCHR": null}, {"TNAM": null},
            ]),
            json!({
                "lucassimmsref": {
                    "form_key": "1A1B23:FalloutNV.esm", "signature": "ACHR",
                    "script_form_key": "18E8D9:FalloutNV.esm", "members": ["talking", "greet"],
                    "member_types": {"talking": "Int", "greet": "Int"}
                },
                "player": {"form_key": "000014:FalloutNV.esm", "signature": "ACHR"},
                "ms11lucassimmssaytoplayer": {"form_key": "03DBCD:FalloutNV.esm", "signature": "DIAL"},
            }),
            json!({"1A1B23:FalloutNV.esm": "1A1B23:FalloutNV.esm", "000014:FalloutNV.esm": "000014:Fallout4.esm", "03DBCD:FalloutNV.esm": "03DBCD:FalloutNV.esm"}),
        );
        // What the run attaches: MS11LucasForceGreet (01E95E) reads Greet and talking on 1A1B23, which Lucas runs.
        let evaluate = evaluate_package_statement("FNV_FO3", "1A1B23:FalloutNV.esm").unwrap();
        pack[crate::script_synthesizer::PACKAGE_WATCHERS_KEY] = json!({"18E8D9:FALLOUTNV.ESM|greet": [evaluate], "18E8D9:FALLOUTNV.ESM|talking": [evaluate]});
        pack
    }

    #[test]
    fn lucas_begin_sets_the_greet_and_force_greet_end_runs_when_the_conversation_is_over() {
        let out = translate_package_record(&lucas_say_hello_travel(), "FNV_FO3", "04DDDA:FalloutNV.esm").unwrap().expect("OnBegin has code");
        let psc = &out.fragment_psc_text;
        assert_eq!(out.fragment_class_name, "PF_FNV_FO3_04DDDA");
        assert_eq!(out.events, [PackageEvent::Begin]);
        assert!(psc.starts_with("ScriptName PF_FNV_FO3_04DDDA extends Package Hidden Const\n"), "{psc}");
        assert!(psc.contains("Function Fragment_Begin(Actor akActor)"), "{psc}");
        assert!(psc.contains("as FNV_FO3_S_18E8D9).talking = 1"), "{psc}");
        assert!(psc.contains("as FNV_FO3_S_18E8D9).greet = 2\n    FNV_FO3_EvaluatePackage.Of(0x1A1B23, \"FalloutNV.esm\")\n"), "{psc}");
        assert_eq!(psc.matches("FNV_FO3_EvaluatePackage.Of(").count(), 2, "{psc}");
        assert!(psc.contains(", MS11LucasSimmsSayToPlayer, Game.GetPlayer())"), "{psc}");
        assert!(out.unconverted.is_empty(), "{psc}");
        let names: Vec<_> = out.fragment_properties.iter().map(|p| (p.name.as_str(), p.source_form_key.as_str())).collect();
        assert!(names.contains(&("LucasSimmsRef", "1A1B23:FalloutNV.esm")), "{names:?}");
        assert!(names.contains(&("MS11LucasSimmsSayToPlayer", "03DBCD:FalloutNV.esm")), "{names:?}");

        // MS11LucasForceGreet (01E95E): FO4 keeps the greet running after the talk, so End runs from the watch Begin starts.
        {
            let pack = record(
                json!([
                    {"EDID": "MS11LucasForceGreet"}, {"PKDT": {"encoding": "raw-bytes-hex", "hex": "001000000FCD04CD00000000"}},
                    {"POBA": null}, {"INAM": null}, {"SCHR": null}, {"TNAM": null},
                    {"POEA": null}, {"INAM": null}, {"SCHR": null}, {"SCTX": "set LucasSimmsRef.greet to -1"}, {"SCRO": "1A1B23:FalloutNV.esm"}, {"TNAM": null},
                    {"POCA": null}, {"INAM": null}, {"SCHR": null}, {"TNAM": null},
                ]),
                lucas_say_hello_travel()["__source_form_symbols"].clone(),
                json!({"1A1B23:FalloutNV.esm": "1A1B23:FalloutNV.esm"}),
            );
            let out = translate_package_record(&pack, "FNV_FO3", "01E95E:FalloutNV.esm").unwrap().unwrap();
            let psc = &out.fragment_psc_text;
            assert_eq!(out.events, [PackageEvent::Begin, PackageEvent::End]);
            assert!(psc.contains("Function Fragment_Begin(Actor akActor)\n    Var[] watchArgs = new Var[1]\n    watchArgs[0] = akActor\n    CallFunctionNoWait(\"WatchConversationEnd\", watchArgs)\nEndFunction"), "{psc}");
            assert!(psc.contains("as FNV_FO3_S_18E8D9).greet = -1"), "{psc}");
            assert!(psc.contains("Function WatchConversationEnd(Actor akActor)"), "{psc}");
            // A Travel with an End keeps FO4's own OnEnd.
            assert!(!translate_package_record(&lucas_say_hello_travel(), "FNV_FO3", "04DDDA:FalloutNV.esm").unwrap().unwrap().fragment_psc_text.contains("WatchConversationEnd"));
        }
    }

    const GUARD: &str = "DialogueGuard";
    const GUARD_KEY: &str = "000001:__b21_keyed__:GLOB.dlg_start|fallout3.esm:0854FD";

    /// A Fallout3.esm NPC-target Dialogue package as the deferred lane hands it over.
    fn fo3_dialogue(editor_id: &str, start: DialogueStart) -> Value {
        let mut pack = json!({
            "eid": editor_id, "signature": "PACK",
            "fields": [{"EDID": editor_id}, {"POBA": null}, {"INAM": null}, {"SCHR": null}, {"TNAM": null}, {"POEA": null}, {"INAM": null}, {"SCHR": null}, {"TNAM": null}, {"POCA": null}, {"INAM": null}, {"SCHR": null}, {"TNAM": null}],
            "__source_form_symbols": {}, "__mapped_form_keys": {},
        });
        pack[DIALOGUE_START_KEY] = start.to_json();
        pack
    }

    /// CG03AmataButchConv (0854FD): PKDT 0x1404 is Once per day and Must complete, so the guard is the game day and End
    /// needs no proof the actor arrived.
    #[test]
    fn amata_and_butch_start_their_conversation_once_per_day_when_the_package_ends() {
        let start = DialogueStart { target: "01CE27:Fallout3.esm".into(), target_is_activator: false, topic: "0854F6:Fallout3.esm".into(), guard: GUARD_KEY.into(), once_per_day: 0x1404 & PKDT_ONCE_PER_DAY != 0, must_complete: 0x1404 & PKDT_MUST_COMPLETE != 0, distance: 50 };
        let out = translate_package_record(&fo3_dialogue("CG03AmataButchConv", start), "FO3", "0854FD:Fallout3.esm").unwrap().expect("the conversation start is a fragment");
        let psc = &out.fragment_psc_text;
        assert_eq!(out.events, [PackageEvent::End], "a once-per-day guard is never re-armed by Begin");
        assert!(out.starts_conversation && !out.watches_conversation, "not a force greet: no WatchConversationEnd");
        assert!(psc.contains("Actor Property DialogueTarget_01CE27 Auto Const") && psc.contains("Topic Property Topic_0854F6 Auto Const"), "{psc}");
        let names: Vec<_> = out.fragment_properties.iter().map(|p| (p.name.as_str(), p.papyrus_type.as_str(), p.source_form_key.as_str())).collect();
        assert_eq!(names, [("DialogueTarget_01CE27", "Actor", "01CE27:Fallout3.esm"), ("Topic_0854F6", "Topic", "0854F6:Fallout3.esm"), ("DialogueGuard", "GlobalVariable", GUARD_KEY)]);
        assert!(psc.contains("GlobalVariable Property DialogueGuard Auto Const") && !psc.contains("GetFormFromFile"), "{psc}");
        let expected = format!("Function Fragment_End(Actor akActor)
    Float dialogueDay = ((Utility.GetCurrentGameTime() as Int) + 1) as Float
    If DialogueTarget_01CE27 && Topic_0854F6 && {GUARD}.GetValue() != dialogueDay
    {GUARD}.SetValue(dialogueDay)
    Fusion:Geck.StartConversation(akActor, DialogueTarget_01CE27, Topic_0854F6)
    EndIf
EndFunction");
        assert!(psc.contains(&expected), "{psc}");
        assert!(!psc.contains("GetDistance"), "Must complete: End is the arrival");
    }

    /// MS08ArgueWithAnna (0C81EE, PKDT 0x1000, distance 150) has neither flag.
    #[test]
    fn a_package_without_once_per_day_re_arms_on_begin_and_proves_arrival_unless_it_must_complete() {
        let start = DialogueStart { target: "038DF6:Fallout3.esm".into(), target_is_activator: false, topic: "0C81CF:Fallout3.esm".into(), guard: GUARD_KEY.into(), once_per_day: false, must_complete: false, distance: 150 };
        let out = translate_package_record(&fo3_dialogue("MS08ArgueWithAnna", start), "FO3", "0C81EE:Fallout3.esm").unwrap().unwrap();
        let psc = &out.fragment_psc_text;
        assert_eq!(out.events, [PackageEvent::Begin, PackageEvent::End]);
        assert!(psc.contains(&format!("Function Fragment_Begin(Actor akActor)
    {GUARD}.SetValue(0.0)
EndFunction")), "{psc}");
        assert!(psc.contains(&format!("If DialogueTarget_038DF6 && Topic_0C81CF && {GUARD}.GetValue() == 0.0 && akActor.GetDistance(DialogueTarget_038DF6) <= 406.0
    {GUARD}.SetValue(1.0)
")), "{psc}");
    }

    #[test]
    fn event_idles_and_topics_play_on_the_actor_and_empty_blocks_have_no_fragment() {
        let pack = record(
            json!([{"POBA": null}, {"INAM": "000AAA:FalloutNV.esm"}, {"SCHR": null}, {"TNAM": null}, {"POCA": null}, {"INAM": null}, {"SCHR": null}, {"TNAM": "000BBB:FalloutNV.esm"}]),
            json!({}),
            json!({}),
        );
        let out = translate_package_record(&pack, "B21", "000901:FalloutNV.esm").unwrap().unwrap();
        assert_eq!(out.events, [PackageEvent::Begin, PackageEvent::Change]);
        assert!(out.fragment_psc_text.contains("Function Fragment_Begin(Actor akActor)\n    akActor.PlayIdle(Idle_000AAA)\n"), "{}", out.fragment_psc_text);
        assert!(out.fragment_psc_text.contains("Function Fragment_Change(Actor akActor)\n    akActor.Say(Topic_000BBB)\n"), "{}", out.fragment_psc_text);
        let empty = record(json!([{"POBA": null}, {"INAM": null}, {"SCHR": null}, {"SCTX": "; nothing\r\n"}, {"TNAM": null}]), json!({}), json!({}));
        assert!(translate_package_record(&empty, "B21", "000902:FalloutNV.esm").unwrap().is_none());
    }
}
