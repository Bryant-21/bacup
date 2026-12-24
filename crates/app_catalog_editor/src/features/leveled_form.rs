//! The odds come from `simulate` (a port of Tales' roll); without them the table still lists every item.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;

use serde_json::{Map, Value, json};
use ui_kit::dear_app::imgui::{
    NumericFormat, SelectableFlags, TableColumnFlags, TableFlags, TableOptions, TableSizingPolicy, Ui,
};
use ui_kit::widgets::{scaled, semantic_color};

use super::leveled_lists::{LeveledListsExtension, entry_differences, flags_of, list_from_plugin};
use super::{EntryView, leveled_lists};
use crate::forms::FormSource;
use crate::model::Status;
use crate::render::draw_value;
use crate::simulate::{
    Counts, FallbackFindings, Finding, Hooks, ListPreview, Situation, fmt_g, preview_list, sample,
};
use crate::widgets::conditions::{self, ConditionHost};
use crate::widgets::templates;
use crate::workbench_logic::{DiffKind, diff_entry, revert_line};

pub const ROLLS: i64 = 1000;

/// (bit, label, what it does). Bit meanings are Tales' `LeveledListCatalog.h` `flags::`.
pub const FLAG_HELP: [(i64, &str, &str); 7] = [
    (0x01, "Any item level", "Consider items of every level, not only those at or below the roll level."),
    (0x02, "Roll once per count", "The list is rolled again for each unit of count, so each unit can be a different item."),
    (0x04, "Give every item", "Give every item that passes its checks instead of picking one."),
    (0x08, "Disable the actor if empty", "An actor whose own template roll comes back empty is disabled (only for NPC lists)."),
    (0x40, "First passing item wins", "Walk the items in order and take the first one whose checks pass."),
    (0x80, "Step up a level band", "When the roll lands on a level band with nothing passing, move up to the next band."),
    (0x200, "Weighted", "Each item's 'chance of nothing' becomes its weight: a bigger number is picked more often."),
];
pub const IGNORED_FLAG_HELP: [(i64, &str, &str); 3] = [
    (0x10, "Dispenser", "Fallout 76 marker for per-player pickups. Tales ignores it."),
    (0x20, "Hide marker", "Fallout 76 map-marker option. Tales ignores it."),
    (0x100, "Workshop list", "Fallout 76 workshop option. Tales ignores it."),
];
pub const SCOPES: [(&str, &str); 2] = [("seventysix", "Only in the SeventySix world"), ("always", "Everywhere")];
pub const HOURS: [&str; 3] = ["Any time (not set)", "Day, 12:00", "Night, 23:00"];
pub const HOUR_VALUES: [Option<i64>; 3] = [None, Some(12), Some(23)];
pub const ASSUME: [&str; 3] = ["ask", "assume they pass", "assume they fail"];

fn column_help(key: &str) -> &'static str {
    match key {
        "level" => {
            "The lowest roll level at which this item can be picked. Raiders roll at their own level. This is not a \
             check on the player: add \"the player's level is at least...\" for that."
        }
        "count" => "How many of the item are given.",
        _ => "Percent chance this item gives nothing when picked (its weight when the list is 'Weighted').",
    }
}

pub fn set_flag(flags: i64, bit: i64, on: bool) -> i64 {
    if on { flags | bit } else { flags & !bit }
}

/// Drops what the owner kind makes meaningless: an owner-less extra keeps only health, rank beats global.
pub fn normalized_extra(extra: &Value) -> Option<Value> {
    let map = extra.as_object().filter(|m| !m.is_empty())?;
    let mut out = Map::new();
    out.insert("health".into(), map.get("health").cloned().unwrap_or_else(|| json!(1.0)));
    if let Some(owner) = map.get("owner").filter(|o| o.as_str().is_none_or(|s| !s.is_empty())).filter(|o| !o.is_null()) {
        out.insert("owner".into(), owner.clone());
        if let Some(rank) = map.get("rank").filter(|r| !r.is_null()) {
            out.insert("rank".into(), json!(rank.as_f64().unwrap_or(0.0) as i64));
        } else if let Some(global) = map.get("global").filter(|g| g.as_str().is_some_and(|s| !s.is_empty())) {
            out.insert("global".into(), global.clone());
        }
    }
    Some(Value::Object(out))
}

/// `none`, `faction` or `other`.
pub fn owner_kind(extra: Option<&Value>) -> &'static str {
    let Some(map) = extra.and_then(Value::as_object) else { return "none" };
    if map.get("owner").is_none_or(|o| o.as_str().is_none_or(str::is_empty)) {
        return "none";
    }
    if map.get("rank").is_some_and(|r| !r.is_null()) { "faction" } else { "other" }
}

fn number(row: Option<&Value>) -> f64 {
    row.and_then(|r| r.get("value")).and_then(Value::as_f64).unwrap_or(0.0)
}

fn conditions_of(value: &Value) -> &[Value] {
    value.get("conditions").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn entries_of(value: &Value) -> &[Value] {
    value.get("entries").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

pub fn plain_summary(row: &Value, name_of: &dyn Fn(&str) -> String) -> String {
    let flags = flags_of(row);
    let entries = entries_of(row);
    let count = entries.len();
    let noun = if count != 1 { "items" } else { "item" };
    let where_ = match row.get("scope").and_then(Value::as_str) {
        Some("seventysix") => "In the SeventySix world only, this",
        Some("always") => "Everywhere, this",
        _ => "This",
    };
    let kind = if row.get("signature").and_then(Value::as_str) == Some("LVLN") { "creature list" } else { "loot list" };
    let target = name_of(row.get("target").and_then(Value::as_str).unwrap_or(""));
    let mut sentences = vec![format!("{where_} {kind} changes how {} rolls.", if target.is_empty() { "the list" } else { &target })];
    sentences.push(if count == 0 {
        "It has no items yet, so it gives nothing.".to_owned()
    } else if flags & 0x04 != 0 {
        format!("It gives every one of its {count} {noun} that passes its checks.")
    } else if flags & 0x40 != 0 {
        format!("It takes the first of its {count} {noun}, in order, that passes its checks.")
    } else if flags & 0x200 != 0 {
        format!("It picks one of its {count} {noun}, favouring those with a larger weight.")
    } else {
        format!("It picks one of its {count} {noun} that passes its checks, all equally likely.")
    });
    let chance = row.get("chance_none");
    if chance.and_then(|c| c.get("global")).and_then(Value::as_str).is_some_and(|g| !g.is_empty()) {
        sentences.push("The chance of getting nothing comes from a global value.".into());
    } else if number(chance) != 0.0 {
        sentences.push(format!("There is a {}% chance of getting nothing.", fmt_g(number(chance))));
    }
    let maximum = number(row.get("max_count"));
    if maximum != 0.0 {
        sentences.push(format!("At most {} of any one item are given.", fmt_g(maximum)));
    }
    if flags & 0x02 != 0 {
        sentences.push("Each unit of an item's count is rolled separately.".into());
    }
    if flags & 0x01 != 0 {
        sentences.push("Items of every level are eligible.".into());
    }
    if flags & 0x80 != 0 {
        sentences.push("When nothing passes at the rolled level band, the next one up is tried.".into());
    }
    let checked = entries.iter().filter(|entry| !conditions_of(entry).is_empty()).count();
    if checked > 0 {
        sentences.push(format!("{checked} {} its own checks.", if checked != 1 { "items have" } else { "item has" }));
    }
    if !conditions_of(row).is_empty() {
        sentences.push("The whole list only applies when its list checks pass; otherwise Fallout 4 rolls it.".into());
    }
    sentences.join(" ")
}

/// 'Give Pipe Rifle x1 from level 15, with a 25% chance of nothing, only when it is night.'
pub fn item_sentence(item: &Value, name_of: &dyn Fn(&str) -> String, weighted: bool) -> String {
    let form = item.get("form").and_then(Value::as_str).unwrap_or("");
    let mut text = format!(
        "Give {} x{} from level {}",
        if form.is_empty() { "(no item picked)".to_owned() } else { name_of(form) },
        fmt_g(number(item.get("count"))),
        fmt_g(number(item.get("level"))),
    );
    let chance = number(item.get("chance_none"));
    if weighted {
        text += &format!(", with weight {}", fmt_g(chance));
    } else if chance != 0.0 {
        text += &format!(", with a {}% chance of nothing", fmt_g(chance));
    }
    let checks = conditions_of(item);
    if !checks.is_empty() {
        let joiner = if templates::chain_mode(checks) == "any" { " or " } else { " and " };
        let words: Vec<String> = checks
            .iter()
            .map(|check| {
                let word = templates::sentence(check, name_of);
                let mut chars = word.chars();
                chars.next().map_or_else(String::new, |first| first.to_lowercase().chain(chars).collect())
            })
            .collect();
        text += &format!(", only when {}", words.join(joiner));
    }
    text + "."
}

pub fn new_item() -> Value {
    json!({"form": "", "level": {"value": 1}, "count": {"value": 1}, "chance_none": {"value": 0}, "conditions": []})
}

#[derive(Debug, Clone)]
pub struct SituationState {
    pub level: i64,
    pub in_seventysix: bool,
    pub region: String,
    /// Index into `HOURS`.
    pub hour: usize,
    pub has_subject: bool,
    /// Index into `ASSUME`.
    pub assume: usize,
    pub unknown_count: usize,
    pub histogram: Option<(String, Counts)>,
    /// The last "Roll N x" failure, shown on the situation bar.
    pub roll_error: Option<String>,
}

impl SituationState {
    pub const fn new() -> Self {
        Self {
            level: 25,
            in_seventysix: true,
            region: String::new(),
            hour: 0,
            has_subject: true,
            assume: 0,
            unknown_count: 0,
            histogram: None,
            roll_error: None,
        }
    }

    pub fn signature(&self) -> String {
        format!("{}/{}/{}/{}/{}/{}", self.level, self.in_seventysix, self.region, self.hour, self.has_subject, self.assume)
    }

    pub fn situation(&self, view: &EntryView, entry: &Value, document: &Value, unknown_keys: &[String]) -> Situation {
        let mut names = HashMap::new();
        for item in entries_of(entry) {
            if let Some(form) = item.get("form").and_then(Value::as_str).filter(|f| !f.is_empty()) {
                names.insert(form.to_owned(), view.name_of(form));
            }
        }
        if !self.region.is_empty() {
            names.insert(self.region.clone(), view.name_of(&self.region));
        }
        let assume = if self.assume == 0 {
            HashMap::new()
        } else {
            unknown_keys.iter().map(|key| (key.clone(), self.assume == 1)).collect()
        };
        let mut globals = HashMap::new();
        if let Some(forms) = view.forms {
            let reader = GlobalValues::new(forms);
            for key in global_keys(entry).into_iter().chain(global_keys(document)) {
                if let Some(found) = reader.get(&key) {
                    globals.insert(key, found);
                }
            }
        }
        Situation {
            level: self.level,
            in_seventysix: self.in_seventysix,
            region: (!self.region.is_empty()).then(|| self.region.clone()),
            hour: HOUR_VALUES[self.hour],
            has_subject: self.has_subject,
            assume,
            names,
            globals,
            document: document.clone(),
            ..Situation::default()
        }
    }
}

impl Default for SituationState {
    fn default() -> Self {
        Self::new()
    }
}

fn global_keys(value: &Value) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    match inner.as_str() {
                        Some(text) if key == "global" && !text.is_empty() => out.push(text.to_owned()),
                        _ => walk(inner, out),
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, &mut out);
    out.sort();
    out.dedup();
    out
}

/// `Situation::globals` read from the loaded plugins on first use; a list can name hundreds of globals.
pub struct GlobalValues<'a> {
    forms: &'a dyn FormSource,
    seen: std::cell::RefCell<Vec<String>>,
}

impl<'a> GlobalValues<'a> {
    pub fn new(forms: &'a dyn FormSource) -> Self {
        Self { forms, seen: std::cell::RefCell::default() }
    }

    pub fn get(&self, key: &str) -> Option<f64> {
        let found = self.forms.global_value(key)?;
        let mut seen = self.seen.borrow_mut();
        if !seen.iter().any(|k| k == key) {
            seen.push(key.to_owned());
        }
        Some(found)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// The keys that have been read so far, in first-read order.
    pub fn seen(&self) -> Vec<String> {
        self.seen.borrow().clone()
    }
}

#[derive(Default)]
pub struct PreviewCache {
    key: String,
    preview: Option<ListPreview>,
    note: String,
    unknown_keys: Vec<String>,
}

impl PreviewCache {
    pub const fn new() -> Self {
        Self { key: String::new(), preview: None, note: String::new(), unknown_keys: Vec::new() }
    }

    pub fn get(&self, key: &str) -> Option<(Option<ListPreview>, String)> {
        (self.key == key).then(|| (self.preview.clone(), self.note.clone()))
    }

    pub fn set(&mut self, key: String, preview: Option<ListPreview>, note: String, unknown_keys: Vec<String>) {
        *self = Self { key, preview, note, unknown_keys };
    }

    pub fn unknown_keys(&self) -> Vec<String> {
        self.unknown_keys.clone()
    }
}

fn hooks<'a>(resolve: &'a dyn Fn(&str) -> Option<Value>) -> Hooks<'a> {
    let findings: FallbackFindings<'a> = &leveled_lists::fallback_hook;
    Hooks { resolve_list: Some(resolve), template_sentence: Some(&templates::template_sentence), fallback_findings: Some(findings) }
}

/// `(ListPreview, "")`, or `(None, why the odds are unavailable)`; the table works either way.
pub fn run_preview(entry: &Value, situation: &Situation, resolve_list: &dyn Fn(&str) -> Option<Value>) -> (Option<ListPreview>, String) {
    let hooks = hooks(resolve_list);
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| preview_list(entry, situation, &hooks))) {
        Ok(preview) => (Some(preview), String::new()),
        Err(_) => (None, "odds unavailable: the preview failed".into()),
    }
}

pub fn run_sample(entry: &Value, situation: &Situation, resolve_list: &dyn Fn(&str) -> Option<Value>) -> Result<Counts, String> {
    let hooks = hooks(resolve_list);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sample(entry, situation, ROLLS, 0, &hooks)))
        .map_err(|_| "rolling failed".to_owned())
}

fn help(ui: &Ui, text: &str) {
    ui.same_line();
    ui.text_disabled("(?)");
    if ui.is_item_hovered() {
        ui.set_item_tooltip(text);
    }
}

fn heading(ui: &Ui, text: &str, help_text: &str) {
    ui.separator_with_text(text);
    help(ui, help_text);
}

fn draw_text_field(ui: &Ui, label: &str, id: &str, entry: &mut Value, key: &str, help_text: &str) -> bool {
    let mut text = entry.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    let changed = ui.input_text(format!("{label}##{id}/{key}"), &mut text).build();
    help(ui, help_text);
    if changed {
        entry[key] = json!(text);
    }
    changed
}

/// A FormKey picked with the shared record picker; a plain text input when the view has no render context.
fn form_input(ui: &Ui, view: &EntryView, label: &str, id: &str, current: &str, types: &[&str]) -> Option<String> {
    let node = json!({"$ref": "envelope.schema.json#/$defs/formKey", "x-form-type": types});
    if let Some(drawn) = view.with_render(|ctx| draw_value(ui, label, &node, &json!(current), ctx, id)) {
        return drawn.and_then(|value| value.as_str().map(str::to_owned));
    }
    let mut text = current.to_owned();
    let shown = if label.is_empty() { format!("##{id}") } else { format!("{label}##{id}") };
    ui.input_text(shown, &mut text).hint("Plugin.esp:000000").build().then_some(text)
}

#[allow(clippy::too_many_arguments)]
fn draw_form_field(ui: &Ui, view: &EntryView, label: &str, id: &str, entry: &mut Value, key: &str, help_text: &str, types: &[&str]) -> bool {
    let current = entry.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    let picked = form_input(ui, view, label, &format!("{id}/{key}"), &current, types);
    help(ui, help_text);
    match picked {
        Some(text) => {
            entry[key] = json!(text);
            true
        }
        None => false,
    }
}

/// A `{value, global?, curve?}` number: its value, and the global or curve it follows when it has one.
fn draw_number(ui: &Ui, view: &EntryView, label: &str, id: &str, holder: &mut Value, key: &str, help_text: &str) -> bool {
    let mut row = holder.get(key).cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
    let mut changed = false;
    let mut current = number(Some(&row));
    if ui.input_double(format!("{label}##{id}/{key}"), &mut current) {
        row["value"] = json!(current);
        changed = true;
    }
    help(ui, help_text);
    for follow in ["global", "curve"] {
        let followed = row.get(follow).and_then(Value::as_str).unwrap_or("");
        let types: &[&str] = if follow == "global" { &["GLOB"] } else { &["CURV"] };
        ui.same_line();
        if let Some(text) = form_input(ui, view, follow, &format!("{id}/{key}/{follow}"), followed, types) {
            match text.is_empty() {
                true => drop(row.as_object_mut().map(|m| m.shift_remove(follow))),
                false => row[follow] = json!(text),
            }
            changed = true;
        }
    }
    if changed {
        holder[key] = row;
    }
    changed
}

fn draw_flags(ui: &Ui, entry: &mut Value) -> bool {
    let mut flags = flags_of(entry);
    let mut changed = false;
    for (bit, label, text) in FLAG_HELP {
        let mut on = flags & bit != 0;
        if ui.checkbox(format!("{label}##flag{bit}"), &mut on) {
            flags = set_flag(flags, bit, on);
            changed = true;
        }
        if ui.is_item_hovered() {
            ui.set_item_tooltip(text);
        }
    }
    let ignored: Vec<&str> = IGNORED_FLAG_HELP.iter().filter(|(bit, ..)| flags & bit != 0).map(|(_, label, _)| *label).collect();
    if !ignored.is_empty() {
        ui.text_disabled(format!("Also set, ignored by Tales: {}", ignored.join(", ")));
    }
    if changed {
        entry["flags"] = json!(flags);
    }
    changed
}

fn draw_extra(ui: &Ui, view: &EntryView, item: &mut Value, id: &str) -> bool {
    let extra = item.get("extra").filter(|e| e.is_object()).cloned();
    let kind = owner_kind(extra.as_ref());
    let labels = ["Nobody", "A faction, at a rank", "An NPC or a faction, needing a global"];
    let mut index = match kind {
        "none" => 0,
        "faction" => 1,
        _ => 2,
    };
    ui.text("Owned by");
    help(ui, "Who owns the item when it is handed out. Owned items count as stolen when someone else takes them.");
    ui.set_next_item_width(scaled(ui, 260.0));
    let mut changed = false;
    if ui.combo_simple_string(format!("##owner_kind{id}"), &mut index, &labels) {
        let mut current = extra.clone().and_then(|e| e.as_object().cloned()).unwrap_or_default();
        match index {
            0 => {
                let health = current.get("health").cloned();
                current = Map::new();
                if let Some(health) = health {
                    current.insert("health".into(), health);
                }
            }
            1 => {
                current.entry("owner").or_insert_with(|| json!(""));
                let rank = current.get("rank").and_then(Value::as_f64).unwrap_or(0.0) as i64;
                current.insert("rank".into(), json!(rank));
                current.shift_remove("global");
            }
            _ => {
                current.entry("owner").or_insert_with(|| json!(""));
                current.shift_remove("rank");
            }
        }
        item["extra"] = if current.is_empty() { Value::Null } else { Value::Object(current) };
        changed = true;
    }
    if index != 0 {
        let mut current = item.get("extra").and_then(Value::as_object).cloned().unwrap_or_default();
        let owner = current.get("owner").and_then(Value::as_str).unwrap_or("").to_owned();
        if let Some(owner) = form_input(ui, view, "Owner", &format!("owner{id}"), &owner, &["FACT", "NPC_"]) {
            current.insert("owner".into(), json!(owner));
            changed = true;
        }
        help(ui, "The faction (or NPC) that owns the item.");
        if index == 1 {
            let mut rank = current.get("rank").and_then(Value::as_f64).unwrap_or(0.0) as i32;
            ui.set_next_item_width(scaled(ui, 120.0));
            if ui.input_int(format!("Rank##rank{id}"), &mut rank) {
                current.insert("rank".into(), json!(rank));
                changed = true;
            }
            help(ui, "Faction rank needed to take the item without it counting as stealing.");
        } else {
            let global = current.get("global").and_then(Value::as_str).unwrap_or("").to_owned();
            if let Some(global) = form_input(ui, view, "Required global", &format!("global{id}"), &global, &["GLOB"]) {
                current.insert("global".into(), json!(global));
                changed = true;
            }
            help(ui, "A global value that the owner's ownership check reads.");
        }
        item["extra"] = Value::Object(current);
    }
    let extra = item.get("extra").filter(|e| !e.is_null()).cloned();
    if extra.is_some() || index != 0 {
        ui.set_next_item_width(scaled(ui, 260.0));
        let mut health = extra.as_ref().and_then(|e| e.get("health")).and_then(Value::as_f64).unwrap_or(1.0) as f32;
        if ui.slider_config(format!("Item condition##health{id}"), 0.0_f32, 1.0).display_format(NumericFormat::<f32>::new("%.2f").expect("valid format")).build(&mut health) {
            let mut current = extra.and_then(|e| e.as_object().cloned()).unwrap_or_default();
            current.insert("health".into(), json!(f64::from(health)));
            item["extra"] = Value::Object(current);
            changed = true;
        }
        help(ui, "Condition of the handed-out item as a fraction of full health (1.00 is brand new).");
    } else if ui.small_button(format!("Set item condition...##addhealth{id}")) {
        item["extra"] = json!({"health": 1.0});
        changed = true;
    }
    if changed {
        match item.get("extra").and_then(normalized_extra) {
            Some(extra) => item["extra"] = extra,
            None => drop(item.as_object_mut().map(|m| m.shift_remove("extra"))),
        }
    }
    changed
}

fn strike(ui: &Ui) {
    let (low, high) = (ui.item_rect_min(), ui.item_rect_max());
    let middle = (low[1] + high[1]) / 2.0;
    let color = semantic_color(ui, "muted");
    ui.get_window_draw_list().add_line([low[0], middle], [high[0], middle], color).thickness(1.5).build();
}

fn odds_cell(ui: &Ui, odds: Option<f64>) {
    match odds {
        None => ui.text_disabled("-"),
        Some(odds) => {
            let fraction = odds.clamp(0.0, 1.0) as f32;
            ui.progress_bar(fraction).size([-1.0, 0.0]).overlay_text(format!("{:.1}%", odds * 100.0)).build();
        }
    }
}

pub fn draw_situation(ext: &LeveledListsExtension, ui: &Ui, view: &EntryView) {
    let state = ext.situation.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut level = state.level as i32;
    let mut in_seventysix = state.in_seventysix;
    let mut region = state.region.clone();
    let mut hour = state.hour;
    let mut has_subject = state.has_subject;
    let mut assume = state.assume;

    ui.set_next_item_width(scaled(ui, 160.0));
    ui.slider("Roll level", 1, 100, &mut level);
    ui.set_item_tooltip("The level the list is rolled at: an actor's own level, or the container's location level.");
    ui.same_line();
    ui.checkbox("In the SeventySix world", &mut in_seventysix);
    ui.set_item_tooltip("Lists scoped to the SeventySix world are left to Fallout 4 elsewhere.");
    ui.same_line();
    let mut regions = if view.doc.sections().contains(&"regions") { view.doc.section_keys("regions").unwrap_or_default() } else { Vec::new() };
    regions.sort();
    ui.set_next_item_width(scaled(ui, 200.0));
    let preview = if region.is_empty() { "anywhere".to_owned() } else { view.name_of(&region) };
    if let Some(_combo) = ui.begin_combo("Region", preview) {
        if ui.selectable_config("anywhere").selected(region.is_empty()).build() {
            region.clear();
        }
        for key in &regions {
            if ui.selectable_config(format!("{}##{key}", view.name_of(key))).selected(*key == region).build() {
                region = key.clone();
            }
        }
    }
    ui.set_next_item_width(scaled(ui, 150.0));
    ui.combo_simple_string("When", &mut hour, &HOURS);
    ui.same_line();
    ui.checkbox("Rolled for a container or actor", &mut has_subject);
    ui.set_item_tooltip("When a roll has no subject, the list's checks are skipped. Item lists see the player as the target.");
    ui.same_line();
    ui.set_next_item_width(scaled(ui, 200.0));
    let labels = [format!("ask ({})", state.unknown_count), ASSUME[1].to_owned(), ASSUME[2].to_owned()];
    ui.combo_simple_string("Unknowns", &mut assume, &labels);
    ui.set_item_tooltip(
        "Checks that can't be worked out offline (weather keywords, ESS-rolled location keywords, quest \
         state). 'ask' leaves them unanswered; the others assume every one passes or fails.",
    );
    ui.same_line();
    let roll = ui.button(format!("Roll {}x", group_thousands(ROLLS)));

    {
        let mut shared = ext.situation.lock().unwrap_or_else(|e| e.into_inner());
        shared.level = i64::from(level);
        shared.in_seventysix = in_seventysix;
        shared.region = region;
        shared.hour = hour;
        shared.has_subject = has_subject;
        shared.assume = assume;
    }
    if roll {
        ext.roll(view);
    }
    if let Some(error) = ext.situation.lock().unwrap_or_else(|e| e.into_inner()).roll_error.clone() {
        ui.text_colored(semantic_color(ui, "error"), error);
    }
}

fn group_thousands(n: i64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `(master index, mine index, kind)` of the list's items, matched by form then position.
fn pairs(view: &EntryView) -> Vec<(Option<usize>, Option<usize>, DiffKind)> {
    let entries = entries_of(view.entry());
    let inherited = view.row.inherited.as_ref().filter(|i| i.is_object());
    let Some(inherited) = inherited.filter(|_| view.row.status == Status::Overridden) else {
        return (0..entries.len()).map(|i| (None, Some(i), DiffKind::Same)).collect();
    };
    let master = json!({"entries": entries_of(inherited)});
    let mine = json!({"entries": entries});
    diff_entry(&master, &mine).into_iter().map(|line| (line.master_index, line.mine_index, line.kind)).collect()
}

pub fn draw_drops(ext: &LeveledListsExtension, ui: &Ui, view: &EntryView) -> Option<Value> {
    let empty = json!({});
    let entry = if view.entry().is_object() { view.entry() } else { &empty };
    let plugin = view.doc.plugin.as_str();
    ui.text_disabled(LeveledListsExtension::roll_line(entry));
    if view.row.status == Status::Removed {
        ui.text_wrapped(
            "Sent to Fallout 4's roll: Tales doesn't roll this list, so Fallout 4 rolls the plugin's own \
             record. Below is what the master's list held.",
        );
    }
    let (preview, note) = ext.preview(view);
    match &preview {
        Some(preview) => {
            if !preview.used_by_tales {
                ui.text_colored(semantic_color(ui, "muted"), "List not used here: Fallout 4 rolls it in this situation.");
            }
            if preview.falls_back {
                ui.text_colored(semantic_color(ui, "error"), "This list falls back: the odds are Fallout 4's, not Tales'.");
            }
            for line in &preview.notes {
                ui.text_disabled(line);
            }
        }
        None => ui.text_disabled(&note),
    }
    let outcomes: HashMap<usize, &crate::simulate::EntryOutcome> =
        preview.iter().flat_map(|p| p.entries.iter()).map(|outcome| (outcome.index, outcome)).collect();
    let mut only_eligible = ext.only_eligible.load(Ordering::Relaxed);
    ui.checkbox("Show only items that can drop", &mut only_eligible);
    ext.only_eligible.store(only_eligible, Ordering::Relaxed);
    let mut new_entry: Option<Value> = None;
    if !view.read_only {
        ui.same_line();
        if ui.button("+ Add item") {
            let mut added = entry.clone();
            let items = added.as_object_mut().map(|m| m.entry("entries").or_insert_with(|| json!([])));
            if let Some(items) = items.and_then(|i| i.as_array_mut()) {
                items.push(new_item());
                view.select_item(Some(items.len() - 1));
            }
            view.focus_tab("Item & numbers");
            new_entry = Some(added);
        }
    }
    let master_entries: Vec<Value> = view.row.inherited.as_ref().map(|i| entries_of(i).to_vec()).unwrap_or_default();
    let entries = entries_of(entry);
    let weighted = flags_of(entry) & 0x200 != 0;
    let options = TableOptions::new()
        .flags(TableFlags::ROW_BG | TableFlags::BORDERS_INNER_H | TableFlags::RESIZABLE)
        .sizing_policy(TableSizingPolicy::StretchProp);
    if let Some(_table) = ui.begin_table_with_flags("##drops", 7, options) {
        for (name, weight) in [("Item", 3.0), ("Odds", 1.4), ("Count", 0.6), ("From lvl", 0.7), ("Why / why not", 3.5), ("Changed by", 1.4)] {
            ui.table_setup_column_stretch_weight(name, TableColumnFlags::NONE, weight);
        }
        ui.table_setup_column_fixed_width("##actions", TableColumnFlags::NONE, ui.calc_text_size("Restore__")[0]);
        ui.table_headers_row();
        for (master_index, mine_index, kind) in pairs(view) {
            let removed = mine_index.is_none();
            let Some(item) = (match (mine_index, master_index) {
                (Some(m), _) => entries.get(m),
                (None, Some(m)) => master_entries.get(m),
                _ => None,
            }) else {
                continue;
            };
            let outcome = mine_index.and_then(|m| outcomes.get(&m).copied());
            if only_eligible && (removed || outcome.is_some_and(|o| !o.eligible)) {
                continue;
            }
            let row_id = format!("{master_index:?}/{mine_index:?}");
            let _id = ui.push_id(row_id.as_str());
            ui.table_next_row();
            ui.table_next_column();
            let form = item.get("form").and_then(Value::as_str).unwrap_or("");
            let name = if form.is_empty() { "(no item picked)".to_owned() } else { view.name_of(form) };
            if removed {
                ui.text_disabled(&name);
                strike(ui);
            } else if ui
                .selectable_config(&name)
                .selected(mine_index == view.item)
                .flags(SelectableFlags::SPAN_ALL_COLUMNS | SelectableFlags::ALLOW_OVERLAP)
                .build()
            {
                view.select_item(mine_index);
            }
            if !removed {
                ui.set_item_tooltip(item_sentence(item, &|k| view.name_of(k), weighted));
            }
            ui.table_next_column();
            odds_cell(ui, outcome.and_then(|o| o.odds));
            ui.table_next_column();
            ui.text(fmt_g(number(item.get("count"))));
            ui.table_next_column();
            ui.text(fmt_g(number(item.get("level"))));
            ui.table_next_column();
            if removed {
                ui.text_disabled("removed by you");
            } else if let Some(outcome) = outcome {
                let why = if outcome.reasons.is_empty() {
                    (if outcome.eligible { "can drop" } else { "can't drop" }).to_owned()
                } else {
                    outcome.reasons.join("; ")
                };
                ui.text_colored(semantic_color(ui, if outcome.eligible { "text" } else { "muted" }), why);
            } else {
                let checks = conditions_of(item).len();
                ui.text_disabled(match checks {
                    0 => "no checks".to_owned(),
                    1 => "1 check".to_owned(),
                    n => format!("{n} checks"),
                });
            }
            ui.table_next_column();
            let source = if removed || kind != DiffKind::Same || view.row.status == Status::Added { plugin } else { view.master };
            let suffix = match kind {
                DiffKind::Changed => " (changed)",
                DiffKind::Added => " (added)",
                _ => "",
            };
            ui.text_disabled(format!("{source}{suffix}"));
            ui.table_next_column();
            if removed && !view.read_only {
                if ui.small_button("Restore") {
                    let master = json!({"entries": master_entries});
                    let mine = json!({"entries": entries});
                    let line = diff_entry(&master, &mine).into_iter().find(|l| l.master_index == master_index && l.mine_index.is_none());
                    if let Some(line) = line {
                        new_entry = Some(revert_line(entry, &master, &line));
                    }
                }
                let warning = master_index.map_or_else(String::new, |m| ext.restore_warning(view, &master_entries, entries, m));
                if !warning.is_empty() {
                    ui.set_item_tooltip(warning);
                }
            } else if let (Some(at), false) = (mine_index, view.read_only)
                && ui.small_button("Remove")
            {
                let mut trimmed = entry.clone();
                if let Some(items) = trimmed.get_mut("entries").and_then(Value::as_array_mut) {
                    items.remove(at);
                }
                view.select_item(None);
                new_entry = Some(trimmed);
            }
        }
        ui.table_next_row();
        ui.table_next_column();
        ui.text_disabled("(nothing)");
        ui.table_next_column();
        odds_cell(ui, preview.as_ref().map(|p| p.chance_none));
        for _ in 0..2 {
            ui.table_next_column();
        }
        ui.table_next_column();
        let chance = entry.get("chance_none");
        let from_global = chance.and_then(|c| c.get("global")).and_then(Value::as_str).is_some_and(|g| !g.is_empty());
        ui.text_disabled(format!(
            "list chance of nothing{}",
            if from_global { " (from a global)".to_owned() } else { format!(": {}%", fmt_g(number(chance))) }
        ));
        ui.table_next_column();
        let before = view.row.inherited.as_ref().and_then(|i| i.get("chance_none"));
        ui.text_disabled(if !view.master.is_empty() && before == chance { view.master } else { plugin });
    }
    draw_histogram(ext, ui, view);
    new_entry
}

fn draw_histogram(ext: &LeveledListsExtension, ui: &Ui, view: &EntryView) {
    let current = ext.histogram_key(view);
    let shown = {
        let mut state = ext.situation.lock().unwrap_or_else(|e| e.into_inner());
        match state.histogram.take() {
            Some((key, counts)) if key == current => {
                state.histogram = Some((key, counts.clone()));
                Some(counts)
            }
            _ => None,
        }
    };
    let Some(counts) = shown else { return };
    ui.separator_with_text(format!("{} rolls at these settings", group_thousands(ROLLS)));
    if counts.is_empty() {
        ui.text_disabled("Nothing rolled: Fallout 4 rolls this list in this situation.");
        return;
    }
    let label = |form: &str| if form.is_empty() { "nothing".to_owned() } else { view.name_of(form) };
    let width = counts.keys().map(|form| ui.calc_text_size(label(form))[0]).fold(0.0, f32::max);
    let mut sorted: Vec<(&String, &i64)> = counts.iter().collect();
    sorted.sort_by_key(|(_, count)| -**count);
    for (form, count) in sorted {
        ui.text(label(form));
        ui.same_line_with_pos(width + ui.clone_style().item_spacing()[0] * 2.0);
        let share = *count as f64 / ROLLS as f64;
        ui.progress_bar(share as f32).size([-1.0, 0.0]).overlay_text(format!("{count} ({:.1}%)", share * 100.0)).build();
    }
}

fn selected_item(view: &EntryView) -> (Value, Option<usize>) {
    let mut entry = if view.entry().is_object() { view.entry().clone() } else { json!({}) };
    let len = {
        let items = entry.as_object_mut().map(|m| m.entry("entries").or_insert_with(|| json!([])));
        items.and_then(|i| i.as_array()).map_or(0, Vec::len)
    };
    (entry, view.item.filter(|&i| i < len))
}

fn item_mut(entry: &mut Value, at: usize) -> &mut Value {
    &mut entry["entries"][at]
}

fn no_item(ui: &Ui) -> Option<Value> {
    ui.text_disabled("Pick an item in the table (or + Add item) to edit it here.");
    None
}

pub fn draw_list_tab(ext: &LeveledListsExtension, ui: &Ui, view: &EntryView) -> Option<Value> {
    let mut entry = view.entry().clone();
    let id = format!("lists/{}", view.row.key);
    let mut changed = false;
    {
        let _disabled = ui.begin_disabled_with_cond(view.read_only);
        heading(ui, "Which list this changes", "The leveled list that Tales rolls this way, and where it applies.");
        changed |= draw_form_field(ui, view, "List", &id, &mut entry, "target", "The Fallout 4 leveled list to change.", &["LVLI", "LVLN"]);
        changed |= draw_text_field(
            ui,
            "Converted from",
            &id,
            &mut entry,
            "source",
            "The Fallout 76 list this one was converted from. Leave as is unless you know you need to change it.",
        );
        let current = entry.get("scope").and_then(Value::as_str).unwrap_or("always");
        let mut index = SCOPES.iter().position(|(scope, _)| *scope == current).unwrap_or(1);
        ui.set_next_item_width(scaled(ui, 260.0));
        let labels: Vec<&str> = SCOPES.iter().map(|(_, label)| *label).collect();
        if ui.combo_simple_string(format!("Applies##scope{id}"), &mut index, &labels) {
            entry["scope"] = json!(SCOPES[index].0);
            changed = true;
        }
        help(
            ui,
            "'Only in the SeventySix world' means FO76 rules apply only to cells and locations from SeventySix.esm; \
             Fallout 4's own areas keep the vanilla list. 'Everywhere' rolls it anywhere.",
        );
        changed |= draw_form_field(ui, view, "Quest", &id, &mut entry, "quest", "Optional. A quest whose aliases the list's checks may look at.", &["QUST"]);
        heading(ui, "How it rolls", "Tick the behaviours you want. Hover a box for what it does.");
        changed |= draw_flags(ui, &mut entry);
        changed |= draw_number(ui, view, "Chance of nothing", &id, &mut entry, "chance_none", "Percent chance that rolling the list gives nothing at all.");
        changed |= draw_number(ui, view, "Most of one item", &id, &mut entry, "max_count", "Upper limit on how many of one item a roll can give. 0 means no limit.");
        heading(ui, "When the whole list applies", "Checks the list must pass before it is used. Without them it always applies.");
        if let Some(rows) = draw_conditions(ext, ui, view, "List checks", &entry["conditions"], &format!("{id}/conditions")) {
            entry["conditions"] = rows;
            changed = true;
        }
    }
    let plugin_list = ext.plugin_list(view.forms, &view.row.key);
    let differences = plugin_list.as_ref().map(|p| entry_differences(&entry, p)).unwrap_or_default();
    if let (false, Some(plugin_list)) = (differences.is_empty(), &plugin_list) {
        heading(ui, "Compared with your plugin's record", "Where this catalog list no longer matches the LVLI/LVLN in the plugin.");
        ui.text_colored(semantic_color(ui, "warning"), "The items differ from the plugin's:");
        for line in &differences {
            ui.bullet_text(line);
        }
        if matches!(view.row.status, Status::Added | Status::Overridden) && ui.small_button("Reset items from plugin") {
            entry["entries"] = list_from_plugin(plugin_list)["entries"].clone();
            changed = true;
        }
    }
    (changed && !view.read_only).then_some(entry)
}

pub fn draw_item_tab(_ext: &LeveledListsExtension, ui: &Ui, view: &EntryView) -> Option<Value> {
    let (mut entry, at) = selected_item(view);
    let Some(at) = at else { return no_item(ui) };
    let weighted = flags_of(&entry) & 0x200 != 0;
    let id = format!("lists/{}/{at}", view.row.key);
    let mut changed = false;
    let item = item_mut(&mut entry, at);
    changed |= draw_form_field(ui, view, "Item", &id, item, "form", "The item, or another leveled list, this row gives.", &[]);
    for (key, title) in [
        ("level", "From roll level"),
        ("count", "Count"),
        ("chance_none", if weighted { "Weight" } else { "Chance of nothing %" }),
    ] {
        changed |= draw_number(ui, view, title, &id, item, key, column_help(key));
    }
    ui.text_disabled("Numbers can also follow a global value or a curve.");
    changed.then_some(entry)
}

pub fn draw_checks_tab(ext: &LeveledListsExtension, ui: &Ui, view: &EntryView) -> Option<Value> {
    let (mut entry, at) = selected_item(view);
    let Some(at) = at else { return no_item(ui) };
    ui.text_wrapped("This item can be picked only when these checks pass. Otherwise the list picks from the other items.");
    let rows = item_mut(&mut entry, at).get("conditions").cloned().unwrap_or_else(|| json!([]));
    let rows = draw_conditions(ext, ui, view, "", &rows, &format!("lists/{}/{at}/conditions", view.row.key))?;
    item_mut(&mut entry, at)["conditions"] = rows;
    Some(entry)
}

pub fn draw_owner_tab(_ext: &LeveledListsExtension, ui: &Ui, view: &EntryView) -> Option<Value> {
    let (mut entry, at) = selected_item(view);
    let Some(at) = at else { return no_item(ui) };
    let id = format!("lists/{}/{at}", view.row.key);
    draw_extra(ui, view, item_mut(&mut entry, at), &id).then_some(entry)
}

pub fn draw_in_game_tab(ext: &LeveledListsExtension, ui: &Ui, view: &EntryView) -> Option<Value> {
    let entry = view.entry();
    let mut findings: Vec<Finding> = ext.findings(view).to_vec();
    let name_of = |key: &str| view.name_of(key);
    if let Some(selected) = view.item {
        if let Some(item) = entries_of(entry).get(selected) {
            ui.text_wrapped(item_sentence(item, &name_of, flags_of(entry) & 0x200 != 0));
        }
        findings.retain(|finding| finding.item == Some(selected));
        let (preview, note) = ext.preview(view);
        let outcome = preview.as_ref().and_then(|p| p.entries.iter().find(|o| o.index == selected));
        ui.separator_with_text("In this situation");
        match outcome {
            None => ui.text_disabled(if note.is_empty() { "No preview for this item." } else { &note }),
            Some(outcome) => {
                ui.text(match outcome.odds {
                    Some(odds) => format!("Odds: {:.1}%", odds * 100.0),
                    None => "Can't drop here.".to_owned(),
                });
                for reason in &outcome.reasons {
                    ui.bullet_text(reason);
                }
            }
        }
    } else {
        ui.text_wrapped(plain_summary(entry, &name_of));
    }
    ui.separator_with_text("Will Tales roll it the FO76 way?");
    if findings.is_empty() {
        ui.text_colored(semantic_color(ui, "success"), "Yes: Tales can answer everything here.");
    }
    for finding in &findings {
        ui.text_colored(semantic_color(ui, "error"), leveled_lists::finding_text(finding));
    }
    None
}

/// What the condition editor needs from the open entry; form picks type into the check's own field.
struct ViewHost<'a, 'b> {
    view: &'a EntryView<'b>,
}

impl ConditionHost for ViewHost<'_, '_> {
    fn describe(&self, key: &str) -> Option<String> {
        self.view.forms.and_then(|forms| forms.describe(key))
    }

    fn request_pick(&mut self, _slot: &str, _signatures: &[&str], _current: &str) {}

    fn take_landed(&mut self, _prefix: &str) -> Vec<(String, String)> {
        Vec::new()
    }

    fn section_keys(&self, section: &str) -> Vec<String> {
        self.view.doc.section_keys(section).unwrap_or_default()
    }
}

fn draw_conditions(ext: &LeveledListsExtension, ui: &Ui, view: &EntryView, label: &str, rows: &Value, id: &str) -> Option<Value> {
    let mut states = ext.conditions.lock().unwrap_or_else(|e| e.into_inner());
    let state: &mut BTreeMap<String, _> = &mut states;
    let state = state.entry(id.to_owned()).or_default();
    // The render context's host reaches the shared record picker; without one only typed keys work.
    match view.with_render(|ctx| conditions::draw(ui, label, rows, ctx, state, id)) {
        Some(drawn) => drawn,
        None => conditions::draw(ui, label, rows, &mut ViewHost { view }, state, id),
    }
}

#[cfg(test)]
mod tests;
