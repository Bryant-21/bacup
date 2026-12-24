use ui_kit::dear_app::imgui::{StyleColor, Ui};
use ui_kit::widgets::semantic_color;

use super::Workbench;
use super::browser::thousands;
use crate::forms::FormSource;
use crate::model::{FeatureDocument, Status};
use crate::workbench_logic::Filter;

pub fn counts_text(section: &str, total: usize, mine: usize) -> String {
    format!("{section}: {} entries, {} changed by your plugin", thousands(total), thousands(mine))
}

/// The problem button's text for `count` problems of which `blocking` stop a save.
pub fn problems_text(count: usize, blocking: usize) -> String {
    let tail = if blocking > 0 { format!(", {blocking} blocking save") } else { ", all warnings".to_owned() };
    format!("\u{b7} {count} problem(s){tail}")
}

impl Workbench {
    pub fn draw_status_bar(&mut self, ui: &Ui, doc: &FeatureDocument, section: &str, forms: Option<&dyn FormSource>) {
        let rows = self.rows(doc, section);
        let mine = rows.iter().filter(|row| row.status != Status::Inherited).count();
        ui.text_disabled(counts_text(section, rows.len(), mine));
        let problems: Vec<_> = self.problems(doc, forms).iter().filter(|p| p.section.as_deref() == Some(section)).cloned().collect();
        ui.same_line();
        if problems.is_empty() {
            ui.text_colored(semantic_color(ui, "success"), "\u{b7} no problems");
            return;
        }
        let blocking = problems.iter().filter(|p| p.blocking).count();
        let _color = ui.push_style_color(StyleColor::Text, semantic_color(ui, if blocking > 0 { "error" } else { "warning" }));
        if ui.small_button(format!("{}##status_problems", problems_text(problems.len(), blocking))) {
            self.mode = Filter::Problems;
        }
        drop(_color);
        ui.set_item_tooltip("Show only the entries with problems.");
    }
}
