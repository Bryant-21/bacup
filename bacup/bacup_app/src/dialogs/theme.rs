use std::collections::HashMap;

use dear_app::imgui::{Style, Ui, sys};
use mk_core::settings::ToolkitSettings;
use ui_kit::theme::{self, ColorOverrides};
use ui_kit::theme_editor::{EditorResult, ThemeEditor, overrides_from_settings, overrides_to_settings};
use ui_kit::widgets::scaled;

use super::Slot;
use crate::app::{App, Cx, DialogResult, Modal, Route};

fn load(settings: &ToolkitSettings) -> (String, HashMap<String, ColorOverrides>) {
    (settings.theme.clone(), overrides_from_settings(&settings.theme_colors))
}

fn save(settings: &mut ToolkitSettings, theme_id: &str, overrides: &HashMap<String, ColorOverrides>) -> std::io::Result<()> {
    settings.theme = theme_id.to_owned();
    settings.theme_colors = overrides_to_settings(overrides);
    settings.save()
}

fn apply(ui: &Ui, theme_id: &str, overrides: &ColorOverrides) {
    // SAFETY: Style is a transparent wrapper over the context's ImGuiStyle; no other reference is live here.
    let style = unsafe { &mut *(sys::igGetStyle() as *mut Style) };
    theme::apply(style, &theme::get_theme(theme_id), overrides, scaled(ui, 1.0));
}

pub fn draw(ui: &Ui, cx: &mut Cx, editor: &Slot<ThemeEditor>) -> DialogResult {
    let editor = &mut *editor.0.borrow_mut();
    if !editor.is_open {
        let (id, overrides) = load(cx.settings);
        editor.open(&id, overrides);
    }
    let result = editor.draw(ui);
    match result {
        Some(EditorResult::Save) => {
            if let Err(error) = save(cx.settings, editor.theme_id(), editor.overrides()) {
                eprintln!("cannot save theme: {error}");
            }
        }
        Some(EditorResult::Cancel) => {
            let (id, overrides) = load(cx.settings);
            apply(ui, &id, overrides.get(theme::get_theme(&id).id).unwrap_or(&ColorOverrides::new()));
        }
        None => apply(ui, editor.theme_id(), &editor.current_overrides()),
    }
    if result.is_some() { DialogResult::Closed } else { DialogResult::Open }
}

pub fn fixture(name: &str) -> Option<App> {
    let (theme_id, customised) = match name {
        "theme" => ("falloutnv", false),
        "theme-fallout76-customised" => ("fallout76", true),
        "theme-starfield" => ("starfield", false),
        _ => return None,
    };
    let mut app = App::for_fixture(Route::Main);
    app.settings.theme = theme_id.to_owned();
    if customised {
        let colors = ColorOverrides::from([("button".to_owned(), [0.8, 0.2, 0.2, 1.0]), ("tab_selected".to_owned(), [0.1, 0.5, 0.3, 1.0])]);
        app.settings.theme_colors = overrides_to_settings(&HashMap::from([(theme_id.to_owned(), colors)]));
    }
    let panel = crate::project::PROFILES.iter().position(|p| p.id == app.active_project).unwrap_or(0);
    app.panels[panel].modals.push(Modal::ThemeEditor(Slot::new(ThemeEditor::default())));
    Some(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_then_load_restores_theme_and_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let mut settings = ToolkitSettings::from_path(path("toolkit_settings.json"), path("editor_settings.json"));
        let overrides = HashMap::from([("starfield".to_owned(), ColorOverrides::from([("button".to_owned(), [0.5, 0.25, 0.75, 1.0])]))]);
        save(&mut settings, "starfield", &overrides).unwrap();

        let reopened = ToolkitSettings::from_path(path("toolkit_settings.json"), path("editor_settings.json"));
        let (id, loaded) = load(&reopened);
        assert_eq!(id, "starfield");
        assert_eq!(loaded["starfield"]["button"], [0.5, 0.25, 0.75, 1.0]);
    }
}
