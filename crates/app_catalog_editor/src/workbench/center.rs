use serde_json::Value;
use ui_kit::dear_app::imgui::{ChildFlags, StyleColor, TableColumnFlags, TableFlags, TableOptions, TableSizingPolicy, Ui};
use ui_kit::widgets::{heading, semantic_color};

use super::{Action, Env, Workbench};
use crate::features::EntryView;
use crate::model::{FeatureDocument, Status};
use crate::schema_form::humanize;
use crate::workbench_logic::{DiffKind, DiffLine, diff_entry, layer_strip, value_text};

pub(super) const SHORT_TEXT: usize = 90;

fn role_of(kind: DiffKind) -> &'static str {
    match kind {
        DiffKind::Same => "muted",
        DiffKind::Changed => "warning",
        DiffKind::Added => "success",
        DiffKind::Removed => "error",
    }
}

fn table_options() -> TableOptions {
    TableOptions::new().flags(TableFlags::ROW_BG | TableFlags::BORDERS_INNER_H | TableFlags::RESIZABLE).sizing_policy(TableSizingPolicy::StretchSame)
}

impl Workbench {
    pub fn draw_centre(&mut self, ui: &Ui, doc: &mut FeatureDocument, section: &str, env: &mut Env) {
        let Some(row) = self.selected_row(doc, section) else {
            ui.text_disabled("Pick an entry in the list to see what it does.");
            return;
        };
        let mut actions = Vec::new();
        self.with_view(doc, section, &row, env, |wb, view| wb.centre_body(ui, view, &mut actions));
        self.run(doc, section, &row, actions);
    }

    fn centre_body(&mut self, ui: &Ui, view: &EntryView, actions: &mut Vec<Action>) {
        let (doc, section) = (view.doc, view.section);
        let extension = self.extension(doc);
        self.draw_header(ui, view, actions);
        if let Some(extension) = extension.filter(|e| e.has_situation(doc, section)) {
            ui.child_window("##situation").child_flags(ChildFlags::AUTO_RESIZE_Y | ChildFlags::BORDERS).build(ui, || extension.draw_situation(ui, view));
        }
        self.draw_banner(ui, view);
        let result = extension.and_then(|e| e.result_view(doc, section));
        let Some(_tabs) = ui.tab_bar("##entry_tabs") else { return };
        let title = format!("{}###result", result.map_or("What it holds", |r| r.title));
        if let Some(_tab) = ui.tab_item(title) {
            ui.child_window("##result_body").build(ui, || {
                let changed = match result {
                    Some(result) => (result.draw)(ui, view),
                    None => {
                        self.draw_fields(ui, view);
                        None
                    }
                };
                if let Some(new) = changed {
                    self.request_edit(view, new, actions);
                }
            });
        }
        if let Some(_tab) = ui.tab_item("My changes###changes") {
            ui.child_window("##changes_body").build(ui, || self.draw_changes(ui, view, actions));
        }
        if !view.master.is_empty()
            && let Some(_tab) = ui.tab_item(format!("{} <-> Mine###diff", view.master))
        {
            ui.child_window("##diff_body").build(ui, || self.draw_diff(ui, view, actions));
        }
    }

    fn draw_header(&mut self, ui: &Ui, view: &EntryView, actions: &mut Vec<Action>) {
        let (doc, row) = (view.doc, view.row);
        let name = self.entry_name(doc, view.section, row, view.forms);
        heading(ui, &name, 18.0);
        ui.text_disabled(&row.key);
        ui.same_line();
        let badge = self.extension(doc).and_then(|e| e.status_badge(view)).unwrap_or_else(|| {
            let (text, role) = crate::workbench_logic::status_label(row.status);
            let text = if row.status == Status::Inherited { format!("{text} {}", view.master) } else { text.to_owned() };
            crate::features::Badge { text, role: role.to_owned(), tooltip: String::new() }
        });
        ui.text_colored(semantic_color(ui, &badge.role), &badge.text);
        if !badge.tooltip.is_empty() {
            ui.set_item_tooltip(&badge.tooltip);
        }
        let wording = self.remove_wording(doc, view.section);
        let plugin = if doc.plugin.is_empty() { "your plugin" } else { doc.plugin.as_str() };
        let main = self.main_list(view);
        let strip = layer_strip(row, plugin, view.master, main.as_ref().map(|(f, n)| (f.as_str(), n.as_str())), &wording.removed_note);
        ui.text_wrapped(format!("Layers: {strip}"));
        if row.status == Status::Overridden {
            ui.text_colored(
                semantic_color(ui, "warning"),
                format!("Your plugin owns a copy of this {0} entry. Later changes {0} makes to it won't reach you.", view.master),
            );
        }
        self.draw_entry_actions(ui, view, &wording, actions);
    }

    fn draw_entry_actions(&mut self, ui: &Ui, view: &EntryView, wording: &crate::features::RemoveWording, actions: &mut Vec<Action>) {
        let row = view.row;
        if ui.small_button("View JSON##entry") {
            self.json.show(&format!("{} / {} / {} ({})", view.doc.name, view.section, row.key, row.status.as_str()), &row.entry);
        }
        if row.status == Status::Inherited {
            ui.same_line();
            if ui.small_button("Change it in my plugin...") {
                self.request_edit(view, row.entry.clone(), actions);
            }
            ui.set_item_tooltip("Copy this entry into your plugin so you can change it.");
        }
        if matches!(row.status, Status::Inherited | Status::Overridden) {
            ui.same_line();
            if ui.small_button(format!("{}##remove_entry", wording.label)) {
                actions.push(Action::Remove);
            }
            ui.set_item_tooltip(&wording.tooltip);
        }
        if row.status == Status::Overridden {
            ui.same_line();
            if ui.small_button(format!("Revert to {}'s##revert_entry", view.master)) {
                actions.push(Action::Revert);
            }
            ui.set_item_tooltip("Drop your copy; the master's entry applies again, and its later changes reach you.");
        }
        if row.status == Status::Removed {
            ui.same_line();
            if ui.small_button("Undo: use the master's entry again##restore_entry") {
                actions.push(Action::Revert);
            }
        }
        if row.status == Status::Added {
            ui.same_line();
            if ui.small_button("Delete my entry##delete_entry") {
                actions.push(Action::Remove);
            }
        }
    }

    fn draw_banner(&mut self, ui: &Ui, view: &EntryView) {
        let problems = self.entry_problems(view);
        if problems.is_empty() {
            return;
        }
        let severe = problems.iter().any(|p| p.whole || p.blocking);
        let color = semantic_color(ui, if severe { "error" } else { "warning" });
        let _border = ui.push_style_color(StyleColor::Border, color);
        ui.child_window("##banner").child_flags(ChildFlags::AUTO_RESIZE_Y | ChildFlags::BORDERS).build(ui, || {
            for (index, problem) in problems.iter().enumerate() {
                let _id = ui.push_id(index as i32);
                {
                    let _text = ui.push_style_color(StyleColor::Text, color);
                    ui.text_wrapped(&problem.message);
                }
                if let Some(item) = problem.item
                    && ui.small_button("Show it")
                {
                    view.select_item(Some(item));
                    view.focus_tab(if problem.check.is_some() { "Checks" } else { "In game" });
                }
            }
        });
    }

    fn draw_fields(&self, ui: &Ui, view: &EntryView) {
        let (entry, master) = (view.entry(), view.row.inherited.as_ref());
        let plugin = if view.doc.plugin.is_empty() { "your plugin" } else { view.doc.plugin.as_str() };
        let name_of = |key: &str| view.name_of(key);
        let fields: Vec<(&str, &Value)> = match entry.as_object() {
            Some(map) => map.iter().map(|(k, v)| (k.as_str(), v)).collect(),
            None => vec![("", entry)],
        };
        let Some(_table) = ui.begin_table_with_flags("##fields", 3, table_options()) else { return };
        ui.table_setup_column_stretch_weight("Field", TableColumnFlags::NONE, 1.0);
        ui.table_setup_column_stretch_weight("Value", TableColumnFlags::NONE, 3.0);
        ui.table_setup_column_stretch_weight("Set by", TableColumnFlags::NONE, 1.0);
        ui.table_headers_row();
        for (name, value) in fields.into_iter().filter(|(name, _)| *name != "remove") {
            ui.table_next_row();
            ui.table_next_column();
            ui.text(if name.is_empty() { "Value".to_owned() } else { humanize(name) });
            ui.table_next_column();
            ui.text_wrapped(value_text(Some(value), &name_of, 400));
            ui.table_next_column();
            let before = match (master, name.is_empty()) {
                (Some(m), true) => Some(m),
                (Some(m), false) => m.get(name),
                (None, _) => None,
            };
            let inherited = !view.master.is_empty() && before == Some(value) && view.row.status != Status::Added;
            ui.text_disabled(if inherited { view.master } else { plugin });
        }
    }

    pub(super) fn item_text(&self, view: &EntryView, field: &str, item: Option<&Value>) -> String {
        let Some(item) = item else { return "-".to_owned() };
        let name_of = |key: &str| view.name_of(key);
        let described = self.extension(view.doc).and_then(|e| e.describe_item(view.doc, view.section, field, item, &name_of)).filter(|t| !t.is_empty());
        described.unwrap_or_else(|| value_text(Some(item), &name_of, SHORT_TEXT))
    }

    fn line_label(line: &DiffLine) -> String {
        let name = if line.field.is_empty() { "Item".to_owned() } else { humanize(&line.field) };
        match line.mine_index.or(line.master_index) {
            Some(index) if line.is_item() => format!("{name} {}", index + 1),
            _ => name,
        }
    }

    fn draw_changes(&mut self, ui: &Ui, view: &EntryView, actions: &mut Vec<Action>) {
        let row = view.row;
        match row.status {
            Status::Inherited => ui.text_wrapped(format!("No changes: this is {}'s entry as it is.", view.master)),
            Status::Added => ui.text_wrapped("You added this entry; no master has it."),
            Status::Removed => {
                ui.text_wrapped(self.remove_wording(view.doc, view.section).removed_note);
                if ui.small_button("Undo##restore_removed") {
                    actions.push(Action::Revert);
                }
            }
            Status::Overridden => {
                let master = row.inherited.clone().unwrap_or(Value::Null);
                let lines: Vec<DiffLine> = diff_entry(&master, &row.entry).into_iter().filter(|l| l.kind != DiffKind::Same).collect();
                if lines.is_empty() {
                    ui.text_wrapped("Your copy is the same as the master's.");
                } else {
                    let titles = ["What".to_owned(), format!("Was ({})", view.master), "Now (yours)".to_owned()];
                    self.diff_table(ui, view, &lines, &titles, true, actions);
                }
            }
        }
    }

    fn draw_diff(&mut self, ui: &Ui, view: &EntryView, actions: &mut Vec<Action>) {
        let row = view.row;
        if row.status == Status::Added {
            ui.text_wrapped("No master has this entry.");
            return;
        }
        let master = row.inherited.clone().unwrap_or(Value::Null);
        let mine = match row.status {
            Status::Inherited => master.clone(),
            Status::Removed => {
                ui.text_wrapped(self.remove_wording(view.doc, view.section).removed_note);
                Value::Null
            }
            _ => row.entry.clone(),
        };
        let plugin = if view.doc.plugin.is_empty() { "yours" } else { view.doc.plugin.as_str() };
        let titles = ["#".to_owned(), view.master.to_owned(), format!("{plugin} (yours)")];
        self.diff_table(ui, view, &diff_entry(&master, &mine), &titles, row.status == Status::Overridden, actions);
    }

    fn diff_table(&mut self, ui: &Ui, view: &EntryView, lines: &[DiffLine], titles: &[String; 3], editable: bool, actions: &mut Vec<Action>) {
        let Some(_table) = ui.begin_table_with_flags("##diff", 5, table_options()) else { return };
        ui.table_setup_column_stretch_weight(&titles[0], TableColumnFlags::NONE, 1.0);
        ui.table_setup_column_stretch_weight(&titles[1], TableColumnFlags::NONE, 3.0);
        ui.table_setup_column_stretch_weight(&titles[2], TableColumnFlags::NONE, 3.0);
        ui.table_setup_column_fixed_width("##state", TableColumnFlags::NONE, ui.calc_text_size("removed__")[0]);
        ui.table_setup_column_fixed_width("##undo", TableColumnFlags::NONE, ui.calc_text_size("Undo___")[0]);
        ui.table_headers_row();
        let name_of = |key: &str| view.name_of(key);
        for (index, line) in lines.iter().enumerate() {
            let _id = ui.push_id(index as i32);
            ui.table_next_row();
            ui.table_next_column();
            match line.mine_index.filter(|_| line.is_item()) {
                Some(mine) => {
                    let flags = ui_kit::dear_app::imgui::SelectableFlags::SPAN_ALL_COLUMNS | ui_kit::dear_app::imgui::SelectableFlags::ALLOW_OVERLAP;
                    if ui.selectable_config(Self::line_label(line)).selected(view.item == Some(mine)).flags(flags).build() {
                        view.select_item(Some(mine));
                    }
                }
                None => ui.text(Self::line_label(line)),
            }
            for (side, value) in [(0, &line.before), (1, &line.after)] {
                ui.table_next_column();
                if line.kind == DiffKind::Same && side == 1 {
                    ui.text_disabled("same");
                } else if line.is_item() {
                    ui.text_wrapped(self.item_text(view, &line.field, value.as_ref()));
                } else {
                    ui.text_wrapped(value_text(value.as_ref(), &name_of, SHORT_TEXT));
                }
            }
            ui.table_next_column();
            ui.text_colored(semantic_color(ui, role_of(line.kind)), line.kind.as_str());
            ui.table_next_column();
            if editable && line.kind != DiffKind::Same && ui.small_button("Undo") {
                actions.push(Action::UndoLine(line.clone()));
            }
        }
    }
}
