//! Menu bar. Items only push [`Action`]s.

use std::cell::Cell;

use dear_app::imgui::Ui;
use mk_core::settings::ToolkitSettings;

use crate::actions::{Action, Tool};
use crate::app::{App, ConfirmKind, Cx, Modal, Route, Section};

thread_local! {
    /// Fixtures only: the top-level menu to open on the next frame.
    static OPEN_ON_NEXT_FRAME: Cell<Option<&'static str>> = const { Cell::new(None) };
}

const TOOLS: [(&str, Tool); 3] =
    [("Tales Catalogs...", Tool::TalesCatalogs), ("Texture Upgrader...", Tool::TextureUpgrader), ("Load Order LOD...", Tool::LoadOrderLod)];

pub(crate) const DEVELOPER_OPTIONS: &str = "bacup_show_developer_options";

/// Work-in-progress options (Native PBR Materials, Baking) stay hidden unless this is on.
pub fn developer_options(settings: &ToolkitSettings) -> bool {
    settings.tools.get(DEVELOPER_OPTIONS).and_then(serde_json::Value::as_bool).unwrap_or(false)
}

/// Draws the whole bar; call once per frame before the route's screen.
pub fn draw(ui: &Ui, cx: &mut Cx) {
    ui.main_menu_bar(|| {
        if let Some(_menu) = begin_menu(ui, "App") {
            if let Some(_settings) = ui.begin_menu("Settings") {
                let open = |cx: &mut Cx, modal| cx.actions.push(Action::OpenModal(modal));
                if ui.menu_item("General...") {
                    open(cx, Modal::Preferences(Section::General));
                }
                if ui.menu_item("Paths...") {
                    open(cx, Modal::Preferences(Section::Paths));
                }
                if ui.menu_item("Theme...") {
                    open(cx, Modal::Theme);
                }
                ui.separator();
                let shown = developer_options(cx.settings);
                if ui.menu_item_enabled_selected_no_shortcut("Show Developer Options", shown, true) {
                    cx.settings.tools.insert(DEVELOPER_OPTIONS.into(), (!shown).into());
                    if let Err(error) = cx.settings.save() {
                        eprintln!("cannot save settings: {error}");
                    }
                }
            }
            if ui.menu_item("About") {
                cx.actions.push(Action::OpenModal(Modal::About));
            }
            if ui.menu_item("Quit") {
                cx.actions.push(Action::Quit);
            }
        }
        if let Some(_menu) = begin_menu(ui, "Help") {
            if ui.menu_item("Changelog...") {
                cx.actions.push(Action::OpenModal(Modal::Changelog));
            }
            if ui.menu_item("Known Issues...") {
                cx.actions.push(Action::OpenModal(Modal::KnownIssues));
            }
        }
        let setup = begin_menu(ui, "Setup");
        if setup.is_some() && ui.menu_item("Re-run Setup...") {
            cx.actions.push(Action::OpenModal(Modal::Confirm(ConfirmKind::RerunSetup)));
        }
        if let Some(_menu) = begin_menu(ui, "Tools") {
            draw_tools_menu(ui, cx, true);
        }
        if let Some(_menu) = begin_menu(ui, "Credits") {
            if ui.menu_item("Alpha Testers...") {
                cx.actions.push(Action::OpenModal(Modal::Credits));
            }
        }
    });
}

pub fn draw_tools_menu(ui: &Ui, cx: &mut Cx, tools_ready: bool) {
    for (label, tool) in TOOLS {
        if ui.menu_item_enabled_selected_no_shortcut(label, false, tools_ready) {
            cx.actions.push(Action::OpenTool(tool));
        }
    }
}

fn begin_menu<'ui>(ui: &'ui Ui, label: &'static str) -> Option<dear_app::imgui::MenuToken<'ui>> {
    if take_open_request(label) {
        ui.open_popup(label);
    }
    ui.begin_menu(label)
}

fn take_open_request(label: &'static str) -> bool {
    let pending = OPEN_ON_NEXT_FRAME.get() == Some(label);
    if pending {
        OPEN_ON_NEXT_FRAME.set(None);
    }
    pending
}

pub fn fixture(name: &str) -> Option<App> {
    let label = match name {
        "menu-app-open" => "App",
        "menu-help-open" => "Help",
        "menu-setup-open" => "Setup",
        "menu-tools-open" => "Tools",
        "menu-credits-open" => "Credits",
        _ => return None,
    };
    OPEN_ON_NEXT_FRAME.set(Some(label));
    Some(App::for_fixture(Route::Main))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_request_is_consumed_once() {
        assert!(fixture("menu-setup-open").is_some());
        assert!(take_open_request("Setup"));
        assert!(!take_open_request("Setup"));
        assert_eq!(OPEN_ON_NEXT_FRAME.get(), None);
    }
}
