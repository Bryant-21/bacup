//! A GECK `ref` variable holds base forms as well as references (`Quest.rSound = SomeSound`), but its owner script
//! cannot see what other scripts store in it. This pass over every script of the run finds the `Owner.member = <base
//! form>` writes, so the owner's property is a Form ([`FORM_REF_MEMBERS_KEY`]) and every reader's member type says so.

use crate::script_synthesizer::{QUEST_SCRIPT_FORM_KEY, QUEST_SCRIPT_MEMBERS_KEY, QUEST_SCRIPT_MEMBER_TYPES_KEY};
use fnv_script_native::ast::{Expr, LValue, Script, Stmt};
use fnv_script_native::function_map::FunctionMap;
use serde_json::Value;
use std::collections::BTreeSet;

/// On an SCPT payload: the lowercase names of its own `ref` variables other scripts set to a base form.
pub const FORM_REF_MEMBERS_KEY: &str = "__form_ref_members";

/// `"<script source key, upper case>|<member, lower case>"`.
pub type FormRefMembers = BTreeSet<String>;

/// Not base forms: references, and globals (a global as a value is its number).
const REFERENCE_SIGNATURES: [&str; 10] = ["GLOB", "REFR", "ACHR", "ACRE", "PGRE", "PMIS", "PBEA", "PFLA", "PCBE", "PARW"];

fn sources(payload: &Value) -> Vec<Script> {
    payload.get("fields").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|field| field.get("SCTX"))
        .filter_map(|source| crate::dialogue::decode_script_source(source).ok())
        .filter_map(|source| fnv_script_native::parser::parse_script(&source).ok())
        .collect()
}

fn is_base_form(value: &Expr, symbols: Option<&serde_json::Map<String, Value>>, functions: &FunctionMap) -> bool {
    match value {
        Expr::Ident(name) => symbols
            .and_then(|symbols| symbols.get(&name.to_ascii_lowercase()))
            .and_then(|symbol| Some((symbol.get("form_key")?, symbol.get("signature")?.as_str()?)))
            .is_some_and(|(_, signature)| !REFERENCE_SIGNATURES.contains(&signature)),
        Expr::Call(call) => functions.get_for_arity(&call.name, call.args.len()).is_some_and(|entry| entry.return_kind.eq_ignore_ascii_case("formkey")),
        Expr::Member { name, .. } => functions.get_for_arity(name, 0).is_some_and(|entry| entry.return_kind.eq_ignore_ascii_case("formkey")),
        _ => false,
    }
}

fn writes(stmts: &[Stmt], symbols: Option<&serde_json::Map<String, Value>>, functions: &FunctionMap, out: &mut FormRefMembers) {
    for stmt in stmts {
        match stmt {
            Stmt::Set { target: LValue::Member { receiver: Expr::Ident(receiver), name }, value } if is_base_form(value, symbols, functions) => {
                let owner = symbols.and_then(|symbols| symbols.get(&receiver.to_ascii_lowercase())).and_then(|symbol| symbol.get(QUEST_SCRIPT_FORM_KEY)?.as_str());
                if let Some(owner) = owner {
                    out.insert(format!("{}|{}", owner.to_ascii_uppercase(), name.to_ascii_lowercase()));
                }
            }
            Stmt::If { then_branch, elif_branches, else_branch, .. } => {
                writes(then_branch, symbols, functions, out);
                elif_branches.iter().for_each(|(_, body)| writes(body, symbols, functions, out));
                writes(else_branch, symbols, functions, out);
            }
            Stmt::While { body, .. } | Stmt::ForEach { body, .. } => writes(body, symbols, functions, out),
            _ => {}
        }
    }
}

pub fn collect<'a>(payloads: impl Iterator<Item = &'a Value>, functions: &FunctionMap) -> FormRefMembers {
    let mut found = FormRefMembers::new();
    for payload in payloads {
        let symbols = payload.get("__source_form_symbols").and_then(Value::as_object);
        for script in sources(payload) {
            script.blocks.iter().for_each(|block| writes(&block.statements, symbols, functions, &mut found));
        }
    }
    found
}

/// Marks `payload`'s own script (`own_key`) and types the members it reads through its symbols.
pub fn attach(payload: &mut Value, own_key: &str, found: &FormRefMembers) {
    if found.is_empty() {
        return;
    }
    let own_prefix = format!("{}|", own_key.to_ascii_uppercase());
    let own: Vec<Value> = found.range(own_prefix.clone()..).take_while(|key| key.starts_with(&own_prefix))
        .map(|key| Value::String(key[own_prefix.len()..].to_string())).collect();
    if !own.is_empty() {
        payload[FORM_REF_MEMBERS_KEY] = Value::Array(own);
    }
    let Some(symbols) = payload.get_mut("__source_form_symbols").and_then(Value::as_object_mut) else { return };
    for metadata in symbols.values_mut() {
        let Some(script) = metadata.get(QUEST_SCRIPT_FORM_KEY).and_then(Value::as_str).map(str::to_ascii_uppercase) else { continue };
        let members: Vec<String> = metadata.get(QUEST_SCRIPT_MEMBERS_KEY).and_then(Value::as_array).into_iter().flatten()
            .filter_map(Value::as_str).filter(|member| found.contains(&format!("{script}|{}", member.to_ascii_lowercase()))).map(str::to_string).collect();
        // Only a declared `ref` can turn out to hold a form; an Int or Float member keeps its type.
        let declared_ref = |metadata: &Value, member: &str| metadata.get(QUEST_SCRIPT_MEMBER_TYPES_KEY).and_then(Value::as_object)
            .and_then(|types| types.iter().find(|(name, _)| name.eq_ignore_ascii_case(member)))
            .is_some_and(|(_, ty)| ty.as_str() == Some("ObjectReference"));
        let members: Vec<String> = members.into_iter().filter(|member| declared_ref(metadata, member)).collect();
        for member in members {
            if metadata.get(QUEST_SCRIPT_MEMBER_TYPES_KEY).is_none() {
                metadata[QUEST_SCRIPT_MEMBER_TYPES_KEY] = Value::Object(Default::default());
            }
            if let Some(types) = metadata[QUEST_SCRIPT_MEMBER_TYPES_KEY].as_object_mut() {
                types.retain(|name, _| !name.eq_ignore_ascii_case(&member));
                types.insert(member, Value::String("Form".into()));
            }
        }
    }
}
