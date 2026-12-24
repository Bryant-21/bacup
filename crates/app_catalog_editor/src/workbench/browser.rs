use ui_kit::dear_app::imgui::{ChildFlags, ComboBoxHeight, ComboBoxOptions, ListClipper, StyleColor, Ui};
use ui_kit::widgets::semantic_color;

use super::Workbench;
use crate::features::Badge;
use crate::forms::FormSource;
use crate::model::{FeatureDocument, Status};
use crate::workbench_logic::{Filter, status_label};

fn dot(ui: &Ui, role: &str) {
    let pos = ui.cursor_screen_pos();
    let size = ui.text_line_height();
    let color = ui.get_color_u32_from_rgba(semantic_color(ui, role));
    ui.get_window_draw_list().add_circle([pos[0] + size * 0.4, pos[1] + size * 0.5], size * 0.28, color).filled(true).build();
    ui.dummy([size * 0.9, size]);
    ui.same_line();
}

impl Workbench {
    /// `height` 0 fills the pane and shows the legend; a positive height is the combo's drop-down list.
    pub fn draw_browser(&mut self, ui: &Ui, doc: &FeatureDocument, section: &str, forms: Option<&dyn FormSource>, height: f32) {
        for (index, mode) in Filter::ALL_FILTERS.into_iter().enumerate() {
            if index > 0 {
                ui.same_line();
            }
            let active = mode == self.mode;
            let _highlight = active.then(|| ui.push_style_color(StyleColor::Button, ui.style_color(StyleColor::ButtonActive)));
            if ui.small_button(format!("{}##filter", mode.label())) {
                self.mode = mode;
            }
            drop(_highlight);
            ui.set_item_tooltip(mode.help());
        }
        ui.set_next_item_width(-1.0);
        ui.input_text("##browser_search", &mut self.search).hint("Search names and keys").build();
        let total = self.rows(doc, section).len();
        let visible = self.visible_rows(doc, section, forms);
        ui.text_disabled(format!("{} of {}", thousands(visible.len()), thousands(total)));
        let problem_keys = self.problem_keys(doc, section, forms);
        let legend = ui.text_line_height_with_spacing() * 3.0;
        let extension = self.extension(doc);
        let line = ui.text_line_height();
        let mut picked = None;
        ui.child_window("##browser_rows").size([0.0, if height > 0.0 { height } else { -legend }]).child_flags(ChildFlags::NONE).build(ui, || {
            let draw = ui.get_window_draw_list();
            let mut clipper = ListClipper::new(visible.len()).begin(ui);
            while clipper.step() {
                for index in clipper.display_range() {
                    let row = &visible[index];
                    let _id = ui.push_id(row.key.as_str());
                    let pos = ui.cursor_screen_pos();
                    let selected = self.selected_key.as_deref() == Some(row.key.as_str());
                    if ui.selectable_config("##entry").selected(selected).size([0.0, line]).build() {
                        picked = Some(row.key.clone());
                    }
                    let (status_text, role) = status_label(row.status);
                    ui.set_item_tooltip(format!("{}\n{status_text}", row.key));
                    draw.add_circle([pos[0] + line * 0.4, pos[1] + line * 0.5], line * 0.28, ui.get_color_u32_from_rgba(semantic_color(ui, role))).filled(true).build();
                    let mut x = pos[0] + line;
                    let name = self.entry_name(doc, section, row, forms);
                    draw.add_text([x, pos[1]], ui.get_color_u32(StyleColor::Text), &name);
                    x += ui.calc_text_size(&name)[0] + line * 0.6;
                    let mut badges = extension.map(|e| e.browser_badges(doc, section, row, forms)).unwrap_or_default();
                    if problem_keys.contains(&row.key) {
                        badges.push(Badge { text: "problem".into(), role: "warning".into(), tooltip: String::new() });
                    }
                    for badge in badges {
                        draw.add_text([x, pos[1]], ui.get_color_u32_from_rgba(semantic_color(ui, &badge.role)), &badge.text);
                        x += ui.calc_text_size(&badge.text)[0] + line * 0.6;
                    }
                    if name != row.key {
                        draw.add_text([x, pos[1]], ui.get_color_u32(StyleColor::TextDisabled), &row.key);
                    }
                }
            }
        });
        if let Some(key) = picked {
            self.select_row(&key);
        }
        if height <= 0.0 {
            for status in [Status::Inherited, Status::Overridden, Status::Added, Status::Removed] {
                let (text, role) = status_label(status);
                dot(ui, role);
                ui.text_disabled(text);
                if matches!(status, Status::Inherited | Status::Added) {
                    ui.same_line();
                }
            }
        }
    }

    /// The browser folded into a combo, for windows too narrow for three panes.
    pub fn draw_browser_combo(&mut self, ui: &Ui, doc: &FeatureDocument, section: &str, forms: Option<&dyn FormSource>) {
        let preview = match self.selected_row(doc, section) {
            Some(row) => self.entry_name(doc, section, &row, forms),
            None => "Pick an entry...".to_owned(),
        };
        ui.set_next_item_width(-1.0);
        if let Some(_combo) = ui.begin_combo_with_flags("##entry_combo", preview, ComboBoxOptions::new().height(ComboBoxHeight::Largest)) {
            self.draw_browser(ui, doc, section, forms, ui.text_line_height_with_spacing() * 18.0);
        }
    }
}

pub(super) fn thousands(n: usize) -> String {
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
