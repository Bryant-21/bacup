//! Convert's gate for missing Nexus companion mods. The free-space check runs once they are installed or the player continues anyway.

use bacup_driver::{NexusCompanionStatus, RunRequest};
use dear_app::imgui::Ui;
use ui_kit::widgets::semantic_color;

use super::space_warning::{begin_popup, open_wait};
use crate::actions::Action;
use crate::app::{Cx, DialogResult, Modal};

const POPUP: &str = "Mods needed##appalachia_nexus_companions";

/// A failed lookup (an unset game path) skips the gate: the run reports the path itself.
pub fn check_then_convert(cx: &mut Cx, request: RunRequest) {
    match cx.driver.nexus_companions(&request) {
        Ok(found) if found.iter().any(|companion| companion.installed_at.is_none()) => {
            let missing = found.into_iter().filter(|companion| companion.installed_at.is_none()).collect();
            cx.actions.push(Action::OpenModal(Modal::NexusCompanions { request: Box::new(request), missing }));
        }
        Ok(_) => open_wait(cx, request),
        Err(error) => {
            eprintln!("cannot look for the Nexus companion mods: {error}");
            open_wait(cx, request);
        }
    }
}

pub fn draw(ui: &Ui, cx: &mut Cx, request: &RunRequest, missing: &mut Vec<NexusCompanionStatus>) -> DialogResult {
    let Some(_popup) = begin_popup(ui, POPUP, [600.0, 380.0]) else {
        return DialogResult::Closed;
    };
    ui.text_wrapped(
        "This conversion needs these mods. Download each one from Nexus and install it with your mod \
         manager (or into Fallout 4's Data folder), then press Check again. Already have one somewhere else? \
         Locate it.",
    );
    ui.separator();
    let mut recheck = false;
    for companion in missing.iter() {
        ui.text_colored(semantic_color(ui, "warning"), &companion.label);
        ui.same_line();
        if ui.small_button(format!("Open on Nexus##nexus_{}", companion.label)) {
            open_page(&companion.url);
        }
        if let Some(file) = &companion.locate_file {
            ui.same_line();
            if ui.small_button(format!("Locate {file}…##locate_{}", companion.label))
                && let Some(path) = crate::screens::main_view::install_info::pick_xdi("")
            {
                crate::screens::main_view::install_info::save_xdi(cx, &path);
                recheck = true;
            }
        }
    }
    ui.separator();
    ui.text_disabled("Continue anyway converts without them; install them before you play.");
    if ui.button("Check again") || recheck {
        match cx.driver.nexus_companions(request) {
            Ok(found) => *missing = found.into_iter().filter(|companion| companion.installed_at.is_none()).collect(),
            Err(error) => eprintln!("cannot look for the Nexus companion mods: {error}"),
        }
        if missing.is_empty() {
            ui.close_current_popup();
            open_wait(cx, request.clone());
            return DialogResult::Closed;
        }
    }
    ui.same_line();
    if ui.button("Go back") {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    ui.same_line();
    let blocked = missing.iter().any(|companion| companion.blocks_conversion);
    let continued = {
        let _blocked = ui.begin_disabled_with_cond(blocked);
        ui.button("Continue anyway")
    };
    if blocked && ui.is_item_hovered_with_flags(dear_app::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
        ui.set_tooltip("The converted plugin needs XDI.esm as a master, so the conversion cannot run without it.");
    }
    if continued && !blocked {
        ui.close_current_popup();
        open_wait(cx, request.clone());
        return DialogResult::Closed;
    }
    DialogResult::Open
}

// Windows (and Wine's explorer on the Steam Deck) hands a URL to the default browser.
fn open_page(url: &str) {
    if let Err(error) = std::process::Command::new("explorer").arg(url).spawn() {
        eprintln!("cannot open {url}: {error}");
    }
}
