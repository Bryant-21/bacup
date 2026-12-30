//! The Skyrim SE script port for `skyrimse:fo4`: every non-engine Skyrim PSC, adapted to FO4 Papyrus and compiled
//! with the run's compiler. Names FO4 already uses take the `conv_rules_skyrim` prefix (the record translation renames
//! their VMAD bindings the same way). Skyrim natives FO4 lacks call `Fusion:Skyrim`; SKSE64 functions call `Fusion:SKSE`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use conv_rules_skyrim::translate::quests::target_script_name;
use conv_translate::default::hand::{SKYRIM_ACTOR_VALUES, SKYRIM_SKILLS, skyrim_actor_value_target, skyrim_runtime_actor_value_editor_id};
use papyrus_core::ast::{EventDef, FunctionDef, ScriptNode, Stmt};
use papyrus_core::decompiler::{DecompileOptions, decompile};
use serde_json::{Value, json};

use super::skse_map;
use super::skyrim_papyrus::{build_loose_index, decode_psc, skyrim_type_for_fo4};

pub const COMPAT_SCRIPT: &str = "B21_SkyrimCompat";
pub const FUSION_SCRIPT: &str = "Fusion:Skyrim";
pub const SKSE_SCRIPT: &str = "Fusion:SKSE";
/// SKSE functions without an implementation; one script cannot hold them all.
pub const SKSE_MISSING_SCRIPT: &str = "Fusion:SKSEMissing";

const RENAMES: &[(&str, &str)] = &[
    ("registerforsleep", "RegisterForPlayerSleep"),
    ("unregisterforsleep", "UnregisterForPlayerSleep"),
    ("haslos", "HasDetectionLOS"),
];

/// Skyrim registrations → `Fusion:Skyrim.<Name>(object, args…)`. Skyrim registers the form, alias or effect and
/// repeats until unregistered; FO4's are per script and one-shot, so the events re-arm through [`REARMS`].
const REGISTRATIONS: &[(&str, &str)] = &[
    ("registerforupdate", "RegisterForUpdate"),
    ("registerforsingleupdate", "RegisterForSingleUpdate"),
    ("unregisterforupdate", "UnregisterForUpdate"),
    ("registerforupdategametime", "RegisterForUpdateGameTime"),
    ("registerforsingleupdategametime", "RegisterForSingleUpdateGameTime"),
    ("unregisterforupdategametime", "UnregisterForUpdateGameTime"),
    ("registerforlos", "RegisterForLOS"),
    ("registerforsinglelosgain", "RegisterForSingleLOSGain"),
    ("registerforsingleloslost", "RegisterForSingleLOSLost"),
    ("unregisterforlos", "UnregisterForLOSEvents"),
    // Skyrim's take no arguments (every stat); FO4's namesakes take one stat.
    ("registerfortrackedstatsevent", "RegisterForTrackedStats"),
    ("unregisterfortrackedstatsevent", "UnregisterForTrackedStats"),
];

/// (event, FO4 signature, prelude): a converted update or LOS event re-arms its repeating registration
/// first (`{0}`, `{1}` are the event's parameters).
const REARMS: &[(&str, &str, &str)] = &[
    ("OnTimer", "Int aiTimerID", "Fusion:Skyrim.RearmUpdate(Self, {0})"),
    ("OnTimerGameTime", "Int aiTimerID", "Fusion:Skyrim.RearmUpdate(Self, {0})"),
    ("OnGainLOS", "ObjectReference akViewer, ObjectReference akTarget", "Fusion:Skyrim.RearmLOS(Self, {0}, {1}, True)"),
    ("OnLostLOS", "ObjectReference akViewer, ObjectReference akTarget", "Fusion:Skyrim.RearmLOS(Self, {0}, {1}, False)"),
];

/// Skyrim events FO4 never sends → the nearest one it does, for a scope without a handler of its own for that one. FO4
/// also refuses a script whose state handles an event its empty state lacks, and every script that names its type.
const UNSENT_EVENTS: &[(&str, Option<&str>)] = &[
    ("OnTrigger", Some("OnTriggerEnter")),
    ("OnTrapHit", Some("OnTrapHitStart")),
    ("OnAttachedToCell", None),
    ("OnDetachedFromCell", None),
    ("OnWardHit", None),
];

/// Words FO4 Papyrus reserves that Skyrim scripts use as names (a `var` variable, `State Default`): they
/// take a `B21_` prefix, and `GoToState` names follow. shortcut: a property so named would lose its VMAD
/// binding (vanilla Skyrim has none); rename the record's property too if a mod needs it.
const FO4_KEYWORDS: &[&str] = &[
    "var", "default", "is", "struct", "endstruct", "group", "endgroup", "const", "mandatory", "betaonly", "debugonly", "collapsed",
    "collapsedonref", "collapsedonbase", "customevent",
];

/// FO4 ScriptObject functions a Skyrim script may declare for itself (DLC2SoulStealScript's `StartTimer()`):
/// FO4 rejects the mismatched override, so the script's own take a `B21_` prefix and its calls follow.
const FO4_SCRIPTOBJECT_FUNCTIONS: &[&str] = &["StartTimer", "CancelTimer", "StartTimerGameTime", "CancelTimerGameTime"];

/// Skyrim actor-value functions (by string name) → FO4's (by `ActorValue`); the first argument is wrapped.
const AV_RENAMES: &[(&str, &str)] = &[
    ("getav", "GetValue"),
    ("getactorvalue", "GetValue"),
    ("setav", "SetValue"),
    ("setactorvalue", "SetValue"),
    ("modav", "ModValue"),
    ("modactorvalue", "ModValue"),
    ("damageav", "DamageValue"),
    ("damageactorvalue", "DamageValue"),
    ("restoreav", "RestoreValue"),
    ("restoreactorvalue", "RestoreValue"),
    ("getbaseav", "GetBaseValue"),
    ("getbaseactorvalue", "GetBaseValue"),
    ("getavpercentage", "GetValuePercentage"),
    ("getactorvaluepercentage", "GetValuePercentage"),
];

const FUSION_GLOBALS: &[(&str, &str)] = &[
    ("Game", "EnablePlayerControls"), ("Game", "DisablePlayerControls"), ("Game", "EnableFastTravel"), ("Game", "TeachWord"),
    ("Game", "UnlockWord"), ("Game", "IsWordUnlocked"), ("Game", "SetBeastForm"), ("Game", "AddHavokBallAndSocketConstraint"),
    ("Game", "RemoveHavokConstraints"), ("Game", "SetHudCartMode"), ("Game", "SendWereWolfTransformation"), ("Game", "ShowLimitedRaceMenu"),
    ("Game", "GetSunPositionX"), ("Game", "GetSunPositionY"), ("Game", "GetSunPositionZ"), ("Game", "SetSunGazeImageSpaceModifier"),
    ("Game", "IsPlayerSungazing"), ("Game", "CalculateFavorCost"), ("Game", "SetAllowFlyingMountLandingRequests"),
    // FO4 has AddAchievement too, but its ids are FO4's Steam achievements.
    ("Game", "AddAchievement"),
    ("Debug", "ToggleCollisions"), ("Debug", "ToggleMenus"), ("Debug", "ToggleAI"), ("Debug", "TakeScreenshot"), ("Debug", "DebugChannelNotify"),
];

/// Skyrim `Game` progression natives → the runtime globals that implement them (Fusion:Skyrim, Northern Fables).
const GAME_PROGRESSION: &[(&str, &str, &str)] = &[
    ("IncrementSkill", "Fusion:Skyrim", "IncrementSkill"),
    ("IncrementSkillBy", "Fusion:Skyrim", "IncrementSkill"),
    ("AddPerkPoints", "B21_NF_Progression", "AddPerkPoints"),
];

/// Member functions FO4 lacks or changed: `Fusion:Skyrim.<Name>(object, args…)`. The count is the fewest arguments
/// that need it (FO4 runs the shorter `SetVehicle`, `GetEquippedWeapon` and `RemoveAllItems` calls); named
/// arguments always go to Fusion, whose parameters keep Skyrim's names.
const FUSION_MEMBERS: &[(&str, usize)] = &[
    ("AddShout", 0), ("RemoveShout", 0), ("EquipShout", 0), ("UnequipShout", 0), ("GetEquippedShout", 0), ("ShowGiftMenu", 0),
    ("SetVoiceRecoveryTime", 0), ("GetVoiceRecoveryTime", 0), ("SetDontMove", 0), ("SetAllowFlyingEx", 0),
    ("SendVampirismStateChanged", 0), ("SendLycanthropyStateChanged", 0), ("GetEquippedArmorInSlot", 0), ("GetWarmthRating", 0),
    ("KeepOffsetFromActor", 0), ("ClearKeepOffsetFromActor", 0), ("SetExpressionOverride", 0),
    ("GetReaction", 0), ("SetReaction", 0), ("ModReaction", 0), ("IsContainerEmpty", 0), ("GetAllItemsCount", 0),
    ("MoveToInteractionLocation", 0), ("RemoveAllStolenItems", 0), ("SetContainerAllowStolenItems", 0), ("Preload", 0), ("Unload", 0),
    ("SetVehicle", 1), ("GetEquippedWeapon", 1), ("RemoveAllItems", 3), ("SetMotionType", 0),
];

#[derive(Debug, Default)]
pub struct PortReport {
    /// Target script names written to `Scripts/Source/User`.
    pub ported: Vec<String>,
    /// Engine scripts (native or empty hidden types) left to FO4.
    pub engine: usize,
    /// (script, reason) for sources that did not parse.
    pub unparsed: Vec<(String, String)>,
    /// Lower-cased `Fusion:Skyrim` function → (calls, scripts calling it) in the ported scripts.
    pub fusion_calls: BTreeMap<String, (usize, usize)>,
}

impl PortReport {
    fn tally_fusion_calls(&mut self, text: &str) {
        let prefix = format!("{FUSION_SCRIPT}.");
        let mut seen = HashSet::new();
        for (at, _) in text.match_indices(&prefix) {
            let rest = &text[at + prefix.len()..];
            let name = rest[..rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len())].to_ascii_lowercase();
            let counts = self.fusion_calls.entry(name.clone()).or_default();
            counts.0 += 1;
            counts.1 += usize::from(seen.insert(name));
        }
    }
}

/// The `Fusion:Skyrim` functions in `library` (`Fusion/Skyrim.psc`) that are still gaps: stubs, which do
/// nothing or return a constant, and shortcuts, whose doc says `shortcut:`. Lower-cased name → kind.
pub fn fusion_gaps(library: &str) -> BTreeMap<String, &'static str> {
    let Some(script) = papyrus_core::parser::parse_script(library).ast else { return BTreeMap::new() };
    let gap = |f: &papyrus_core::ast::FunctionDef| {
        let constant = match f.body.as_slice() {
            [] => true,
            [Stmt::ReturnStmt { value, .. }] => value.as_ref().is_none_or(|v| matches!(v, papyrus_core::ast::Expr::LiteralExpr { .. })),
            _ => false,
        };
        if constant { Some("stub") } else { f.docstring.contains("shortcut:").then_some("shortcut") }
    };
    script.functions.iter().filter(|f| !f.is_native).filter_map(|f| Some((f.name.to_ascii_lowercase(), gap(f)?))).collect()
}

fn pos() -> Value {
    json!({"line": 0, "col": 0, "end_line": 0, "end_col": 0})
}

fn name_expr(name: &str) -> Value {
    json!({"node": "NameExpr", "name": name, "pos": pos()})
}

fn dot_call(object: Value, method: &str, args: Vec<Value>) -> Value {
    let arg_names = vec![Value::Null; args.len()];
    json!({"node": "DotCallExpr", "object": object, "method": method, "args": args, "arg_names": arg_names, "pos": pos()})
}

fn param(name: &str, ty: &str) -> Value {
    json!({"name": name, "type": ty, "default": null, "pos": pos()})
}

fn lookup<'a>(table: &'a [(&str, &'a str)], name: &str) -> Option<&'a str> {
    let lower = name.to_ascii_lowercase();
    table.iter().find(|(from, _)| *from == lower).map(|(_, to)| *to)
}

fn fusion_call(function: &str, object: Option<Value>, mut args: Vec<Value>, mut names: Vec<Value>) -> Value {
    names.resize(args.len(), Value::Null);
    if let Some(object) = object {
        args.insert(0, object);
        names.insert(0, Value::Null);
    }
    json!({"node": "DotCallExpr", "object": name_expr(FUSION_SCRIPT), "method": function, "args": args, "arg_names": names, "pos": pos()})
}

/// The SKSE function a call names ([`skse_map`]): (target, whether the object is its first argument). A
/// script-qualified call (`StringUtil.Split(...)`, or unqualified under an `Import`) takes the SKSE global. Any other
/// call by an SKSE member's name takes the member unless a ported script declares that name: the one nearest the
/// object's type ([`RECEIVER`]) taking that many arguments, or what [`skse_map::Member::untyped`] allows.
fn skse_target(method: &str, object: Option<&Value>, args: usize, receiver: Option<&str>, scope: &RewriteScope) -> Option<(&'static str, bool)> {
    let lower = method.to_ascii_lowercase();
    let global = |script: &str| skse_map::GLOBALS.iter().find(|(s, f, _)| s.eq_ignore_ascii_case(script) && *f == lower).map(|(.., t)| *t);
    let script_name = object
        .filter(|o| o["node"] == "NameExpr")
        .and_then(|o| o["name"].as_str())
        .filter(|n| !scope.declared.contains(&n.to_ascii_lowercase()) && !["self", "parent"].contains(&n.to_ascii_lowercase().as_str()));
    match (object, script_name) {
        (_, Some(script)) => return global(script).map(|t| (t, false)),
        (None, _) => {
            if let Some(target) = scope.imports.iter().find_map(|s| global(s)) {
                return Some((target, false));
            }
        }
        _ => {}
    }
    if scope.user_functions.contains(&lower) {
        return None;
    }
    let members = || skse_map::MEMBERS.iter().filter(|m| m.name == lower);
    if let Some(chain) = receiver.and_then(|ty| skyrim_type_chain(ty, scope.parents)) {
        let member = chain.iter().find_map(|ty| members().find(|m| m.script == ty))?;
        return (member.arity.0..=member.arity.1).contains(&args).then_some((member.target, true));
    }
    members().find(|m| m.untyped.is_some_and(|counts| counts.is_empty() || counts.contains(&args))).map(|m| (m.target, true))
}

/// Skyrim's vanilla parents the SKSE member types need, for a run whose sources lack Skyrim's own scripts; every
/// other type an SKSE member is declared on extends Form.
const SKYRIM_PARENTS: &[(&str, &str)] = &[
    ("actor", "objectreference"),
    ("objectreference", "form"),
    ("referencealias", "alias"),
    ("locationalias", "alias"),
    ("soulgem", "miscobject"),
    ("miscobject", "form"),
    ("flora", "activator"),
    ("activator", "form"),
];

/// A lower-cased Skyrim type and its ancestors, when they reach a root (Form, Alias, ActiveMagicEffect); empty
/// for an array or a primitive, which have no SKSE members; `None` when the ancestry is unknown.
fn skyrim_type_chain(ty: &str, parents: &HashMap<String, String>) -> Option<Vec<String>> {
    if ty.ends_with("[]") || ["int", "float", "bool", "string", "var"].contains(&ty) {
        return Some(Vec::new());
    }
    let mut chain = vec![ty.to_owned()];
    loop {
        let last = chain.last()?;
        if ["form", "alias", "activemagiceffect"].contains(&last.as_str()) {
            return Some(chain);
        }
        let next = parents.get(last).cloned().or_else(|| {
            let builtin = SKYRIM_PARENTS.iter().find(|(t, _)| t == last).map(|(_, p)| *p);
            builtin.or_else(|| skse_map::MEMBERS.iter().any(|m| m.script == last).then_some("form")).map(str::to_owned)
        })?;
        if chain.contains(&next) {
            return None;
        }
        chain.push(next);
    }
}

const RECEIVER: &str = "b21_receiver";

/// Marks every call with its object's Skyrim type ([`RECEIVER`]) where the script states it: `Self`, `Parent`, a
/// property, variable, parameter, local, cast, or an element of one of those arrays. A local declared twice with
/// different types stays unknown.
fn annotate_receivers(tree: &mut Value, own: &str, parent: Option<&str>) {
    fn typed(defs: &Value) -> impl Iterator<Item = (String, String)> + '_ {
        defs.as_array().into_iter().flatten().filter_map(|d| Some((d["name"].as_str()?.to_ascii_lowercase(), d["type"].as_str()?.to_ascii_lowercase())))
    }
    fn locals(v: &Value, out: &mut HashMap<String, String>) {
        match v {
            Value::Array(items) => items.iter().for_each(|i| locals(i, out)),
            Value::Object(map) => {
                if v["node"] == "LocalVarStmt"
                    && let (Some(name), Some(ty)) = (v["name"].as_str(), v["type"].as_str())
                {
                    let ty = ty.to_ascii_lowercase();
                    out.entry(name.to_ascii_lowercase()).and_modify(|t| if *t != ty { t.clear() }).or_insert(ty);
                }
                map.values().for_each(|c| locals(c, out));
            }
            _ => {}
        }
    }
    fn expr_type(e: &Value, vars: &HashMap<String, String>, own: Option<&str>, parent: Option<&str>) -> Option<String> {
        match e["node"].as_str()? {
            "NameExpr" => match e["name"].as_str()?.to_ascii_lowercase().as_str() {
                "self" => own.map(str::to_owned),
                "parent" => parent.map(str::to_owned),
                name => vars.get(name).filter(|t| !t.is_empty()).cloned(),
            },
            "CastExpr" => e["target_type"].as_str().map(str::to_ascii_lowercase),
            "ArrayAccessExpr" => expr_type(&e["array"], vars, own, parent)?.strip_suffix("[]").map(str::to_owned),
            _ => None,
        }
    }
    fn mark(v: &mut Value, vars: &HashMap<String, String>, own: Option<&str>, parent: Option<&str>) {
        let receiver = match v["node"].as_str() {
            Some("DotCallExpr") => expr_type(&v["object"], vars, own, parent),
            Some("CallExpr") => own.map(str::to_owned),
            _ => None,
        };
        match v {
            Value::Array(items) => items.iter_mut().for_each(|i| mark(i, vars, own, parent)),
            Value::Object(map) => {
                map.values_mut().for_each(|c| mark(c, vars, own, parent));
                if let Some(ty) = receiver {
                    map.insert(RECEIVER.into(), json!(ty));
                }
            }
            _ => {}
        }
    }
    fn walk(v: &mut Value, script_vars: &HashMap<String, String>, own: &str, parent: Option<&str>) {
        match v {
            Value::Array(items) => items.iter_mut().for_each(|i| walk(i, script_vars, own, parent)),
            Value::Object(map) if map.contains_key("params") && map.get("body").is_some_and(Value::is_array) => {
                let mut vars = script_vars.clone();
                vars.extend(typed(&map["params"]));
                locals(&map["body"], &mut vars);
                let own = (map.get("is_global") != Some(&Value::Bool(true))).then_some(own);
                mark(map.get_mut("body").unwrap(), &vars, own, parent);
            }
            Value::Object(map) => map.values_mut().for_each(|c| walk(c, script_vars, own, parent)),
            _ => {}
        }
    }
    let script_vars: HashMap<String, String> = typed(&tree["properties"]).chain(typed(&tree["variables"])).collect();
    let (own, parent) = (own.to_ascii_lowercase(), parent.map(str::to_ascii_lowercase));
    for key in ["functions", "events", "states", "properties"] {
        walk(&mut tree[key], &script_vars, &own, parent.as_deref());
    }
}

/// `Fusion:SKSE.<target>(object, args…)` (`Fusion:SKSEMissing` for a `missing:` target), or for a `glue:` target the
/// glue function in the script itself.
fn skse_call(target: &'static str, object: Option<Value>, mut args: Vec<Value>, mut names: Vec<Value>, glue: &mut BTreeSet<&'static str>) -> Value {
    let Some(function) = target.strip_prefix("glue:") else {
        let (script, function) = target.strip_prefix("missing:").map_or((SKSE_SCRIPT, target), |f| (SKSE_MISSING_SCRIPT, f));
        let mut call = fusion_call(function, object, args, names);
        call["object"] = name_expr(script);
        return call;
    };
    glue.insert(function);
    names.resize(args.len(), Value::Null);
    if let Some(object) = object {
        args.insert(0, object);
        names.insert(0, Value::Null);
    }
    json!({"node": "CallExpr", "function": function, "args": args, "arg_names": names, "pos": pos()})
}

fn is_name(v: &Value, name: &str) -> bool {
    v["node"] == "NameExpr" && v["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))
}

fn is_string(v: &Value, text: &str) -> bool {
    v["node"] == "LiteralExpr" && v["type"] == "string" && v["value"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(text))
}

fn int_literal(n: i64) -> Value {
    json!({"node": "LiteralExpr", "value": n, "type": "int", "pos": pos()})
}

fn compat_av(name: Value) -> Value {
    dot_call(name_expr(COMPAT_SCRIPT), "AV", vec![name])
}

/// Whether `<script>.<method>` is a `Game` / `Debug` global rewritten here, so an unqualified call to it
/// under `Import <script>` is too.
fn rewrites_global(script: &str, method: &str) -> bool {
    FUSION_GLOBALS.iter().any(|(s, f)| *s == script && f.eq_ignore_ascii_case(method))
        || (script == "Game" && (method.eq_ignore_ascii_case("GetForm") || GAME_PROGRESSION.iter().any(|(name, ..)| name.eq_ignore_ascii_case(method))))
        || (script == "Debug" && method.eq_ignore_ascii_case("SendAnimationEvent"))
}

/// Skyrim scripts' property names for a race, beside its editor ID.
const RACE_PROPERTY_NAMES: &[(&str, &str)] = &[("altmer", "highelfrace"), ("bosmer", "woodelfrace"), ("dunmer", "darkelfrace"), ("orsimer", "orcrace")];

/// `X.GetRace() == NordRace` holds for every human once the humanoid races share FO4's, so it tests the race's marker
/// too (`markers`: each race's marker by lower-cased editor ID). A script that calls `SetRace` stays whole.
fn rewrite_race_tests(tree: &mut Value, markers: &HashMap<String, u32>, output_plugin: &str) {
    fn any(v: &Value, test: &mut impl FnMut(&Value) -> bool) -> bool {
        test(v)
            || match v {
                Value::Array(items) => items.iter().any(|i| any(i, test)),
                Value::Object(map) => map.values().any(|c| any(c, test)),
                _ => false,
            }
    }
    fn called<'a>(v: &'a Value) -> &'a str {
        v["method"].as_str().or(v["function"].as_str()).unwrap_or_default()
    }
    type Locals = HashMap<String, Option<Value>>;
    fn resolved<'a>(e: &'a Value, locals: &'a Locals) -> &'a Value {
        let local = if e["node"] == "NameExpr" { e["name"].as_str() } else { None };
        local.and_then(|name| locals.get(&name.to_ascii_lowercase())?.as_ref()).unwrap_or(e)
    }
    fn actor_of(v: &Value, locals: &Locals) -> Option<Value> {
        let v = resolved(v, locals);
        if !called(v).eq_ignore_ascii_case("GetRace") {
            return None;
        }
        if v["node"] == "CallExpr" {
            return Some(name_expr("Self"));
        }
        let base = resolved(&v["object"], locals);
        if base["node"] == "DotCallExpr" && ["GetActorBase", "GetLeveledActorBase"].iter().any(|name| called(base).eq_ignore_ascii_case(name)) {
            return Some(base["object"].clone());
        }
        (v[RECEIVER] != "actorbase").then(|| v["object"].clone())
    }
    fn set_once(v: &Value, out: &mut Locals) {
        let name = match v["node"].as_str() {
            Some("LocalVarStmt") => v["name"].as_str(),
            Some("AssignStmt") => v["target"]["name"].as_str(),
            _ => None,
        };
        if let Some(name) = name {
            out.entry(name.to_ascii_lowercase()).and_modify(|value| *value = None).or_insert_with(|| Some(v["value"].clone()));
        }
        match v {
            Value::Array(items) => items.iter().for_each(|i| set_once(i, out)),
            Value::Object(map) => map.values().for_each(|c| set_once(c, out)),
            _ => {}
        }
    }
    fn rewrite(v: &mut Value, locals: &Locals, markers: &HashMap<String, u32>, output_plugin: &str) {
        match v {
            Value::Array(items) => items.iter_mut().for_each(|i| rewrite(i, locals, markers, output_plugin)),
            Value::Object(map) => map.values_mut().for_each(|c| rewrite(c, locals, markers, output_plugin)),
            _ => return,
        }
        let negated = v["op"] == "!=";
        if v["node"] != "BinaryExpr" || !(negated || v["op"] == "==") {
            return;
        }
        let marker = |e: &Value| {
            let name = match e["node"].as_str()? {
                "NameExpr" => e["name"].as_str()?,
                "DotExpr" => e["member"].as_str()?,
                _ => return None,
            }
            .to_ascii_lowercase();
            markers.get(lookup(RACE_PROPERTY_NAMES, &name).unwrap_or(&name)).copied()
        };
        let test = [("left", "right"), ("right", "left")].into_iter().find_map(|(a, r)| Some((actor_of(&v[a], locals)?, v[r].clone(), marker(&v[r])?)));
        let Some((actor, race, marker)) = test else { return };
        let plugin = json!({"node": "LiteralExpr", "value": output_plugin, "type": "string", "pos": pos()});
        let call = dot_call(name_expr(COMPAT_SCRIPT), "IsRace", vec![actor, race, int_literal(marker.into()), plugin]);
        *v = if negated { json!({"node": "UnaryExpr", "op": "!", "operand": call, "pos": pos()}) } else { call };
    }
    fn walk(v: &mut Value, markers: &HashMap<String, u32>, output_plugin: &str) {
        match v {
            Value::Array(items) => items.iter_mut().for_each(|i| walk(i, markers, output_plugin)),
            Value::Object(map) if map.contains_key("params") && map.get("body").is_some_and(Value::is_array) => {
                let mut locals = Locals::new();
                set_once(&map["body"], &mut locals);
                rewrite(map.get_mut("body").unwrap(), &locals, markers, output_plugin);
            }
            Value::Object(map) => map.values_mut().for_each(|c| walk(c, markers, output_plugin)),
            _ => {}
        }
    }
    if markers.is_empty() || any(tree, &mut |v| called(v).eq_ignore_ascii_case("SetRace")) {
        return;
    }
    for key in ["functions", "events", "states", "properties"] {
        walk(&mut tree[key], markers, output_plugin);
    }
}

fn fo4_type(ty: &str) -> String {
    let mapped = skyrim_type_for_fo4(ty);
    let base = mapped.trim_end_matches("[]");
    match target_script_name(base) {
        Some(target) => format!("{target}{}", &mapped[base.len()..]),
        None => mapped,
    }
}

struct RewriteScope<'a> {
    /// Lower-cased names the script declares (never natives or script names).
    declared: HashSet<String>,
    imports: HashSet<String>,
    /// The plugin the Skyrim records keep their ids in.
    output_plugin: &'a str,
    /// Lower-cased function names every ported script declares: never SKSE members.
    user_functions: &'a HashSet<String>,
    parents: &'a HashMap<String, String>,
}

fn rewrite_calls(value: &mut Value, scope: &RewriteScope, glue: &mut BTreeSet<&'static str>) {
    let (declared, imports, output_plugin) = (&scope.declared, &scope.imports, scope.output_plugin);
    match value {
        Value::Array(items) => items.iter_mut().for_each(|v| rewrite_calls(v, scope, glue)),
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                match child {
                    Value::String(text) if matches!(key.as_str(), "parent" | "type" | "return_type" | "target_type" | "element_type") => {
                        *text = fo4_type(text);
                    }
                    other => rewrite_calls(other, scope, glue),
                }
            }
        }
        _ => return,
    }
    let node = value["node"].as_str().unwrap_or_default().to_owned();
    match node.as_str() {
        "NameExpr" => {
            let name = value["name"].as_str().unwrap_or_default();
            if !declared.contains(&name.to_ascii_lowercase())
                && let Some(target) = target_script_name(name)
            {
                value["name"] = json!(target);
            }
        }
        // Skyrim's compiler clamps an integer literal to Int (DLC1ChaurusCocoonScript's 10000000000 is 0x7FFFFFFF in its PEX).
        "LiteralExpr" if value["type"] == "int" => {
            if let Some(n) = value["value"].as_i64() {
                value["value"] = json!(n.clamp(i32::MIN.into(), i32::MAX.into()));
            }
        }
        "DotCallExpr" | "CallExpr" => {
            let method_key = if node == "CallExpr" { "function" } else { "method" };
            let receiver_type = value.as_object_mut().and_then(|m| m.remove(RECEIVER)).and_then(|r| r.as_str().map(str::to_owned));
            let method = value[method_key].as_str().unwrap_or_default().to_owned();
            let lower = method.to_ascii_lowercase();
            // The script's own functions: an unqualified call to one is never a Skyrim native.
            let own_function = node == "CallExpr" && declared.contains(&lower);
            let object = if node == "DotCallExpr" {
                Some(value["object"].clone())
            } else if own_function {
                None
            } else {
                ["Game", "Debug"].into_iter().find(|s| imports.contains(&s.to_ascii_lowercase()) && rewrites_global(s, &method)).map(name_expr)
            };
            let mut args: Vec<Value> = value["args"].as_array().cloned().unwrap_or_default();
            let names: Vec<Value> = value["arg_names"].as_array().cloned().unwrap_or_default();
            let own_call = own_function || (object.as_ref().is_some_and(|o| is_name(o, "Self")) && declared.contains(&lower));
            if own_call && FO4_SCRIPTOBJECT_FUNCTIONS.iter().any(|f| f.eq_ignore_ascii_case(&method)) {
                value[method_key] = json!(format!("B21_{method}"));
                return;
            }
            if let Some(object) = &object {
                if let Some((_, function)) = FUSION_GLOBALS.iter().find(|(script, f)| is_name(object, script) && f.eq_ignore_ascii_case(&method)) {
                    *value = fusion_call(function, None, args, names);
                    return;
                }
                if is_name(object, "Game")
                    && let Some((name, script, function)) = GAME_PROGRESSION.iter().find(|(name, ..)| name.eq_ignore_ascii_case(&method))
                {
                    // The progression headers come from PEX, which keeps no defaults: pass IncrementSkill's count.
                    if *name == "IncrementSkill" && args.len() == 1 {
                        args.push(json!({"node": "LiteralExpr", "value": 1, "type": "int", "pos": pos()}));
                    }
                    *value = dot_call(name_expr(script), function, args);
                    return;
                }
                // A Skyrim.esm id keeps its object id in the output plugin; FO4's GetForm would read Fallout4.esm.
                if is_name(object, "Game")
                    && method.eq_ignore_ascii_case("GetForm")
                    && !output_plugin.is_empty()
                    && args.len() == 1
                    && args[0]["type"] == "int"
                    && args[0]["value"].as_i64().is_some_and(|id| (0x800..0x0100_0000).contains(&id))
                {
                    let plugin = json!({"node": "LiteralExpr", "value": output_plugin, "type": "string", "pos": pos()});
                    *value = dot_call(name_expr("Game"), "GetFormFromFile", vec![args.remove(0), plugin]);
                    return;
                }
                if is_name(object, "Debug") && method.eq_ignore_ascii_case("SendAnimationEvent") && args.len() == 2 {
                    let event = args.pop().unwrap();
                    *value = dot_call(args.pop().unwrap(), "PlayAnimation", vec![event]);
                    return;
                }
            }
            // Skyrim scripts call their update events; FO4 has timer events instead.
            let timer_event = match lower.as_str() {
                "onupdate" => Some("OnTimer"),
                "onupdategametime" => Some("OnTimerGameTime"),
                _ => None,
            };
            if let Some(event) = timer_event.filter(|_| args.is_empty()) {
                value[method_key] = json!(event);
                value["args"] = json!([int_literal(0)]);
                value["arg_names"] = json!([null]);
                return;
            }
            let receiver = || object.clone().filter(|o| !is_name(o, "Parent")).unwrap_or_else(|| name_expr("Self"));
            if !own_function
                && let Some(function) = lookup(REGISTRATIONS, &method)
                && (args.is_empty() || !function.ends_with("TrackedStats"))
            {
                *value = fusion_call(function, Some(receiver()), args, names);
                return;
            }
            match lower.as_str() {
                _ if own_function => {}
                // Skyrim's ForceActorValue sets the current value through the permanent modifier.
                "forceav" | "forceactorvalue" if args.len() == 2 => {
                    let amount = args.pop().unwrap();
                    let av = compat_av(args.pop().unwrap());
                    *value = dot_call(name_expr(COMPAT_SCRIPT), "ForceAV", vec![receiver(), av, amount]);
                    return;
                }
                "getactorvaluemax" | "getavmax" if args.len() == 1 => {
                    *value = fusion_call("GetValueMax", Some(receiver()), vec![compat_av(args.remove(0))], Vec::new());
                    return;
                }
                "isinfaction" if args.len() == 1 => {
                    *value = dot_call(name_expr(COMPAT_SCRIPT), "IsInFaction", vec![receiver(), args.remove(0)]);
                    return;
                }
                // Skyrim's InventoryWeight actor value (FO4 has none) is the carried weight.
                "getav" | "getactorvalue" if args.len() == 1 && is_string(&args[0], "InventoryWeight") => {
                    *value = fusion_call("GetInventoryWeight", Some(receiver()), Vec::new(), Vec::new());
                    return;
                }
                "gotostate" => {
                    if let Some(state) = value["args"].get_mut(0).filter(|a| a["type"] == "string")
                        && let Some(name) = state["value"].as_str().filter(|n| FO4_KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(n)))
                    {
                        state["value"] = json!(format!("B21_{name}"));
                    }
                    return;
                }
                _ => {}
            }
            if !own_function
                && let Some((function, _)) = FUSION_MEMBERS
                    .iter()
                    .find(|(f, min)| f.eq_ignore_ascii_case(&method) && (args.len() >= *min || names.iter().any(|n| !n.is_null())))
            {
                *value = fusion_call(function, Some(object.unwrap_or_else(|| name_expr("Self"))), args, names);
                return;
            }
            if !own_call && let Some((target, with_object)) = skse_target(&method, object.as_ref(), args.len(), receiver_type.as_deref(), scope) {
                *value = skse_call(target, with_object.then(receiver), args, names, glue);
                return;
            }
            if let Some(renamed) = lookup(AV_RENAMES, &method) {
                if let Some(first) = value["args"].get_mut(0) {
                    *first = dot_call(name_expr(COMPAT_SCRIPT), "AV", vec![first.take()]);
                }
                value[method_key] = json!(renamed);
            } else if let Some(renamed) = lookup(RENAMES, &method) {
                value[method_key] = json!(renamed);
            }
        }
        _ => {}
    }
}

fn adapt_event(event: &mut Value) {
    let name = event["name"].as_str().unwrap_or_default().to_ascii_lowercase();
    let Some(params) = event["params"].as_array_mut() else { return };
    match (name.as_str(), params.len()) {
        ("onupdate", 0) => {
            event["name"] = json!("OnTimer");
            event["params"] = json!([param("aiTimerID", "Int")]);
        }
        ("onupdategametime", 0) => {
            event["name"] = json!("OnTimerGameTime");
            event["params"] = json!([param("aiTimerID", "Int")]);
        }
        ("onobjectequipped", 2) => event["name"] = json!("OnItemEquipped"),
        ("onobjectunequipped", 2) => event["name"] = json!("OnItemUnequipped"),
        ("onbeginstate", 0) => params.push(param("asOldState", "String")),
        ("onendstate", 0) => params.push(param("asNewState", "String")),
        ("onhit", 7) => {
            params.insert(0, param("akB21Target", "ObjectReference"));
            params.push(param("asB21Material", "String"));
        }
        ("onmagiceffectapply", 2) => params.insert(0, param("akB21Target", "ObjectReference")),
        ("onsleepstart", 2) => {
            event["name"] = json!("OnPlayerSleepStart");
            event["params"].as_array_mut().unwrap().push(param("akB21Bed", "ObjectReference"));
        }
        ("onsleepstop", 1) => {
            event["name"] = json!("OnPlayerSleepStop");
            event["params"].as_array_mut().unwrap().push(param("akB21Bed", "ObjectReference"));
        }
        ("ongainlos" | "onlostlos", 2) if params[0]["type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("Actor")) => {
            let viewer = params[0]["name"].as_str().unwrap_or("akViewer").to_owned();
            params[0] = param("akB21Viewer", "ObjectReference");
            let cast = json!({"node": "CastExpr", "expr": name_expr("akB21Viewer"), "target_type": "Actor", "pos": pos()});
            let local = json!({"node": "LocalVarStmt", "name": viewer, "type": "Actor", "value": cast, "pos": pos()});
            if let Some(body) = event["body"].as_array_mut() {
                body.insert(0, local);
            }
        }
        _ => {}
    }
}

/// Lower-cased names of every property, variable, parameter and local: never script names.
fn declared_names(value: &Value, out: &mut HashSet<String>) {
    match value {
        Value::Array(items) => items.iter().for_each(|v| declared_names(v, out)),
        Value::Object(map) => {
            let is_decl = map.contains_key("type") && map.get("node").is_none_or(|n| n == "LocalVarStmt");
            if is_decl && let Some(name) = map.get("name").and_then(Value::as_str) {
                out.insert(name.to_ascii_lowercase());
            }
            map.values().for_each(|v| declared_names(v, out));
        }
        _ => {}
    }
}

fn own_functions(tree: &Value) -> Vec<String> {
    let states = tree["states"].as_array().into_iter().flatten().flat_map(|s| s["functions"].as_array().into_iter().flatten());
    tree["functions"].as_array().into_iter().flatten().chain(states).filter_map(|f| f["name"].as_str()).map(str::to_ascii_lowercase).collect()
}

fn nested(stmt: &Value) -> impl Iterator<Item = &Value> {
    let clauses = stmt["elseif_clauses"].as_array().into_iter().flatten().map(|c| &c["body"]);
    std::iter::once(&stmt["body"]).chain(clauses).chain(std::iter::once(&stmt["else_body"]))
}

fn count_locals(body: &Value, out: &mut HashMap<String, usize>) {
    for stmt in body.as_array().into_iter().flatten() {
        if stmt["node"] == "LocalVarStmt" && let Some(name) = stmt["name"].as_str() {
            *out.entry(name.to_ascii_lowercase()).or_default() += 1;
        }
        nested(stmt).for_each(|b| count_locals(b, out));
    }
}

/// Adds to `early` the `locals` an expression reads out of FO4's scope (`seen`: the locals in scope).
fn note_reads(expr: &Value, locals: &HashMap<String, usize>, seen: &HashSet<String>, early: &mut BTreeSet<String>) {
    match expr {
        Value::Array(items) => items.iter().for_each(|v| note_reads(v, locals, seen, early)),
        Value::Object(map) => {
            if expr["node"] == "NameExpr"
                && let Some(name) = expr["name"].as_str().map(str::to_ascii_lowercase)
                && locals.contains_key(&name)
                && !seen.contains(&name)
            {
                early.insert(name);
            }
            map.values().for_each(|v| note_reads(v, locals, seen, early));
        }
        _ => {}
    }
}

/// FO4 scopes a local to its block, from its declaration on.
fn early_locals(body: &Value, locals: &HashMap<String, usize>, in_scope: &HashSet<String>, early: &mut BTreeSet<String>) {
    let mut seen = in_scope.clone();
    for stmt in body.as_array().into_iter().flatten() {
        for key in ["condition", "expr", "target", "value"] {
            note_reads(&stmt[key], locals, &seen, early);
        }
        if stmt["node"] == "LocalVarStmt" && let Some(name) = stmt["name"].as_str() {
            seen.insert(name.to_ascii_lowercase());
        }
        for clause in stmt["elseif_clauses"].as_array().into_iter().flatten() {
            note_reads(&clause["condition"], locals, &seen, early);
        }
        nested(stmt).for_each(|b| early_locals(b, locals, &seen, early));
    }
}

/// Removes the declaration of local `name` (an assignment when it has a value): (its name, its type).
fn take_declaration(body: &mut Value, name: &str) -> Option<(String, Value)> {
    let stmts = body.as_array_mut()?;
    if let Some(i) = stmts.iter().position(|s| s["node"] == "LocalVarStmt" && s["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))) {
        let declared = (stmts[i]["name"].as_str().unwrap_or(name).to_owned(), stmts[i]["type"].take());
        match stmts[i]["value"].take() {
            Value::Null => drop(stmts.remove(i)),
            value => stmts[i] = json!({"node": "AssignStmt", "target": name_expr(&declared.0), "op": "=", "value": value, "pos": pos()}),
        }
        return Some(declared);
    }
    stmts.iter_mut().filter_map(Value::as_object_mut).find_map(|stmt| {
        stmt.iter_mut().find_map(|(key, child)| match key.as_str() {
            "body" | "else_body" => take_declaration(child, name),
            "elseif_clauses" => child.as_array_mut()?.iter_mut().find_map(|c| take_declaration(c.get_mut("body")?, name)),
            _ => None,
        })
    })
}

/// What the FO4 compiler needs of a function declaration Skyrim's accepted: a parameter after a defaulted one gets
/// a default too (CarriageSystemScript's `Travel(int iDestination = -1, Actor pDriver)`), and a ScriptObject
/// function name of FO4's takes a `B21_` prefix.
fn adapt_declaration(function: &mut Value) {
    if let Some(name) = function["name"].as_str().filter(|n| FO4_SCRIPTOBJECT_FUNCTIONS.iter().any(|f| f.eq_ignore_ascii_case(n))) {
        function["name"] = json!(format!("B21_{name}"));
    }
    let mut defaulted = false;
    for param in function["params"].as_array_mut().into_iter().flatten() {
        if !param["default"].is_null() {
            defaulted = true;
        } else if defaulted {
            let (value, ty) = match param["type"].as_str().unwrap_or_default().to_ascii_lowercase().as_str() {
                "int" => (json!(0), "int"),
                "float" => (json!(0.0), "float"),
                "bool" => (json!(false), "bool"),
                "string" => (json!(""), "string"),
                _ => (Value::Null, "none"),
            };
            param["default"] = json!({"node": "LiteralExpr", "value": value, "type": ty, "pos": pos()});
        }
    }
}

/// Skyrim locals live for the whole function, so a script can read one above its declaration or outside its
/// block (FO4's compiler says it is undefined). Such a local is declared once at the top of the function and its
/// declaration becomes an assignment.
fn hoist_early_locals(function: &mut Value) {
    let mut locals = HashMap::new();
    count_locals(&function["body"], &mut locals);
    let params: HashSet<String> = function["params"].as_array().into_iter().flatten().filter_map(|p| p["name"].as_str()).map(str::to_ascii_lowercase).collect();
    let mut early = BTreeSet::new();
    early_locals(&function["body"], &locals, &params, &mut early);
    for name in early.into_iter().filter(|n| locals[n] == 1) {
        let Some(body) = function.get_mut("body") else { return };
        if let Some((name, ty)) = take_declaration(body, &name) {
            body.as_array_mut().unwrap().insert(0, json!({"node": "LocalVarStmt", "name": name, "type": ty, "value": null, "pos": pos()}));
        }
    }
}

/// Engine scripts stay FO4's: Skyrim declares natives in them, or they are empty form types (hidden, or
/// a bare `Extends Form` whose decompiled header lost `Hidden`, like `Static`). An empty hidden script on any
/// other parent is a fragment script whose fragments were deleted: records still bind it.
fn is_engine_script(script: &ScriptNode) -> bool {
    let native = script.functions.iter().chain(script.states.iter().flat_map(|s| &s.functions)).any(|f| f.is_native);
    let hidden = script.flags.iter().any(|f| f.eq_ignore_ascii_case("hidden"));
    let empty = script.functions.is_empty()
        && script.events.is_empty()
        && script.properties.is_empty()
        && script.variables.is_empty()
        && script.states.iter().all(|s| s.functions.is_empty() && s.events.is_empty());
    let bare_form = script.parent.as_deref().is_some_and(|p| p.eq_ignore_ascii_case("form"));
    let form_type = script.parent.as_deref().is_some_and(|p| ["activator", "keyword", "miscobject"].iter().any(|t| p.eq_ignore_ascii_case(t)));
    native || (empty && (bare_form || (hidden && form_type)))
}

/// Skyrim source the FO4 grammar rejects, made FO4 Papyrus: [`FO4_KEYWORDS`] used as names take a `B21_` prefix
/// (strings and comments stay), and a statement that is only a number (which does nothing) goes away.
fn prepare_source(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(c) = rest.chars().next() {
        let skip = match c {
            ';' if rest.starts_with(";/") => rest.find("/;").map_or(rest.len(), |end| end + 2),
            ';' => rest.find('\n').unwrap_or(rest.len()),
            '{' => rest.find('}').map_or(rest.len(), |end| end + 1),
            '"' => {
                let (mut end, mut escaped) = (rest.len(), false);
                for (i, ch) in rest.char_indices().skip(1) {
                    if !escaped && (ch == '"' || ch == '\n') {
                        end = i + 1;
                        break;
                    }
                    escaped = ch == '\\' && !escaped;
                }
                end
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let len = rest.find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == ':')).unwrap_or(rest.len());
                if FO4_KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(&rest[..len])) {
                    out.push_str("B21_");
                }
                len
            }
            c => c.len_utf8(),
        };
        out.push_str(&rest[..skip]);
        rest = &rest[skip..];
    }
    let mut continued = false;
    let mut kept = String::with_capacity(out.len());
    for line in out.split_inclusive('\n') {
        let code = line.split(';').next().unwrap_or_default();
        let number = code.trim().trim_start_matches('-');
        let is_number = number.starts_with(|ch: char| ch.is_ascii_digit())
            && (number.parse::<f64>().is_ok() || number.get(2..).is_some_and(|hex| number[..2].eq_ignore_ascii_case("0x") && !hex.is_empty() && hex.chars().all(|ch| ch.is_ascii_hexdigit())));
        kept.push_str(if is_number && !continued { &line[code.len()..] } else { line });
        continued = code.trim_end().ends_with('\\');
    }
    kept
}

fn parse(source: &str) -> Result<ScriptNode, String> {
    let parsed = papyrus_core::parser::parse_script(&prepare_source(source));
    match parsed.ast {
        Some(ast) if parsed.errors.is_empty() => Ok(ast),
        _ => Err(format!("PSC parse failed: {}", parsed.errors.iter().map(|e| format!("line {}: {}", e.line, e.message)).collect::<Vec<_>>().join(", "))),
    }
}

/// Glue Papyrus (declarations, or statements wrapped in `Function B21Glue()`) as a script.
fn snippet(text: &str) -> Result<ScriptNode, String> {
    parse(&format!("Scriptname B21Snippet\n{text}\n")).map_err(|e| format!("glue: {e}"))
}

fn statements(text: &str) -> Result<Vec<Stmt>, String> {
    Ok(snippet(&format!("Function B21Glue()\n{text}\nEndFunction"))?.functions.remove(0).body)
}

/// A script's ancestry, its parent first, lower-cased, through `parents` (lower-cased name → parent).
fn ancestry(parent: Option<&str>, parents: &HashMap<String, String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut next = parent.map(str::to_ascii_lowercase);
    while let Some(name) = next.filter(|n| !out.contains(n)) {
        next = parents.get(&name).cloned();
        out.push(name);
    }
    out
}

fn has_event(script: &ScriptNode, name: &str) -> bool {
    script.events.iter().chain(script.states.iter().flat_map(|s| &s.events)).any(|e| e.name.eq_ignore_ascii_case(name))
}

/// `prelude` (statements; `{0}`, `{1}`, ... name the event's parameters) at the top of every `name` event, and an
/// empty-state `name(signature)` when the script has none there: FO4 registrations are one-shot, so every state
/// must re-arm them.
fn wrap_event(script: &mut ScriptNode, name: &str, signature: &str, prelude: &str) -> Result<(), String> {
    if !script.events.iter().any(|e| e.name.eq_ignore_ascii_case(name)) {
        let mut event = snippet(&format!("Event {name}({signature})\nEndEvent"))?.events.remove(0);
        let args = event.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
        event.body = statements(&format!("Parent.{name}({args})"))?;
        script.events.push(event);
    }
    let events = script.events.iter_mut().chain(script.states.iter_mut().flat_map(|s| s.events.iter_mut()));
    for event in events.filter(|e| e.name.eq_ignore_ascii_case(name)) {
        let text = event.params.iter().enumerate().fold(prelude.to_owned(), |t, (i, p)| t.replace(&format!("{{{i}}}"), &p.name));
        event.body.splice(0..0, statements(&text)?);
    }
    Ok(())
}

fn replace_unsent_events(events: &mut Vec<EventDef>, in_state: bool) {
    for (unsent, sent) in UNSENT_EVENTS {
        let taken = sent.is_some_and(|sent| events.iter().any(|e| e.name.eq_ignore_ascii_case(sent)));
        for event in events.iter_mut().filter(|e| e.name.eq_ignore_ascii_case(unsent) && !e.body.is_empty() && !taken) {
            if let Some(sent) = sent {
                event.name = (*sent).into();
            }
        }
        events.retain(|e| !in_state || !e.name.eq_ignore_ascii_case(unsent));
    }
}

/// FO4 sends OnTrapHitStart for no contact: a trap's moving parts convert to trigger volumes, and whom they enter is hit.
const TRAP_HIT_BY_TRIGGER: &str = "Event OnTriggerEnter(ObjectReference akActionRef)
If akActionRef as Actor
OnTrapHitStart(akActionRef, 0.0, 0.0, 0.0, akActionRef.X, akActionRef.Y, akActionRef.Z, 0, True, 0)
EndIf
EndEvent";

fn mod_event_callbacks(value: &Value) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut stack = vec![value];
    while let Some(v) = stack.pop() {
        match v {
            Value::Array(items) => stack.extend(items),
            Value::Object(map) => {
                let method = map.get("method").or_else(|| map.get("function")).and_then(Value::as_str);
                if method.is_some_and(|m| m.eq_ignore_ascii_case("RegisterForModEvent"))
                    && let Some(callback) = v["args"].get(1).filter(|a| a["type"] == "string").and_then(|a| a["value"].as_str())
                {
                    out.insert(callback.to_ascii_lowercase());
                }
                stack.extend(map.values());
            }
            _ => {}
        }
    }
    out
}

fn as_function(event: EventDef) -> FunctionDef {
    FunctionDef { name: event.name, return_type: "None".into(), params: event.params, docstring: event.docstring, body: event.body, pos: event.pos, ..FunctionDef::default() }
}

/// FO4 compiles no new events, so SKSE's become functions Fusion:SKSE or F4SE's events call: mod-event callbacks
/// (`callbacks`, which Fusion:SKSE dispatches by name), and `OnMenuOpen` / `OnMenuClose`, run from F4SE's
/// `OnMenuOpenCloseEvent`. A function only a state declares gets an empty one outside the states, as FO4 requires.
fn adapt_skse_events(script: &mut ScriptNode, callbacks: &HashSet<String>) -> Result<(), String> {
    let menu = |name: &str| name.eq_ignore_ascii_case("OnMenuOpen") || name.eq_ignore_ascii_case("OnMenuClose");
    let converts = |e: &EventDef| callbacks.contains(&e.name.to_ascii_lowercase()) || (menu(&e.name) && e.params.len() == 1);
    let mut converted: Vec<FunctionDef> = Vec::new();
    let (moved, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut script.events).into_iter().partition(|e| converts(e));
    script.events = kept;
    script.functions.extend(moved.into_iter().map(as_function));
    for state in &mut script.states {
        let (moved, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut state.events).into_iter().partition(|e| converts(e));
        state.events = kept;
        for function in moved.into_iter().map(as_function) {
            if !script.functions.iter().chain(&converted).any(|f| f.name.eq_ignore_ascii_case(&function.name)) {
                converted.push(FunctionDef { body: Vec::new(), docstring: String::new(), ..function.clone() });
            }
            state.functions.push(function);
        }
    }
    script.functions.extend(converted);
    let handles = |name: &str| script.functions.iter().any(|f| f.name.eq_ignore_ascii_case(name));
    let (open, close) = (handles("OnMenuOpen"), handles("OnMenuClose"));
    if !(open || close) {
        return Ok(());
    }
    let call = |yes: bool, name: &str| if yes { format!("{name}(asMenuName)") } else { String::new() };
    let body = format!("If abOpening\n{}\nElse\n{}\nEndIf", call(open, "OnMenuOpen"), call(close, "OnMenuClose"));
    let event = snippet(&format!("Event OnMenuOpenCloseEvent(String asMenuName, Bool abOpening)\n{body}\nEndEvent"))?.events.remove(0);
    script.events.push(event);
    Ok(())
}

fn add_skse_glue(script: &mut ScriptNode, mut names: BTreeSet<&'static str>) -> Result<(), String> {
    let mut queue: Vec<&'static str> = names.iter().copied().collect();
    while let Some(name) = queue.pop() {
        let text = skse_map::GLUE.iter().find(|(n, _)| *n == name).map(|(_, t)| *t).ok_or_else(|| format!("no SKSE glue {name}"))?;
        for (other, _) in skse_map::GLUE.iter().filter(|(o, _)| text.contains(&format!("{o}("))) {
            if names.insert(other) {
                queue.push(other);
            }
        }
    }
    if names.is_empty() {
        return Ok(());
    }
    // Not `snippet`: the glue is FO4 Papyrus already (its `Var` is no Skyrim name to rename).
    let text = names.iter().filter_map(|n| skse_map::GLUE.iter().find(|(g, _)| g == n)).map(|(_, t)| *t).collect::<Vec<_>>().join("\n");
    let parsed = papyrus_core::parser::parse_script(&format!("Scriptname B21SkseGlue\n{text}"));
    match parsed.ast {
        Some(glue) if parsed.errors.is_empty() => {
            merge(script, glue);
            Ok(())
        }
        _ => Err(format!("SKSE glue: {}", parsed.errors.iter().map(|e| format!("line {}: {}", e.line, e.message)).collect::<Vec<_>>().join(", "))),
    }
}

fn merge(script: &mut ScriptNode, glue: ScriptNode) {
    script.variables.extend(glue.variables);
    script.functions.extend(glue.functions);
}

/// FO4 needs what Skyrim did implicitly: repeating update and LOS registrations re-armed by each event
/// ([`REARMS`]), and hit / magic-effect / inventory events registered (on `OnInit`, or `OnEffectStart` for an
/// active effect) and re-registered after each event. A script that overrides that lifecycle event also runs its
/// ported ancestors' registrations.
fn add_glue(script: &mut ScriptNode, chain: &[String], lineage: &Lineage) -> Result<(), String> {
    let own = registrations(script, chain);
    for (event, signature, prelude) in REARMS {
        if has_event(script, event) {
            wrap_event(script, event, signature, prelude)?;
        }
    }
    if own.iter().any(|r| r.starts_with("RegisterForHitEvent")) {
        let hit = "ObjectReference akTarget, ObjectReference akAggressor, Form akSource, Projectile akProjectile, Bool abPowerAttack, Bool abSneakAttack, Bool abBashAttack, Bool abHitBlocked, String asMaterial";
        wrap_event(script, "OnHit", hit, "RegisterForHitEvent({0})")?;
    }
    if own.iter().any(|r| r.starts_with("RegisterForMagicEffectApplyEvent")) {
        wrap_event(script, "OnMagicEffectApply", "ObjectReference akTarget, ObjectReference akCaster, MagicEffect akEffect", "RegisterForMagicEffectApplyEvent({0})")?;
    }
    let effect = chain.iter().any(|c| c == "activemagiceffect");
    let (lifecycle, signature) = if effect { ("OnEffectStart", "Actor akTarget, Actor akCaster") } else { ("OnInit", "") };
    let mut calls: Vec<String> = Vec::new();
    if has_event(script, lifecycle) {
        let ancestors = chain.iter().filter(|a| lineage.registering.contains(*a));
        calls.extend(ancestors.map(|a| format!("{}()", register_name(&target_script_name(a).unwrap_or_else(|| a.clone())))));
    }
    if !own.is_empty() {
        let register = register_name(&script.name);
        let target = if effect { "GetTargetActor()" } else { "Self" };
        let body = own.join("\n").replace("{t}", target);
        merge(script, snippet(&format!("Function {register}()\n{body}\nEndFunction"))?);
        calls.push(format!("{register}()"));
    }
    if calls.is_empty() {
        return Ok(());
    }
    wrap_event(script, lifecycle, signature, &calls.join("\n"))
}

fn register_name(script: &str) -> String {
    format!("B21_RegisterEvents_{script}")
}

/// The FO4 event registrations a Skyrim script's events need (`{t}` is the watched target).
fn registrations(script: &ScriptNode, chain: &[String]) -> Vec<&'static str> {
    let is = |base: &str| chain.iter().any(|c| c == base);
    let effect = is("activemagiceffect");
    let reference = is("objectreference") || is("referencealias");
    let mut out = Vec::new();
    if effect || reference {
        if has_event(script, "OnHit") {
            out.push("RegisterForHitEvent({t})");
        }
        if has_event(script, "OnMagicEffectApply") {
            out.push("RegisterForMagicEffectApplyEvent({t})");
        }
    }
    let filters = || serde_json::to_string(script).is_ok_and(|t| t.to_ascii_lowercase().contains("\"addinventoryeventfilter\""));
    if reference && (has_event(script, "OnItemAdded") || has_event(script, "OnItemRemoved")) && !filters() {
        out.push("AddInventoryEventFilter(None)");
    }
    out
}

/// Every Skyrim script's parent, and which scripts register events, by lower-cased name.
#[derive(Default)]
pub struct Lineage {
    parents: HashMap<String, String>,
    registering: HashSet<String>,
    output_plugin: String,
    functions: HashSet<String>,
    race_markers: HashMap<String, u32>,
}

impl Lineage {
    /// The output plugin's race markers: (source race editor ID, marker object id).
    pub fn with_race_markers(mut self, markers: &[(String, u32)]) -> Self {
        self.race_markers = markers.iter().map(|(race, marker)| (race.to_ascii_lowercase(), *marker)).collect();
        self
    }

    /// The run's output plugin, where `Game.GetForm(<Skyrim.esm id>)` finds its form.
    pub fn for_output_plugin(mut self, plugin: &str) -> Self {
        self.output_plugin = plugin.to_owned();
        self
    }

    pub fn from_sources<'a>(sources: impl IntoIterator<Item = &'a str>) -> Self {
        let asts: Vec<ScriptNode> = sources.into_iter().filter_map(|s| parse(s).ok()).collect();
        let mut lineage = Lineage::default();
        lineage.parents = asts.iter().filter_map(|a| Some((a.name.to_ascii_lowercase(), a.parent.as_deref()?.to_ascii_lowercase()))).collect();
        lineage.registering = asts
            .iter()
            .filter(|a| !is_engine_script(a) && !registrations(a, &ancestry(a.parent.as_deref(), &lineage.parents)).is_empty())
            .map(|a| a.name.to_ascii_lowercase())
            .collect();
        let declared = asts.iter().filter(|a| !is_engine_script(a)).flat_map(|a| a.functions.iter().chain(a.states.iter().flat_map(|s| &s.functions)));
        lineage.functions = declared.map(|f| f.name.to_ascii_lowercase()).collect();
        lineage
    }
}

/// Skyrim's pull chains and levers move on an event from the pulling actor's animation, which FO4 has not got.
const LEVER_SCRIPT: &str = "TrapLever";
const MOVE_LEVER: &str = "If !PlayAnimation(\"Pull\")\n\tPlayAnimation(\"LeverPushStart\")\nEndIf";

/// One Skyrim PSC as FO4 Papyrus: `Ok(None)` for an engine script, else (target name, source).
/// `lineage` covers every Skyrim script, for the registrations a script's base and ancestors need.
pub fn port_source(source: &str, lineage: &Lineage) -> Result<Option<(String, String)>, String> {
    let ast = parse(source)?;
    if is_engine_script(&ast) {
        return Ok(None);
    }
    let chain = ancestry(ast.parent.as_deref(), &lineage.parents);
    let mut tree = serde_json::to_value(ast).map_err(|e| e.to_string())?;
    let mut declared = HashSet::new();
    declared_names(&tree, &mut declared);
    declared.extend(own_functions(&tree));
    let imports: HashSet<String> = tree["imports"].as_array().into_iter().flatten().filter_map(|i| i["script_name"].as_str()).map(str::to_ascii_lowercase).collect();
    let callbacks = mod_event_callbacks(&tree);
    let (own, parent) = (tree["name"].as_str().unwrap_or_default().to_owned(), tree["parent"].as_str().map(str::to_owned));
    annotate_receivers(&mut tree, &own, parent.as_deref());
    rewrite_race_tests(&mut tree, &lineage.race_markers, &lineage.output_plugin);
    let scope = RewriteScope { declared, imports, output_plugin: &lineage.output_plugin, user_functions: &lineage.functions, parents: &lineage.parents };
    let mut glue = BTreeSet::new();
    rewrite_calls(&mut tree, &scope, &mut glue);
    for key in ["functions", "events"] {
        tree[key].as_array_mut().into_iter().flatten().for_each(hoist_early_locals);
        for state in tree["states"].as_array_mut().into_iter().flatten() {
            state[key].as_array_mut().into_iter().flatten().for_each(hoist_early_locals);
        }
    }
    tree["functions"].as_array_mut().into_iter().flatten().for_each(adapt_declaration);
    for state in tree["states"].as_array_mut().into_iter().flatten() {
        state["functions"].as_array_mut().into_iter().flatten().for_each(adapt_declaration);
    }
    let name = tree["name"].as_str().unwrap_or_default().to_owned();
    let target = target_script_name(&name).unwrap_or(name);
    tree["name"] = json!(target);
    for import in tree["imports"].as_array_mut().into_iter().flatten() {
        if let Some(renamed) = import["script_name"].as_str().and_then(target_script_name) {
            import["script_name"] = json!(renamed);
        }
    }
    tree["events"].as_array_mut().into_iter().flatten().for_each(adapt_event);
    for state in tree["states"].as_array_mut().into_iter().flatten() {
        // Critter's state declares its update handler as a function.
        let functions = state["functions"].as_array_mut().map(std::mem::take).unwrap_or_default();
        let (updates, functions): (Vec<_>, Vec<_>) = functions.into_iter().partition(|f| f["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("OnUpdate")));
        state["functions"] = json!(functions);
        state["events"].as_array_mut().into_iter().for_each(|events| events.extend(updates.iter().cloned()));
        state["events"].as_array_mut().into_iter().flatten().for_each(adapt_event);
    }
    let mut adapted: ScriptNode = serde_json::from_value(tree).map_err(|e| e.to_string())?;
    replace_unsent_events(&mut adapted.events, false);
    adapted.states.iter_mut().for_each(|state| replace_unsent_events(&mut state.events, true));
    if has_event(&adapted, "OnTrapHitStart") && !has_event(&adapted, "OnTriggerEnter") {
        adapted.events.extend(snippet(TRAP_HIT_BY_TRIGGER)?.events);
    }
    adapt_skse_events(&mut adapted, &callbacks)?;
    add_skse_glue(&mut adapted, glue)?;
    add_glue(&mut adapted, &chain, lineage)?;
    if target.eq_ignore_ascii_case(LEVER_SCRIPT) {
        wrap_event(&mut adapted, "OnActivate", "ObjectReference akActionRef", MOVE_LEVER)?;
    }
    Ok(Some((target, papyrus_core::emitter::emit_script(&adapted))))
}

/// [`COMPAT_SCRIPT`]: the actor-value lookup (conversion targets first, then FO4's own names),
/// `ForceAV`, [`rewrite_race_tests`]' `IsRace` and `IsInFaction`: FO4's holds for no faction at all on an actor without a
/// crime faction, which the player is.
pub fn compat_source() -> String {
    let mut out = format!("Scriptname {COMPAT_SCRIPT} Hidden\n{{Skyrim SE natives FO4 lacks, for the ported Skyrim scripts.}}\n\n");
    out.push_str("ActorValue Function AV(String asName) Global\n");
    let modifiers = SKYRIM_SKILLS.iter().enumerate().flat_map(|(i, skill)| [(format!("{skill}Mod"), 96 + i as u32), (format!("{skill}PowerMod"), 135 + i as u32)]);
    let names = SKYRIM_ACTOR_VALUES.iter().map(|(name, index)| (name.to_string(), *index)).chain(modifiers);
    let mut keyword = "If";
    for (name, index) in names {
        let Some(Some((plugin, local))) = skyrim_actor_value_target(index) else { continue };
        // The runtime plugins are the run's generated AVIFs in the output plugin, found by editor ID.
        let lookup = match skyrim_runtime_actor_value_editor_id(plugin, local) {
            Some(editor_id) => format!("{FUSION_SCRIPT}.ActorValueByName(\"{editor_id}\")"),
            None => format!("Game.GetFormFromFile(0x{local:06X}, \"{plugin}\") as ActorValue"),
        };
        out.push_str(&format!("\t{keyword} asName == \"{name}\"\n\t\tReturn {lookup}\n"));
        keyword = "ElseIf";
    }
    // Names without a conversion target (Variable01..10, WaitingForPlayer, DragonSouls, ...) are FO4's own.
    out.push_str(&format!("\tEndIf\n\tReturn {FUSION_SCRIPT}.ActorValueByName(asName)\nEndFunction\n"));
    out.push_str("\nFunction ForceAV(ObjectReference akRef, ActorValue akValue, Float afValue) Global\n");
    out.push_str("\takRef.ModValue(akValue, afValue - akRef.GetValue(akValue))\nEndFunction\n");
    out.push_str("\nBool Function IsRace(Actor akActor, Race akRace, Int aiMarker, String asPlugin) Global\n");
    out.push_str("\tReturn akActor && akActor.GetRace() == akRace && akActor.IsInFaction(Game.GetFormFromFile(aiMarker, asPlugin) as Faction)\nEndFunction\n");
    out.push_str("\nBool Function IsInFaction(Actor akActor, Faction akFaction) Global\n");
    out.push_str("\tReturn akFaction && akActor.IsInFaction(akFaction)\nEndFunction\n");
    out
}

/// A compiled Skyrim script as source: without the Creation Kit an install has only the `.pex`.
pub fn decompile_pex(raw: &[u8]) -> Result<String, String> {
    let options = DecompileOptions { skip_internal_functions: true, ..Default::default() };
    let mut script = decompile(&papyrus_core::pex::parse_pex_bytes(raw)?, &options)?;
    // Skyrim's compiler writes these two into every script.
    script.functions.retain(|f| !["getstate", "gotostate"].iter().any(|n| f.name.eq_ignore_ascii_case(n)));
    Ok(papyrus_core::emitter::emit_script(&script))
}

/// Writes every non-engine Skyrim script under `roots` as FO4 Papyrus to `psc_root`, plus [`COMPAT_SCRIPT`]: from its
/// PSC, else from its PEX. The caller compiles [`PortReport::ported`].
pub fn write_ported_sources(roots: &[PathBuf], psc_root: &std::path::Path, output_plugin: &str, race_markers: &[(String, u32)]) -> std::io::Result<PortReport> {
    let mut scripts = build_loose_index(roots, ".pex");
    scripts.extend(build_loose_index(roots, ".psc"));
    let mut index: Vec<_> = scripts.into_values().filter_map(|c| c.path).collect();
    index.sort();
    let mut report = PortReport::default();
    crate::util::named_fs::create_dir_all(psc_root)?;
    let mut sources = Vec::with_capacity(index.len());
    for path in index {
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let raw = crate::util::named_fs::source::read(&path)?;
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pex")) {
            match decompile_pex(&raw) {
                Ok(source) => sources.push((stem, source)),
                Err(reason) => report.unparsed.push((stem, reason)),
            }
        } else {
            sources.push((stem, decode_psc(&raw)));
        }
    }
    let lineage = Lineage::from_sources(sources.iter().map(|(_, s)| s.as_str())).for_output_plugin(output_plugin).with_race_markers(race_markers);
    for (stem, source) in sources {
        match port_source(&source, &lineage) {
            Ok(Some((name, text))) => {
                report.tally_fusion_calls(&text);
                crate::util::named_fs::write(psc_root.join(format!("{name}.psc")), text)?;
                report.ported.push(name);
            }
            Ok(None) => report.engine += 1,
            Err(reason) => report.unparsed.push((stem, reason)),
        }
    }
    crate::util::named_fs::write(psc_root.join(format!("{COMPAT_SCRIPT}.psc")), compat_source())?;
    report.ported.push(COMPAT_SCRIPT.to_owned());
    Ok(report)
}
