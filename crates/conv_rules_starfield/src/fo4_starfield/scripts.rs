//! FO4 Papyrus scripts on Starfield: user scripts move into the `FO4` namespace, engine calls stay, are renamed, go
//! through `FO4:Shim`, or (nothing implements them) become their type's neutral value.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use papyrus_core::ast::{EventDef, Expr, FunctionDef, LiteralValue, Parameter, Pos, ScriptNode, Stmt};
use papyrus_core::decompiler::{DecompileOptions, FusionNatives, FusionRoute, ScriptNamespace};
use papyrus_core::pex::{PexFilePayload, PexFunctionPayload, PexInstructionPayload, PexValuePayload};
use papyrus_core::source_set::SourceScripts;

pub const NAMESPACE: &str = "FO4";
pub const SHIM: &str = "FO4:Shim";
const SHIM_SOURCE: &str = include_str!("FO4Shim.psc");
/// Put on every placed ref that has FO4 activate parents ([`super::vmad::take_scripts`]).
pub const ACTIVATE_PARENTS: &str = "FO4:ActivateParents";
const FUNCTIONS: &str = include_str!("script_functions.tsv");

/// FO4 engine types Starfield lacks. The converted record is of the type on the right.
const TYPES: &[(&str, &str)] = &[
    ("sound", "WwiseEvent"),
    ("encounterzone", "Location"),
    ("holotape", "Form"),
    ("component", "Form"),
    ("outputmodel", "Form"),
    ("soundcategory", "Form"),
    ("soundcategorysnapshot", "Form"),
];

fn neutral(ty: &str) -> LiteralValue {
    match ty.trim().to_lowercase().as_str() {
        "bool" => LiteralValue::Bool(false),
        "int" => LiteralValue::Int(0),
        "float" => LiteralValue::Float(0.0),
        "string" => LiteralValue::Str(String::new()),
        _ => LiteralValue::Null,
    }
}

/// Source plugin (lowercase) → the ids its merge moved, source → merged object id.
pub type MovedIds = BTreeMap<String, BTreeMap<u32, u32>>;

/// `FO4:Shim` for `output_plugin`. `moved` is limited to the ids the scripts write out: `GetFormFromFile` gets no others.
fn shim(output_plugin: &str, moved: impl Iterator<Item = (String, u32, u32)>) -> String {
    let rows: Vec<String> = moved.map(|(plugin, from, to)| format!("If id == {from} && asFilename == \"{plugin}\"\n\t\tid = {to}\n\tElse")).collect();
    let rows = if rows.is_empty() { String::new() } else { format!("{}\n\tEndIf", rows.concat().trim_end_matches("\n\tElse")) };
    SHIM_SOURCE.replace("OUTPUT", output_plugin).replace(";MOVED", &rows)
}

fn literal(value: &LiteralValue) -> String {
    match value {
        LiteralValue::Bool(v) => v.to_string(),
        LiteralValue::Int(v) => v.to_string(),
        LiteralValue::Float(v) => format!("{v:?}"),
        LiteralValue::Str(v) => format!("\"{v}\""),
        _ => "None".to_owned(),
    }
}

/// The names `FO4:Shim` declares, lowercase.
fn shimmed() -> HashSet<String> {
    SHIM_SOURCE
        .lines()
        .filter_map(|line| line.split_once("Function ")?.1.split_once('('))
        .map(|(name, _)| name.trim().to_lowercase())
        .collect()
}

/// A row of `script_functions.tsv`.
struct Row<'a> {
    script: &'a str,
    function: &'a str,
    kind: &'a str,
    returns: &'a str,
    params: &'a str,
    /// Starfield's declaration, `Script.` in front when another script has it.
    starfield: &'a str,
    implementation: &'a str,
}

fn rows() -> impl Iterator<Item = Row<'static>> {
    let mut lines = FUNCTIONS.lines();
    let head: Vec<&str> = lines.next().unwrap_or_default().split('\t').collect();
    let columns = ["script", "function", "kind", "fo4_return", "fo4_params", "sf_signature", "sf_elsewhere", "impl"]
        .map(|name| head.iter().position(|h| *h == name).expect("script_functions.tsv column"));
    lines.filter_map(move |line| {
        let cells: Vec<&str> = line.split('\t').collect();
        let [script, function, kind, returns, params, signature, elsewhere, implementation] = columns.map(|i| cells.get(i).copied().unwrap_or_default());
        let starfield = if signature.is_empty() { elsewhere } else { signature };
        (!function.starts_with('<') && !script.contains(':')).then_some(Row { script, function, kind, returns, params, starfield, implementation })
    })
}

/// The arguments Starfield's version of a function takes on top of FO4's, at their defaults: a compiled call names
/// every argument, and compiled declarations keep no defaults.
fn added_arguments(row: &Row) -> Vec<LiteralValue> {
    let Some((params, _)) = row.starfield.split_once('(').and_then(|(_, rest)| rest.rsplit_once(')')) else { return Vec::new() };
    let default = |param: &str| match param.split_once('=').map(|(_, value)| value.trim()) {
        Some("True") => LiteralValue::Bool(true),
        Some("False") => LiteralValue::Bool(false),
        Some(value) if value.contains('.') => LiteralValue::Float(value.parse().unwrap_or_default()),
        Some(value) => value.parse().map_or(LiteralValue::Null, LiteralValue::Int),
        None => neutral(param.split_whitespace().next().unwrap_or_default()),
    };
    params.split(',').filter(|p| !p.trim().is_empty()).skip(row.params.split(',').filter(|p| !p.trim().is_empty()).count()).map(default).collect()
}

fn routes() -> (HashMap<(String, String), usize>, HashMap<(String, String), FusionRoute>) {
    let shimmed = shimmed();
    let (mut functions, mut routes) = (HashMap::new(), HashMap::new());
    for row in rows().filter(|r| r.kind != "event" && !r.function.to_lowercase().starts_with("on")) {
        let name = row.function;
        let arity = if row.params.trim().is_empty() { 0 } else { row.params.split(',').count() };
        let pad = added_arguments(&row);
        let route = |script: Option<&str>, function: &str| FusionRoute { script: script.map(str::to_owned), function: function.to_owned(), arity, pad: pad.clone(), ..Default::default() };
        let route = if shimmed.contains(&name.to_lowercase()) {
            FusionRoute { pad: Vec::new(), ..route(Some(SHIM), name) }
        } else {
            match (row.implementation, row.kind) {
                ("rewrite", "renamed") => {
                    // `Script.returns Function Name(...)`.
                    let (class, signature) = row.starfield.split_once('.').unwrap_or_default();
                    let name = signature.split_once("Function ").and_then(|(_, rest)| rest.split_once('(')).map_or(name, |(n, _)| n);
                    route(signature.contains(") Global").then_some(class), name)
                }
                ("cut" | "papyrus_shim" | "fusion_native", _) => FusionRoute { noop: Some(neutral(row.returns)), ..route(None, "") },
                _ if !pad.is_empty() => route(None, name),
                _ => continue,
            }
        };
        let key = (row.script.to_lowercase(), name.to_lowercase());
        functions.insert(key.clone(), arity);
        routes.insert(key, route);
    }
    (functions, routes)
}

/// Name, return type, parameters, Starfield's extra arguments.
type Method = (String, &'static str, &'static str, String);

/// What only the whole set of scripts shows: a compiled script neither lists its custom events nor who calls it.
pub struct Port {
    scripts: SourceScripts,
    options: DecompileOptions,
    /// `SelfOnly` in Starfield, lowercase → (name, return type, parameters).
    self_only: HashMap<String, Method>,
    /// Engine events, lowercase.
    events: HashSet<String>,
    /// Those Starfield never raises.
    missing_events: HashSet<String>,
    /// Script (lowercase) → the custom events it sends.
    custom_events: HashMap<String, BTreeSet<String>>,
    /// Script (lowercase) → public functions other scripts call its `SelfOnly` ones through, name → source.
    wrappers: HashMap<String, BTreeMap<String, String>>,
    shim: String,
}

impl Port {
    pub fn new(pex: &[PexFilePayload], output_plugin: &str, moved: &MovedIds) -> Self {
        let mut scripts = SourceScripts::new(pex.iter(), NAMESPACE);
        // `Perk` declares only an event, so nothing in it is native.
        for row in rows() {
            scripts.user.remove(&row.script.to_lowercase());
        }
        let (functions, routes) = routes();
        let natives = FusionNatives { functions, routes, parents: scripts.parents(), script: SHIM.to_owned(), declared: scripts.declared(), properties: scripts.properties(), constants: HashMap::new(), ..Default::default() };
        let options = DecompileOptions {
            type_aliases: TYPES.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect(),
            skip_internal_functions: true,
            fusion_fo76: Some(Arc::new(natives)),
            script_namespace: Some(Arc::new(ScriptNamespace { prefix: NAMESPACE.to_owned(), scripts: scripts.user.clone() })),
            ..Default::default()
        };
        let self_only = rows().filter(|r| r.starfield.ends_with("SelfOnly")).map(|r| (r.function.to_lowercase(), (r.function.to_owned(), r.returns, r.params, added_arguments(&r).iter().map(|v| format!(", {}", literal(v))).collect()))).collect();
        let is_event = |name: &str| name.to_lowercase().starts_with("on");
        let events = rows().filter(|r| is_event(r.function)).map(|r| r.function.to_lowercase()).collect();
        let missing_events = rows().filter(|r| is_event(r.function) && matches!(r.kind, "missing" | "renamed")).map(|r| r.function.to_lowercase()).collect();
        let mut port = Port { scripts, options, self_only, events, missing_events, custom_events: HashMap::new(), wrappers: HashMap::new(), shim: String::new() };
        let mut sent: Vec<(String, String)> = Vec::new();
        for object in pex.iter().filter_map(|p| p.objects.first()).filter(|o| port.is_user(&o.name)) {
            for function in object.states.iter().flat_map(|s| &s.functions) {
                sent.extend(function.name.strip_prefix("::remote_").and_then(|name| port.custom_event(name)));
                for call in function.instructions.iter().filter(|i| i.opcode == CALL_METHOD) {
                    let literal = match text(&call.args[0]).to_lowercase().as_str() {
                        "sendcustomevent" => call.args.get(4),
                        "registerforcustomevent" | "unregisterforcustomevent" => call.args.get(5),
                        _ => None,
                    };
                    sent.extend(literal.and_then(|l| port.custom_event(text(l))));
                }
            }
        }
        for (owner, event) in sent {
            port.custom_events.entry(owner).or_default().insert(event);
        }
        let parents = port.scripts.parents();
        let inherited = |script: &str, event: &str| {
            let mut parent = parents.get(script);
            while let Some(p) = parent {
                if port.custom_events.get(p).is_some_and(|e| e.iter().any(|e| e.eq_ignore_ascii_case(event))) {
                    return true;
                }
                parent = parents.get(p);
            }
            false
        };
        let own = port.custom_events.iter().map(|(script, events)| {
            let mut seen = HashSet::new();
            let events = events.iter().filter(|e| seen.insert(e.to_lowercase()) && !inherited(script, e)).cloned().collect();
            (script.clone(), events)
        });
        port.custom_events = own.collect();
        let mut wrappers: HashMap<String, BTreeMap<String, String>> = HashMap::new();
        for file in pex.iter().filter(|p| p.objects.first().is_some_and(|o| port.is_user(&o.name))) {
            port.prepare(&mut file.clone(), &mut |host, name, source| {
                wrappers.entry(host.to_owned()).or_default().insert(name, source);
            });
        }
        port.wrappers = wrappers;
        let written = written_ids(pex);
        let moved = moved.iter().flat_map(|(plugin, ids)| ids.iter().filter(|(from, to)| from != to && written.contains(from)).map(|(from, to)| (plugin.clone(), *from, *to)));
        port.shim = shim(output_plugin, moved);
        port
    }

    /// The converter's own scripts, name and source.
    pub fn own(&self) -> [(&str, &str); 2] {
        [(SHIM, &self.shim), (ACTIVATE_PARENTS, include_str!("ActivateParents.psc"))]
    }

    pub fn is_user(&self, script: &str) -> bool {
        self.scripts.user.contains(&script.to_lowercase())
    }

    /// `Owner_Event`, as compiled scripts name a custom event → (owner lowercase, event).
    fn custom_event(&self, name: &str) -> Option<(String, String)> {
        let at = name.match_indices('_').map(|(at, _)| at).filter(|at| self.is_user(&name[..*at])).last()?;
        Some((name[..at].to_lowercase(), name[at + 1..].to_owned()))
    }

    /// The type as the ported scripts spell it.
    fn ported_type(&self, ty: &str) -> String {
        let key = ty.to_lowercase();
        match TYPES.iter().find(|(from, _)| *from == key) {
            Some((_, to)) => (*to).to_owned(),
            None if self.is_user(ty) => format!("{NAMESPACE}:{ty}"),
            None => ty.to_owned(),
        }
    }

    /// The compiled script with every call and handler Starfield's compiler refuses rewritten. `wrap` gets
    /// (script lowercase, name, source) of each public function a rewritten call needs.
    fn prepare(&self, pex: &mut PexFilePayload, wrap: &mut impl FnMut(&str, String, String)) {
        let Some(object) = pex.objects.first_mut() else { return };
        let members: HashMap<String, String> = object
            .variables
            .iter()
            .map(|v| (v.name.to_lowercase(), v.ty.clone()))
            .chain(object.properties.iter().map(|p| (p.name.to_lowercase(), p.ty.clone())))
            .collect();
        let name = object.name.clone();
        for state in &mut object.states {
            state.functions.retain(|f| {
                let event = f.name.strip_prefix("::remote_").map_or(f.name.as_str(), |remote| remote.rsplit('_').next().unwrap_or(remote));
                !self.missing_events.contains(&event.to_lowercase())
            });
            for function in &mut state.functions {
                self.prepare_function(&name, &members, function, wrap);
            }
        }
        for function in object.properties.iter_mut().flat_map(|p| [&mut p.getter, &mut p.setter]).flatten() {
            self.prepare_function(&name, &members, function, wrap);
        }
    }

    fn prepare_function(&self, script: &str, members: &HashMap<String, String>, function: &mut PexFunctionPayload, wrap: &mut impl FnMut(&str, String, String)) {
        let mut types = members.clone();
        types.extend(function.params.iter().map(|p| (p.name.to_lowercase(), p.ty.clone())));
        types.extend(function.locals.iter().map(|l| (l.name.to_lowercase(), l.ty.clone())));
        types.insert("self".into(), script.to_owned());
        let type_of = |value: &PexValuePayload| types.get(&text(value).to_lowercase()).cloned().unwrap_or_default();
        // A `ScriptObject` temporary → what was cast into it.
        let mut casts: HashMap<String, PexValuePayload> = HashMap::new();
        let handler = function.name.to_lowercase();
        for instruction in &mut function.instructions {
            match instruction.opcode {
                CAST if instruction.args[1].value_type == IDENTIFIER && type_of(&instruction.args[0]).eq_ignore_ascii_case("scriptobject") => {
                    casts.insert(text(&instruction.args[0]).to_lowercase(), instruction.args[1].clone());
                    continue;
                }
                CALL_PARENT if text(&instruction.args[0]).eq_ignore_ascii_case(&handler) => {
                    if let Some((_, added)) = widened(&handler, function.params.len()) {
                        instruction.args.extend(added.iter().map(|(name, _)| identifier(name)));
                    }
                }
                CALL_METHOD => self.prepare_call(instruction, &type_of, &casts, wrap),
                _ => {}
            }
            // Whatever this instruction assigns is no longer the cast's operand.
            if let Some(target) = assigned(instruction) {
                casts.retain(|cast, from| *cast != target && !text(from).eq_ignore_ascii_case(&target));
            }
        }
    }

    fn prepare_call(&self, call: &mut PexInstructionPayload, type_of: &impl Fn(&PexValuePayload) -> String, casts: &HashMap<String, PexValuePayload>, wrap: &mut impl FnMut(&str, String, String)) {
        let method = text(&call.args[0]).to_lowercase();
        let Some((name, returns, params, added)) = self.self_only.get(&method) else { return };
        let remote = matches!(method.as_str(), "registerforremoteevent" | "unregisterforremoteevent");
        let custom = matches!(method.as_str(), "registerforcustomevent" | "unregisterforcustomevent");
        if remote || custom {
            // The event is checked against the source's static type.
            if let Some(source) = casts.get(&text(&call.args[4]).to_lowercase()) {
                call.args[4] = source.clone();
            }
        }
        if remote && self.missing_events.contains(&text(&call.args[5]).to_lowercase()) {
            return drop_call(call, returns);
        }
        let receiver = &call.args[1];
        if text(receiver) == "self" && receiver.value_type == IDENTIFIER {
            for literal in call.args.iter_mut().skip(4).take(2).filter(|_| custom || method == "sendcustomevent") {
                if let Some((_, event)) = self.custom_event(text(literal)).filter(|_| literal.value_type == STRING) {
                    literal.data = event.into();
                }
            }
            return;
        }
        let host = type_of(receiver).to_lowercase();
        if !self.is_user(&host) {
            // shortcut: an engine type cannot take a wrapper, so the call goes; none of these is on a main quest path.
            return drop_call(call, returns);
        }
        let returns = if returns.eq_ignore_ascii_case("none") { "" } else { returns };
        let (wrapper, source) = if remote || custom || method == "sendcustomevent" {
            let at = if remote || custom { 5 } else { 4 };
            let event = text(&call.args[at]).to_owned();
            let event = if remote { event } else { self.custom_event(&event).map_or(event, |(_, event)| event) };
            call.args.remove(at);
            call.args[3].data = (call.args.len() - 4).into();
            if at == 5 {
                let ty = self.ported_type(&type_of(&call.args[4]));
                let wrapper = format!("FO4_{name}_{}_{event}", ty.replace(':', "_"));
                let body = format!("{name}(akSource, \"{event}\")");
                (wrapper.clone(), format!("{returns} Function {wrapper}({ty} akSource)\n\t{}{body}\nEndFunction\n", if returns.is_empty() { "" } else { "Return " }))
            } else {
                let wrapper = format!("FO4_{name}_{event}");
                (wrapper.clone(), format!("Function {wrapper}(Var[] akArgs)\n\t{name}(\"{event}\", akArgs)\nEndFunction\n"))
            }
        } else {
            let wrapper = format!("FO4_{name}");
            let names = params.split(',').filter_map(|p| p.split('=').next()?.split_whitespace().nth(1)).collect::<Vec<_>>().join(", ");
            (wrapper.clone(), format!("{returns} Function {wrapper}({params})\n\t{}{name}({names}{added})\nEndFunction\n", if returns.is_empty() { "" } else { "Return " }))
        };
        call.args[0].data = wrapper.clone().into();
        wrap(&host, wrapper, source);
    }

    /// The Starfield (name, source) of a FO4 user script.
    pub fn port(&self, pex: &PexFilePayload) -> Result<(String, String), String> {
        let mut pex = pex.clone();
        self.prepare(&mut pex, &mut |_, _, _| {});
        let key = pex.objects.first().map(|o| o.name.to_lowercase()).unwrap_or_default();
        let mut script = papyrus_core::decompiler::decompile(&pex, &self.options)?;
        script.custom_events.extend(self.custom_events.get(&key).into_iter().flatten().cloned());
        for source in self.wrappers.get(&key).into_iter().flat_map(|w| w.values()) {
            let parsed = papyrus_core::parser::parse_script(&format!("Scriptname Wrapper\n{source}"));
            script.functions.extend(parsed.ast.ok_or("unreadable wrapper")?.functions);
        }
        // The decompiler takes any `On...` without a return value for an event.
        let own = |e: &EventDef| !e.name.contains('.') && !self.events.contains(&e.name.to_lowercase());
        script.functions.extend(script.events.extract_if(.., |e| own(e)).map(|e| FunctionDef { name: e.name, params: e.params, body: e.body, docstring: e.docstring, ..Default::default() }));
        widen_events(&mut script);
        // Starfield runs a terminal's fragments from its menu.
        if key.starts_with("fragments:terminals:") {
            script.parent = Some("TerminalMenu".to_owned());
        }
        Ok((script.name.clone(), papyrus_core::emitter::emit_script(&script)))
    }
}

/// Every integer in the scripts, as an object id.
fn written_ids(pex: &[PexFilePayload]) -> HashSet<u32> {
    let objects = || pex.iter().flat_map(|p| &p.objects);
    let code = objects().flat_map(|o| &o.states).flat_map(|s| &s.functions).flat_map(|f| &f.instructions).flat_map(|i| &i.args);
    let ids = code.chain(objects().flat_map(|o| &o.variables).map(|v| &v.data)).filter(|v| v.value_type == INTEGER);
    ids.filter_map(|v| Some(v.data.as_i64()? as u32 & 0x00FF_FFFF)).collect()
}

const CAST: u8 = 0x0e;
const CALL_METHOD: u8 = 0x17;
const CALL_PARENT: u8 = 0x18;
const ASSIGN: u8 = 0x0d;
const NOP: u8 = 0;
const IDENTIFIER: u8 = 1;
const STRING: u8 = 2;
const INTEGER: u8 = 3;

fn text(value: &PexValuePayload) -> &str {
    value.data.as_str().unwrap_or_default()
}

fn identifier(name: &str) -> PexValuePayload {
    PexValuePayload { value_type: IDENTIFIER, data: name.into() }
}

/// The variable an instruction writes, lowercase.
fn assigned(instruction: &PexInstructionPayload) -> Option<String> {
    let at = match instruction.opcode {
        0x01..=0x13 | 0x1b | 0x1e..=0x20 | 0x24..=0x26 => 0,
        CALL_METHOD | 0x19 | 0x1c => 2,
        CALL_PARENT => 1,
        _ => return None,
    };
    instruction.args.get(at).map(|v| text(v).to_lowercase())
}

/// Keeps the instruction count, which jumps are relative to.
fn drop_call(call: &mut PexInstructionPayload, returns: &str) {
    let target = call.args[2].clone();
    let value = match neutral(returns) {
        LiteralValue::Bool(v) => Some((5, v.into())),
        LiteralValue::Int(v) => Some((INTEGER, v.into())),
        LiteralValue::Str(v) => Some((STRING, v.into())),
        _ => None,
    };
    *call = match value.filter(|_| !text(&target).eq_ignore_ascii_case("::nonevar")) {
        Some((value_type, data)) => PexInstructionPayload { opcode: ASSIGN, args: vec![target, PexValuePayload { value_type, data }] },
        None => PexInstructionPayload { opcode: NOP, args: Vec::new() },
    };
}

type Widened = (Option<usize>, &'static [(&'static str, &'static str)]);

/// For a FO4 event with `n` parameters: which one is an `Actor` where Starfield passes an `ObjectReference`, and what
/// Starfield passes on top.
fn widened(event: &str, n: usize) -> Option<Widened> {
    Some(match event.to_lowercase().as_str() {
        "oneffectstart" | "oneffectfinish" if n >= 2 => (Some(n - 2), &[("akBaseEffect", "MagicEffect"), ("afMagnitude", "Float"), ("afDuration", "Float")]),
        "oncombatstatechanged" if n >= 2 => (Some(n - 2), &[]),
        "ondeath" | "ondying" | "onkill" if n >= 1 => (Some(n - 1), &[]),
        "onitemadded" | "onitemremoved" if n >= 4 => (None, &[("aiTransferReason", "Int")]),
        "ondistancelessthan" | "ondistancegreaterthan" if n >= 3 => (None, &[("aiEventID", "Int")]),
        "onstorypicklock" if n >= 2 => (None, &[("abCrime", "Bool")]),
        _ => return None,
    })
}

fn widen_events(script: &mut ScriptNode) {
    let parameter = |name: String, ty: &str| Parameter { name, ty: ty.into(), ..Default::default() };
    let widen = |event: &mut EventDef| {
        let Some((narrowed, added)) = widened(event.name.rsplit('.').next().unwrap_or_default(), event.params.len()) else { return };
        if let Some(param) = narrowed.map(|i| &mut event.params[i]).filter(|p| p.ty.eq_ignore_ascii_case("actor")) {
            let own = std::mem::take(&mut param.name);
            *param = parameter(format!("{own}Ref"), "ObjectReference");
            let value = Expr::CastExpr { expr: Box::new(Expr::NameExpr { name: param.name.clone(), pos: Pos::ZERO }), target_type: "Actor".into(), pos: Pos::ZERO };
            event.body.insert(0, Stmt::LocalVarStmt { name: own, ty: "Actor".into(), value: Some(value), pos: Pos::ZERO });
        }
        event.params.extend(added.iter().map(|(name, ty)| parameter((*name).into(), ty)));
    };
    script.events.iter_mut().chain(script.states.iter_mut().flat_map(|s| &mut s.events)).for_each(widen);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rayon::prelude::*;

    #[test]
    fn the_shim_finds_forms_the_merge_moved() {
        let text = shim("Out.esm", [("DLCCoast.esm".to_owned(), 5, 7), ("DLCRobot.esm".to_owned(), 5, 8)].into_iter());
        assert!(text.contains("If id == 5 && asFilename == \"DLCCoast.esm\"\n\t\tid = 7\n\tElseIf id == 5 && asFilename == \"DLCRobot.esm\"\n\t\tid = 8\n\tEndIf"), "{text}");
        assert!(text.contains("Game.GetFormFromFile(id, \"Out.esm\")") && !text.contains("MOVED"));
        assert!(!shim("Out.esm", std::iter::empty()).contains("ElseIf id =="));
    }

    fn compiled(source: &str, imports: &str) -> PexFilePayload {
        let out = papyrus_core::compiler::compile_source_with_path(source, &[imports.to_owned()], papyrus_core::profile::Game::Fo4, None, None);
        papyrus_core::pex::parse_pex_bytes(&out.pex_bytes.unwrap_or_else(|| panic!("{:?}", out.diagnostics))).unwrap()
    }

    #[test]
    fn calls_and_events_starfield_refuses_are_rewritten() {
        let dir = std::env::temp_dir().join(format!("fo4_starfield_scripts_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, source) in [
            ("ScriptObject", "Scriptname ScriptObject Native\nFunction StartTimer(float afInterval, int aiTimerID = 0) Native\nBool Function RegisterForCustomEvent(ScriptObject akSender, CustomEventName asEventName) Native\nFunction SendCustomEvent(CustomEventName asEvent, Var[] akArgs = None) Native"),
            ("Form", "Scriptname Form Extends ScriptObject Native"),
            ("Actor", "Scriptname Actor Extends Form Native\nEvent OnDeath(Actor akKiller)\nEndEvent"),
            ("Manager", "Scriptname Manager Extends Form\nCustomEvent Alarm\nFunction Raise()\nSendCustomEvent(\"Alarm\")\nEndFunction"),
            ("Guard", "Scriptname Guard Extends Actor\nManager Property Boss Auto\nEvent OnDeath(Actor akKiller)\nBoss.StartTimer(5.0, 2)\nRegisterForCustomEvent(Boss, \"Alarm\")\nEndEvent\nEvent Manager.Alarm(Manager akSender, Var[] akArgs)\nEndEvent"),
        ] {
            std::fs::write(dir.join(format!("{name}.psc")), source).unwrap();
        }
        let pex = ["Manager", "Guard"].map(|name| compiled(&std::fs::read_to_string(dir.join(format!("{name}.psc"))).unwrap(), &dir.to_string_lossy()));
        std::fs::remove_dir_all(&dir).unwrap();
        let port = Port::new(&pex, "Out.esm", &MovedIds::new());
        let [manager, guard] = [0, 1].map(|i| port.port(&pex[i]).unwrap().1);
        assert!(manager.contains("CustomEvent Alarm"), "{manager}");
        assert!(manager.contains("Function FO4_StartTimer("), "{manager}");
        assert!(guard.contains("Boss.FO4_StartTimer(5.0, 2)"), "{guard}");
        assert!(guard.contains("OnDeath(ObjectReference akKillerRef)"), "{guard}");
        assert!(guard.contains("Event FO4:manager.Alarm("), "{guard}");
    }

    #[test]
    #[ignore = "set FO4_PEX to the extracted scripts and PORT_OUT to an empty folder"]
    fn every_fo4_script_compiles_for_starfield() {
        let dir = |name: &str| std::path::PathBuf::from(std::env::var(name).unwrap());
        let out = dir("PORT_OUT");
        let starfield = papyrus_core::corpus::bundled_corpus_root("starfield").unwrap().unwrap();
        let mut paths = Vec::new();
        let mut pending = vec![dir("FO4_PEX")];
        while let Some(next) = pending.pop() {
            for entry in std::fs::read_dir(next).unwrap().map(|e| e.unwrap().path()) {
                if entry.is_dir() {
                    pending.push(entry);
                } else if entry.extension().is_some_and(|e| e == "pex") {
                    paths.push(entry);
                }
            }
        }
        paths.sort();
        let pex: Vec<PexFilePayload> = paths.par_iter().filter_map(|p| papyrus_core::pex::parse_pex_file(&p.to_string_lossy()).ok()).collect();
        let moved = MovedIds::from([("DLCCoast.esm".to_owned(), BTreeMap::from([(0x006E5B, 0x7F_0001)])), ("DLCRobot.esm".to_owned(), BTreeMap::from([(0x00FE5A, 0x7F_0002)]))]);
        let port = Port::new(&pex, "Out.esm", &moved);
        let write = |name: &str, source: &str| {
            let path = out.join(format!("{}.psc", name.replace(':', "/")));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, source).unwrap();
        };
        port.own().iter().for_each(|(name, source)| write(name, source));
        let ported: Vec<Result<(String, String), String>> =
            pex.par_iter().filter(|p| port.is_user(&p.objects[0].name)).map(|p| port.port(p).map_err(|e| format!("{}: {e}", p.objects[0].name))).collect();
        ported.iter().flatten().for_each(|(name, source)| write(name, source));
        let imports = [out.to_string_lossy().into_owned(), starfield.to_string_lossy().into_owned()];
        let flags = starfield.join("Starfield_Papyrus_Flags.flg").to_string_lossy().into_owned();
        let own = port.own().map(|(name, source)| (name.to_owned(), source.to_owned()));
        let failed: Vec<String> = ported
            .par_iter()
            .flatten()
            .chain(&own)
            .flat_map_iter(|(name, source)| {
                let compiled = papyrus_core::compiler::compile_source_with_path(source, &imports, papyrus_core::profile::Game::Starfield, Some(&flags), None);
                let messages: Vec<String> = compiled.diagnostics.iter().map(|d| format!("{name}:{}: {}", d.line, d.message)).collect();
                if compiled.ok { Vec::new() } else { messages }
            })
            .chain(ported.par_iter().filter_map(|p| p.as_ref().err().cloned()))
            .collect();
        std::fs::write(out.join("failed.txt"), failed.join("\n")).unwrap();
        println!("{} scripts, {} errors in {} scripts", ported.len(), failed.len(), failed.iter().filter_map(|f| f.rsplit_once(':').map(|(a, _)| a.rsplit_once(':').map_or(a, |(n, _)| n))).collect::<HashSet<_>>().len());
    }
}
