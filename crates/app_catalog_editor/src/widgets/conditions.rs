use serde_json::{Value, json};
use ui_kit::dear_app::imgui::{Condition, NumericFormat, SelectableFlags, TreeNodeFlags, Ui};
use ui_kit::widgets::{scaled, semantic_color};

use super::functions::{
    FALLOUT4, FALLS_BACK, FO76, FUNCTIONS, Function, Param, ParamKind, answer_role, answered_by, by_id,
    label as function_label,
};
use super::templates::{self, Kind, Template};

pub const OPS: [&str; 6] = ["==", "!=", ">", ">=", "<", "<="];
pub const RUN_ONS: [&str; 6] = ["subject", "target", "reference", "instance_owner", "active_players", "potential_players"];
const RUN_ON_NAMES: [&str; 6] = [
    "Subject (the container/actor)",
    "Target (player for item lists)",
    "Reference",
    "Instance owner",
    "Active players",
    "Potential players",
];
const REFERENCE: &[&str] = &["REFR", "ACHR"];

/// What the editor needs from the tool around it: names, the form picker and the sibling sections' keys.
pub trait ConditionHost {
    fn describe(&self, key: &str) -> Option<String>;
    fn request_pick(&mut self, slot: &str, signatures: &[&str], current: &str);
    /// Drains the picks whose slot starts with `prefix`, as (slot, picked key).
    fn take_landed(&mut self, prefix: &str) -> Vec<(String, String)>;
    fn section_keys(&self, section: &str) -> Vec<String>;
}

/// Per-list editing state the caller keeps between frames (keyed by the list's id path).
#[derive(Debug, Default, Clone)]
pub struct ConditionState {
    pub editing: Option<usize>,
    pub filter: String,
}

pub fn answer_label(answer: &str) -> String {
    if answer == FALLS_BACK { "falls back to Fallout 4's roll".to_string() } else { format!("answered by {answer}") }
}

pub fn new_condition(function: i64) -> Value {
    json!({"function": function, "op": "==", "value": 1.0, "run_on": "subject", "params": [null, null]})
}

fn describe(host: &dyn ConditionHost, key: &str) -> String {
    if key.is_empty() { "none".to_string() } else { host.describe(key).unwrap_or_else(|| key.to_string()) }
}

fn name(host: &dyn ConditionHost, key: &str) -> String {
    describe(host, key).split(" [").next().unwrap_or("").to_string()
}

fn function_id(condition: &Value) -> Option<i64> {
    condition.get("function").and_then(Value::as_i64)
}

fn num(condition: &Value, key: &str, default: f64) -> f64 {
    condition.get(key).and_then(Value::as_f64).unwrap_or(default)
}

fn set(condition: &mut Value, key: &str, value: Value) {
    if let Some(map) = condition.as_object_mut() {
        map.insert(key.to_string(), value);
    }
}

fn unset(condition: &mut Value, key: &str) {
    if let Some(map) = condition.as_object_mut() {
        map.shift_remove(key);
    }
}

/// Check templates and function rows of the "Add a check" palette that match the search text.
pub fn palette_templates(filter: &str) -> Vec<(&'static str, Vec<&'static Template>)> {
    let needle = filter.to_lowercase();
    templates::CATEGORIES
        .iter()
        .filter_map(|&category| {
            let matches: Vec<_> = templates::TEMPLATES
                .iter()
                .filter(|t| {
                    t.category == category
                        && (needle.is_empty()
                            || t.title.to_lowercase().contains(&needle)
                            || category.to_lowercase().contains(&needle))
                })
                .collect();
            (!matches.is_empty()).then_some((category, matches))
        })
        .collect()
}

pub fn palette_functions(group: &str, filter: &str) -> Vec<&'static Function> {
    let needle = filter.to_lowercase();
    FUNCTIONS
        .iter()
        .filter(|f| f.group == group && (needle.is_empty() || f.name.to_lowercase().contains(&needle) || f.note.to_lowercase().contains(&needle)))
        .collect()
}

/// One frame of editing over a private copy of the conditions list.
pub struct Editor<'s> {
    pub rows: Vec<Value>,
    pub dirty: bool,
    pub state: &'s mut ConditionState,
    path: String,
}

impl<'s> Editor<'s> {
    pub fn new(rows: &Value, state: &'s mut ConditionState, path: &str) -> Self {
        Self { rows: rows.as_array().cloned().unwrap_or_default(), dirty: false, state, path: path.to_string() }
    }

    fn ask(&self, host: &mut dyn ConditionHost, slot: &str, signatures: &[&str], current: &str) {
        host.request_pick(&format!("{}#{slot}", self.path), signatures, current);
    }

    pub fn apply_landed(&mut self, host: &mut dyn ConditionHost) {
        let prefix = format!("{}#", self.path);
        for (slot, picked) in host.take_landed(&prefix) {
            let mut parts = slot[prefix.len()..].split(':');
            let (kind, index) = (parts.next().unwrap_or(""), parts.next().and_then(|i| i.parse::<usize>().ok()));
            let Some(condition) = index.and_then(|i| self.rows.get_mut(i)) else { continue };
            match kind {
                "form" => templates::set_form(condition, &picked),
                "key" => {
                    let key = parts.next().unwrap_or("");
                    if picked.is_empty() { unset(condition, key) } else { set(condition, key, json!(picked)) }
                }
                "param" => {
                    let slot = parts.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
                    set_param(condition, slot, (!picked.is_empty()).then(|| json!({"source": picked, "form": picked})));
                }
                _ => continue,
            }
            self.dirty = true;
        }
    }

    pub fn add_check(&mut self, condition: Value) {
        if !self.rows.is_empty() && templates::chain_mode(&self.rows) == "any" {
            set(self.rows.last_mut().expect("not empty"), "or", json!(true));
        }
        self.rows.push(condition);
        self.state.editing = Some(self.rows.len() - 1);
        self.dirty = true;
    }

    pub fn add_function(&mut self, host: &mut dyn ConditionHost, function: &Function) {
        self.add_check(new_condition(function.id));
        if let Some(param) = function.params.first().filter(|p| p.kind == ParamKind::Form) {
            self.ask(host, &format!("param:{}:0", self.rows.len() - 1), param.signatures, "");
        }
    }

    pub fn add_template(&mut self, host: &mut dyn ConditionHost, template: &Template) {
        self.add_check(templates::build(template, None));
        if template.picks_form() {
            self.ask(host, &format!("form:{}", self.rows.len() - 1), template.signatures, "");
        }
    }

    pub fn draw(&mut self, ui: &Ui, host: &mut dyn ConditionHost) {
        self.apply_landed(host);
        if self.state.editing.is_some_and(|editing| editing >= self.rows.len()) {
            self.state.editing = None;
        }
        if self.rows.is_empty() {
            ui.text_disabled("No checks: always passes");
        }
        let mut removed = None;
        for index in 0..self.rows.len() {
            let _id = ui.push_id(index as i32);
            if index > 0 {
                ui.text_disabled(if templates_truthy_opt(self.rows[index - 1].get("or")) { "or" } else { "and" });
                ui.same_line();
            }
            let sentence = templates::sentence(&self.rows[index], &|key| describe(host, key));
            let answer = answered_by(function_id(&self.rows[index]));
            let width = (ui.content_region_avail()[0] - scaled(ui, 40.0) - ui.calc_text_size(answer_label(answer))[0]).max(0.0);
            if ui
                .selectable_config(format!("{sentence}##chip"))
                .selected(self.state.editing == Some(index))
                .size([width, 0.0])
                .build()
            {
                self.state.editing = Some(index);
            }
            ui.same_line();
            answer_mark(ui, answer, false);
            ui.same_line();
            if ui.small_button("x") {
                removed = Some(index);
            }
        }
        if let Some(index) = removed {
            self.rows.remove(index);
            self.state.editing = None;
            self.dirty = true;
        }
        if self.rows.len() > 1 {
            let mode = templates::chain_mode(&self.rows);
            if ui.radio_button("all checks pass", mode == "all") && mode != "all" {
                templates::set_chain_mode(&mut self.rows, "all");
                self.dirty = true;
            }
            ui.same_line();
            if ui.radio_button("any check passes", mode == "any") && mode != "any" {
                templates::set_chain_mode(&mut self.rows, "any");
                self.dirty = true;
            }
            if mode == "mixed" {
                ui.text_disabled("Mixed and/or (set per check under Advanced).");
            }
        }
        if let Some(index) = self.state.editing {
            ui.separator();
            self.draw_check_editor(ui, host, index);
        }
        ui.separator();
        self.draw_palette(ui, host);
    }

    fn draw_check_editor(&mut self, ui: &Ui, host: &mut dyn ConditionHost, index: usize) {
        let mut condition = self.rows[index].clone();
        let _id = ui.push_id(&format!("edit{index}"));
        ui.text_colored(semantic_color(ui, "accent"), templates::sentence(&condition, &|key| describe(host, key)));
        let template = templates::matching(&condition);
        if let Some(template) = template {
            if template.who.len() > 1 {
                let who = templates::who_of(&condition);
                ui.text("About");
                for option in template.who {
                    if ui.radio_button(templates::who_text(option), who == Some(*option)) && who != Some(*option) {
                        templates::set_who(&mut condition, option);
                    }
                }
            }
            if templates::who_of(&condition) == Some("reference") {
                self.key_button(ui, host, index, &mut condition, "reference", "Placed reference", REFERENCE);
            }
            if template.picks_form() {
                let form = templates::form_of(&condition);
                let caption = if form.is_empty() { "Pick...".to_string() } else { name(host, &form) };
                if ui.button_with_size(format!("{caption}##form"), [-1.0, 0.0]) {
                    self.ask(host, &format!("form:{index}"), template.signatures, &form);
                }
            }
            draw_comparison(ui, &mut condition, template);
        } else {
            ui.text_wrapped("Set the condition, its parameters and comparison under Condition details.");
        }
        ui.set_next_item_open_with_cond(template.is_none(), Condition::Once);
        let mut moved = None;
        if ui.collapsing_header("Condition details", TreeNodeFlags::NONE) {
            moved = self.draw_raw_condition(ui, host, &mut condition, index);
        }
        let done = ui.small_button("Done");
        if condition != self.rows[index] {
            self.rows[index] = condition;
            self.dirty = true;
        }
        match moved {
            Some(-1) if index > 0 => {
                self.rows.swap(index - 1, index);
                self.state.editing = Some(index - 1);
                self.dirty = true;
            }
            Some(1) if index + 1 < self.rows.len() => {
                self.rows.swap(index, index + 1);
                self.state.editing = Some(index + 1);
                self.dirty = true;
            }
            _ => {}
        }
        if done {
            self.state.editing = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn key_button(
        &self,
        ui: &Ui,
        host: &mut dyn ConditionHost,
        index: usize,
        owner: &mut Value,
        key: &str,
        title: &str,
        signatures: &[&str],
    ) {
        let current = owner.get(key).and_then(Value::as_str).unwrap_or("").to_string();
        let shown = if current.is_empty() { "none".to_string() } else { name(host, &current) };
        if ui.small_button(format!("{title}: {shown}##{key}")) {
            self.ask(host, &format!("key:{index}:{key}"), signatures, &current);
        }
        if !current.is_empty() {
            ui.set_item_tooltip(describe(host, &current));
            ui.same_line();
            if ui.small_button(format!("x##clear{key}")) {
                unset(owner, key);
            }
        }
    }

    fn draw_palette(&mut self, ui: &Ui, host: &mut dyn ConditionHost) {
        ui.text("Add a check");
        ui.set_next_item_width(-1.0);
        ui.input_text("##palette", &mut self.state.filter).hint("Search checks").build();
        let filter = self.state.filter.clone();
        let searching = !filter.is_empty();
        for (category, matches) in palette_templates(&filter) {
            ui.set_next_item_open_with_cond(searching, Condition::Once);
            if ui.collapsing_header(format!("{category}##palette"), TreeNodeFlags::NONE) {
                for template in matches {
                    if ui.selectable_config(format!("{}##{}", template.title, template.id)).flags(SelectableFlags::ALLOW_OVERLAP).build() {
                        self.add_template(host, template);
                    }
                    ui.same_line();
                    answer_mark(ui, answered_by(Some(template.function)), true);
                }
            }
        }
        for (group, title) in [(FALLOUT4, "All Fallout 4 conditions"), (FO76, "All Fallout 76 conditions")] {
            let functions = palette_functions(group, &filter);
            if functions.is_empty() {
                continue;
            }
            ui.set_next_item_open_with_cond(searching, Condition::Once);
            if ui.collapsing_header(format!("{title} ({})##palette_{group}", functions.len()), TreeNodeFlags::NONE) {
                for function in functions {
                    if ui.selectable_config(format!("{}##fn{}", function.name, function.id)).flags(SelectableFlags::ALLOW_OVERLAP).build() {
                        self.add_function(host, function);
                    }
                    if !function.note.is_empty() {
                        ui.set_item_tooltip(function.note);
                    }
                    ui.same_line();
                    answer_mark(ui, answered_by(Some(function.id)), true);
                }
            }
        }
    }

    /// Advanced view of one condition; returns -1 / 1 when Move up / Move down was pressed.
    fn draw_raw_condition(&self, ui: &Ui, host: &mut dyn ConditionHost, condition: &mut Value, index: usize) -> Option<i8> {
        let current = function_id(condition);
        ui.set_next_item_width(-1.0);
        let shown = current.map_or_else(|| "Unsupported (None)".to_string(), function_label);
        if let Some(_combo) = ui.begin_combo("##function", shown) {
            for group in [FALLOUT4, FO76] {
                ui.separator_with_text(group);
                for function in FUNCTIONS.iter().filter(|f| f.group == group) {
                    if ui.selectable_config(format!("{} ({})", function.name, function.id)).selected(current == Some(function.id)).build() {
                        set(condition, "function", json!(function.id));
                        set(condition, "params", json!([null, null]));
                    }
                    if !function.note.is_empty() {
                        ui.set_item_tooltip(function.note);
                    }
                }
            }
        }
        let known = current.and_then(by_id);
        if let Some(function) = known.filter(|f| !f.note.is_empty()) {
            ui.text_disabled(function.note);
        }
        ui.set_next_item_width(scaled(ui, 60.0));
        let op = condition.get("op").and_then(Value::as_str).unwrap_or("==");
        let mut op_index = OPS.iter().position(|o| *o == op).unwrap_or(0);
        if ui.combo_simple_string("##op", &mut op_index, &OPS) {
            set(condition, "op", json!(OPS[op_index]));
        }
        ui.same_line();
        if condition.get("global").is_some_and(templates_truthy) {
            self.key_button(ui, host, index, condition, "global", "vs global", &["GLOB"]);
        } else {
            ui.set_next_item_width(scaled(ui, 90.0));
            let mut value = num(condition, "value", 0.0) as f32;
            if ui.input_float("##value", &mut value) {
                set(condition, "value", json!(f64::from(value)));
            }
            ui.same_line();
            if ui.small_button("vs global") {
                self.ask(host, &format!("key:{index}:global"), &["GLOB"], "");
            }
        }
        ui.set_next_item_width(-1.0);
        let run_on = condition.get("run_on").and_then(Value::as_str).unwrap_or("subject");
        let mut run_index = RUN_ONS.iter().position(|r| *r == run_on).unwrap_or(0);
        if ui.combo_simple_string("##run_on", &mut run_index, &RUN_ON_NAMES) {
            set(condition, "run_on", json!(RUN_ONS[run_index]));
        }
        if condition.get("run_on").and_then(Value::as_str) == Some("reference") {
            self.key_button(ui, host, index, condition, "reference", "Reference", REFERENCE);
        }
        for (key, label) in [("or", "OR with the next check"), ("swap", "Swap subject/target")] {
            let mut flag = condition.get(key).is_some_and(templates_truthy);
            if ui.checkbox(label, &mut flag) {
                set(condition, key, json!(flag));
            }
            if key == "or" {
                ui.same_line();
            }
        }
        for (slot, param) in known.map_or(&[][..], |f| f.params).iter().enumerate() {
            self.draw_param(ui, host, condition, index, slot, param);
        }
        let mut moved = None;
        if ui.small_button("Move up") && index > 0 {
            moved = Some(-1);
        }
        ui.same_line();
        if ui.small_button("Move down") && index + 1 < self.rows.len() {
            moved = Some(1);
        }
        moved
    }

    fn draw_param(&self, ui: &Ui, host: &mut dyn ConditionHost, condition: &mut Value, index: usize, slot: usize, param: &Param) {
        let _id = ui.push_id(&format!("param{slot}"));
        let current = condition.get("params").and_then(|p| p.get(slot)).cloned().unwrap_or(Value::Null);
        let source = current.get("source").and_then(Value::as_str).unwrap_or("").to_string();
        match param.kind {
            ParamKind::Form => {
                let key = current.get("form").and_then(Value::as_str).unwrap_or("");
                let shown = if key.is_empty() { "none".to_string() } else { name(host, key) };
                if ui.small_button(format!("{}: {shown}", param.name)) {
                    self.ask(host, &format!("param:{index}:{slot}"), param.signatures, key);
                }
            }
            ParamKind::Int | ParamKind::Sex => {
                let mut raw = current.get("raw").and_then(Value::as_i64).unwrap_or(0) as i32;
                ui.set_next_item_width(scaled(ui, 140.0));
                let changed = if param.kind == ParamKind::Sex {
                    let mut index = raw.clamp(0, 1) as usize;
                    let changed = ui.combo_simple_string(param.name, &mut index, &["Male", "Female"]);
                    raw = index as i32;
                    changed
                } else {
                    ui.input_int(param.name, &mut raw)
                };
                if changed {
                    set_param(condition, slot, Some(json!({"raw": raw.max(0)})));
                }
            }
            ParamKind::ConditionForm | ParamKind::Region => {
                let section = if param.kind == ParamKind::ConditionForm { "condition_forms" } else { "regions" };
                ui.set_next_item_width(-1.0);
                let shown = format!("{}: {}", param.name, if source.is_empty() { "none" } else { &source });
                if let Some(_combo) = ui.begin_combo(format!("##{section}"), shown) {
                    if ui.selectable_config("none").selected(source.is_empty()).build() {
                        set_param(condition, slot, None);
                    }
                    let mut options = host.section_keys(section);
                    options.sort();
                    for option in options {
                        if ui.selectable_config(&option).selected(option == source).build() {
                            let value = if section == "condition_forms" { json!({"source": option}) } else { json!({"source": option, "form": option}) };
                            set_param(condition, slot, Some(value));
                        }
                    }
                }
            }
            ParamKind::Fo76Key => {
                let mut key = source;
                ui.set_next_item_width(-1.0);
                if ui.input_text(format!("##{}", param.name), &mut key).hint(format!("{}: SeventySix.esm:000000", param.name)).build() {
                    let key = key.trim();
                    set_param(condition, slot, (!key.is_empty()).then(|| json!({"source": key})));
                }
            }
        }
    }
}

fn templates_truthy(value: &Value) -> bool {
    crate::simulate::checks::truthy(Some(value))
}

fn templates_truthy_opt(value: Option<&Value>) -> bool {
    crate::simulate::checks::truthy(value)
}

fn set_param(condition: &mut Value, slot: usize, value: Option<Value>) {
    let Some(map) = condition.as_object_mut() else { return };
    let params = map.entry("params").or_insert_with(|| json!([null, null]));
    if !params.is_array() {
        *params = json!([null, null]);
    }
    let params = params.as_array_mut().expect("array");
    while params.len() <= slot.max(1) {
        params.push(Value::Null);
    }
    params[slot] = value.unwrap_or(Value::Null);
}

fn draw_comparison(ui: &Ui, condition: &mut Value, template: &Template) {
    match template.kind {
        Kind::Bool => {
            let yes = templates::truth(condition);
            if ui.radio_button("is true", yes) && !yes {
                templates::set_truth(condition, true);
            }
            ui.same_line();
            if ui.radio_button("is false", !yes) && yes {
                templates::set_truth(condition, false);
            }
        }
        Kind::Sex => {
            let female = templates::sex_of(condition) != 0;
            if ui.radio_button("male", !female) && female {
                templates::set_sex(condition, false);
            }
            ui.same_line();
            if ui.radio_button("female", female) && !female {
                templates::set_sex(condition, true);
            }
        }
        Kind::Day => {
            ui.set_next_item_width(scaled(ui, 160.0));
            let mut day = (num(condition, "value", 0.0) as i64).rem_euclid(7) as usize;
            if ui.combo_simple_string("Day", &mut day, &templates::DAYS) {
                set(condition, "value", json!(day as f64));
                set(condition, "op", json!("=="));
            }
        }
        Kind::Percent => {
            ui.set_next_item_width(-1.0);
            let mut percent = num(condition, "value", 50.0) as i32;
            if ui.slider_config("##percent", 1, 100).display_format(NumericFormat::<i32>::new("%d%% chance").expect("valid format")).build(&mut percent) {
                set(condition, "value", json!(f64::from(percent)));
                set(condition, "op", json!("<"));
            }
        }
        Kind::Number => {
            let op = condition.get("op").and_then(Value::as_str).unwrap_or("==");
            let mut current = templates::NUMBER_WORDS.iter().position(|(_, o)| *o == op).unwrap_or(0);
            let words: Vec<&str> = templates::NUMBER_WORDS.iter().map(|(word, _)| *word).collect();
            ui.set_next_item_width(scaled(ui, 130.0));
            if ui.combo_simple_string("##cmp", &mut current, &words) {
                set(condition, "op", json!(templates::NUMBER_WORDS[current].1));
            }
            ui.same_line();
            ui.set_next_item_width(-1.0);
            let mut number = num(condition, "value", 0.0) as f32;
            if ui.input_float_config("##number").step(1.0).step_fast(10.0).display_format(NumericFormat::<f32>::new("%g").expect("valid format")).build(&mut number) {
                set(condition, "value", json!(f64::from(number)));
            }
        }
    }
    if template.extra == "stage" {
        let stage = condition.get("params").and_then(|p| p.get(1)).and_then(|s| s.get("raw")).and_then(Value::as_i64).unwrap_or(0);
        let mut value = stage as i32;
        ui.set_next_item_width(scaled(ui, 160.0));
        if ui.input_int("Stage", &mut value) {
            set_param(condition, 1, Some(json!({"raw": value.max(0)})));
        }
    }
}

/// Who answers a check in game, by default right-aligned in the current line.
pub fn answer_mark(ui: &Ui, answer: &str, right_align: bool) {
    let text = answer_label(answer);
    if right_align {
        let right = ui.cursor_pos_x() + ui.content_region_avail()[0] - ui.calc_text_size(&text)[0];
        ui.set_cursor_pos_x(right.max(ui.cursor_pos_x()));
    }
    ui.text_colored(semantic_color(ui, answer_role(answer)), &text);
    if answer == FALLS_BACK {
        ui.set_item_tooltip("Tales can't answer this check, so any leveled list using it is rolled by Fallout 4 instead.");
    }
}

/// Returns the new list when the author changed it.
pub fn draw(ui: &Ui, label: &str, value: &Value, host: &mut dyn ConditionHost, state: &mut ConditionState, id_path: &str) -> Option<Value> {
    if !label.is_empty() {
        ui.text(label);
    }
    let mut editor = Editor::new(value, state, id_path);
    editor.draw(ui, host);
    editor.dirty.then(|| Value::Array(editor.rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::functions::ANSWERED_FO4;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct FakeHost {
        names: BTreeMap<String, String>,
        requests: Vec<(String, Vec<String>, String)>,
        landed: Vec<(String, String)>,
    }

    impl ConditionHost for FakeHost {
        fn describe(&self, key: &str) -> Option<String> {
            self.names.get(key).cloned()
        }
        fn request_pick(&mut self, slot: &str, signatures: &[&str], current: &str) {
            self.requests.push((slot.to_string(), signatures.iter().map(ToString::to_string).collect(), current.to_string()));
        }
        fn take_landed(&mut self, prefix: &str) -> Vec<(String, String)> {
            let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.landed).into_iter().partition(|(slot, _)| slot.starts_with(prefix));
            self.landed = rest;
            mine
        }
        fn section_keys(&self, _: &str) -> Vec<String> {
            Vec::new()
        }
    }

    fn template(id: &str) -> &'static Template {
        templates::by_template_id(id).unwrap()
    }

    #[test]
    fn the_condition_builder_adds_checks_in_plain_words() {
        let mut host = FakeHost::default();
        host.names.insert("Base.esm:000801".into(), "B21_Faction [FACT] Base.esm:000801".into());
        let mut state = ConditionState::default();
        let mut editor = Editor::new(&json!([]), &mut state, "second-item");
        editor.add_template(&mut host, template("perk"));
        assert_eq!(host.requests[0].0, "second-item#form:0");
        assert_eq!(host.requests[0].1, ["PERK"]);
        templates::set_form(&mut editor.rows[0], "Base.esm:000801");
        editor.add_check(templates::build(template("level"), None));
        let sentences: Vec<_> = editor.rows.iter().map(|c| templates::sentence(c, &|k| describe(&host, k))).collect();
        assert_eq!(sentences, ["The player has perk B21_Faction", "The player's level is at least 10"]);
        templates::set_chain_mode(&mut editor.rows, "any");
        editor.add_check(templates::build(template("night"), None));
        assert_eq!(templates::chain_mode(&editor.rows), "any");
        assert_eq!(editor.state.editing, Some(2));
        assert!(editor.dirty);
    }

    #[test]
    fn landed_picks_fill_forms_keys_and_params() {
        let mut host = FakeHost::default();
        let mut state = ConditionState::default();
        let rows = json!([templates::build(template("perk"), None), new_condition(74)]);
        let mut editor = Editor::new(&rows, &mut state, "list");
        host.landed = vec![
            ("list#form:0".into(), "Mod.esp:000900".into()),
            ("list#key:1:global".into(), "Mod.esp:000901".into()),
            ("list#param:1:0".into(), "Mod.esp:000902".into()),
            ("other#form:0".into(), "X.esp:000001".into()),
            ("list#form:9".into(), "X.esp:000002".into()),
        ];
        editor.apply_landed(&mut host);
        assert_eq!(templates::form_of(&editor.rows[0]), "Mod.esp:000900");
        assert_eq!(editor.rows[1]["global"], "Mod.esp:000901");
        assert_eq!(editor.rows[1]["params"][0], json!({"source": "Mod.esp:000902", "form": "Mod.esp:000902"}));
        assert_eq!(host.landed.len(), 1);
        host.landed = vec![("list#key:1:global".into(), String::new())];
        editor.apply_landed(&mut host);
        assert!(editor.rows[1].get("global").is_none());
    }

    #[test]
    fn function_rows_ask_for_their_first_form_parameter() {
        let mut host = FakeHost::default();
        let mut state = ConditionState::default();
        let mut editor = Editor::new(&json!([new_condition(77)]), &mut state, "p");
        editor.add_function(&mut host, by_id(448).unwrap());
        assert_eq!(host.requests[0].0, "p#param:1:0");
        editor.add_function(&mut host, by_id(5).unwrap());
        assert_eq!(host.requests.len(), 1);
        assert_eq!(editor.rows.len(), 3);
    }

    #[test]
    fn palette_search_matches_titles_categories_and_function_notes() {
        assert_eq!(palette_templates("").len(), templates::CATEGORIES.len());
        let found = palette_templates("perk");
        assert!(found.iter().any(|(_, ts)| ts.iter().any(|t| t.id == "perk")));
        let by_category = palette_templates("chance");
        assert!(by_category.iter().any(|(c, ts)| *c == templates::CHANCE && ts.len() == 1));
        assert!(palette_functions(FO76, "always 1").iter().all(|f| f.note.contains("Always 1")));
        assert!(palette_functions(FALLOUT4, "zzzz").is_empty());
        assert_eq!(answered_by(Some(448)), ANSWERED_FO4);
    }
}
