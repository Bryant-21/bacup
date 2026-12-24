use serde_json::Value;
use ui_kit::dear_app::imgui::{ChildFlags, Condition, StyleColor, TabItemFlags, Ui};
use ui_kit::widgets::{scaled, semantic_color};

use super::{Action, Env, Workbench};
use crate::features::{Draw, EntryView, FeatureExtension};
use crate::model::{FeatureDocument, SectionKind, Status};
use crate::render::draw_value;
use crate::schema_form::humanize;

pub const POPOUT_ID: &str = "Inspector###catalog_editor_popout";

#[derive(Clone, Copy)]
pub enum TabKind {
    Fields,
    InGame,
    Custom(Draw),
}

#[derive(Clone)]
pub struct Tab {
    pub title: String,
    pub kind: TabKind,
}

impl Workbench {
    /// The extension's tabs, else "Fields" plus "In game" when `has_detail` says `draw_detail` fills it.
    pub fn inspector_tabs(&self, view: &EntryView, extension: Option<&'static dyn FeatureExtension>) -> Vec<Tab> {
        let custom = extension.map(|e| e.inspector_tabs(view)).unwrap_or_default();
        if !custom.is_empty() {
            return custom.into_iter().map(|t| Tab { title: t.title.to_owned(), kind: TabKind::Custom(t.draw) }).collect();
        }
        let mut tabs = vec![Tab { title: "Fields".into(), kind: TabKind::Fields }];
        if extension.is_some_and(|e| e.has_detail()) {
            tabs.push(Tab { title: "In game".into(), kind: TabKind::InGame });
        }
        tabs
    }

    pub fn draw_inspector(&mut self, ui: &Ui, doc: &mut FeatureDocument, section: &str, env: &mut Env) {
        let Some(row) = self.selected_row(doc, section) else {
            ui.text_disabled("Select an entry to see its fields.");
            self.draw_popout_button(ui);
            return;
        };
        let mut actions = Vec::new();
        self.with_view(doc, section, &row, env, |wb, view| wb.inspector_body(ui, view, &mut actions));
        self.run(doc, section, &row, actions);
    }

    /// Closing the pop-out window docks the inspector back.
    pub fn draw_popout_window(&mut self, ui: &Ui, doc: Option<&mut FeatureDocument>, section: &str, env: &mut Env) {
        if !self.popped_out {
            return;
        }
        let mut open = true;
        let size = [scaled(ui, 720.0), scaled(ui, 760.0)];
        ui.window(POPOUT_ID).size(size, Condition::FirstUseEver).opened(&mut open).build(|| {
            if let Some(doc) = doc
                && !section.is_empty()
                && doc.section_kind(section).is_ok_and(|kind| kind != SectionKind::Opaque)
            {
                self.draw_inspector(ui, doc, section, env);
            }
        });
        if !open {
            self.popped_out = false;
        }
    }

    fn inspector_body(&mut self, ui: &Ui, view: &EntryView, actions: &mut Vec<Action>) {
        let (doc, section) = (view.doc, view.section);
        let extension = self.extension(doc);
        let main = self.main_list(view);
        let items: &[Value] = main.as_ref().and_then(|(field, _)| view.entry().get(field)).and_then(Value::as_array).map_or(&[], Vec::as_slice);
        let mut item = view.item;
        if item.is_some_and(|i| i >= items.len()) {
            view.select_item(None);
            item = None;
        }
        let mut title = self.entry_name(doc, section, view.row, view.forms);
        if let (Some(i), Some((field, noun))) = (item, &main) {
            title = format!("{} {} of {title}: {}", humanize(noun), i + 1, self.item_text(view, field, items.get(i)));
        }
        ui.text_wrapped(&title);
        self.draw_stepper(ui, view, item, items.len());
        ui.same_line();
        self.draw_popout_button(ui);
        let sentence = extension.map(|e| e.sentence(view)).unwrap_or_default();
        if !sentence.is_empty() {
            let _accent = ui.push_style_color(StyleColor::Text, semantic_color(ui, "accent"));
            ui.text_wrapped(&sentence);
        }
        if view.read_only {
            ui.text_disabled("Removed by your plugin; undo the removal to edit it.");
        }
        let tabs = self.inspector_tabs(view, extension);
        let focus = self.take_focus_tab();
        let Some(_bar) = ui.tab_bar("##inspector_tabs") else { return };
        for tab in tabs {
            let flags = if focus.as_deref().is_some_and(|f| tab.title.starts_with(f)) { TabItemFlags::SET_SELECTED } else { TabItemFlags::NONE };
            let label = format!("{}###{}", tab.title, tab.title.split(" (").next().unwrap_or(""));
            let Some(_tab) = ui.tab_item_with_flags(label, None, flags) else { continue };
            ui.child_window("##inspector_body").child_flags(ChildFlags::NONE).build(ui, || {
                let changed = match tab.kind {
                    TabKind::Fields => self.draw_form(ui, view),
                    TabKind::InGame => {
                        if let Some(extension) = extension {
                            extension.draw_detail(ui, view);
                        }
                        None
                    }
                    TabKind::Custom(draw) => draw(ui, view),
                };
                if let Some(new) = changed {
                    self.request_edit(view, new, actions);
                }
            });
        }
    }

    fn draw_stepper(&mut self, ui: &Ui, view: &EntryView, item: Option<usize>, item_count: usize) {
        if let Some(index) = item {
            if ui.small_button("< prev##item") && index > 0 {
                view.select_item(Some(index - 1));
            }
            ui.same_line();
            if ui.small_button("next >##item") && index + 1 < item_count {
                view.select_item(Some(index + 1));
            }
            ui.same_line();
            if ui.small_button("Whole entry##item") {
                view.select_item(None);
            }
            return;
        }
        let position = self.visible.iter().position(|key| *key == view.row.key);
        let target = |step: isize| position.and_then(|at| at.checked_add_signed(step)).and_then(|at| self.visible.get(at).cloned());
        let (before, after) = (target(-1), target(1));
        if ui.small_button("< prev##entry")
            && let Some(key) = before
        {
            self.select_row(&key);
        }
        ui.same_line();
        if ui.small_button("next >##entry")
            && let Some(key) = after
        {
            self.select_row(&key);
        }
    }

    fn draw_popout_button(&mut self, ui: &Ui) {
        if ui.small_button(if self.popped_out { "Dock back##inspector" } else { "Pop out##inspector" }) {
            self.popped_out = !self.popped_out;
        }
    }

    fn draw_form(&self, ui: &Ui, view: &EntryView) -> Option<Value> {
        let extension = self.extension(view.doc);
        if extension.is_some_and(|e| e.custom_form(view.doc, view.section)) {
            return extension.and_then(|e| e.draw_form(ui, view));
        }
        let entry = if view.row.status == Status::Removed { view.row.inherited.clone().unwrap_or(Value::Null) } else { view.entry().clone() };
        let node = view.doc.entry_schema(view.section).ok()?;
        let path = format!("entry.{}.{}", view.section, view.row.key);
        view.with_render(|ctx| draw_value(ui, "", &node, &entry, ctx, &path)).flatten()
    }
}
