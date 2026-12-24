//! The fallback check mirrors Tales' `LeveledListCatalog.h`, `Fo76Conditions.h` and `LeveledListCompile.h`.
//! A list it flags still saves, but Tales rolls it through Fallout 4 instead of the FO76 way.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{Map, Value, json};

use super::leveled_form::{self, PreviewCache, SituationState};
use super::{ActionPick, ActionResult, Badge, EntryProblem, EntryView, FeatureExtension, InspectorTab, RemoveWording, ResultView, SectionAction};
use crate::catalog_io::parse_form_key;
use crate::forms::{FormSource, PluginRecords};
use crate::model::{FeatureDocument, Problem, Row, Status};
use crate::simulate::{Finding, ListPreview, fmt_g};
use crate::widgets::conditions::{ConditionState, OPS, RUN_ONS};
use crate::widgets::functions::{TALES_PROVIDERS, by_id};
use crate::widgets::templates;
use ui_kit::dear_app::imgui::Ui;

pub const FEATURE: &str = "LeveledLists";
pub const LIST_SIGNATURES: [&str; 2] = ["LVLI", "LVLN"];

pub const FLAGS: [(i64, &str); 7] = [
    (0x01, "All levels"),
    (0x02, "Each in count"),
    (0x04, "Use all"),
    (0x08, "Disable if nothing"),
    (0x40, "First match"),
    (0x80, "Shift up"),
    (0x200, "Weighted"),
];
pub const IGNORED_FLAGS: [(i64, &str); 3] = [(0x10, "Dispenser"), (0x20, "Don't show as marker"), (0x100, "Workshop list")];
pub const KNOWN_FLAGS: i64 = 0x01 | 0x02 | 0x04 | 0x08 | 0x40 | 0x80 | 0x200;
pub const IGNORED_FLAG_MASK: i64 = 0x10 | 0x20 | 0x100;

const KEYED_SECTIONS: [&str; 4] = ["condition_forms", "curves", "regions", "delegates"];

fn value(number: impl Into<Value>) -> Value {
    json!({"value": number.into()})
}

/// The key Tales looks a form up by: plugin case-insensitive, leading zeros immaterial.
pub fn canon(key: &str) -> String {
    match parse_form_key(key) {
        Some((plugin, id)) => format!("{plugin}:{id:X}"),
        None => key.to_owned(),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn text_of(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or("")
}

fn py_repr(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => format!("'{s}'"),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.into(),
        Some(other) => other.to_string(),
    }
}

fn number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        _ => 0.0,
    }
}

pub fn flags_of(row: &Value) -> i64 {
    row.get("flags").and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))).unwrap_or(0)
}

fn entries_of(row: &Value) -> &[Value] {
    row.get("entries").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginEntry {
    pub form: String,
    pub level: i64,
    pub count: i64,
    pub chance_none: i64,
    pub owner: String,
    pub owner_is_faction: bool,
    /// COED: faction rank, else a global's FormID resolved into `owner_global`.
    pub owner_data: i64,
    pub owner_global: String,
    pub health: Option<f64>,
}

impl PluginEntry {
    pub fn new(form: &str, level: i64, count: i64, chance_none: i64) -> Self {
        Self { form: form.to_owned(), level, count, chance_none, ..Self::default() }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginList {
    pub target: String,
    pub editor_id: String,
    pub signature: String,
    pub flags: i64,
    pub chance_none: i64,
    pub max_count: i64,
    pub chance_global: String,
    pub entries: Vec<PluginEntry>,
}

fn entry_json(entry: &PluginEntry) -> Value {
    let mut row = json!({
        "form": entry.form, "level": value(entry.level), "count": value(entry.count),
        "chance_none": value(entry.chance_none), "conditions": [],
    });
    if !entry.owner.is_empty() || entry.health.is_some() {
        let mut extra = Map::new();
        extra.insert("health".into(), json!(entry.health.unwrap_or(1.0)));
        if !entry.owner.is_empty() {
            extra.insert("owner".into(), json!(entry.owner));
            if entry.owner_is_faction {
                extra.insert("rank".into(), json!(entry.owner_data));
            } else if !entry.owner_global.is_empty() {
                extra.insert("global".into(), json!(entry.owner_global));
            }
        }
        row["extra"] = Value::Object(extra);
    }
    row
}

pub fn list_from_plugin(list: &PluginList) -> Value {
    let mut chance = value(list.chance_none);
    if !list.chance_global.is_empty() {
        chance["global"] = json!(list.chance_global);
    }
    json!({
        "source": list.target, "target": list.target, "editor_id": list.editor_id,
        "signature": list.signature, "scope": "always", "flags": list.flags & 0x07,
        "chance_none": chance, "max_count": value(list.max_count), "conditions": [],
        "entries": list.entries.iter().map(entry_json).collect::<Vec<_>>(),
    })
}

fn shown(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Where the catalog's entries no longer match the plugin's (form, level, count, by position).
pub fn entry_differences(catalog_list: &Value, plugin_list: &PluginList) -> Vec<String> {
    let rows = entries_of(catalog_list);
    let mut out = Vec::new();
    if rows.len() != plugin_list.entries.len() {
        out.push(format!("{} catalog entries, {} in the plugin", rows.len(), plugin_list.entries.len()));
    }
    for (index, (row, entry)) in rows.iter().zip(&plugin_list.entries).enumerate() {
        let mut parts = Vec::new();
        if row.get("form").and_then(Value::as_str) != Some(entry.form.as_str()) {
            parts.push(format!("form {} vs {}", shown(row.get("form")), entry.form));
        }
        for (name, plugin_value) in [("level", entry.level), ("count", entry.count)] {
            let mine = row.get(name).and_then(|v| v.get("value"));
            if mine.and_then(Value::as_f64) != Some(plugin_value as f64) {
                parts.push(format!("{name} {} vs {plugin_value}", shown(mine)));
            }
        }
        if !parts.is_empty() {
            out.push(format!("entry {}: {}", index + 1, parts.join(", ")));
        }
    }
    out
}

fn read_list(records: &dyn PluginRecords, form_id: u32, signature: &str, editor_id: &str) -> PluginList {
    let mut row = PluginList {
        target: records.key(form_id),
        editor_id: editor_id.to_owned(),
        signature: signature.to_owned(),
        ..PluginList::default()
    };
    let u16_at = |data: &[u8], at: usize| i64::from(u16::from_le_bytes([data[at], data[at + 1]]));
    let u32_at = |data: &[u8], at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    for (sig, data) in records.subrecords(form_id) {
        match sig.as_str() {
            "LVLD" if !data.is_empty() => row.chance_none = i64::from(data[0]),
            "LVLM" if !data.is_empty() => row.max_count = i64::from(data[0]),
            "LVLF" if !data.is_empty() => row.flags = i64::from(data[0]),
            "LVLG" if data.len() >= 4 => {
                let global = u32_at(&data, 0);
                row.chance_global = if global != 0 { records.key(global) } else { String::new() };
            }
            "LVLO" if data.len() >= 12 => {
                row.entries.push(PluginEntry::new(
                    &records.key(u32_at(&data, 4)),
                    u16_at(&data, 0),
                    u16_at(&data, 8),
                    i64::from(data[10]),
                ));
            }
            "COED" if data.len() >= 12 => {
                let Some(entry) = row.entries.last_mut() else { continue };
                let (owner, data_value) = (u32_at(&data, 0), u32_at(&data, 4));
                if owner != 0 {
                    entry.owner = records.key(owner);
                    entry.owner_is_faction = records.signature_of(&entry.owner).as_deref() == Some("FACT");
                    if entry.owner_is_faction {
                        entry.owner_data = i64::from(data_value as i32);
                    } else if data_value != 0 {
                        entry.owner_global = records.key(data_value);
                    }
                }
                entry.health = Some(f64::from(f32::from_le_bytes([data[8], data[9], data[10], data[11]])));
            }
            _ => {}
        }
    }
    row
}

/// The LVLI/LVLN records the open plugin defines or overrides, by EditorID.
pub fn read_plugin_lists(records: &dyn PluginRecords) -> Vec<PluginList> {
    let mut lists: Vec<PluginList> = LIST_SIGNATURES
        .iter()
        .flat_map(|signature| {
            records.records(signature).into_iter().map(move |(form_id, editor_id)| (form_id, *signature, editor_id))
        })
        .map(|(form_id, signature, editor_id)| read_list(records, form_id, signature, &editor_id))
        .collect();
    lists.sort_by_cached_key(|row| row.editor_id.to_lowercase());
    lists
}

/// Whether the load has a key in a role.
pub type Loaded<'a> = &'a dyn Fn(&str, &str) -> bool;
pub type NameOf<'a> = &'a dyn Fn(&str) -> String;

fn param_role(function: i64) -> &'static str {
    match function {
        579 | 8007 => "keyword",
        853 => "recipe",
        857 => "quest",
        _ => "any",
    }
}

/// Entry, value-global and any-role keys only need to exist (Tales' FormRole).
pub fn role_accepts(role: &str, signature: &str) -> bool {
    let accepted: &[&str] = match role {
        "list" => &["LVLI", "LVLN"],
        "global" => &["GLOB"],
        "reference" => &["REFR", "ACHR", "PGRE", "PMIS", "PARW", "PBAR", "PBEA", "PCON", "PFLA", "PHZD"],
        "keyword" => &["KYWD"],
        "recipe" => &["COBJ"],
        "quest" => &["QUST"],
        "owner" => &["NPC_", "FACT"],
        _ => return true,
    };
    accepted.contains(&signature)
}

pub fn forms_loaded(records: &dyn PluginRecords, key: &str, role: &str) -> bool {
    records.signature_of(key).is_some_and(|signature| role_accepts(role, &signature))
}

fn is_form(param: Option<&Value>) -> bool {
    param.is_some_and(|p| p.as_object().is_some_and(|o| !o.contains_key("raw")))
}

fn function_of(condition: &Value) -> Option<i64> {
    condition.get("function").and_then(Value::as_i64)
}

fn params_of(condition: &Value) -> (Option<&Value>, Option<&Value>) {
    match condition.get("params").and_then(Value::as_array) {
        Some(params) if truthy(condition.get("params")) => {
            (params.first().filter(|v| !v.is_null()), params.get(1).filter(|v| !v.is_null()))
        }
        _ => (None, None),
    }
}

#[derive(PartialEq)]
enum Kind {
    Native,
    Provider,
    Fixed,
    Unsupported,
}

/// As Tales' `RuleFor`.
fn kind_of(condition: &Value) -> Kind {
    let function = function_of(condition);
    let (first, second) = params_of(condition);
    if function == Some(149) && is_form(second) {
        return Kind::Provider;
    }
    if first.is_none() && matches!(function, Some(72 | 359 | 853 | 74)) {
        return Kind::Fixed;
    }
    let Some(known) = function.and_then(by_id) else { return Kind::Unsupported };
    if TALES_PROVIDERS.contains(&known.id) {
        return Kind::Provider;
    }
    if known.note.starts_with("Always") { Kind::Fixed } else { Kind::Native }
}

fn raw_of(param: Option<&Value>) -> Option<f64> {
    param.and_then(|p| p.get("raw")).and_then(Value::as_f64)
}

fn provider_resolved(condition: &Value, document: &Value) -> bool {
    let (param, second) = params_of(condition);
    let form = is_form(param);
    let function = function_of(condition).unwrap_or(-1);
    let region_of = |key: &str| document.get("regions").and_then(|r| r.get(canon(key)));
    let source = |p: Option<&Value>| text_of(p.and_then(|p| p.get("source"))).to_owned();
    let has_form = form && truthy(param.and_then(|p| p.get("form")));
    match function {
        938 => {
            if form {
                parse_form_key(&source(param)).is_some()
            } else {
                truthy(param) && raw_of(param).is_some_and(|raw| 0.0 < raw.trunc() && raw.trunc() < f64::from(0x100_0000))
            }
        }
        846 => {
            if form {
                parse_form_key(&source(param)).is_some_and(|(_, id)| id == 0x129D)
            } else {
                truthy(param) && raw_of(param) == Some(f64::from(0x129D))
            }
        }
        149 => {
            let region = region_of(&source(second));
            has_form
                && truthy(region)
                && truthy(region.and_then(|r| r.get("world")))
                && truthy(region.and_then(|r| r.get("polygons")))
        }
        579 | 8007 | 853 | 857 => has_form,
        737 | 906 => form && parse_form_key(&source(param)).is_some(),
        849 => {
            let Some(region) = (if form { region_of(&source(param)) } else { None }).filter(|r| truthy(Some(r))) else {
                return false;
            };
            if truthy(region.get("nuke")) {
                has_form
            } else {
                truthy(region.get("world")) && truthy(region.get("polygons"))
            }
        }
        875 => {
            form && document.get("condition_forms").is_some_and(|c| c.get(canon(&source(param))).is_some())
                && matches!(condition.get("run_on").and_then(Value::as_str), Some("subject" | "target"))
                && !truthy(condition.get("global"))
        }
        _ => true,
    }
}

pub fn item_where(index: usize, entry: &Value, name_of: NameOf) -> String {
    let form = text_of(entry.get("form"));
    let name = if form.is_empty() { String::new() } else { name_of(form) };
    format!("item {} ({})", index + 1, if name.is_empty() { "no item picked" } else { &name })
}

/// `check 1 "The player has perk X" (HasPerk, 448)`, without the sentence when no builder check fits.
pub fn check_where(index: usize, condition: &Value, name_of: NameOf) -> String {
    let function = function_of(condition);
    let label = match function.and_then(by_id) {
        Some(known) => format!("{}, {}", known.name, known.id),
        None => format!("function {}", function.map_or_else(|| "None".to_owned(), |f| f.to_string())),
    };
    if templates::matching(condition).is_none() {
        return format!("check {} ({label})", index + 1);
    }
    format!("check {} \"{}\" ({label})", index + 1, templates::sentence(condition, name_of))
}

fn finding(reason: impl Into<String>, where_: &str, item: Option<usize>, check: Option<usize>) -> Finding {
    Finding { item, check, reason: reason.into(), where_: where_.to_owned() }
}

pub fn finding_text(finding: &Finding) -> String {
    if finding.where_.is_empty() { finding.reason.clone() } else { format!("{}: {}", finding.where_, finding.reason) }
}

fn value_problems(row: Option<&Value>, document: &Value, where_: &str, item: Option<usize>) -> Vec<Finding> {
    let mut out = Vec::new();
    if truthy(row.and_then(|r| r.get("unresolved"))) {
        out.push(finding("unresolved value", where_, item, None));
    }
    if let Some(curve) = row.and_then(|r| r.get("curve")).filter(|c| truthy(Some(c))) {
        let name = curve.as_str().unwrap_or("");
        if document.get("curves").and_then(|c| c.get(canon(name))).is_none() {
            out.push(finding(format!("curve {name} is not in the file"), where_, item, None));
        }
    }
    out
}

/// A key a list needs the load to have, with the role and the item it is for.
type Required = (String, &'static str, Option<usize>);

struct Walk<'a> {
    document: &'a Value,
    quest: &'a str,
    name_of: NameOf<'a>,
    out: Vec<Finding>,
    required: Vec<Required>,
    current: Option<usize>,
}

impl Walk<'_> {
    fn visit(&mut self, condition: &Value) {
        let current = self.current;
        if let Some(global) = condition.get("global").and_then(Value::as_str).filter(|g| !g.is_empty()) {
            self.required.push((global.to_owned(), "global", current));
        }
        if let Some(reference) = condition.get("reference").and_then(Value::as_str).filter(|g| !g.is_empty()) {
            self.required.push((reference.to_owned(), "reference", current));
        }
        for param in condition.get("params").and_then(Value::as_array).into_iter().flatten() {
            if is_form(Some(param))
                && let Some(form) = param.get("form").and_then(Value::as_str).filter(|f| !f.is_empty())
            {
                let role = param_role(function_of(condition).unwrap_or(-1));
                self.required.push((form.to_owned(), role, current));
            }
        }
    }

    fn walk(&mut self, rows: &[Value], where_: &str, visiting: &mut BTreeSet<String>, item: Option<usize>, top: Option<usize>) {
        for (index, condition) in rows.iter().enumerate() {
            self.visit(condition);
            let check = top.unwrap_or(index);
            let name = format!("{where_}, {}", check_where(index, condition, self.name_of));
            let fail = |walk: &mut Self, reason: String| walk.out.push(finding(reason, &name, item, Some(check)));
            let op = condition.get("op").and_then(Value::as_str);
            if !op.is_some_and(|op| OPS.contains(&op)) {
                fail(self, format!("operator {} is not one of {}", py_repr(condition.get("op")), OPS.join(", ")));
                continue;
            }
            if truthy(condition.get("unresolved")) || truthy(condition.get("unsupported_flags")) {
                fail(self, "unresolved".into());
                continue;
            }
            let run_on = condition.get("run_on").and_then(Value::as_str);
            if !run_on.is_some_and(|r| RUN_ONS.contains(&r)) {
                fail(self, format!("run on {} is not supported", py_repr(condition.get("run_on"))));
                continue;
            }
            if matches!(run_on, Some("active_players" | "potential_players")) && !self.quest.is_empty() {
                fail(self, "a player-set run-on with a list quest is not supported".into());
                continue;
            }
            let kind = kind_of(condition);
            if kind == Kind::Unsupported {
                fail(self, "Tales doesn't answer this function".into());
                continue;
            }
            if kind == Kind::Provider && !provider_resolved(condition, self.document) {
                fail(self, "its parameters don't fit what Tales needs".into());
                continue;
            }
            if function_of(condition) != Some(875) {
                continue;
            }
            let source = text_of(condition.get("params").and_then(|p| p.get(0)).and_then(|p| p.get("source"))).to_owned();
            let key = canon(&source);
            if visiting.contains(&key) {
                fail(self, format!("condition form {source} refers back to itself"));
                continue;
            }
            visiting.insert(key.clone());
            let nested = self.document.get("condition_forms").and_then(|c| c.get(&key)).and_then(Value::as_array);
            let nested: Vec<Value> = nested.cloned().unwrap_or_default();
            self.walk(&nested, &format!("{name}, condition form {source}"), visiting, item, Some(check));
            visiting.remove(&key);
        }
    }
}

fn canonical(document: &Value) -> Value {
    let mut out = document.as_object().cloned().unwrap_or_default();
    for section in KEYED_SECTIONS {
        let canonical: Map<String, Value> = document
            .get(section)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(key, item)| (canon(key), item.clone()))
            .collect();
        out.insert(section.into(), Value::Object(canonical));
    }
    Value::Object(out)
}

/// Why Tales would roll this list through Fallout 4 instead; empty means it rolls FO76's way.
pub fn fallback_findings(catalog_list: &Value, document: &Value, loaded: Option<Loaded>, name_of: NameOf) -> Vec<Finding> {
    let document = canonical(document);
    let quest = text_of(catalog_list.get("quest"));
    let mut walk = Walk { document: &document, quest, name_of, out: Vec::new(), required: Vec::new(), current: None };
    walk.required.push((text_of(catalog_list.get("target")).to_owned(), "list", None));

    let require_value = |walk: &mut Walk, row: Option<&Value>| {
        if let Some(global) = row.and_then(|r| r.get("global")).and_then(Value::as_str).filter(|g| !g.is_empty()) {
            walk.required.push((global.to_owned(), "value_global", walk.current));
        }
    };
    for (key, label) in [("chance_none", "the list's chance of nothing"), ("max_count", "the list's most of one item")] {
        let row = catalog_list.get(key);
        let problems = value_problems(row, &document, label, None);
        walk.out.extend(problems);
        require_value(&mut walk, row);
    }
    let flags = flags_of(catalog_list);
    let unknown = flags & !(KNOWN_FLAGS | IGNORED_FLAG_MASK);
    if unknown != 0 {
        walk.out.push(finding(format!("unknown flags {unknown:#x}"), "", None, None));
    }
    let list_conditions = conditions_of(catalog_list);
    walk.walk(list_conditions, "the list", &mut BTreeSet::new(), None, None);
    let entries = entries_of(catalog_list);
    for (index, entry) in entries.iter().enumerate() {
        walk.current = Some(index);
        let where_ = item_where(index, entry, name_of);
        let form = text_of(entry.get("form"));
        walk.required.push((form.to_owned(), "entry", Some(index)));
        if let Some(delegate) = document.get("delegates").and_then(|d| d.get(canon(form))).and_then(Value::as_str).filter(|d| !d.is_empty()) {
            walk.required.push((delegate.to_owned(), "list", Some(index)));
        }
        for (key, label) in [("level", "level"), ("count", "count"), ("chance_none", "chance of nothing")] {
            let row = entry.get(key);
            let problems = value_problems(row, &document, &format!("{where_}, {label}"), Some(index));
            walk.out.extend(problems);
            require_value(&mut walk, row);
        }
        let extra = entry.get("extra");
        for (key, role) in [("owner", "owner"), ("global", "global")] {
            if let Some(found) = extra.and_then(|e| e.get(key)).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                walk.required.push((found.to_owned(), role, Some(index)));
            }
        }
        walk.walk(conditions_of(entry), &where_, &mut BTreeSet::new(), Some(index), None);
    }
    if let Some(loaded) = loaded {
        let mut seen = BTreeSet::new();
        let required = std::mem::take(&mut walk.required);
        for (key, role, index) in required {
            if !key.is_empty() && !seen.contains(&key) && !loaded(&key, role) {
                seen.insert(key.clone());
                let where_ = index.map_or_else(String::new, |i| item_where(i, &entries[i], name_of));
                walk.out.push(finding(
                    format!("form {key} not loaded or not a {}", role.replace('_', " ")),
                    &where_,
                    index,
                    None,
                ));
            }
        }
    }
    walk.out
}

fn conditions_of(row: &Value) -> &[Value] {
    row.get("conditions").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// `simulate::Hooks::fallback_findings`: the preview's own check has no plugin load behind it.
pub fn fallback_hook(row: &Value, document: &Value, name_of: &dyn Fn(&str) -> String) -> Vec<Finding> {
    fallback_findings(row, document, None, name_of)
}

pub fn fallback_reasons(catalog_list: &Value, document: &Value, loaded: Option<Loaded>, name_of: NameOf) -> Vec<String> {
    fallback_findings(catalog_list, document, loaded, name_of).iter().map(finding_text).collect()
}

pub fn roll_summary(row: &Value) -> String {
    let flags = flags_of(row);
    let entries = entries_of(row);
    let mut parts = vec![if flags & 0x04 != 0 {
        format!("Gives every item that passes, of {}", entries.len())
    } else {
        format!("Picks one of {} items", entries.len())
    }];
    let chance_row = row.get("chance_none");
    let chance = number(chance_row.and_then(|c| c.get("value")));
    let from_global = truthy(chance_row.and_then(|c| c.get("global")));
    if chance != 0.0 || from_global {
        parts.push(format!("{}% chance of nothing{}", fmt_g(chance), if from_global { " (from a global)" } else { "" }));
    }
    if flags & 0x02 != 0 {
        parts.push("each count rolls separately".into());
    }
    if flags & 0x40 != 0 {
        parts.push("first passing item wins".into());
    }
    if flags & 0x200 != 0 {
        parts.push("weighted".into());
    }
    let checked = entries.iter().filter(|entry| !conditions_of(entry).is_empty()).count();
    if checked > 0 {
        parts.push(format!("{checked} item(s) have checks"));
    }
    if !conditions_of(row).is_empty() {
        parts.push("the list has checks".into());
    }
    let sentences: Vec<String> = parts
        .iter()
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
        })
        .collect();
    format!("{}.", sentences.join(". "))
}

pub fn flag_names(flags: i64) -> String {
    let mut names: Vec<String> =
        FLAGS.iter().chain(IGNORED_FLAGS.iter()).filter(|(bit, _)| flags & bit != 0).map(|(_, name)| (*name).to_owned()).collect();
    let unknown = flags & !(KNOWN_FLAGS | IGNORED_FLAG_MASK);
    if unknown != 0 {
        names.push(format!("unknown {unknown:#x}"));
    }
    if names.is_empty() { "none".into() } else { names.join(", ") }
}

/// The keyed sections after every master's catalog and this plugin's own layer merged.
pub fn merged_view(doc: &FeatureDocument) -> Value {
    let sections = doc.sections();
    let mut out = Map::new();
    for section in KEYED_SECTIONS.into_iter().filter(|s| sections.contains(s)) {
        let rows: Map<String, Value> = doc
            .rows(section)
            .unwrap_or_default()
            .into_iter()
            .filter(|row| row.status != Status::Removed)
            .map(|row| (row.key, row.entry))
            .collect();
        out.insert(section.into(), Value::Object(rows));
    }
    Value::Object(out)
}

fn loader<'a>(forms: Option<&'a dyn FormSource>) -> Option<impl Fn(&str, &str) -> bool + 'a> {
    let records = forms?.plugin_records()?;
    Some(move |key: &str, role: &str| forms_loaded(records, key, role))
}

fn namer<'a>(forms: Option<&'a dyn FormSource>) -> impl Fn(&str) -> String + 'a {
    move |key: &str| {
        let described = forms.filter(|_| !key.is_empty()).and_then(|f| f.describe(key)).filter(|d| !d.is_empty());
        described.map_or_else(|| key.to_owned(), |d| d.split(" [").next().unwrap_or("").to_owned())
    }
}

/// What importing a list from the plugin did; the tool shows the message and selects `key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportOutcome {
    Added(String),
    AlreadyThere { key: String, message: String },
    NotAList(String),
}

struct PluginCache {
    plugin: String,
    lists: Vec<PluginList>,
    by_key: HashMap<String, usize>,
}

struct MergedCache {
    key: (usize, u64),
    view: Arc<(Value, HashMap<String, Value>)>,
}

type EntryKey = (usize, u64, String);

fn doc_id(doc: &FeatureDocument) -> usize {
    std::ptr::from_ref(doc) as usize
}

pub struct LeveledListsExtension {
    plugin: Mutex<Option<Arc<PluginCache>>>,
    merged: Mutex<Option<MergedCache>>,
    findings: Mutex<BTreeMap<EntryKey, Arc<Vec<Finding>>>>,
    preview: Mutex<PreviewCache>,
    pub situation: Mutex<SituationState>,
    pub only_eligible: AtomicBool,
    pub conditions: Mutex<BTreeMap<String, ConditionState>>,
    check_titles: Mutex<BTreeMap<usize, &'static str>>,
}

impl LeveledListsExtension {
    pub const fn new() -> Self {
        Self {
            plugin: Mutex::new(None),
            merged: Mutex::new(None),
            findings: Mutex::new(BTreeMap::new()),
            preview: Mutex::new(PreviewCache::new()),
            situation: Mutex::new(SituationState::new()),
            only_eligible: AtomicBool::new(false),
            conditions: Mutex::new(BTreeMap::new()),
            check_titles: Mutex::new(BTreeMap::new()),
        }
    }

    fn plugin_cache(&self, forms: Option<&dyn FormSource>) -> Option<Arc<PluginCache>> {
        let records = forms?.plugin_records()?;
        let name = records.plugin_name();
        let mut cache = lock(&self.plugin);
        if cache.as_ref().is_none_or(|c| c.plugin != name) {
            let lists = read_plugin_lists(records);
            let mut by_key = HashMap::new();
            for (index, row) in lists.iter().enumerate() {
                by_key.entry(canon(&row.target)).or_insert(index);
            }
            *cache = Some(Arc::new(PluginCache { plugin: name, lists, by_key }));
        }
        cache.clone()
    }

    /// The open plugin's own leveled lists, read once per plugin.
    pub fn plugin_lists(&self, forms: Option<&dyn FormSource>) -> Vec<PluginList> {
        self.plugin_cache(forms).map_or_else(Vec::new, |c| c.lists.clone())
    }

    pub fn plugin_list(&self, forms: Option<&dyn FormSource>, key: &str) -> Option<PluginList> {
        let cache = self.plugin_cache(forms)?;
        cache.by_key.get(&canon(key)).map(|&i| cache.lists[i].clone())
    }

    /// The import picker's rows: `(key, label)`, `* ` marking lists the catalog already has.
    pub fn import_candidates(&self, doc: &FeatureDocument, forms: Option<&dyn FormSource>, text: &str, limit: usize) -> Vec<(String, String)> {
        let in_catalog: BTreeSet<String> = catalog_keys(doc).keys().cloned().collect();
        let needle = text.to_lowercase();
        self.plugin_lists(forms)
            .iter()
            .filter(|row| needle.is_empty() || row.editor_id.to_lowercase().contains(&needle) || row.target.to_lowercase().contains(&needle))
            .map(|row| {
                let marker = if in_catalog.contains(&canon(&row.target)) { "* " } else { "" };
                let editor_id = if row.editor_id.is_empty() { "<no EditorID>" } else { &row.editor_id };
                (row.target.clone(), format!("{marker}{editor_id} [{}] {}  {} items", row.signature, row.target, row.entries.len()))
            })
            .take(limit)
            .collect()
    }

    /// Copies the plugin's list `key` into the catalog (the picker's "apply").
    pub fn import_list(&self, doc: &mut FeatureDocument, forms: Option<&dyn FormSource>, key: &str) -> Option<ImportOutcome> {
        if key.is_empty() {
            return None;
        }
        let plugin_name = forms.and_then(FormSource::plugin_records).map(PluginRecords::plugin_name).unwrap_or_default();
        let Some(plugin_list) = self.plugin_list(forms, key) else {
            return Some(ImportOutcome::NotAList(format!("{key} is not a list {plugin_name} defines or overrides.")));
        };
        if let Some(present) = catalog_keys(doc).get(&canon(key)) {
            let name = if plugin_list.editor_id.is_empty() { key } else { &plugin_list.editor_id };
            return Some(ImportOutcome::AlreadyThere { key: present.clone(), message: format!("{name} is already in the catalog.") });
        }
        let added = doc.set_entry("lists", list_from_plugin(&plugin_list), None).ok()?;
        Some(ImportOutcome::Added(added))
    }

    /// (merged keyed sections, merged lists by canonical target), cached per edit.
    pub fn merged(&self, doc: &FeatureDocument) -> Arc<(Value, HashMap<String, Value>)> {
        let key = (doc_id(doc), doc.revision());
        let mut cache = lock(&self.merged);
        if cache.as_ref().is_none_or(|c| c.key != key) {
            let lists = if doc.sections().contains(&"lists") {
                doc.rows("lists")
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|row| row.status != Status::Removed && row.entry.is_object())
                    .map(|row| (canon(&row.key), row.entry))
                    .collect()
            } else {
                HashMap::new()
            };
            *cache = Some(MergedCache { key, view: Arc::new((merged_view(doc), lists)) });
        }
        Arc::clone(&cache.as_ref().expect("just filled").view)
    }

    pub fn findings(&self, view: &EntryView) -> Arc<Vec<Finding>> {
        if view.row.status == Status::Removed || !view.entry().is_object() {
            return Arc::default();
        }
        let key = (doc_id(view.doc), view.doc.revision(), view.row.key.clone());
        if let Some(found) = lock(&self.findings).get(&key) {
            return Arc::clone(found);
        }
        let merged = self.merged(view.doc);
        let loaded = loader(view.forms);
        let name_of = |k: &str| view.name_of(k);
        let found = Arc::new(fallback_findings(view.entry(), &merged.0, loaded.as_ref().map(|l| l as Loaded), &name_of));
        let mut cache = lock(&self.findings);
        if cache.len() > 256 {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&found));
        found
    }

    /// The roll preview for the selected entry under the situation bar's settings, or why it is unavailable.
    pub fn preview(&self, view: &EntryView) -> (Option<ListPreview>, String) {
        let entry = view.entry();
        let signature = lock(&self.situation).signature();
        let key = format!("{}|{}|{}|{signature}", doc_id(view.doc), view.doc.revision(), view.row.key);
        if let Some((preview, note)) = lock(&self.preview).get(&key) {
            return (preview, note);
        }
        let merged = self.merged(view.doc);
        let resolve = |k: &str| merged.1.get(&canon(k)).cloned();
        let (mut preview, mut note) = {
            let situation = lock(&self.situation).situation(view, entry, &merged.0, &[]);
            leveled_form::run_preview(entry, &situation, &resolve)
        };
        let unknown_keys: Vec<String> = preview.as_ref().map(|p| p.unknowns.iter().map(|u| u.key.clone()).collect()).unwrap_or_default();
        let assume = lock(&self.situation).assume;
        if !unknown_keys.is_empty() && assume != 0 {
            let situation = lock(&self.situation).situation(view, entry, &merged.0, &unknown_keys);
            (preview, note) = leveled_form::run_preview(entry, &situation, &resolve);
        }
        lock(&self.situation).unknown_count = unknown_keys.len();
        lock(&self.preview).set(key, preview.clone(), note.clone(), unknown_keys);
        (preview, note)
    }

    pub fn histogram_key(&self, view: &EntryView) -> String {
        format!("{}|{}|{}", view.row.key, view.doc.revision(), lock(&self.situation).signature())
    }

    /// Rolls the selected list `ROLLS` times; the result lands in the situation's histogram or `roll_error`.
    pub fn roll(&self, view: &EntryView) {
        let entry = view.entry();
        let merged = self.merged(view.doc);
        let resolve = |k: &str| merged.1.get(&canon(k)).cloned();
        let unknown_keys = lock(&self.preview).unknown_keys();
        let situation = lock(&self.situation).situation(view, entry, &merged.0, &unknown_keys);
        let result = leveled_form::run_sample(entry, &situation, &resolve);
        let key = self.histogram_key(view);
        let mut state = lock(&self.situation);
        match result {
            Ok(counts) => {
                state.roll_error = None;
                state.histogram = Some((key, counts));
            }
            Err(note) => {
                state.roll_error = Some(format!("Can't roll: {note}."));
                state.histogram = None;
            }
        }
    }

    /// Warns, before it happens, when restoring a removed item would hand the whole list to Fallout 4.
    pub fn restore_warning(&self, view: &EntryView, master_entries: &[Value], entries: &[Value], master_index: usize) -> String {
        let merged = self.merged(view.doc);
        let name_of = |k: &str| view.name_of(k);
        let mut restored = view.entry().clone();
        let mut items = entries.to_vec();
        items.push(master_entries[master_index].clone());
        restored["entries"] = Value::Array(items);
        let before = fallback_findings(view.entry(), &merged.0, None, &name_of).len();
        let after = fallback_findings(&restored, &merged.0, None, &name_of);
        if after.len() <= before {
            return String::new();
        }
        let last = &after[after.len() - 1];
        let place = last.where_.split_once(", ").map_or(last.where_.as_str(), |(_, rest)| rest);
        format!("Restoring this item would hand the whole list to Fallout 4's roll: {} ({place}).", last.reason)
    }

    pub fn roll_line(entry: &Value) -> String {
        let scoped = entry.get("scope").and_then(Value::as_str) == Some("seventysix");
        roll_summary(entry) + if scoped { " Only in the SeventySix world." } else { "" }
    }

    fn checks_title(&self, count: usize) -> &'static str {
        let mut titles = lock(&self.check_titles);
        let title: &'static str = titles.entry(count).or_insert_with(|| Box::leak(format!("Checks ({count})").into_boxed_str()));
        title
    }
}

impl Default for LeveledListsExtension {
    fn default() -> Self {
        Self::new()
    }
}

fn catalog_keys(doc: &FeatureDocument) -> BTreeMap<String, String> {
    doc.rows("lists")
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.status != Status::Removed)
        .map(|row| (canon(&row.key), row.key))
        .collect()
}

pub static EXTENSION: LeveledListsExtension = LeveledListsExtension::new();

pub fn register_extension() {
    super::register(FEATURE, &EXTENSION);
}

fn list_tab(ui: &Ui, view: &EntryView) -> Option<Value> {
    leveled_form::draw_list_tab(&EXTENSION, ui, view)
}
fn item_tab(ui: &Ui, view: &EntryView) -> Option<Value> {
    leveled_form::draw_item_tab(&EXTENSION, ui, view)
}
fn checks_tab(ui: &Ui, view: &EntryView) -> Option<Value> {
    leveled_form::draw_checks_tab(&EXTENSION, ui, view)
}
fn owner_tab(ui: &Ui, view: &EntryView) -> Option<Value> {
    leveled_form::draw_owner_tab(&EXTENSION, ui, view)
}
fn in_game_tab(ui: &Ui, view: &EntryView) -> Option<Value> {
    leveled_form::draw_in_game_tab(&EXTENSION, ui, view)
}
fn drops(ui: &Ui, view: &EntryView) -> Option<Value> {
    leveled_form::draw_drops(&EXTENSION, ui, view)
}

impl FeatureExtension for LeveledListsExtension {
    fn section_actions(&self, _doc: &FeatureDocument, section: &str) -> Vec<SectionAction> {
        if section != "lists" {
            return Vec::new();
        }
        vec![SectionAction {
            id: "import".into(),
            label: "Import from plugin...".into(),
            tooltip: "Copy one of the open plugin's leveled lists in, rolling exactly as it does now.".into(),
            pick: ActionPick::Candidates,
            needs_plugin_records: true,
        }]
    }

    /// `import:<FormKey>` copies that plugin list in (the host opens the picker over `action_candidates` first).
    fn run_section_action(&self, id: &str, doc: &mut FeatureDocument, _section: &str, forms: Option<&dyn FormSource>) -> ActionResult {
        let Some(key) = id.strip_prefix("import:") else { return ActionResult::default() };
        match self.import_list(doc, forms, key) {
            Some(ImportOutcome::Added(key)) => ActionResult { select: Some(key), notice: None },
            Some(ImportOutcome::AlreadyThere { key, message }) => ActionResult { select: Some(key), notice: Some((message, false)) },
            Some(ImportOutcome::NotAList(message)) => ActionResult { select: None, notice: Some((message, true)) },
            None => ActionResult::default(),
        }
    }

    fn action_candidates(&self, id: &str, doc: &FeatureDocument, forms: Option<&dyn FormSource>, text: &str, limit: usize) -> Vec<(String, String)> {
        if id == "import" { self.import_candidates(doc, forms, text, limit) } else { Vec::new() }
    }

    fn warm(&self, forms: &dyn FormSource) {
        self.plugin_cache(Some(forms));
    }

    fn problems(&self, doc: &FeatureDocument, forms: Option<&dyn FormSource>) -> Vec<Problem> {
        if doc.name != FEATURE {
            return Vec::new();
        }
        let merged = self.merged(doc);
        let loaded = loader(forms);
        let name_of = namer(forms);
        doc.rows("lists")
            .unwrap_or_default()
            .iter()
            .filter(|row| matches!(row.status, Status::Added | Status::Overridden) && row.entry.is_object())
            .flat_map(|row| {
                fallback_reasons(&row.entry, &merged.0, loaded.as_ref().map(|l| l as Loaded), &name_of).into_iter().map(move |reason| {
                    Problem {
                        feature: FEATURE.to_owned(),
                        section: Some("lists".into()),
                        key: Some(row.key.clone()),
                        message: format!("Tales would roll this list through Fallout 4: {reason}"),
                        blocking: false,
                    }
                })
            })
            .collect()
    }

    fn browser_badges(&self, _doc: &FeatureDocument, section: &str, row: &Row, _forms: Option<&dyn FormSource>) -> Vec<Badge> {
        if section == "lists" && row.status == Status::Removed {
            return vec![Badge { text: "FO4 roll".into(), role: "muted".into(), tooltip: "Sent to Fallout 4's roll".into() }];
        }
        Vec::new()
    }

    fn status_badge(&self, view: &EntryView) -> Option<Badge> {
        if view.section != "lists" {
            return None;
        }
        if view.row.status == Status::Removed {
            return Some(Badge {
                text: "Fallout 4 rolls it".into(),
                role: "muted".into(),
                tooltip: "Your plugin sent this list to Fallout 4's roll.".into(),
            });
        }
        if !self.findings(view).is_empty() {
            return Some(Badge {
                text: "Falls back to Fallout 4's roll".into(),
                role: "error".into(),
                tooltip: "Tales can't answer everything here; see the banner.".into(),
            });
        }
        let scoped = view.entry().get("scope").and_then(Value::as_str) == Some("seventysix");
        Some(Badge {
            text: format!("Tales rolls it the FO76 way{}", if scoped { " (SeventySix world only)" } else { "" }),
            role: "success".into(),
            tooltip: String::new(),
        })
    }

    fn remove_wording(&self, _doc: &FeatureDocument, section: &str) -> Option<RemoveWording> {
        (section == "lists").then(|| RemoveWording {
            label: "Send list to Fallout 4's roll".into(),
            tooltip: "Doesn't delete any loot. Your plugin removes this list from the catalog, so Tales stops rolling it and \
                      Fallout 4 rolls the plugin's own record as normal."
                .into(),
            removed_note: "Sent to Fallout 4's roll: Tales doesn't roll this list, Fallout 4 rolls the plugin's own record.".into(),
        })
    }

    fn main_list(&self, _doc: &FeatureDocument, section: &str) -> Option<(&'static str, &'static str)> {
        (section == "lists").then_some(("entries", "items"))
    }

    fn copy_notice(&self, view: &EntryView, new_entry: &Value) -> Option<String> {
        use crate::workbench_logic::{DiffKind, diff_entry};
        if view.section != "lists" || !view.entry().is_object() || !new_entry.is_object() {
            return None;
        }
        let master = if view.master.is_empty() { "its master" } else { view.master };
        let count = entries_of(view.entry()).len();
        let left_out: Vec<String> = diff_entry(view.entry(), new_entry)
            .iter()
            .filter(|line| line.kind == DiffKind::Removed && line.field == "entries")
            .filter_map(|line| line.before.as_ref().filter(|b| b.is_object()))
            .map(|before| view.name_of(text_of(before.get("form"))))
            .collect();
        let detail = if left_out.is_empty() { String::new() } else { format!(" with {} left out", left_out.join(", ")) };
        Some(format!(
            "This list belongs to {master}. To change it, your plugin saves its own copy of the whole list \
             ({count} items){detail}. From now on, changes {master} makes to this list won't reach you.\n\n\
             Wanted Fallout 4 to roll this list normally instead? Use \"Send list to Fallout 4's roll\" on the list."
        ))
    }

    fn has_situation(&self, _doc: &FeatureDocument, section: &str) -> bool {
        section == "lists"
    }

    fn draw_situation(&self, ui: &Ui, view: &EntryView) {
        leveled_form::draw_situation(self, ui, view);
    }

    fn result_view(&self, _doc: &FeatureDocument, section: &str) -> Option<ResultView> {
        (section == "lists").then_some(ResultView { title: "What drops", draw: drops })
    }

    fn inspector_tabs(&self, view: &EntryView) -> Vec<InspectorTab> {
        if view.section != "lists" || !view.entry().is_object() {
            return Vec::new();
        }
        let items = entries_of(view.entry());
        let checks = view.item.and_then(|i| items.get(i)).map_or(0, |item| conditions_of(item).len());
        vec![
            InspectorTab { title: "List", draw: list_tab },
            InspectorTab { title: "Item & numbers", draw: item_tab },
            InspectorTab { title: self.checks_title(checks), draw: checks_tab },
            InspectorTab { title: "Owner & condition", draw: owner_tab },
            InspectorTab { title: "In game", draw: in_game_tab },
        ]
    }

    fn sentence(&self, view: &EntryView) -> String {
        if view.section != "lists" || !view.entry().is_object() {
            return String::new();
        }
        let name_of = |k: &str| view.name_of(k);
        let entry = view.entry();
        match view.item.and_then(|i| entries_of(entry).get(i)) {
            Some(item) => leveled_form::item_sentence(item, &name_of, flags_of(entry) & 0x200 != 0),
            None => leveled_form::plain_summary(entry, &name_of),
        }
    }

    fn entry_problems(&self, view: &EntryView) -> Option<Vec<EntryProblem>> {
        if view.section != "lists" {
            return None;
        }
        Some(
            self.findings(view)
                .iter()
                .map(|f| EntryProblem {
                    message: format!("Tales hands this whole list to Fallout 4's roll: {}", finding_text(f)),
                    whole: true,
                    item: f.item,
                    check: f.check,
                    blocking: false,
                })
                .collect(),
        )
    }

    fn describe_item(&self, _doc: &FeatureDocument, section: &str, field: &str, item: &Value, name_of: &dyn Fn(&str) -> String) -> Option<String> {
        if section != "lists" || field != "entries" || !item.is_object() {
            return None;
        }
        let checks = conditions_of(item).len();
        let name = name_of(text_of(item.get("form")));
        let name = if name.is_empty() { "(no item)".to_owned() } else { name };
        let level = number(item.get("level").and_then(|v| v.get("value")));
        let count = number(item.get("count").and_then(|v| v.get("value")));
        let mut text = format!("{name} \u{b7} lvl {} \u{b7} x{}", fmt_g(level), fmt_g(count));
        let chance = number(item.get("chance_none").and_then(|v| v.get("value")));
        if chance != 0.0 {
            text += &format!(" \u{b7} none {}%", fmt_g(chance));
        }
        if checks > 0 {
            text += &format!(" \u{b7} {checks} check{}", if checks == 1 { "" } else { "s" });
        }
        Some(text)
    }
}

#[cfg(test)]
mod tests;
