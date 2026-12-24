use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::catalog_io::parse_form_key;
use crate::model::{KEY_SEPARATOR, Row, Status};

pub use crate::jsonview::copy_notice_text;

pub const NARROW_WIDTH: f32 = 1400.0;
/// A layer this big is checked off the UI thread.
pub const BACKGROUND_CHECK_ENTRIES: usize = 500;
pub const IDENTITY_FIELDS: [&str; 7] = ["form", "target", "spell", "source", "id", "code", "name"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Mine,
    Changed,
    Problems,
    All,
}

impl Filter {
    pub const ALL_FILTERS: [Filter; 4] = [Filter::Mine, Filter::Changed, Filter::Problems, Filter::All];

    pub fn label(self) -> &'static str {
        match self {
            Filter::Mine => "Mine",
            Filter::Changed => "Changed",
            Filter::Problems => "Problems",
            Filter::All => "All",
        }
    }

    pub fn from_label(label: &str) -> Option<Filter> {
        Self::ALL_FILTERS.into_iter().find(|f| f.label() == label)
    }

    pub fn help(self) -> &'static str {
        match self {
            Filter::Mine => "Entries your plugin adds, changes or removes.",
            Filter::Changed => "Entries from a master that your plugin changes or removes.",
            Filter::Problems => "Entries with a problem or a warning.",
            Filter::All => "Every entry: your plugin's merged over its masters'.",
        }
    }
}

/// Browser label and semantic colour role of a row's layer status.
pub fn status_label(status: Status) -> (&'static str, &'static str) {
    match status {
        Status::Inherited => ("from a master", "muted"),
        Status::Overridden => ("you changed", "warning"),
        Status::Added => ("you added", "success"),
        Status::Removed => ("you removed", "error"),
    }
}

pub fn row_in_filter(row: &Row, mode: Filter, problem_keys: &HashSet<String>) -> bool {
    match mode {
        Filter::Mine => row.status != Status::Inherited,
        Filter::Changed => matches!(row.status, Status::Overridden | Status::Removed),
        Filter::Problems => problem_keys.contains(&row.key),
        Filter::All => true,
    }
}

pub fn filter_rows<'a>(
    rows: &'a [Row],
    mode: Filter,
    needle: &str,
    name_of: &dyn Fn(&Row) -> String,
    problem_keys: &HashSet<String>,
) -> Vec<&'a Row> {
    let needle = needle.trim().to_lowercase();
    rows.iter()
        .filter(|row| row_in_filter(row, mode, problem_keys))
        .filter(|row| needle.is_empty() || row.key.to_lowercase().contains(&needle) || name_of(row).to_lowercase().contains(&needle))
        .collect()
}

pub type Describe<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The entry's own editor_id/name, else the EditorID of a FormKey key, else the key.
pub fn default_entry_name(row: &Row, describe: Option<Describe>) -> String {
    for name in ["editor_id", "name"] {
        if let Some(text) = row.entry.get(name).and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            return text.to_owned();
        }
    }
    let first = row.key.split(KEY_SEPARATOR).next().unwrap_or("");
    if let Some(describe) = describe
        && parse_form_key(first).is_some()
        && let Some(described) = describe(first).filter(|d| !d.is_empty())
    {
        return described.split(" [").next().unwrap_or("").to_owned();
    }
    row.key.clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Same,
    Changed,
    Added,
    Removed,
}

impl DiffKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DiffKind::Same => "same",
            DiffKind::Changed => "changed",
            DiffKind::Added => "added",
            DiffKind::Removed => "removed",
        }
    }
}

/// `before`/`after` are `None` when the side has no such value (Python's MISSING), distinct from JSON null.
#[derive(Debug, Clone, PartialEq)]
pub struct DiffLine {
    /// Top-level field; empty when the entry itself is not an object.
    pub field: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub kind: DiffKind,
    pub master_index: Option<usize>,
    pub mine_index: Option<usize>,
}

impl DiffLine {
    pub fn is_item(&self) -> bool {
        self.master_index.is_some() || self.mine_index.is_some()
    }
}

fn canon_text(text: &str) -> String {
    match parse_form_key(text) {
        Some((plugin, id)) => format!("{plugin}:{id:X}"),
        None => text.to_lowercase(),
    }
}

/// What makes two list items "the same item": their form (or similar key), else nothing.
pub fn item_identity(item: &Value) -> Option<String> {
    match item {
        Value::Object(map) => IDENTITY_FIELDS.iter().find_map(|name| match map.get(*name) {
            Some(Value::String(s)) if !s.is_empty() => Some(format!("{name}={}", canon_text(s))),
            _ => None,
        }),
        Value::Array(items) => match items.first() {
            Some(Value::String(s)) => Some(canon_text(&s.replace('/', "\\"))),
            _ => None,
        },
        Value::String(s) => Some(canon_text(s)),
        _ => None,
    }
}

/// Pairs (master index, mine index): first by form, then by position; unpaired sides are `None`.
pub fn match_items(master: &[Value], mine: &[Value]) -> Vec<(Option<usize>, Option<usize>)> {
    let mut pairs: HashMap<usize, usize> = HashMap::new();
    let mut used: HashSet<usize> = HashSet::new();
    let identities: Vec<Option<String>> = mine.iter().map(item_identity).collect();
    let master_identities: Vec<Option<String>> = master.iter().map(item_identity).collect();
    for (i, identity) in master_identities.iter().enumerate() {
        let Some(identity) = identity else { continue };
        if let Some(j) = identities.iter().enumerate().position(|(j, other)| other.as_ref() == Some(identity) && !used.contains(&j)) {
            pairs.insert(i, j);
            used.insert(j);
        }
    }
    for i in 0..master.len() {
        // Items without a form (curve points, plain values) pair by position; a different form is a different item.
        if !pairs.contains_key(&i) && i < mine.len() && !used.contains(&i) && identities[i].is_none() && master_identities[i].is_none() {
            pairs.insert(i, i);
            used.insert(i);
        }
    }
    let mut out: Vec<(Option<usize>, Option<usize>)> = (0..master.len()).map(|i| (Some(i), pairs.get(&i).copied())).collect();
    out.extend((0..mine.len()).filter(|j| !used.contains(j)).map(|j| (None, Some(j))));
    let sort_key = |pair: &(Option<usize>, Option<usize>)| pair.1.map_or_else(|| pair.0.unwrap_or(0) as f64 - 0.5, |j| j as f64);
    out.sort_by(|a, b| sort_key(a).total_cmp(&sort_key(b)));
    out
}

fn list_lines(name: &str, before: &[Value], after: &[Value]) -> Vec<DiffLine> {
    match_items(before, after)
        .into_iter()
        .map(|(i, j)| {
            let old = i.map(|i| before[i].clone());
            let new = j.map(|j| after[j].clone());
            let kind = match (i, j) {
                (None, _) => DiffKind::Added,
                (_, None) => DiffKind::Removed,
                _ if old == new => DiffKind::Same,
                _ => DiffKind::Changed,
            };
            DiffLine { field: name.to_owned(), before: old, after: new, kind, master_index: i, mine_index: j }
        })
        .collect()
}

fn line(name: &str, before: Option<Value>, after: Option<Value>) -> DiffLine {
    let kind = if before == after {
        DiffKind::Same
    } else if before.is_none() {
        DiffKind::Added
    } else if after.is_none() {
        DiffKind::Removed
    } else {
        DiffKind::Changed
    };
    DiffLine { field: name.to_owned(), before, after, kind, master_index: None, mine_index: None }
}

pub fn diff_entry(master: &Value, mine: &Value) -> Vec<DiffLine> {
    match (master, mine) {
        (Value::Object(m), Value::Object(a)) => {
            let mut lines = Vec::new();
            let names = m.keys().chain(a.keys().filter(|k| !m.contains_key(*k)));
            for name in names.filter(|n| *n != "remove") {
                match (m.get(name), a.get(name)) {
                    (Some(Value::Array(before)), Some(Value::Array(after))) => lines.extend(list_lines(name, before, after)),
                    (before, after) => lines.push(line(name, before.cloned(), after.cloned())),
                }
            }
            lines
        }
        (Value::Array(before), Value::Array(after)) => list_lines("", before, after),
        _ => {
            let side = |v: &Value| (!v.is_null()).then(|| v.clone());
            vec![line("", side(master), side(mine))]
        }
    }
}

pub fn revert_line(mine: &Value, master: &Value, line: &DiffLine) -> Value {
    if line.field.is_empty() && !line.is_item() {
        return master.clone();
    }
    let mut out = mine.clone();
    if !line.is_item() {
        if let Some(map) = out.as_object_mut() {
            match &line.before {
                None => {
                    map.shift_remove(&line.field);
                }
                Some(before) => {
                    map.insert(line.field.clone(), before.clone());
                }
            }
        }
        return out;
    }
    let items = if line.field.is_empty() {
        out.as_array_mut()
    } else {
        out.as_object_mut().and_then(|map| map.entry(line.field.clone()).or_insert_with(|| Value::Array(Vec::new())).as_array_mut())
    };
    let Some(items) = items else { return out };
    match (line.kind, line.mine_index, line.master_index, &line.before) {
        (DiffKind::Added, Some(j), ..) if j < items.len() => {
            items.remove(j);
        }
        (DiffKind::Removed, _, Some(i), Some(before)) => items.insert(i.min(items.len()), before.clone()),
        (DiffKind::Changed, Some(j), _, Some(before)) if j < items.len() => items[j] = before.clone(),
        _ => {}
    }
    out
}

/// (added, removed, changed) items and fields.
pub fn diff_counts(lines: &[DiffLine]) -> (usize, usize, usize) {
    let count = |kind| lines.iter().filter(|l| l.kind == kind).count();
    (count(DiffKind::Added), count(DiffKind::Removed), count(DiffKind::Changed))
}

pub fn main_list_of(entry: &Value, preferred: Option<(&str, &str)>) -> Option<(String, String)> {
    if let Some((field, noun)) = preferred {
        return Some((field.to_owned(), noun.to_owned()));
    }
    entry.as_object()?.iter().find_map(|(name, value)| {
        let first = value.as_array()?.first()?;
        (first.is_object() || first.is_array()).then(|| (name.clone(), name.replace('_', " ")))
    })
}

fn count_text(entry: &Value, main: Option<(&str, &str)>) -> String {
    let Some((field, noun)) = main else { return String::new() };
    if !entry.is_object() {
        return String::new();
    }
    let len = entry.get(field).and_then(Value::as_array).map_or(0, Vec::len);
    format!(" \u{b7} {len} {noun}")
}

/// "SeventySix.esm · 5 items -> B21_X.esp · +1 -1 ~1 -> Result: 5 items", as plain text.
pub fn layer_strip(row: &Row, plugin: &str, master: &str, main: Option<(&str, &str)>, removed_note: &str) -> String {
    if row.status == Status::Added {
        return format!("{plugin} adds this -> Result{}", count_text(&row.entry, main));
    }
    let inherited = row.inherited.clone().unwrap_or(Value::Null);
    let base = format!("{master}{}", count_text(&inherited, main));
    match row.status {
        Status::Inherited => format!("{base} -> Result (unchanged)"),
        Status::Removed => {
            let note = if removed_note.is_empty() { "not in the catalog" } else { removed_note };
            format!("{base} -> {plugin} removes it -> {note}")
        }
        _ => {
            let (added, removed, changed) = diff_counts(&diff_entry(&inherited, &row.entry));
            format!("{base} -> {plugin} \u{b7} +{added} -{removed} ~{changed} -> Result{}", count_text(&row.entry, main))
        }
    }
}

pub fn form_keys_in(value: &Value, depth: usize) -> Vec<String> {
    match value {
        Value::String(s) => {
            if parse_form_key(s).is_some() {
                vec![s.clone()]
            } else {
                Vec::new()
            }
        }
        _ if depth > 6 => Vec::new(),
        Value::Object(map) => map.values().flat_map(|child| form_keys_in(child, depth + 1)).collect(),
        Value::Array(items) => items.iter().flat_map(|child| form_keys_in(child, depth + 1)).collect(),
        _ => Vec::new(),
    }
}

/// Python's `format(x, "g")`.
fn format_g(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x < 0.0 { "-inf" } else { "inf" }.into();
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0" } else { "0" }.into();
    }
    let sci = format!("{x:.5e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let trim = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s.to_owned() };
    if !(-4..6).contains(&exp) {
        return format!("{}e{}{:02}", trim(mantissa), if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    trim(&format!("{x:.*}", (5 - exp).max(0) as usize))
}

/// `None` is a missing value.
pub fn value_text(value: Option<&Value>, name_of: &dyn Fn(&str) -> String, limit: usize) -> String {
    let text = match value {
        None | Some(Value::Null) => "(none)".to_owned(),
        Some(Value::Bool(b)) => if *b { "yes" } else { "no" }.to_owned(),
        Some(Value::Number(n)) => format_g(n.as_f64().unwrap_or(0.0)),
        Some(Value::String(s)) => {
            if parse_form_key(s).is_some() {
                name_of(s)
            } else if s.is_empty() {
                "\"\"".to_owned()
            } else {
                s.clone()
            }
        }
        Some(Value::Object(map)) => dict_text(map, name_of),
        Some(Value::Array(items)) => {
            let scalar = |v: &Value| v.is_string() || v.is_number();
            if !items.is_empty() && items.len() <= 4 && items.iter().all(scalar) {
                items.iter().map(|v| value_text(Some(v), name_of, 90)).collect::<Vec<_>>().join(", ")
            } else {
                format!("{} item{}", items.len(), if items.len() == 1 { "" } else { "s" })
            }
        }
    };
    if text.chars().count() <= limit { text } else { format!("{}...", text.chars().take(limit.saturating_sub(3)).collect::<String>()) }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn dict_text(value: &Map<String, Value>, name_of: &dyn Fn(&str) -> String) -> String {
    if value.contains_key("value") && value.keys().all(|k| ["value", "global", "curve", "unresolved"].contains(&k.as_str())) {
        let extra = if truthy(value.get("global")) {
            " (from a global)"
        } else if truthy(value.get("curve")) {
            " (from a curve)"
        } else {
            ""
        };
        return value_text(value.get("value"), name_of, 90) + extra;
    }
    let mut parts = Vec::new();
    let identity = IDENTITY_FIELDS.iter().find(|name| matches!(value.get(**name), Some(Value::String(s)) if !s.is_empty()));
    if let Some(name) = identity {
        parts.push(value_text(value.get(*name), name_of, 90));
    }
    for (name, child) in value {
        if Some(name.as_str()) == identity.copied() || parts.len() >= 4 {
            continue;
        }
        let nested = match child {
            Value::Object(o) => !o.contains_key("value"),
            Value::Array(_) => true,
            _ => false,
        };
        if nested {
            if let Value::Array(items) = child
                && !items.is_empty()
            {
                parts.push(format!("{} {}", items.len(), name.replace('_', " ")));
            }
            continue;
        }
        parts.push(format!("{} {}", name.replace('_', " "), value_text(Some(child), name_of, 30)));
    }
    if parts.is_empty() { "{}".to_owned() } else { parts.join(" \u{b7} ") }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn item(form: &str, level: i64) -> Value {
        json!({"form": form, "level": {"value": level}})
    }

    fn row(key: &str, entry: Value, status: Status, inherited: Option<Value>) -> Row {
        Row { key: key.into(), entry, source: String::new(), status, inherited, origin: String::new() }
    }

    #[test]
    fn items_pair_by_form_then_position() {
        let master = [item("A.esm:01", 1), item("A.esm:02", 1), item("A.esm:03", 30)];
        let mine = [item("A.esm:02", 1), item("A.esm:01", 5), item("Mod.esp:09", 1)];
        assert_eq!(match_items(&master, &mine), vec![(Some(1), Some(0)), (Some(0), Some(1)), (Some(2), None), (None, Some(2))]);
        let points = [json!([0, 1]), json!([10, 5])];
        let moved = [json!([0, 1]), json!([10, 6]), json!([20, 9])];
        assert_eq!(match_items(&points, &moved), vec![(Some(0), Some(0)), (Some(1), Some(1)), (None, Some(2))]);
    }

    #[test]
    fn reverting_every_line_restores_the_master() {
        let master = json!({"a": 1, "list": [item("A.esm:01", 1), item("A.esm:02", 1)]});
        let mine = json!({"a": 2, "b": true, "list": [item("A.esm:02", 3), item("Mod.esp:09", 1)]});
        let lines = diff_entry(&master, &mine);
        assert_eq!(diff_counts(&lines), (2, 1, 2));
        let undone = lines.iter().filter(|l| l.kind != DiffKind::Same).rev().fold(mine, |acc, l| revert_line(&acc, &master, l));
        assert_eq!(undone, master);
    }

    #[test]
    fn value_text_follows_python_g_format() {
        let names = |k: &str| k.to_owned();
        for (value, text) in [
            (json!(2.5), "2.5"),
            (json!(1000000), "1e+06"),
            (json!(123456), "123456"),
            (json!(0.00001234), "1.234e-05"),
            (json!(true), "yes"),
            (json!(""), "\"\""),
            (json!([1, 2]), "1, 2"),
            (json!([1, 2, 3, 4, 5]), "5 items"),
            (json!({}), "{}"),
            (json!({"value": 3, "curve": "A.esm:000009"}), "3 (from a curve)"),
        ] {
            assert_eq!(value_text(Some(&value), &names, 90), text);
        }
        assert_eq!(value_text(None, &names, 90), "(none)");
        assert_eq!(value_text(Some(&json!("x".repeat(120))), &names, 90).chars().count(), 90);
    }

    #[test]
    fn filters_and_names() {
        let rows = [row("A.esm:000001", json!({}), Status::Inherited, None), row("A.esm:000002", json!({}), Status::Overridden, None)];
        let none = HashSet::new();
        let keys = |mode, needle| filter_rows(&rows, mode, needle, &|r| r.key.clone(), &none).iter().map(|r| r.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(Filter::Changed, ""), ["A.esm:000002"]);
        assert_eq!(keys(Filter::All, " 000001 "), ["A.esm:000001"]);
        let describe = |k: &str| (k == "A.esm:000010").then(|| "LL_Thing [LVLI] A.esm:000010".to_owned());
        let named = row("A.esm:000010 | x", json!({"name": "  "}), Status::Added, None);
        assert_eq!(default_entry_name(&named, Some(&describe)), "LL_Thing");
        assert_eq!(default_entry_name(&row("bullet_storm", json!({}), Status::Added, None), Some(&describe)), "bullet_storm");
    }
}
